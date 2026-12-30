use super::*;
use crate::{
    broker::tests::Scratch,
    prepare::tests::{capacity, discovery, http, project},
};
use modernflowbench_core::suite::{Tree, prepared::LIMITS};
use std::{cell::Cell, env, fs};

struct Case {
    state: PathBuf,
    root: PathBuf,
    selection: Selection,
    _dir: Scratch,
}

/// A discovered synthetic project in a process with private state of its own.
fn discovered(tree: &Tree) -> Case {
    let dir = Scratch::new();
    let root = dir.0.join("source");
    let saved = discovery::save(tree, &root);
    let state = PathBuf::from(env::var_os("XDG_STATE_HOME").unwrap()).join("modernflowbench");
    stages::save_inventory(&state, &saved.id, &saved.root, &saved.manifest_digest).unwrap();
    Case {
        state,
        root,
        selection: Selection {
            inventory: saved.id,
            entry: None,
            target: None,
            toolchain: None,
            limits: LIMITS,
        },
        _dir: dir,
    }
}

fn stored(state: &Path) -> Vec<String> {
    let names = fs::read_dir(state).unwrap();
    names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.contains("inventory_"))
        .collect()
}

/// Both builds return the same bytes without a sandbox.
fn pretend(proposal: Proposal, digest: &str, store: &Store) -> Result<Prepared, Stop> {
    let built = proposal.build_with(digest, store, capacity(), |_, source, _, _| {
        assert!(source.join("api/app.py").is_file());
        Ok("e".repeat(64).try_into().unwrap())
    });
    built.map_err(Stop::Build)
}

#[test]
fn a_yes_prepares_exactly_what_the_screen_showed() {
    if !discovery::isolated(false) {
        return;
    }
    let case = discovered(&http::project());
    let Case {
        state,
        root,
        selection,
        ..
    } = &case;
    let refused = review(state, selection, None).err();
    assert!(matches!(refused, Some(Stop::Unattended)));
    let refused = review(state, selection, Some(&mut |_| false)).err();
    assert!(matches!(refused, Some(Stop::Declined)));
    assert!(stored(state).is_empty());

    let mut seen = String::new();
    let mut yes = |screen: &str| {
        seen = screen.to_owned();
        true
    };
    let allowed = review(state, selection, Some(&mut yes)).unwrap();
    for part in [
        &format!("{} from the working tree", root.display()),
        "Runs       /usr/bin/python3 -I -S -B -c",
        "in /work/api, twice, for app.pyc",
        "from db/migrate.sql (1 files) and db/seed.sql",
        "GET /health answers 200",
        "512 MiB memory, 256 MiB of it for new files, 48 processes, 100% of a core, 30 s",
    ] {
        assert!(seen.contains(part), "{part}\n{seen}");
    }
    let id = build_with(state, allowed, pretend).unwrap();
    let saved = stages::environment(state, &id).unwrap();
    assert_eq!(saved.inventory_id, selection.inventory);
    assert_eq!(&*saved.artifact, "e".repeat(64));
    assert_eq!(saved.toolchain, None);

    // The same build needs no second answer. Another limit is another build.
    let again = review(state, selection, None).unwrap();
    assert_eq!(**again.digest(), saved.prepared.digest());
    assert!(build_with(state, again, pretend).unwrap() != id);
    let mut slower = selection.clone();
    slower.limits.timeout_seconds += 1;
    let refused = review(state, &slower, None).err();
    assert!(matches!(refused, Some(Stop::Unattended)));
}

#[test]
fn a_change_while_the_build_question_is_open_allows_nothing() {
    if !discovery::isolated(false) {
        return;
    }
    let case = discovered(&http::project());
    let (state, file) = (&case.state, case.root.join("shared/rates.py"));
    let original = fs::read(&file).unwrap();
    let mut change = |_: &str| {
        fs::write(&file, "RATE = 8\n").unwrap();
        true
    };
    let Some(Stop::Open(list)) = review(state, &case.selection, Some(&mut change)).err() else {
        panic!("the source changed");
    };
    assert_eq!(list[0].reason, "inventory_changed");
    assert!(stored(state).is_empty());
    fs::write(&file, original).unwrap();
    assert!(review(state, &case.selection, Some(&mut |_| true)).is_ok());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn a_tool_that_changes_while_the_question_is_open_is_not_approved() {
    if !Path::new("/usr/bin/gcc").exists() || !discovery::isolated(false) {
        return;
    }
    let mut case = discovered(&project());
    let tools = case.root.with_file_name("rust");
    discovery::toolchain(&tools);
    case.selection.toolchain = Some(tools.clone());
    let asked = Cell::new(0);
    let mut change = |screen: &str| {
        assert!(screen.contains("Also uses  build.rs"), "{screen}");
        assert!(screen.contains(tools.to_str().unwrap()), "{screen}");
        asked.set(asked.get() + 1);
        let cargo = tools.join("bin/cargo");
        let text = fs::read(&cargo).unwrap();
        fs::write(cargo, [&text, "\n# newer\n".as_bytes()].concat()).unwrap();
        true
    };
    let refused = review(&case.state, &case.selection, Some(&mut change)).err();
    assert!(matches!(refused, Some(Stop::Changed)), "{refused:?}");
    assert_eq!(asked.get(), 1);
    assert!(stored(&case.state).is_empty());
}

#[test]
fn only_one_build_uses_the_work_folder_at_a_time() {
    if !discovery::isolated(false) {
        return;
    }
    let case = discovered(&http::project());
    let state = &case.state;
    let allowed = || review(state, &case.selection, Some(&mut |_| true)).unwrap();
    let work = state.join(WORK);
    let store = Store::create(&work).unwrap();
    let never = |_: Proposal, _: &str, _: &Store| panic!("another build is running");
    let refused = build_with(state, allowed(), never).err();
    assert!(matches!(refused, Some(Stop::Busy)), "{refused:?}");
    drop(store);
    fs::remove_file(work.join("store")).unwrap();
    let refused = build_with(state, allowed(), never).err();
    assert!(matches!(refused, Some(Stop::Work)), "{refused:?}");
    fs::remove_dir_all(work).unwrap();
    assert!(build_with(state, allowed(), pretend).is_ok());
}

#[test]
fn a_name_from_the_project_cannot_change_the_screen() {
    for (name, expected) in [
        ("src/build.rs", "src/build.rs"),
        ("", "\"\""),
        ("two words", "\"two words\""),
        ("a\nLimits     none", "\"a\\nLimits     none\""),
        ("\u{1b}[2K", "\"\\u{1b}[2K\""),
        ("a\u{202e}b", "\"a\\u{202e}b\""),
    ] {
        assert_eq!(shown(name), expected);
    }
}
