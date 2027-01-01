//! From a folder with archives, through one question, to a private copy.
use super::*;
use crate::prepare::Unusable;
use modernflowbench_core::suite::fixture::{archives, cargo_lock};

const RATE: &str = "rate-1.0.0.crate";

/// A library that needs these archives.
fn library(archives: &BTreeMap<String, Content>) -> Option<Case> {
    let host = cfg!(target_arch = "x86_64") && Path::new("/usr/bin/gcc").exists();
    if !host || !discovery::isolated(false) {
        return None;
    }
    let mut files = project().files().clone();
    let lock = cargo_lock(archives);
    files.insert("Cargo.lock".into(), Content::new(false, lock.as_bytes()));
    let mut case = discovered(&Tree::new(files).unwrap());
    let tools = case.root.with_file_name("rust");
    discovery::toolchain(&tools);
    case.selection.toolchain = Some(tools);
    Some(case)
}

fn never(_: &str) -> bool {
    panic!("asked for a build that cannot run")
}

impl Case {
    fn problem(&self, ask: Option<Ask>) -> Problem {
        match self.review(&self.selection, ask).err() {
            Some(Stop::Packages(problem)) => problem,
            other => panic!("{other:?}"),
        }
    }
    fn screen(&self) -> String {
        let mut seen = String::new();
        let mut ask = |screen: &str| {
            seen = screen.to_owned();
            true
        };
        self.forget();
        self.review(&self.selection, Some(&mut ask)).unwrap();
        seen
    }
    /// Whoever has said yes before is not asked again.
    fn forget(&self) {
        for name in stored(&self.state) {
            if name.starts_with("grant_") {
                fs::remove_file(self.state.join(name)).unwrap();
            }
        }
    }
}

fn unusable(file: &str, why: &'static str) -> Unusable {
    let file = file.into();
    Unusable { file, why }
}

#[test]
fn one_yes_covers_the_archives_and_the_build() {
    let Some(mut case) = library(&archives()) else {
        return;
    };
    let names = [RATE, "zone-0.2.1.crate"].map(String::from).into();
    assert_eq!(case.problem(Some(&mut never)), Problem::Unknown(names));
    let folder = crates(&case.dir, "crates", &archives());
    case.selection.packages = Some(folder.clone());
    fs::remove_file(folder.join(RATE)).unwrap();
    let missing = Problem::Unusable(vec![unusable(RATE, "missing")]);
    assert_eq!(case.problem(Some(&mut never)), missing);
    fs::write(folder.join(RATE), "rate-1.0.0").unwrap();
    assert!(stored(&case.state).is_empty());

    let (mut seen, mut answer) = (String::new(), false);
    let mut ask = |screen: &str| {
        // Nothing is copied before the answer.
        assert!(stored(&case.state).is_empty());
        seen = screen.to_owned();
        std::mem::replace(&mut answer, true)
    };
    let refused = case.review(&case.selection, Some(&mut ask)).err();
    assert!(matches!(refused, Some(Stop::Declined)), "{refused:?}");
    let allowed = case.review(&case.selection, Some(&mut ask)).unwrap();
    let shown = folder.display();
    let expected = format!(
        "\nPackages   2 registry packages, 1 MiB, from the folder
           {shown}
           Nothing is downloaded. Each file has to match its checksum in
           Cargo.lock before it is copied to private state and used. The copy
           is deleted after 30 days without use.
Runs "
    );
    assert!(seen.contains(&expected), "{seen}");
    let expected = " 30 s per build
           This is too little for many projects with registry packages. If the build
           reaches a limit, try --memory-mib 4096 --timeout-seconds 600.
Sandbox ";
    assert!(seen.contains(expected), "{seen}");
    let told = allowed.value.packages().unwrap();
    let expected = format!("Copying 2 registry packages from {shown} …");
    assert_eq!(told, expected);
    let id = build_with(&case.state, allowed, pretend).unwrap();
    let record = stages::environment(&case.state, &id).unwrap().prepared;
    let digest = record.recipe.packages_digest.unwrap();
    assert_eq!(*digest, *Tree::new(archives()).unwrap().digest());

    // The same archives need no second answer, wherever they come from.
    fs::remove_dir_all(&folder).unwrap();
    case.selection.packages = None;
    let again = case.review(&case.selection, None).unwrap();
    let told = again.value.packages().unwrap();
    let start = "Using 2 registry packages from the private copy of 2";
    assert!(told.starts_with(start) && told.ends_with(" UTC."), "{told}");
    build_with(&case.state, again, pretend).unwrap();
    case.selection.packages = Some(crates(&case.dir, "elsewhere", &archives()));
    let again = case.review(&case.selection, None).unwrap();
    build_with(&case.state, again, pretend).unwrap();
}

#[test]
fn the_screen_says_which_archives_are_used() {
    let Some(mut case) = library(&archives()) else {
        return;
    };
    let folder = crates(&case.dir, "crates", &archives());
    case.selection.packages = Some(folder.clone());
    case.build();
    let both = case.screen();
    let start = "is deleted after 30 days without use.\n           There is a private copy from 2";
    let end = " UTC, but this\n           command uses the folder.\nRuns ";
    assert!(both.contains(start) && both.contains(end), "{both}");
    case.selection.packages = None;
    let copy = case.screen();
    let start = "\nPackages   2 registry packages, 1 MiB, from the private\n           copy of 2";
    assert!(copy.contains(start), "{copy}");
    assert!(!copy.contains(folder.to_str().unwrap()), "{copy}");

    // Another limit is another build with a copy of its own. Whoever has raised
    // the limits reads no advice about them.
    case.selection.limits.memory_bytes = 4 << 30;
    case.selection.limits.timeout_seconds = 31;
    let gone = case.problem(Some(&mut never));
    assert!(matches!(gone, Problem::Unknown(_)), "{gone:?}");
    case.selection.packages = Some(folder);
    let raised = case.screen();
    for text in ["too little", "There is a private copy"] {
        assert!(both.contains(text) && !raised.contains(text), "{raised}");
    }
}

#[test]
fn a_private_copy_may_disappear_while_a_question_is_open() {
    let Some(mut case) = library(&archives()) else {
        return;
    };
    let folder = crates(&case.dir, "crates", &archives());
    let copies = case.state.join("packages");
    for used in [None, Some(folder.clone())] {
        case.selection.packages = Some(folder.clone());
        case.build();
        case.forget();
        case.selection.packages.clone_from(&used);
        let mut ask = |_: &str| {
            fs::remove_dir_all(&copies).unwrap();
            true
        };
        let allowed = case.review(&case.selection, Some(&mut ask)).unwrap();
        build_with(&case.state, allowed, pretend).unwrap();
        // Only archives from a folder are stored.
        assert_eq!(copies.exists(), used.is_some());
    }
}

#[test]
fn a_yes_never_covers_other_archives() {
    let Some(mut case) = library(&archives()) else {
        return;
    };
    let folder = crates(&case.dir, "crates", &archives());
    case.selection.packages = Some(folder.clone());
    let file = folder.join(RATE);
    // Another size shows at once, other bytes only after the answer.
    let mut change = |_: &str| {
        fs::write(&file, vec![0; 2 << 20]).unwrap();
        true
    };
    let refused = case.review(&case.selection, Some(&mut change)).err();
    assert!(matches!(refused, Some(Stop::Changed)), "{refused:?}");
    fs::write(&file, "rate-1.0.0").unwrap();
    let mut change = |_: &str| {
        fs::write(&file, "rate-1.0.1").unwrap();
        true
    };
    let allowed = case.review(&case.selection, Some(&mut change)).unwrap();
    let other = |_: Proposal, _: &str, _: &Store| panic!("built with other archives");
    let refused = build_with(&case.state, allowed, other).err();
    let Some(Stop::Packages(Problem::Unusable(list))) = refused else {
        panic!("{refused:?}");
    };
    let why = "not the archive that Cargo.lock names";
    assert_eq!(list, [unusable(RATE, why)]);
    assert!(!case.state.join("packages").exists());

    // A crash between the copy and the build costs nothing.
    fs::write(&file, "rate-1.0.0").unwrap();
    let allowed = case.review(&case.selection, None).unwrap();
    let crash = |_: Proposal, _: &str, _: &Store| Err(Stop::Unmeasured);
    assert!(build_with(&case.state, allowed, crash).is_err());
    fs::remove_dir_all(&folder).unwrap();
    case.selection.packages = None;
    let allowed = case.review(&case.selection, None).unwrap();
    build_with(&case.state, allowed, pretend).unwrap();
}

#[test]
fn an_archive_that_cannot_be_unpacked_is_named() {
    let Some(mut case) = library(&archives()) else {
        return;
    };
    case.selection.packages = Some(crates(&case.dir, "crates", &archives()));
    let file = || unusable(RATE, "is cut off");
    let allowed = case.review(&case.selection, Some(&mut |_| true)).unwrap();
    let broken = |_: Proposal, _: &str, _: &Store| {
        let error = prepare::Error::Archive(file());
        Err(Stop::Build(error))
    };
    let refused = build_with(&case.state, allowed, broken).err();
    let Some(Stop::Packages(problem)) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(problem, Problem::Refused(file()));
}

#[test]
fn a_damaged_private_copy_is_gone_or_named() {
    let Some(mut case) = library(&archives()) else {
        return;
    };
    let folder = crates(&case.dir, "crates", &archives());
    case.selection.packages = Some(folder.clone());
    case.build();
    let database = case.state.join("packages").join("packages.sqlite3");
    let db = rusqlite::Connection::open(&database).unwrap();
    assert!(db.execute("UPDATE archives SET body=x'00'", []).unwrap() > 0);
    drop(db);
    case.selection.packages = None;
    let gone = case.problem(Some(&mut never));
    assert!(matches!(gone, Problem::Unknown(_)), "{gone:?}");
    case.selection.packages = Some(folder.clone());
    case.build();
    case.selection.packages = None;
    assert!(case.review(&case.selection, None).is_ok());

    // Nothing could be stored after an answer, so nobody is asked.
    fs::write(&database, "damaged").unwrap();
    for folder in [None, Some(folder)] {
        case.selection.packages = folder;
        assert_eq!(case.problem(Some(&mut never)), Problem::Copies);
    }
}

#[test]
fn a_project_without_packages_takes_none() {
    let none = BTreeMap::new();
    let Some(mut case) = library(&none) else {
        return;
    };
    case.selection.packages = Some(crates(&case.dir, "crates", &none));
    assert_eq!(case.problem(Some(&mut never)), Problem::Unneeded);
    case.selection.packages = None;
    let seen = case.screen();
    for word in ["Packages", "too little"] {
        assert!(!seen.contains(word), "{word}\n{seen}");
    }
    case.build();
    let allowed = case.review(&case.selection, None).unwrap();
    assert_eq!(allowed.value.packages(), None);
    assert!(!case.state.join("packages").exists());
}
