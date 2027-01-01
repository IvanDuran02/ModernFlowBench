mod packages;

use super::*;
use crate::{
    broker::tests::Scratch,
    prepare::tests::{discovery, http, packages::roomy, project},
};
use modernflowbench_core::suite::{File as Content, Tree, prepared::LIMITS};
use std::{cell::Cell, collections::BTreeMap, env, fs};

pub(in crate::workflow) struct Case {
    pub state: PathBuf,
    pub root: PathBuf,
    pub(in crate::workflow) selection: Selection,
    pub dir: Scratch,
}

impl Case {
    fn review(&self, selection: &Selection, ask: Option<Ask>) -> Result<Allowed<Plan>, Stop> {
        let place = discovery::without_sandbox(&self.dir.0);
        review_with(&self.state, selection, ask, &place)
    }
    /// Prepare the same source with the tools of now.
    pub(in crate::workflow) fn build(&self) -> String {
        let allowed = self.review(&self.selection, Some(&mut |_| true)).unwrap();
        build_with(&self.state, allowed, pretend).unwrap()
    }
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
            packages: None,
            limits: LIMITS,
        },
        dir,
    }
}

/// A library that was prepared with stand-ins for all tools. The toolchain is
/// the folder `rust` next to the source.
///
/// Its registry packages come from the folder `crates` next to it. If there are
/// several crates or targets, this takes the library at the top.
pub(in crate::workflow) fn prepared(
    tree: &Tree,
    archives: &BTreeMap<String, Content>,
) -> (Case, String) {
    let mut case = discovered(tree);
    if !archives.is_empty() {
        case.selection.packages = Some(crates(&case.dir, "crates", archives));
    }
    let tools = case.root.with_file_name("rust");
    discovery::toolchain(&tools);
    case.selection.toolchain = Some(tools);
    let has = |path: &str| tree.files().contains_key(path);
    case.selection.entry = has("other/Cargo.toml").then(|| "Cargo.toml".into());
    case.selection.target = has("src/main.rs").then(|| "lib:prices".into());
    let id = case.build();
    (case, id)
}

/// A folder with these archives and something else.
fn crates(dir: &Scratch, name: &str, archives: &BTreeMap<String, Content>) -> PathBuf {
    let dir = dir.0.join(name);
    fs::create_dir(&dir).unwrap();
    for (name, file) in archives {
        fs::write(dir.join(name), file.bytes()).unwrap();
    }
    fs::write(dir.join("other-1.0.0.crate"), "other").unwrap();
    dir
}

pub(in crate::workflow) fn stored(state: &Path) -> Vec<String> {
    let names = fs::read_dir(state).unwrap();
    names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.contains("inventory_"))
        .collect()
}

/// Both builds return the same bytes without a sandbox.
fn pretend(proposal: Proposal, digest: &str, store: &Store) -> Result<Prepared, Stop> {
    let built = proposal.build_with(digest, store, roomy(), |_, source, _, _| {
        assert!(source.join("api/app.py").is_file() || source.join("src/lib.rs").is_file());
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
    let refused = case.review(selection, None).err();
    assert!(matches!(refused, Some(Stop::Unattended)));
    let refused = case.review(selection, Some(&mut |_| false)).err();
    assert!(matches!(refused, Some(Stop::Declined)));
    assert!(stored(state).is_empty());

    let mut seen = String::new();
    let mut yes = |screen: &str| {
        seen = screen.to_owned();
        true
    };
    let allowed = case.review(selection, Some(&mut yes)).unwrap();
    for part in [
        &format!("{} from the working tree", root.display()),
        "Runs       /usr/bin/python3 -I -S -B -c",
        "in /work/api, twice, for app.pyc",
        "from db/migrate.sql (1 files) and db/seed.sql",
        "GET /health answers 200",
        "512 MiB memory, 256 MiB of it for new files, 1024 processes, 100% of a core, 30 s",
    ] {
        assert!(seen.contains(part), "{part}\n{seen}");
    }
    // A yes to a build must not count for a later run or check.
    let [grant] = stored(state).try_into().unwrap();
    let grant = fs::read_to_string(state.join(grant)).unwrap();
    assert!(grant.contains("\"operation\":\"build\""), "{grant}");
    let id = build_with(state, allowed, pretend).unwrap();
    let saved = stages::environment(state, &id).unwrap();
    assert_eq!(saved.inventory_id, selection.inventory);
    assert_eq!(&*saved.artifact, "e".repeat(64));
    assert_eq!(saved.toolchain, None);

    // The same build needs no second answer. Another limit is another build.
    let again = case.review(selection, None).unwrap();
    assert_eq!(**again.digest(), saved.prepared.digest());
    assert!(build_with(state, again, pretend).unwrap() != id);
    let mut slower = selection.clone();
    slower.limits.timeout_seconds += 1;
    let refused = case.review(&slower, None).err();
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
    let Some(Stop::Open(list)) = case.review(&case.selection, Some(&mut change)).err() else {
        panic!("the source changed");
    };
    assert_eq!(list[0].reason, "inventory_changed");
    assert!(stored(state).is_empty());
    fs::write(&file, original).unwrap();
    assert!(case.review(&case.selection, Some(&mut |_| true)).is_ok());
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
    let refused = case.review(&case.selection, Some(&mut change)).err();
    assert!(matches!(refused, Some(Stop::Changed)), "{refused:?}");
    assert_eq!(asked.get(), 1);
    assert!(stored(&case.state).is_empty());
}

/// Everything with an effect on the build. The screen is not shown again after
/// a stored yes, so a change that the digest misses would go unnoticed.
#[test]
#[cfg(target_arch = "x86_64")]
fn a_stored_yes_ends_with_every_input_that_changes_the_build() {
    if !Path::new("/usr/bin/gcc").exists() || !discovery::isolated(false) {
        return;
    }
    let mut files = std::collections::BTreeMap::new();
    for folder in ["one", "two"] {
        for (name, file) in project().files() {
            files.insert(format!("{folder}/{name}"), file.clone());
        }
        let main = modernflowbench_core::suite::File::new(false, b"fn main() {}");
        files.insert(format!("{folder}/src/bin/tool.rs"), main);
    }
    let mut case = discovered(&Tree::new(files).unwrap());
    let state = case.state.clone();
    let tools = case.root.with_file_name("rust");
    discovery::toolchain(&tools);
    case.selection.entry = Some("one/Cargo.toml".into());
    case.selection.target = Some("lib:units".into());
    case.selection.toolchain = Some(tools.clone());
    assert!(case.review(&case.selection, Some(&mut |_| true)).is_ok());
    let allowed = |selection: &Selection| match case.review(selection, None) {
        Ok(_) => true,
        Err(Stop::Unattended) => false,
        Err(other) => panic!("{other:?}"),
    };
    let select = |change: &dyn Fn(&mut Selection)| {
        let mut selection = case.selection.clone();
        change(&mut selection);
        allowed(&selection)
    };
    assert!(select(&|_| ()));
    assert!(!select(&|s| s.entry = Some("two/Cargo.toml".into())));
    assert!(!select(&|s| s.target = Some("bin:tool".into())));
    assert!(!select(&|s| s.limits.memory_bytes *= 2));
    assert!(!select(&|s| s.limits.scratch_bytes /= 2));
    assert!(!select(&|s| s.limits.timeout_seconds += 1));

    // The same tools in another folder build the same. Other tools do not.
    let other = case.root.with_file_name("newer");
    discovery::toolchain(&other);
    let elsewhere = |s: &mut Selection| s.toolchain = Some(other.clone());
    assert!(select(&elsewhere));
    for name in ["bin/cargo", "bin/rustc"] {
        let file = other.join(name);
        let text = fs::read(&file).unwrap();
        fs::write(&file, [&text, "\n# newer\n".as_bytes()].concat()).unwrap();
        assert!(!select(&elsewhere), "{name}");
        fs::write(&file, text).unwrap();
        assert!(select(&elsewhere), "{name}");
    }

    // Any file of the project counts, even one of the crate that is not built.
    let readme = case.root.join("two/README.md");
    fs::write(readme, "Apply eight points per unit.").unwrap();
    let list = match case.review(&case.selection, None).err() {
        Some(Stop::Open(list)) => list,
        other => panic!("{other:?}"),
    };
    assert_eq!(list[0].reason, "inventory_changed");
    let args = ["--repo", case.root.to_str().unwrap(), "--working-tree"].map(String::from);
    let request = preflight::parse(false, &args, true).unwrap();
    let (_, saved) = preflight::discover(request).unwrap();
    stages::save_inventory(&state, &saved.id, &saved.root, &saved.manifest_digest).unwrap();
    assert!(!select(&|s| s.inventory = saved.id.clone()));
    assert!(stored(&state).iter().all(|name| name.starts_with("grant_")));
}

/// Whoever follows the instructions of a project often needs these commands.
#[test]
#[cfg(target_arch = "x86_64")]
fn a_missing_cargo_command_is_named_before_the_question() {
    if !Path::new("/usr/bin/gcc").exists() || !discovery::isolated(false) {
        return;
    }
    let mut case = discovered(&project());
    let tools = case.root.with_file_name("rust");
    discovery::toolchain(&tools);
    case.selection.toolchain = Some(tools.clone());
    let bin = |name: &str| tools.join("bin").join(name);
    let copy = |name: &str| fs::copy(bin("cargo"), bin(name)).unwrap();
    let review = || {
        let mut seen = None;
        let mut yes = |screen: &str| {
            seen = Some(screen.to_owned());
            true
        };
        let plan = case.review(&case.selection, Some(&mut yes)).unwrap();
        let record = plan.value.proposal.review();
        let own = record.tools.keys();
        let own = own.filter_map(|place| place.strip_prefix("/tools/bin/"));
        // A permission does not cover a tool that came later.
        let screen = seen.expect("a question");
        let line = screen
            .lines()
            .find_map(|line| line.trim_start().strip_prefix("Not supplied to agents: "));
        (
            own.map(String::from).collect::<Vec<_>>(),
            line.map(String::from),
        )
    };
    let own = ["cargo", "rustc", "rustdoc"];
    let missing = |text: &str| Some(text.to_owned());
    // One program of a pair is of no use.
    copy("clippy-driver");
    copy("cargo-fmt");
    assert_eq!(
        review(),
        (
            own.map(String::from).into(),
            missing("cargo clippy, cargo fmt")
        )
    );
    copy("cargo-clippy");
    let (tools, line) = review();
    assert_eq!(
        tools,
        ["cargo", "cargo-clippy", "clippy-driver", "rustc", "rustdoc"]
    );
    assert_eq!(line, missing("cargo fmt"));
    copy("rustfmt");
    let (tools, line) = review();
    assert_eq!((tools.len(), line), (7, None));

    fs::remove_file(bin("rustdoc")).unwrap();
    let mut never = |_: &str| -> bool { panic!("asked about an incomplete toolchain") };
    match case.review(&case.selection, Some(&mut never)).err() {
        Some(Stop::Open(list)) => {
            assert_eq!(list[0].reason, "missing_dependency");
            assert_eq!(list[0].found, "/tools/bin/rustdoc");
        }
        other => panic!("{other:?}"),
    }
}

/// The lab builds only a Python API, so this follows a Rust project.
#[test]
#[cfg(target_arch = "x86_64")]
fn a_rust_project_keeps_its_toolchain_and_shows_what_is_not_listed() {
    if !Path::new("/usr/bin/gcc").exists() || !discovery::isolated(false) {
        return;
    }
    let mut files = project().files().clone();
    for n in 10..23 {
        let script = modernflowbench_core::suite::File::new(false, b"fn main() {}");
        files.insert(format!("tools/{n}/build.rs"), script);
    }
    for left_out in ["target/debug/old", "node_modules/old"] {
        files.insert(left_out.into(), files["README.md"].clone());
    }
    let mut case = discovered(&Tree::new(files).unwrap());
    let tools = case.root.with_file_name("rust");
    discovery::toolchain(&tools);
    case.selection.toolchain = Some(tools.clone());
    let mut seen = String::new();
    let mut yes = |screen: &str| {
        seen = screen.to_owned();
        true
    };
    let allowed = case.review(&case.selection, Some(&mut yes)).unwrap();
    for part in [
        "Left out   2 files or folders",
        "Also uses  build.rs\n           tools/10/build.rs",
        "           tools/20/build.rs\n           and 2 more\nTools",
    ] {
        assert!(seen.contains(part), "{part}\n{seen}");
    }
    let id = build_with(&case.state, allowed, pretend).unwrap();
    let saved = stages::environment(&case.state, &id).unwrap();
    assert_eq!(saved.toolchain, Some(tools.clone()));
}

/// A crate is built in its own folder with a file that lies somewhere else.
#[test]
#[cfg(target_arch = "x86_64")]
fn a_member_of_a_workspace_shows_which_lock_file_counts() {
    if !Path::new("/usr/bin/gcc").exists() || !discovery::isolated(false) {
        return;
    }
    let file = |text: &str| modernflowbench_core::suite::File::new(false, text.as_bytes());
    let alone = project().files().clone();
    let mut files: std::collections::BTreeMap<_, _> = alone
        .iter()
        .map(|(name, file)| (format!("crates/units/{name}"), file.clone()))
        .collect();
    files.insert(
        "Cargo.toml".into(),
        file("[workspace]\nmembers = ['crates/*']\n"),
    );
    files.insert("Cargo.lock".into(), alone["Cargo.lock"].clone());
    let asked = |files: std::collections::BTreeMap<_, _>, entry: &str| {
        let mut case = discovered(&Tree::new(files).unwrap());
        let tools = case.root.with_file_name("rust");
        discovery::toolchain(&tools);
        case.selection.toolchain = Some(tools);
        case.selection.entry = Some(entry.into());
        let mut seen = String::new();
        let mut yes = |screen: &str| {
            seen = screen.to_owned();
            true
        };
        case.review(&case.selection, Some(&mut yes)).unwrap();
        seen
    };
    const PLACE: &str = "           in /work/crates/units, twice, for debug/libunits.rlib\n";
    let counts = format!("{PLACE}           with /work/Cargo.lock\n");
    let other = "           Cargo does not use /work/crates/units/Cargo.lock\n";
    let entry = "crates/units/Cargo.toml";
    let seen = asked(files.clone(), entry);
    assert!(seen.contains(&format!("{counts}{other}Limits ")), "{seen}");
    files.remove("crates/units/Cargo.lock");
    let seen = asked(files, entry);
    assert!(seen.contains(&format!("{counts}Limits ")), "{seen}");
    let seen = asked(alone, "Cargo.toml");
    assert!(!seen.contains("Cargo.lock"), "{seen}");
}

/// Such as Bubblewrap on a new computer. The person learns its name.
#[test]
fn a_missing_tool_is_named_before_any_question() {
    if !discovery::isolated(false) {
        return;
    }
    let case = discovered(&http::project());
    let absent = |tools: Installation| {
        let tools = discovery::without_sandbox(&case.dir.0)(tools);
        fs::remove_file(case.dir.0.join("program")).unwrap();
        tools
    };
    let never = &mut |_: &str| panic!("asked for a build that cannot run");
    let refused = review_with(&case.state, &case.selection, Some(never), &absent).err();
    let Some(Stop::Open(list)) = refused else {
        panic!("{refused:?}");
    };
    let [only] = list.as_slice() else {
        panic!("{list:?}");
    };
    assert_eq!(only.reason, "missing_dependency");
    assert_eq!(only.found, "/usr/bin/bwrap");
}

#[test]
fn a_build_leaves_room_for_everything_else() {
    if !discovery::isolated(false) {
        return;
    }
    let case = discovered(&http::project());
    let build = |free: supervisor::Limits| {
        let allowed = case.review(&case.selection, Some(&mut |_| true)).unwrap();
        build_with(&case.state, allowed, |proposal, digest, store| {
            let sha: modernflowbench_core::suite::Sha = "e".repeat(64).try_into().unwrap();
            let built =
                proposal.build_with(digest, store, room(free), |_, _, _, _| Ok(sha.clone()));
            built.map_err(Stop::Build)
        })
    };
    let enough = supervisor::Limits {
        cpu_millis: 1000,
        ram_bytes: (512 << 20) + (1 << 30),
        processes: LIMITS.tasks + 256,
        scratch_bytes: (256 << 20) + (2 << 30),
        files: 20_000,
    };
    assert!(build(enough).is_ok());
    for less in [
        |free: &mut supervisor::Limits| free.ram_bytes -= 1,
        |free: &mut supervisor::Limits| free.processes -= 1,
        |free: &mut supervisor::Limits| free.scratch_bytes -= 1,
        |free: &mut supervisor::Limits| free.files = 10_000,
    ] {
        let mut free = enough;
        less(&mut free);
        let refused = build(free).err();
        assert!(
            matches!(refused, Some(Stop::Build(prepare::Error::Capacity(_)))),
            "{refused:?}"
        );
    }
}

#[test]
fn only_one_build_uses_the_work_folder_at_a_time() {
    if !discovery::isolated(false) {
        return;
    }
    let case = discovered(&http::project());
    let state = &case.state;
    let allowed = || case.review(&case.selection, Some(&mut |_| true)).unwrap();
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

#[test]
fn a_failed_build_names_only_options_that_can_help() {
    use prepare::Error;
    let options = |error: &Error| {
        let (code, reason, text) = failed(error);
        assert_eq!((code, reason), (2, "config"), "{text}");
        ["--memory-mib", "--timeout-seconds"].map(|option| text.contains(option))
    };
    // The compiler can remove a file that filled the scratch space, so the
    // build looks like any other that fails.
    assert_eq!(options(&Error::Build), [true, false]);
    assert_eq!(options(&Error::Limit("memory")), [true, false]);
    assert_eq!(options(&Error::Limit("tasks")), [false, false]);
    assert_eq!(options(&Error::Sandbox), [true, true]);
}
