use super::*;
use crate::broker::{storage::MAX_ROW, tests::Scratch};
use modernflowbench_core::suite::{
    Draft,
    fixture::{Fixture, Parcel, SEED, request},
};
use rustix::{
    fs::{FlockOperation, fchmod, flock, mkdirat, openat},
    process::{Resource, Rlimit, setrlimit},
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::symlink,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};

fn lock(draft: Draft) -> Locked {
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}
fn plan() -> Locked {
    lock(Fixture::load().propose(request(), &mut Parcel).unwrap())
}

/// Every file below `root` with its mode and contents.
fn files(root: &Path) -> BTreeMap<String, (u32, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                assert_eq!(meta.mode() & 0o777, 0o700);
                folders.push(path);
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                let row = (meta.mode() & 0o777, fs::read(&path).unwrap());
                found.insert(name.to_owned(), row);
            }
        }
    }
    found
}
/// The folder that holds everything of a trial.
fn top<'a>(trial: &'a TrialFiles) -> &'a Path {
    trial.source().parent().unwrap()
}
/// Its path for everyone else.
fn place(trial: &TrialFiles) -> PathBuf {
    fs::canonicalize(top(trial)).unwrap()
}
/// A folder that a crash left in `copies`.
fn leftover(copies: &Path) -> PathBuf {
    let new = copies.join("made");
    fs::create_dir(&new).unwrap();
    fs::write(trial_mark(&new), "").unwrap();
    let number = fs::metadata(&new).unwrap().ino();
    let place = copies.join(format!("trial-{number}"));
    fs::rename(new, &place).unwrap();
    place
}
/// Shows that this folder belongs to a trial.
fn trial_mark(trial: &Path) -> PathBuf {
    trial.join(TRIAL.to_str().unwrap())
}
/// The limit for open files belongs to a process, so a test that changes it
/// needs one of its own. Returns whether this is that process.
fn has_few_handles(test: &str) -> bool {
    const CHILD: &str = "MFB_TEST_HANDLES";
    if std::env::var_os(CHILD).is_some() {
        let (current, maximum) = (Some(64), Some(64));
        setrlimit(Resource::Nofile, Rlimit { current, maximum }).unwrap();
        return true;
    }
    let mut child = Command::new(std::env::current_exe().unwrap());
    let child = child.args(["--exact", &format!("suite::tests::{test}")]);
    ran_one_test(child.env(CHILD, "1"));
    false
}
/// Without a test of this name, the child would succeed too.
pub(crate) fn ran_one_test(child: &mut Command) {
    let output = child.output().unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    let passed = shown.contains("test result: ok. 1 passed;");
    assert!(output.status.success() && passed, "{output:?}");
}
/// Take all handles that this process can still get, except for `free`.
fn take_handles(free: usize) -> Vec<File> {
    let more = || File::open("/dev/null").ok();
    let mut taken: Vec<_> = std::iter::from_fn(more).collect();
    taken.truncate(taken.len() - free);
    taken
}
fn expected(tree: &Tree) -> BTreeMap<String, (u32, Vec<u8>)> {
    let row = |(path, file): (&String, &modernflowbench_core::suite::File)| {
        let mode = if file.exec() { 0o700 } else { 0o600 };
        (path.clone(), (mode, file.bytes().to_vec()))
    };
    tree.files().iter().map(row).collect()
}

/// The fixture as an author would hand it over.
fn authored(scratch: &Scratch) -> (PathBuf, BTreeMap<String, Vec<u8>>) {
    let folder = scratch.0.join("authored");
    let (manifest, blobs) = Fixture::load().manifest();
    fs::create_dir_all(folder.join("blobs")).unwrap();
    fs::write(folder.join("cases.json"), manifest.to_string()).unwrap();
    for (id, bytes) in &blobs {
        fs::write(folder.join("blobs").join(id), bytes).unwrap();
    }
    (folder, blobs)
}

#[test]
fn authored_folders_are_read_without_following_or_waiting_for_anything() {
    let scratch = Scratch::new();
    let (folder, blobs) = authored(&scratch);
    let read = |folder: &Path| {
        let environment = Fixture::load().environment(&mut Parcel).unwrap();
        import(environment, folder)
    };
    let suite = read(&folder).unwrap().validate(&mut Parcel, SEED).unwrap();
    let digest = suite.freeze().unwrap().digest().to_owned();
    assert_eq!(digest, Fixture::load().suite(&mut Parcel).unwrap().digest());

    let (id, bytes) = blobs.iter().next().unwrap();
    let blob = folder.join("blobs").join(id);
    let outside = scratch.0.join("outside");
    fs::write(&outside, bytes).unwrap();
    let refused = |place: &dyn Fn()| {
        fs::remove_file(&blob).unwrap();
        place();
        let found = read(&folder).err();
        if blob.is_dir() {
            fs::remove_dir(&blob).unwrap();
        } else {
            let _ = fs::remove_file(&blob);
        }
        fs::write(&blob, bytes).unwrap();
        assert_eq!(found, Some(Error::Refused(Refusal::Blob(id.clone()))));
    };
    refused(&|| ());
    refused(&|| symlink(&outside, &blob).unwrap());
    // Not even inside the folder.
    fs::write(folder.join("inside"), bytes).unwrap();
    refused(&|| symlink("../inside", &blob).unwrap());
    refused(&|| fs::hard_link(&outside, &blob).unwrap());
    refused(&|| fs::create_dir(&blob).unwrap());
    refused(&|| fs::write(&blob, b"other").unwrap());
    refused(&|| {
        let status = Command::new("mkfifo").arg(&blob).status();
        assert!(status.unwrap().success());
    });
    assert!(read(&folder).is_ok());
    // Too large to be read completely.
    for (path, limit) in [(&blob, "blob"), (&folder.join("cases.json"), "json")] {
        let before = fs::read(path).unwrap();
        File::create(path).unwrap().set_len(1 << 40).unwrap();
        let found = read(&folder).err();
        assert_eq!(found, Some(Error::Refused(Refusal::Limit(limit))));
        fs::write(path, before).unwrap();
    }

    let moved = scratch.0.join("blobs");
    fs::rename(folder.join("blobs"), &moved).unwrap();
    symlink(&moved, folder.join("blobs")).unwrap();
    assert!(matches!(
        read(&folder).err(),
        Some(Error::Refused(Refusal::Blob(_)))
    ));
    let link = scratch.0.join("link");
    symlink(&folder, &link).unwrap();
    assert_eq!(read(&link).err(), Some(Error::Storage));
    fs::remove_file(folder.join("cases.json")).unwrap();
    assert_eq!(read(&folder).err(), Some(Error::Storage));
}

#[test]
fn saved_suites_and_plans_reopen_after_a_restart() {
    let scratch = Scratch::new();
    let plan = plan();
    let (suite_id, plan_id) = (plan.draft().suite_digest(), plan.draft().digest());
    let suite = Fixture::load().suite(&mut Parcel).unwrap();
    let folder = scratch.0.join("suites");
    let mut store = Store::create(&folder).unwrap();
    assert_eq!(store.plan(plan_id).err(), Some(Error::Unknown));
    store.save_suite(&suite).unwrap();
    assert!(store.suite(suite_id).unwrap().objects() == suite.objects());
    // A stored suite is not a plan, and its plan was not saved yet.
    assert_eq!(store.plan(suite_id).err(), Some(Error::Unknown));
    store.save_plan(&plan).unwrap();
    store.save_plan(&plan).unwrap();
    assert_eq!(store.suite(plan_id).err(), Some(Error::Unknown));
    assert_eq!(Store::open(&folder).err(), Some(Error::Busy));
    drop(store);

    let store = Store::open(&folder).unwrap();
    let again = store.plan(plan_id).unwrap();
    assert_eq!(again.schedule(), plan.schedule());
    assert!(again.objects() == plan.objects());
    for (name, mode) in [("", 0o700), (NAME, 0o600), (MARK, 0o600), ("copies", 0o700)] {
        let meta = fs::metadata(folder.join(name)).unwrap();
        assert_eq!(meta.mode() & 0o777, mode, "{name}");
    }
}

#[test]
fn a_changed_store_is_refused() {
    let scratch = Scratch::new();
    let folder = scratch.0.join("suites");
    let plan = plan();
    let digest = plan.draft().digest();
    let mut store = Store::create(&folder).unwrap();
    store.save_plan(&plan).unwrap();
    drop(store);
    let raw = || Connection::open(folder.join(NAME)).unwrap();
    for sql in [
        "UPDATE object SET bytes=x''",
        "DELETE FROM object",
        "UPDATE root SET kind='suite'",
        "DELETE FROM root",
    ] {
        assert!(raw().execute_batch(sql).is_err(), "{sql}");
    }

    // Change one row and restore the schema, so that only its contents can tell.
    let damage = |table: &str, sql: &str| {
        let trigger = format!("{table}_update");
        let find = "SELECT sql FROM sqlite_schema WHERE name=?";
        let restore: String = raw().query_row(find, [&trigger], |r| r.get(0)).unwrap();
        raw()
            .execute_batch(&format!("DROP TRIGGER {trigger}"))
            .unwrap();
        assert_eq!(Store::open(&folder).err(), Some(Error::Version));
        let sql = format!("{sql}; {restore}");
        raw().execute_batch(&sql).unwrap();
    };
    damage("root", "UPDATE root SET kind='suite'");
    let mut store = Store::open(&folder).unwrap();
    assert_eq!(store.plan(digest).err(), Some(Error::Unknown));
    assert_eq!(store.save_plan(&plan), Err(Error::Storage));
    drop(store);
    damage("root", "UPDATE root SET kind='plan'");
    assert!(Store::open(&folder).unwrap().plan(digest).is_ok());

    // Another plan for the same suite has the same preflight.
    let mut other = request();
    other.seed += 1;
    let other = lock(Fixture::load().propose(other, &mut Parcel).unwrap());
    let shared = plan.draft().review()["preflight"].to_string();
    let find = |plan: &Locked| {
        let objects = plan.objects();
        let mut rows = objects.iter().filter(|(_, b)| *b == shared.as_bytes());
        rows.next().unwrap().0.to_owned()
    };
    let id = find(&plan);
    assert_eq!(id, find(&other));
    damage(
        "object",
        &format!("UPDATE object SET bytes=CAST(bytes||' ' AS BLOB) WHERE id='{id}'"),
    );
    let mut store = Store::open(&folder).unwrap();
    assert_eq!(
        store.plan(digest).err(),
        Some(Error::Refused(Refusal::Blob(id.clone())))
    );
    // Saving again must not claim success. It must not add anything either.
    let rows = || {
        let sql = "SELECT (SELECT count(*) FROM object),(SELECT count(*) FROM root)";
        let row = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?));
        raw().query_row(sql, [], row).unwrap()
    };
    let before = rows();
    for plan in [&plan, &other] {
        assert_eq!(store.save_plan(plan), Err(Error::Storage));
    }
    assert_eq!(rows(), before);
    drop(store);
    // A huge object is not even read, neither to load it nor to compare it.
    for (size, found) in [(MAX_JSON, true), (MAX_ROW as usize + 1, false)] {
        let huge = format!("UPDATE object SET bytes=zeroblob({size}) WHERE id='{id}'");
        damage("object", &huge);
        let store = Store::open(&folder).unwrap();
        let db = store.database().unwrap();
        assert_eq!(object(&db, &id).is_some(), found);
        let same = "SELECT bytes=x'' FROM object WHERE id=?";
        let same = db.query_row(same, [&id], |r| r.get::<_, bool>(0));
        assert_eq!(same.is_ok(), found);
        if found {
            // The store itself can write documents of this size.
            let insert = "INSERT INTO object VALUES(?,zeroblob(?))";
            let added = db.execute(insert, params!["0".repeat(64), size]);
            assert_eq!(added, Ok(1));
        }
    }

    // Nor is a huge schema. No query comes before this limit.
    let sql = "PRAGMA writable_schema=ON; UPDATE sqlite_schema
        SET sql=sql||'--'||hex(zeroblob(17<<20)) WHERE name='object_update'";
    let path = folder.join(NAME);
    let copy = scratch.0.join("copy.sqlite3");
    fs::copy(&path, &copy).unwrap();
    assert!(connect(&copy).is_ok());
    Connection::open(&copy).unwrap().execute_batch(sql).unwrap();
    assert!(connect(&copy).is_err());

    // An unsupported database keeps its trial files as well.
    fs::write(folder.join("copies/kept"), "").unwrap();
    raw().execute_batch("PRAGMA user_version=2").unwrap();
    assert_eq!(Store::open(&folder).err(), Some(Error::Version));
    assert!(folder.join("copies/kept").exists());
}

#[test]
fn a_store_changes_nothing_that_it_did_not_create() {
    let scratch = Scratch::new();
    let everything = |folder: &Path| {
        let names = fs::read_dir(folder).unwrap();
        let names = names.map(|e| e.unwrap().file_name().into_string().unwrap());
        (names.collect::<BTreeSet<_>>(), files(folder))
    };
    // SQLite deletes files with these names when it opens a database.
    let database = |folder: &Path| {
        let db = Connection::open(folder.join(NAME)).unwrap();
        db.execute_batch("CREATE TABLE other(id)").unwrap();
        fs::set_permissions(folder.join(NAME), Permissions::from_mode(0o600)).unwrap();
    };
    let sides = ["-journal", "-wal", "-shm"].map(|side| format!("{NAME}{side}"));
    let sides = sides.each_ref().map(String::as_str);
    let marks: [(&str, &[u8]); 2] = [(MARK, b"Other notes\n"), (MARK, b"")];
    for (row, (names, mark, db)) in [
        (vec!["copies/kept"], None, false),
        (sides.to_vec(), None, false),
        (sides.to_vec(), None, true),
        (sides.to_vec(), Some(marks[0]), true),
        (sides.to_vec(), Some(marks[1]), true),
        // A crash while a store was created: everything except the mark.
        (vec![], None, true),
    ]
    .into_iter()
    .enumerate()
    {
        let other = scratch.0.join(format!("other{row}"));
        folder(&other).unwrap();
        folder(&other.join("copies")).unwrap();
        if db {
            database(&other);
        }
        for name in names {
            fs::write(other.join(name), "something else").unwrap();
        }
        if let Some((name, bytes)) = mark {
            fs::write(other.join(name), bytes).unwrap();
        }
        let before = everything(&other);
        assert_eq!(Store::open(&other).err(), Some(Error::Storage), "{row}");
        assert_eq!(Store::create(&other).err(), Some(Error::Exists), "{row}");
        assert_eq!(everything(&other), before, "{row}");
    }
    // The mark cannot be borrowed from somewhere else.
    let suites = scratch.0.join("suites");
    drop(Store::create(&suites).unwrap());
    let linked = scratch.0.join("linked");
    folder(&linked).unwrap();
    symlink(suites.join(MARK), linked.join(MARK)).unwrap();
    assert_eq!(Store::open(&linked).err(), Some(Error::Storage));
}

#[test]
fn stores_need_a_private_folder() {
    let scratch = Scratch::new();
    let suites = scratch.0.join("suites");
    drop(Store::create(&suites).unwrap());
    assert_eq!(Store::create(&suites).err(), Some(Error::Exists));
    fs::set_permissions(&suites, Permissions::from_mode(0o750)).unwrap();
    assert_eq!(Store::open(&suites).err(), Some(Error::Storage));
    fs::set_permissions(&suites, Permissions::from_mode(0o700)).unwrap();
    assert!(Store::open(&suites).is_ok());
    let link = scratch.0.join("link");
    symlink(&suites, &link).unwrap();
    assert_eq!(Store::create(&link).err(), Some(Error::Exists));
    assert_eq!(Store::open(&link).err(), Some(Error::Storage));

    // Anyone could replace a store in a shared folder. Nothing stays behind.
    let shared = scratch.0.join("shared");
    folder(&shared).unwrap();
    fs::set_permissions(&shared, Permissions::from_mode(0o777)).unwrap();
    let missing = scratch.0.join("missing/suites");
    // No other test process uses this name in the current folder.
    let relative = Path::new(scratch.0.file_name().unwrap());
    for path in [&shared.join("suites"), &missing, relative] {
        assert_eq!(Store::create(path).err(), Some(Error::Storage));
        assert_eq!(Store::open(path).err(), Some(Error::Storage));
        assert!(!path.exists());
    }
}

#[test]
fn trials_share_no_files_with_each_other_or_the_plan() {
    let scratch = Scratch::new();
    let plan = plan();
    let digest = plan.draft().digest();
    let start = |plan: &Locked, arm| plan.start(arm).unwrap().clone();
    let folder = scratch.0.join("suites");
    let mut store = Store::create(&folder).unwrap();
    store.save_plan(&plan).unwrap();
    let copies = folder.join("copies");
    let outside = scratch.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), "").unwrap();
    fs::set_permissions(&outside, Permissions::from_mode(0o500)).unwrap();
    let before = plan.objects();
    // The second round reopens the store and the plan first.
    for round in ["warm", "cold"] {
        let plan = store.plan(digest).unwrap();
        let current = start(&plan, "portable_current");
        let trial = store.copy(&current).unwrap();
        assert_eq!(files(trial.source()), expected(&current.source), "{round}");
        assert_eq!(files(trial.home()), expected(&current.home));

        // One trial changes its home and creates a file that bare must not see.
        fs::write(trial.home().join(".codex/AGENTS.md"), "seeded").unwrap();
        fs::write(trial.home().join("extra"), "seeded").unwrap();
        fs::write(trial.source().join("README.md"), "seeded").unwrap();
        fs::remove_file(trial.source().join("src/rates.def")).unwrap();
        for arm in ["bare", "ordinary", "portable_current"] {
            let start = start(&plan, arm);
            let other = store.copy(&start).unwrap();
            assert_eq!(
                files(other.source()),
                expected(&start.source),
                "{round} {arm}"
            );
            assert_eq!(files(other.home()), expected(&start.home), "{round} {arm}");
            assert_eq!(other.source().join("README.md").exists(), arm != "bare");
            assert_eq!(files(other.home()).is_empty(), arm != "portable_current");
        }
        assert!(plan.objects() == before);
        // Programs stay executable, but only for their owner.
        let program = modernflowbench_core::suite::File::new(true, b"#!/bin/sh\n");
        let tree = Tree::new([("run".into(), program)].into()).unwrap();
        let (source, home) = (tree.clone(), tree);
        let other = store.copy(&Start { source, home }).unwrap();
        for folder in [other.source(), other.home()] {
            let row = ("run".to_owned(), (0o700, b"#!/bin/sh\n".to_vec()));
            assert_eq!(files(folder), [row].into());
        }
        drop(other);
        // Some package managers make their folders read-only. Others nest them
        // so deeply that the system accepts no path to the last one.
        let nest = |trial: &TrialFiles| {
            let link = trial.source().join("link");
            symlink(&outside, link).unwrap();
            // These names collide with those used while deleting.
            for name in ["1", "2/3"] {
                fs::create_dir_all(top(trial).join(name)).unwrap();
                fs::write(top(trial).join(name).join("file"), "").unwrap();
            }
            // Not even its owner can look into this one.
            fs::set_permissions(top(trial).join("1"), Permissions::from_mode(0o000)).unwrap();
            let mut last = File::open(trial.home()).unwrap();
            for _ in 0..20 {
                let name = "deep".repeat(60);
                mkdirat(&last, &name, Mode::RWXU).unwrap();
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
                let next = openat(&last, &name, flags, Mode::empty()).unwrap();
                last = next.into();
            }
            let flags = OFlags::CREATE | OFlags::WRONLY | OFlags::CLOEXEC;
            openat(&last, "file", flags, Mode::RUSR).unwrap();
            fchmod(&last, Mode::RUSR | Mode::XUSR).unwrap();
        };
        nest(&trial);
        fs::remove_file(trial_mark(top(&trial))).unwrap();
        fs::create_dir_all(trial_mark(top(&trial)).join("deep")).unwrap();
        for (path, mode) in [(trial.source(), 0o500), (top(&trial), 0)] {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
        }
        drop(trial);
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 0);

        // A crash leaves its copies behind. The next owner deletes them.
        let crashed = store.copy(&current).unwrap();
        nest(&crashed);
        // The system releases the locks of a process that is gone.
        flock(crashed.trial.folder.folder(), FlockOperation::Unlock).unwrap();
        std::mem::forget(crashed);
        // It can also happen at every step before a folder has its name, and
        // before the last one of a deletion.
        for (name, marked, mode) in [
            ("new", false, 0o700),
            ("trial-1", true, 0o700),
            ("trial-2", false, 0o300),
            ("trial-3", true, 0o600),
            ("trial-4", true, 0),
        ] {
            let old = copies.join(name);
            fs::create_dir(&old).unwrap();
            if marked {
                fs::write(trial_mark(&old), "").unwrap();
            }
            fs::set_permissions(old, Permissions::from_mode(mode)).unwrap();
        }
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 6);
        if round == "warm" {
            // For this store, its own trial is still running.
            assert_eq!(store.tidy(), Ok(()));
            assert_eq!(fs::read_dir(&copies).unwrap().count(), 1);
            fs::create_dir(copies.join("new")).unwrap();
            fs::write(trial_mark(&copies.join("new")), "").unwrap();
        }
        drop(store);
        store = Store::open(&folder).unwrap();
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 0);
    }
    assert!(store.plan(digest).unwrap().objects() == before);
    // A trial can leave something that this user may not delete. That does not
    // lock anyone out of the saved plans. A file in place of the folder is the
    // only case that a test can create without other rights.
    drop(store);
    fs::remove_dir(&copies).unwrap();
    fs::write(&copies, "").unwrap();
    let store = Store::open(&folder).unwrap();
    let plan = store.plan(digest).unwrap();
    let blocked = Some(Error::Leftovers(copies.clone()));
    assert_eq!(store.tidy().err(), blocked);
    assert_eq!(store.copy(&start(&plan, "bare")).err(), blocked);
    assert!(copies.is_file());
    fs::remove_file(&copies).unwrap();
    assert!(store.copy(&start(&plan, "bare")).is_ok());
    // Nor does it go unnoticed after a trial, while others continue.
    let [stuck, other] = [(); 2].map(|()| store.copy(&start(&plan, "bare")).unwrap());
    let path = fs::canonicalize(top(&stuck)).unwrap();
    fs::remove_dir_all(&path).unwrap();
    fs::write(&path, "").unwrap();
    drop(stuck);
    let blocked = Some(Error::Leftovers(path.clone()));
    assert_eq!(store.tidy().err(), blocked);
    assert_eq!(store.copy(&start(&plan, "bare")).err(), blocked);
    fs::remove_file(&path).unwrap();
    assert_eq!(store.tidy(), Ok(()));
    assert!(store.copy(&start(&plan, "bare")).is_ok());
    // It can also hide its files next to its folder.
    let trial = store.copy(&start(&plan, "bare")).unwrap();
    let stray = copies.join("stray");
    fs::rename(trial.source(), &stray).unwrap();
    for trial in [Some(trial), None] {
        let blocked = Some(Error::Leftovers(stray.clone()));
        assert_eq!(store.tidy().err(), blocked);
        assert_eq!(store.copy(&start(&plan, "bare")).err(), blocked);
        drop(trial);
    }
    fs::remove_dir_all(&stray).unwrap();
    assert_eq!(store.tidy(), Ok(()));
    assert_eq!(
        files(other.source()),
        expected(&start(&plan, "bare").source)
    );
    drop(other);
    // The same is true without any space for new files.
    drop(store);
    fs::remove_dir(&copies).unwrap();
    fs::set_permissions(&folder, Permissions::from_mode(0o500)).unwrap();
    let store = Store::open(&folder).unwrap();
    assert!(store.plan(digest).is_ok());
    let found = store.copy(&start(&plan, "bare")).err();
    assert_eq!(found, Some(Error::Storage));
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    assert!(store.copy(&start(&plan, "bare")).is_ok());
    assert!(outside.join("kept").exists());
    assert_eq!(fs::metadata(&outside).unwrap().mode() & 0o777, 0o500);
    fs::set_permissions(&outside, Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn deep_folders_are_deleted_with_a_small_stack() {
    let scratch = Scratch::new();
    let top = scratch.0.join("top");
    fs::create_dir_all(top.join("d/".repeat(1_000))).unwrap();
    // `fs::remove_dir_all` overflows this stack. Few folders with short names
    // are enough to show that, and harmless if this test leaves them behind.
    let thread = std::thread::Builder::new().stack_size(128 << 10);
    let root = File::open(&top).unwrap();
    let deletion = thread
        .spawn(move || empty(&root, &limit(MAX_DELETION)))
        .unwrap();
    deletion.join().unwrap().unwrap();
    assert_eq!(fs::read_dir(top).unwrap().count(), 0);
}

#[test]
fn a_deletion_ends_while_someone_keeps_adding_files() {
    let scratch = Scratch::new();
    let root = File::open(&scratch.0).unwrap();
    let stop = AtomicBool::new(false);
    let end = Instant::now() + Duration::from_secs(20);
    std::thread::scope(|scope| {
        let writers = ["a", "b", "c", "d"].map(|writer| {
            let folder = &scratch.0;
            let running = || !stop.load(Relaxed) && Instant::now() < end;
            scope.spawn(move || {
                let names = (0..).take_while(|_| running());
                names.for_each(|n| fs::write(folder.join(format!("{writer}{n}")), "").unwrap());
            })
        });
        let writing = || !writers.iter().any(|writer| writer.is_finished());
        while fs::read_dir(&scratch.0).unwrap().count() < 100 {
            assert!(writing());
        }
        // A slow disk can stop the writers long enough for a deletion to end.
        let found = loop {
            match empty(&root, &limit(Duration::from_secs(1))) {
                Err(error) => break error,
                Ok(()) => assert!(writing()),
            }
        };
        assert_eq!(found.kind(), io::ErrorKind::TimedOut);
        assert!(writing());
        stop.store(true, Relaxed);
    });
    // What shows that this is a trial has to be there until the end.
    fs::write(trial_mark(&scratch.0), "").unwrap();
    empty(&root, &limit(MAX_DELETION)).unwrap();
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    fs::remove_file(trial_mark(&scratch.0)).unwrap();

    // Looking for old trials ends too. It names the folder, because it could not
    // read what is in there.
    fs::write(scratch.0.join("other"), "").unwrap();
    let copies = storage::lock(&scratch.0).unwrap();
    let found = recover(&copies, &[], &limit(Duration::ZERO)).unwrap_err();
    assert_eq!(found, Error::Leftovers(real(&copies)));

    // Someone can also take all the names that a deletion wants to use.
    for name in ["1", "2", "nested"] {
        fs::create_dir(scratch.0.join(name)).unwrap();
    }
    // The time is over after the first of them.
    let first = Cell::new(true);
    let in_time = || {
        let late = io::Error::from(io::ErrorKind::TimedOut);
        first.replace(false).then_some(()).ok_or(late)
    };
    let found = lift(&root, c"nested", &root, &mut 0, &in_time).unwrap_err();
    assert_eq!(found.kind(), io::ErrorKind::TimedOut);
    assert!(scratch.0.join("nested").exists());
    lift(&root, c"nested", &root, &mut 0, &limit(MAX_DELETION)).unwrap();
    assert!(!scratch.0.join("nested").exists() && scratch.0.join("3").exists());

    // The same limit applies inside a nested folder.
    empty(&root, &limit(MAX_DELETION)).unwrap();
    let nested = scratch.0.join("nested");
    fs::create_dir(&nested).unwrap();
    for name in ["a", "b", "c"] {
        fs::write(nested.join(name), "").unwrap();
    }
    let left = || fs::read_dir(&nested).unwrap().count();
    let in_time = || {
        let late = io::Error::from(io::ErrorKind::TimedOut);
        (left() == 3).then_some(()).ok_or(late)
    };
    let found = empty(&root, &in_time).unwrap_err();
    assert_eq!(found.kind(), io::ErrorKind::TimedOut);
    assert_eq!(left(), 2);
}

#[test]
fn a_deletion_never_replaces_a_locked_folder() {
    let scratch = Scratch::new();
    // A deletion moves nested folders to these names.
    for name in ["1", "2"] {
        fs::create_dir(scratch.0.join(name)).unwrap();
    }
    let places = fs::read_dir(&scratch.0).unwrap();
    let places: Vec<_> = places.map(|entry| entry.unwrap().path()).collect();
    // It finds the nested folder before the locked one, which is empty.
    fs::create_dir(places[0].join("nested")).unwrap();
    let locked = DirectoryLock::new(File::open(&places[1]).unwrap()).unwrap();
    let root = File::open(&scratch.0).unwrap();
    let found = empty(&root, &limit(MAX_DELETION)).unwrap_err();
    assert_eq!(found.kind(), io::ErrorKind::WouldBlock);
    assert!(is_at(locked.folder(), &places[1]));
    drop(locked);
    empty(&root, &limit(MAX_DELETION)).unwrap();
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
}

#[test]
fn a_store_only_deletes_its_own_trials() {
    let scratch = Scratch::new();
    let [here, there] = ["first", "second"].map(|name| scratch.0.join(name));
    let plan = plan();
    let start = plan.start("bare").unwrap();
    let (first, second) = (
        Store::create(&here).unwrap(),
        Store::create(&there).unwrap(),
    );
    let [lost, old] = [(); 2].map(|()| first.copy(start).unwrap());
    let others = [(); 2].map(|()| second.copy(start).unwrap());
    let untouched = || {
        for other in &others {
            assert_eq!(files(other.source()), expected(&start.source));
        }
    };
    let [mine, theirs] = [&here, &there].map(|folder| folder.join("copies"));
    let empty = |folder: &Path| fs::read_dir(folder).unwrap().count() == 0;

    // A trial of the second store takes the place of one of the first.
    let away = scratch.0.join("away");
    let (used, theirs_0) = (place(&lost), place(&others[0]));
    fs::rename(&used, &away).unwrap();
    fs::rename(&theirs_0, &used).unwrap();
    assert_eq!(first.tidy(), Err(Error::Leftovers(used.clone())));
    drop(lost);
    untouched();
    assert!(empty(&away));
    assert_eq!(
        first.copy(start).err(),
        Some(Error::Leftovers(used.clone()))
    );
    untouched();
    fs::rename(used, &theirs_0).unwrap();
    assert!(first.copy(start).is_ok());

    // A link to the second store takes the place of all of them.
    let away = scratch.0.join("copies");
    fs::rename(&mine, &away).unwrap();
    symlink(&theirs, &mine).unwrap();
    drop(old);
    untouched();
    assert!(empty(&away));
    assert_eq!(first.copy(start).err(), Some(Error::Storage));
    drop(first);
    let blocked = Some(Error::Leftovers(mine.clone()));
    let first = Store::open(&here).unwrap();
    assert_eq!(first.copy(start).err(), blocked);
    untouched();
    drop(first);

    // So do the trials themselves, while the second store still uses them.
    fs::remove_file(&mine).unwrap();
    fs::rename(&theirs, &mine).unwrap();
    let first = Store::open(&here).unwrap();
    assert_eq!(first.copy(start).err(), blocked);
    untouched();
    assert_eq!(second.copy(start).err(), Some(Error::Storage));
    drop(first);

    // Nor does opening a store again delete a running trial, at any depth.
    fs::rename(&mine, &theirs).unwrap();
    folder(&mine).unwrap();
    let (old, name) = (leftover(&mine), theirs_0.file_name().unwrap());
    fs::create_dir_all(old.join("1/2")).unwrap();
    let there = mine.join(name);
    for (to, shown) in [(old.join("1/2").join(name), &old), (there.clone(), &there)] {
        fs::rename(&theirs_0, to).unwrap();
        let blocked = Some(Error::Leftovers(shown.clone()));
        for mode in [0o700, 0o500, 0] {
            fs::set_permissions(top(&others[0]), Permissions::from_mode(mode)).unwrap();
            let first = Store::open(&here).unwrap();
            assert_eq!(first.tidy().err(), blocked);
            assert_eq!(fs::metadata(top(&others[0])).unwrap().mode() & 0o777, mode);
        }
        fs::set_permissions(top(&others[0]), Permissions::from_mode(0o700)).unwrap();
        untouched();
        // The folder around it can have moved.
        let now = place(&others[0]);
        assert!(now.ends_with(name));
        fs::rename(now, &theirs_0).unwrap();
    }
    // It does as soon as the trial is over.
    fs::rename(theirs_0, &there).unwrap();
    let first = Store::open(&here).unwrap();
    assert_eq!(first.tidy(), Err(Error::Leftovers(there)));
    drop(others);
    assert_eq!(first.tidy(), Ok(()));
    assert!(empty(&mine));

    // Leftovers are reported where they are now.
    let trial = first.copy(start).unwrap();
    let used = DirectoryLock::new(File::open(trial.source()).unwrap()).unwrap();
    let away = scratch.0.join("moved");
    fs::rename(place(&trial), &away).unwrap();
    drop(trial);
    assert_eq!(first.tidy(), Err(Error::Leftovers(away.clone())));
    drop(used);
    assert_eq!(first.tidy(), Ok(()));
    assert!(empty(&away));

    // They can also be inside each other, and end from the outside in.
    let trials = [(); 3].map(|()| first.copy(start).unwrap());
    for at in [1, 2] {
        let inside = trials[at - 1].source().join("inside");
        fs::rename(place(&trials[at]), inside).unwrap();
    }
    trials.into_iter().for_each(drop);
    assert!(!empty(&mine));
    assert_eq!(first.tidy(), Ok(()));
    assert!(empty(&mine));
}

#[test]
fn a_trial_that_cannot_be_deleted_does_not_stop_the_others() {
    let scratch = Scratch::new();
    let folder = scratch.0.join("suites");
    let plan = plan();
    let start = plan.start("bare").unwrap();
    let store = Store::create(&folder).unwrap();
    let copies = folder.join("copies");
    let found = || {
        let entries = fs::read_dir(&copies).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    };
    let lock = |path: &Path| {
        let inside = path.join("inside");
        fs::create_dir(&inside).unwrap();
        DirectoryLock::new(File::open(inside).unwrap()).unwrap()
    };
    // The first and the third that a deletion finds are in use, so both have
    // others after them.
    (0..5).for_each(|_| drop(leftover(&copies)));
    let old: Vec<PathBuf> = found();
    let used = [&old[0], &old[2]].map(|path| lock(path));
    assert_eq!(store.tidy(), Err(Error::Leftovers(old[0].clone())));
    assert_eq!(found(), [&old[0], &old[2]].map(Clone::clone));
    drop(used);
    assert_eq!(store.tidy(), Ok(()));

    // One that this store made does not stop them either.
    let trial = store.copy(start).unwrap();
    let (path, used) = (place(&trial), lock(top(&trial)));
    drop(trial);
    leftover(&copies);
    assert_eq!(store.tidy(), Err(Error::Leftovers(path.clone())));
    assert_eq!(found(), [path]);
    drop(used);
    assert_eq!(store.tidy(), Ok(()));

    // Nobody can look at the folders in here without this permission. A mount
    // whose server is gone cannot be looked at either.
    let old = leftover(&copies);
    let name = CString::new(old.file_name().unwrap().as_bytes()).unwrap();
    let delete = || discard(store.copies.get().unwrap(), &name, &limit(MAX_DELETION));
    fs::set_permissions(&copies, Permissions::from_mode(0o600)).unwrap();
    assert!(!delete());
    fs::set_permissions(&copies, Permissions::from_mode(0o700)).unwrap();
    assert!(delete() && !old.exists());
}

#[test]
fn a_store_names_the_trial_that_took_all_the_time() {
    let scratch = Scratch::new();
    let copies = storage::lock(&scratch.0).unwrap();
    let late = || io::Error::from(io::ErrorKind::TimedOut);
    // Two trials of this store ended, and there is no time for either.
    let new = || Rc::new(Trial::new(&copies).unwrap());
    let mut trials = vec![new(), new()];
    let first = Error::Leftovers(real(&trials[0].folder));
    let found = clean(&copies, &mut trials, &limit(Duration::ZERO));
    assert_eq!((found, trials.len()), (Err(first), 2));

    // Now they can be deleted. The time is over in the middle of the next one,
    // which a crash left.
    let old = [(); 2].map(|()| leftover(&scratch.0));
    let count = |path: &PathBuf| fs::read_dir(path).unwrap().count();
    for path in &old {
        for name in ["a", "b"] {
            fs::write(path.join(name), "").unwrap();
        }
    }
    let in_time = || {
        let all = old.iter().all(|path| count(path) == 3);
        all.then_some(()).ok_or_else(late)
    };
    let found = clean(&copies, &mut trials, &in_time);
    let slow = old.iter().find(|path| count(path) == 2).unwrap();
    assert_eq!(found, Err(Error::Leftovers(slow.clone())));
    assert_eq!(trials.len(), 0);
    clean(&copies, &mut trials, &limit(MAX_DELETION)).unwrap();
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
}

#[test]
fn nothing_else_can_pose_as_a_file_of_the_database() {
    let scratch = Scratch::new();
    let folder = scratch.0.join("suites");
    let plan = plan();
    let digest = plan.draft().digest().to_owned();
    drop(Store::create(&folder).unwrap());
    let outside = scratch.0.join("outside");
    fs::write(&outside, [0; 1000]).unwrap();
    fs::set_permissions(&outside, Permissions::from_mode(0o600)).unwrap();
    // A FIFO would block for ever.
    let open = || {
        let (folder, (tx, rx)) = (folder.clone(), mpsc::channel());
        std::thread::spawn(move || tx.send(Store::open(&folder).err()));
        rx.recv_timeout(Duration::from_secs(20)).unwrap()
    };
    for suffix in ["journal", "wal", "shm"] {
        let path = folder.join(format!("{NAME}-{suffix}"));
        let link = || fs::hard_link(&outside, &path).unwrap();
        let symbolic = || symlink(&outside, &path).unwrap();
        let fifo = || {
            let mut make = Command::new("mkfifo");
            let made = make.args(["-m", "600"]).arg(&path).status();
            assert!(made.unwrap().success());
        };
        let shared = || {
            fs::write(&path, "").unwrap();
            fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        };
        for make in [&link as &dyn Fn(), &symbolic, &fifo, &shared] {
            make();
            assert_eq!(open(), Some(Error::Storage), "{suffix}");
            fs::remove_file(&path).unwrap();
            let mut store = Store::open(&folder).unwrap();
            make();
            assert_eq!(store.save_plan(&plan), Err(Error::Storage));
            assert_eq!(store.plan(&digest).err(), Some(Error::Storage));
            fs::remove_file(&path).unwrap();
            assert_eq!(store.plan(&digest).err(), Some(Error::Unknown));
        }
    }
    assert_eq!(fs::read(&outside).unwrap(), [0; 1000]);
    // SQLite can leave a journal of its own after a crash.
    let own = folder.join(format!("{NAME}-journal"));
    fs::copy(&outside, own).unwrap();
    let mut store = Store::open(&folder).unwrap();
    assert_eq!(store.save_plan(&plan), Ok(()));
    assert!(store.plan(&digest).is_ok());
}

#[test]
fn an_open_store_notices_when_its_database_is_replaced() {
    let scratch = Scratch::new();
    let [here, there] = ["first", "second"].map(|name| scratch.0.join(name));
    let mut request = request();
    request.seed += 1;
    let other = lock(Fixture::load().propose(request, &mut Parcel).unwrap());
    let plan = plan();
    let [digest, theirs] = [&plan, &other].map(|plan| plan.draft().digest());
    // Someone restores another database, which has the same size and has seen
    // as many changes. The second one keeps the file and only changes contents.
    let rename = |from: &Path, to: &Path| assert!(fs::rename(from, to).is_ok());
    let copy = |from: &Path, to: &Path| assert!(fs::copy(from, to).is_ok());
    for replace in [&rename as &dyn Fn(&Path, &Path), &copy] {
        let mut store = Store::create(&here).unwrap();
        store.save_plan(&plan).unwrap();
        assert!(store.plan(digest).is_ok());
        Store::create(&there).unwrap().save_plan(&other).unwrap();
        replace(&there.join(NAME), &here.join(NAME));
        assert!(store.plan(theirs).is_ok());
        assert_eq!(store.plan(digest).err(), Some(Error::Unknown));
        assert_eq!(store.save_plan(&plan), Ok(()));
        drop(store);
        let store = Store::open(&here).unwrap();
        assert!(store.plan(digest).is_ok() && store.plan(theirs).is_ok());
        drop(store);
        for folder in [&here, &there] {
            fs::remove_dir_all(folder).unwrap();
        }
    }
}

#[test]
fn a_store_keeps_what_someone_moved_between_its_trials() {
    let scratch = Scratch::new();
    let [here, there] = ["first", "second"].map(|name| scratch.0.join(name));
    let plan = plan();
    let digest = plan.draft().digest();
    drop(Store::create(&here).unwrap());
    Store::create(&there).unwrap().save_plan(&plan).unwrap();
    let copies = here.join("copies");
    let moved = File::open(&there).unwrap();
    let set = |mode| moved.set_permissions(Permissions::from_mode(mode)).unwrap();
    for name in ["another", "new", "trial-1"] {
        // An old trial next to it is deleted.
        let old = leftover(&copies);
        fs::rename(&there, copies.join(name)).unwrap();
        set(0o500);
        let store = Store::open(&here).unwrap();
        for _ in 0..2 {
            let blocked = Err(Error::Leftovers(copies.join(name)));
            assert_eq!(store.tidy(), blocked);
        }
        assert!(!old.exists());
        assert_eq!(moved.metadata().unwrap().mode() & 0o777, 0o500);
        set(0o700);
        fs::rename(copies.join(name), &there).unwrap();
        assert_eq!(store.tidy(), Ok(()));
    }
    // The same goes for other files, even in the place of an old trial.
    for row in 0..4 {
        let old = leftover(&copies);
        fs::remove_dir_all(&old).unwrap();
        // This folder often gets the number of the old one. Older kernels can
        // also give it the same time.
        let kept = scratch.0.join("kept");
        fs::create_dir(&kept).unwrap();
        let number = fs::metadata(&kept).unwrap().ino();
        let same = copies.join(format!("trial-{number}"));
        let moved = [old, same, copies.join("new"), copies.join("another")][row].clone();
        fs::write(kept.join("file"), "").unwrap();
        // Neither of these is the mark of a trial.
        match row {
            0 => fs::create_dir(trial_mark(&kept)).unwrap(),
            1 => symlink("file", trial_mark(&kept)).unwrap(),
            _ => (),
        }
        fs::rename(&kept, &moved).unwrap();
        fs::set_permissions(&moved, Permissions::from_mode(0o500)).unwrap();
        let store = Store::open(&here).unwrap();
        assert_eq!(store.tidy(), Err(Error::Leftovers(moved.clone())));
        assert!(moved.join("file").exists());
        assert_eq!(fs::metadata(&moved).unwrap().mode() & 0o777, 0o500);
        fs::set_permissions(&moved, Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&moved).unwrap();
    }
    // A store can also be inside an old trial, or in the place of one. A second
    // link to its mark changes nothing, and neither does a mark that nobody can
    // read. Such files are not marks if a project has them.
    let mark = there.join("store");
    let mode = |mode| fs::set_permissions(&mark, Permissions::from_mode(mode)).unwrap();
    for inside in ["another", "source/deep/another", ""] {
        let link = scratch.0.join("link");
        fs::hard_link(&mark, &link).unwrap();
        if inside == "another" {
            mode(0o000);
        }
        let old = leftover(&copies);
        fs::create_dir_all(old.join("source/deep")).unwrap();
        if inside.is_empty() {
            fs::remove_dir_all(&old).unwrap();
        }
        fs::rename(&there, old.join(inside)).unwrap();
        set(0o500);
        let store = Store::open(&here).unwrap();
        for _ in 0..2 {
            assert_eq!(store.tidy(), Err(Error::Leftovers(old.clone())));
        }
        assert_eq!(moved.metadata().unwrap().mode() & 0o777, 0o500);
        set(0o700);
        // The folder around it can have moved.
        let now = fs::read_link(format!("/proc/self/fd/{}", moved.as_raw_fd())).unwrap();
        assert!(now.starts_with(&old));
        fs::rename(now, &there).unwrap();
        assert_eq!(store.tidy(), Ok(()));
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 0);
        fs::remove_file(link).unwrap();
        mode(0o600);
    }
    let old = leftover(&copies);
    fs::write(old.join("store"), [b'x'; MARKED.len()]).unwrap();
    fs::create_dir_all(old.join("source/store/store")).unwrap();
    fs::write(old.join("source/store/store/store"), "").unwrap();
    fs::create_dir(old.join("home")).unwrap();
    symlink("x".repeat(MARKED.len()), old.join("home/store")).unwrap();
    assert_eq!(Store::open(&here).unwrap().tidy(), Ok(()));
    assert!(!old.exists());

    // Something can also take the place of a new trial while the store is open.
    let store = Store::open(&there).unwrap();
    assert!(store.plan(digest).is_ok());
    let bare = plan.start("bare").unwrap();
    let new = there.join("copies/new");
    fs::create_dir_all(new.join("kept")).unwrap();
    for _ in 0..2 {
        assert_eq!(store.copy(bare).err(), Some(Error::Leftovers(new.clone())));
        assert_eq!(store.tidy(), Err(Error::Leftovers(new.clone())));
    }
    fs::remove_dir(new.join("kept")).unwrap();
    let trial = store.copy(bare).unwrap();
    // It can even be a running trial of another store.
    fs::rename(place(&trial), copies.join("new")).unwrap();
    let other = Store::open(&here).unwrap();
    assert_eq!(other.tidy(), Err(Error::Leftovers(copies.join("new"))));
    // That does not depend on its files.
    fs::remove_dir_all(trial.source()).unwrap();
    fs::remove_dir_all(trial.home()).unwrap();
    fs::remove_file(trial_mark(top(&trial))).unwrap();
    assert_eq!(other.tidy(), Err(Error::Leftovers(copies.join("new"))));
    drop(trial);
    assert!(copies.join("new").exists());
    assert_eq!(other.tidy(), Ok(()));
    assert!(!copies.join("new").exists());
}

#[test]
fn a_store_survives_a_recovery_that_runs_out_of_handles() {
    if !has_few_handles("a_store_survives_a_recovery_that_runs_out_of_handles") {
        return;
    }
    let scratch = Scratch::new();
    let [here, there] = ["first", "second"].map(|name| scratch.0.join(name));
    let plan = plan();
    drop(Store::create(&here).unwrap());
    Store::create(&there).unwrap().save_plan(&plan).unwrap();
    // File systems list names in different orders. With only files in there, a
    // deletion that soon runs out of handles has always lost something.
    fs::remove_dir(there.join("copies")).unwrap();
    let recovered = |free: usize| {
        let old = leftover(&here.join("copies"));
        fs::rename(&there, old.join("another")).unwrap();
        let taken = take_handles(free);
        let found = Store::open(&here).and_then(|store| store.tidy());
        drop(taken);
        let back = fs::rename(old.join("another"), &there);
        assert!(back.is_ok(), "the other store is gone, {free}");
        assert!(there.join("suites.sqlite3").exists(), "{free}");
        assert!(there.join("store").exists(), "{free}");
        assert_eq!(Store::open(&here).unwrap().tidy(), Ok(()));
        found.unwrap_err() == Error::Leftovers(old)
    };
    // Nobody can tell what a folder is without looking for the mark and into it.
    let folder = File::open(&there).unwrap();
    for (free, found) in [(0, None), (1, None), (2, Some(true))] {
        let taken = take_handles(free);
        let marked = marked(&folder).ok();
        drop(taken);
        assert_eq!(marked, found);
    }
    // It stops at every step on the way to the other store, and then there.
    assert!(!recovered(0));
    for free in 1..30 {
        recovered(free);
    }
    assert!(recovered(30));
    assert!(
        Store::open(&there)
            .unwrap()
            .plan(plan.draft().digest())
            .is_ok()
    );
}

#[test]
fn a_copy_that_runs_out_of_handles_leaves_nothing_behind() {
    if !has_few_handles("a_copy_that_runs_out_of_handles_leaves_nothing_behind") {
        return;
    }
    let scratch = Scratch::new();
    let folder = scratch.0.join("suites");
    let store = Store::create(&folder).unwrap();
    let plan = plan();
    let start = plan.start("portable_current").unwrap();
    let copied = |free: usize| {
        let taken = take_handles(free);
        let copied = store.copy(start).is_ok();
        drop(taken);
        assert_eq!(store.tidy(), Ok(()), "{free}");
        assert_eq!(fs::read_dir(folder.join("copies")).unwrap().count(), 0);
        copied
    };
    assert!(!copied(0));
    assert!((1..20).any(copied));
}

#[test]
fn a_renamed_store_never_touches_the_one_that_took_its_place() {
    let scratch = Scratch::new();
    let (place, moved) = (scratch.0.join("suites"), scratch.0.join("moved"));
    let plan = plan();
    let [bare, current] = ["bare", "portable_current"].map(|arm| plan.start(arm).unwrap());
    let mut first = Store::create(&place).unwrap();
    first.save_plan(&plan).unwrap();
    let old = first.copy(bare).unwrap();
    fs::rename(&place, &moved).unwrap();
    let mut second = Store::create(&place).unwrap();
    second.save_plan(&plan).unwrap();
    let new = second.copy(current).unwrap();

    assert_eq!(files(old.source()), expected(&bare.source));
    assert_eq!(files(new.source()), expected(&current.source));
    let real = fs::canonicalize(old.source()).unwrap();
    assert!(real.starts_with(moved.join("copies")));
    drop(old);
    assert_eq!(fs::read_dir(moved.join("copies")).unwrap().count(), 0);
    assert_eq!(files(new.source()), expected(&current.source));

    // The first store does nothing more until it is opened where it is now.
    let digest = plan.draft().digest();
    assert_eq!(first.copy(bare).err(), Some(Error::Storage));
    assert_eq!(first.plan(digest).err(), Some(Error::Storage));
    assert_eq!(first.suite(digest).err(), Some(Error::Storage));
    assert_eq!(first.save_plan(&plan), Err(Error::Storage));
    assert_eq!(first.tidy(), Err(Error::Storage));
    drop(first);
    assert!(Store::open(&moved).unwrap().plan(digest).is_ok());
    assert!(second.plan(digest).is_ok());
}

#[test]
fn a_reopened_store_copies_the_links_of_each_arm_literally() {
    let mut fixture = Fixture::load();
    fixture.0["links"] =
        serde_json::json!({"CLAUDE.md":"./AGENTS.md", "bin/rates":"../src/rates.def"});
    fixture.component("project_rules")["paths"] = serde_json::json!(["AGENTS.md", "CLAUDE.md"]);
    let plan = lock(fixture.propose(request(), &mut Parcel).unwrap());
    let scratch = Scratch::new();
    let dir = scratch.0.join("store");
    let mut store = Store::create(&dir).unwrap();
    store.save_plan(&plan).unwrap();
    drop(store);
    let store = Store::open(&dir).unwrap();
    let plan = store.plan(plan.draft().digest()).unwrap();
    for arm in ["bare", "ordinary", "portable_current"] {
        let copy = store.copy(plan.start(arm).unwrap()).unwrap();
        let alias = copy.source().join("CLAUDE.md");
        assert_eq!(
            fs::read_link(copy.source().join("bin/rates"))
                .unwrap()
                .as_os_str(),
            "../src/rates.def"
        );
        if arm == "portable_current" {
            assert_eq!(fs::read_link(alias).unwrap().as_os_str(), "./AGENTS.md");
        } else {
            assert_eq!(
                fs::symlink_metadata(alias).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
    }
    store.tidy().unwrap();
}
