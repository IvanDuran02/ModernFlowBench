use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{
    Draft,
    fixture::{Fixture, Parcel, SEED, request},
};
use std::{collections::BTreeMap, os::unix::fs::symlink, process::Command};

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
    refused(&|| fs::hard_link(&outside, &blob).unwrap());
    refused(&|| fs::create_dir(&blob).unwrap());
    refused(&|| fs::write(&blob, b"other").unwrap());
    refused(&|| {
        let status = Command::new("mkfifo").arg(&blob).status();
        assert!(status.unwrap().success());
    });
    // Too large to be read at all.
    refused(&|| File::create(&blob).unwrap().set_len(1 << 40).unwrap());
    assert!(read(&folder).is_ok());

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
    let mut store = Store::create(&scratch.0).unwrap();
    assert_eq!(store.plan(plan_id).err(), Some(Error::Unknown));
    store.save_suite(&suite).unwrap();
    assert!(store.suite(suite_id).unwrap().objects() == suite.objects());
    // A stored suite is not a plan, and its plan was not saved yet.
    assert_eq!(store.plan(suite_id).err(), Some(Error::Unknown));
    store.save_plan(&plan).unwrap();
    store.save_plan(&plan).unwrap();
    assert_eq!(store.suite(plan_id).err(), Some(Error::Unknown));
    assert_eq!(Store::open(&scratch.0).err(), Some(Error::Busy));
    drop(store);

    let store = Store::open(&scratch.0).unwrap();
    let again = store.plan(plan_id).unwrap();
    assert_eq!(again.schedule(), plan.schedule());
    assert!(again.objects() == plan.objects());
    let mode = fs::metadata(scratch.0.join(NAME)).unwrap().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_changed_store_is_refused() {
    let scratch = Scratch::new();
    let plan = plan();
    let digest = plan.draft().digest();
    let mut store = Store::create(&scratch.0).unwrap();
    store.save_plan(&plan).unwrap();
    drop(store);
    let raw = || Connection::open(scratch.0.join(NAME)).unwrap();
    for sql in [
        "UPDATE object SET bytes=x''",
        "DELETE FROM object",
        "UPDATE root SET kind='suite'",
        "DELETE FROM root",
        "UPDATE store SET token=''",
        "DELETE FROM store",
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
        assert_eq!(Store::open(&scratch.0).err(), Some(Error::Version));
        let sql = format!("PRAGMA ignore_check_constraints=ON; {sql}; {restore}");
        raw().execute_batch(&sql).unwrap();
    };
    damage("root", "UPDATE root SET kind='suite'");
    let mut store = Store::open(&scratch.0).unwrap();
    assert_eq!(store.plan(digest).err(), Some(Error::Unknown));
    assert_eq!(store.save_plan(&plan), Err(Error::Storage));
    drop(store);
    damage("root", "UPDATE root SET kind='plan'");
    assert!(Store::open(&scratch.0).unwrap().plan(digest).is_ok());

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
    let mut store = Store::open(&scratch.0).unwrap();
    assert_eq!(
        store.plan(digest).err(),
        Some(Error::Refused(Refusal::Blob(id)))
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

    // The name of the folder that gets deleted cannot point anywhere else.
    let outside = scratch.0.join("outside");
    folder(&outside).unwrap();
    folder(&scratch.0.join("copies-a")).unwrap();
    damage("store", "UPDATE store SET token='a/../outside'");
    assert_eq!(Store::open(&scratch.0).err(), Some(Error::Storage));
    assert!(outside.exists());

    raw().execute_batch("PRAGMA user_version=2").unwrap();
    assert_eq!(Store::open(&scratch.0).err(), Some(Error::Version));
}

#[test]
fn a_store_deletes_nothing_that_it_did_not_create() {
    let scratch = Scratch::new();
    let other = "0".repeat(32);
    let names = [
        "copies/kept".into(),
        "suites.new/kept".into(),
        format!("copies-{other}/kept"),
        format!("suites-{other}.new/kept"),
    ];
    for name in &names {
        folder(scratch.0.join(name).parent().unwrap()).unwrap();
        fs::write(scratch.0.join(name), name).unwrap();
    }
    let kept = || {
        for name in &names {
            assert_eq!(fs::read(scratch.0.join(name)).unwrap(), name.as_bytes());
        }
        fs::read_dir(&scratch.0).unwrap().count()
    };
    // A wrong path does not turn into an empty store.
    assert_eq!(Store::open(&scratch.0).err(), Some(Error::Storage));
    assert_eq!(kept(), 4);
    drop(Store::create(&scratch.0).unwrap());
    assert_eq!(Store::create(&scratch.0).err(), Some(Error::Exists));
    drop(Store::open(&scratch.0).unwrap());
    // The database and its folder for trial files.
    assert_eq!(kept(), 4 + 2);
}

#[test]
fn stores_need_a_private_folder() {
    let scratch = Scratch::new();
    let shared = scratch.0.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, Permissions::from_mode(0o750)).unwrap();
    let missing = scratch.0.join("missing");
    for folder in [&shared, &missing, Path::new("relative")] {
        assert_eq!(Store::create(folder).err(), Some(Error::Storage));
        assert_eq!(Store::open(folder).err(), Some(Error::Storage));
    }
    assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
    let private = scratch.0.join("private");
    folder(&private).unwrap();
    symlink("elsewhere", private.join(NAME)).unwrap();
    assert_eq!(Store::create(&private).err(), Some(Error::Exists));
    assert_eq!(Store::open(&private).err(), Some(Error::Storage));
}

#[test]
fn trials_share_no_files_with_each_other_or_the_plan() {
    let scratch = Scratch::new();
    let plan = plan();
    let digest = plan.draft().digest();
    let start = |plan: &Locked, arm| plan.start(arm).unwrap().clone();
    let mut store = Store::create(&scratch.0).unwrap();
    store.save_plan(&plan).unwrap();
    let copies = store.copies.clone();
    let before = plan.objects();
    // The second round reopens the store and the plan first.
    for round in ["warm", "cold"] {
        let plan = store.plan(digest).unwrap();
        let current = start(&plan, "portable_current");
        let trial = store.copy(&current).unwrap();
        assert_eq!(files(&trial.source()), expected(&current.source), "{round}");
        assert_eq!(files(&trial.home()), expected(&current.home));

        // One trial changes its home and creates a file that bare must not see.
        fs::write(trial.home().join(".codex/AGENTS.md"), "seeded").unwrap();
        fs::write(trial.home().join("extra"), "seeded").unwrap();
        fs::write(trial.source().join("README.md"), "seeded").unwrap();
        fs::remove_file(trial.source().join("src/rates.def")).unwrap();
        for arm in ["bare", "ordinary", "portable_current"] {
            let start = start(&plan, arm);
            let other = store.copy(&start).unwrap();
            assert_eq!(
                files(&other.source()),
                expected(&start.source),
                "{round} {arm}"
            );
            assert_eq!(files(&other.home()), expected(&start.home), "{round} {arm}");
            assert_eq!(other.source().join("README.md").exists(), arm != "bare");
            assert_eq!(files(&other.home()).is_empty(), arm != "portable_current");
        }
        assert!(plan.objects() == before);
        // Some package managers make their folders read-only.
        let lock = |trial: &TrialFiles| {
            symlink(&scratch.0, trial.source().join("link")).unwrap();
            for (path, mode) in [(trial.source(), 0o500), (trial.path.clone(), 0)] {
                fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
            }
        };
        lock(&trial);
        drop(trial);
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 0);

        // A crash leaves its copies behind. The next owner deletes them.
        let crashed = store.copy(&current).unwrap();
        lock(&crashed);
        std::mem::forget(crashed);
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 1);
        drop(store);
        store = Store::open(&scratch.0).unwrap();
        assert_eq!(fs::read_dir(&copies).unwrap().count(), 0);
    }
    assert!(store.plan(digest).unwrap().objects() == before);
}
