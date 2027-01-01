use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{
    Locked,
    authored::Authored,
    fixture::{Fixture, Parcel, locked, request, subscription_plan},
};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
};

const ID: &str = "inventory_0123456789abcdef0123456789abcdef";
const OTHER: &str = "inventory_1123456789abcdef0123456789abcdef";
const MANIFEST: &[u8] = b"{\"artifact_kind\":\"inventory\"}\n";
const SHA: &str = "d3e6f9750320ff86cff1b9b76179bd5f9670d4d5b1cdcf91624de442fee96c88";

fn root() -> &'static Path {
    Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff"))
}

fn discovered() -> Scratch {
    let state = Scratch::new();
    for id in [ID, OTHER] {
        let folder = state.0.join(id);
        fs::DirBuilder::new().mode(0o700).create(&folder).unwrap();
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(folder.join("manifest.json"))
            .unwrap();
        file.write_all(MANIFEST).unwrap();
    }
    state
}

fn stored() -> (Scratch, PathBuf) {
    let state = discovered();
    save_inventory(&state.0, ID, root(), SHA).unwrap();
    let path = state.0.join(name(ID, "inventory_").unwrap());
    (state, path)
}

#[test]
fn a_stage_selects_the_exact_source_even_with_non_utf8_names() {
    let (state, path) = stored();
    let entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let expected: Value = serde_json::from_str(include_str!("example.json")).unwrap();
    assert_eq!(entry, expected);
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    let source = inventory(&state.0, ID).unwrap();
    assert_eq!(source.root, root());
    assert_eq!(&*source.manifest_digest, SHA);

    // An inventory from v1 has no saved path. Never guess one from another ID.
    assert_eq!(inventory(&state.0, OTHER).err(), Some(Error::Unknown));
    fs::rename(path, state.0.join(name(OTHER, "inventory_").unwrap())).unwrap();
    assert_eq!(inventory(&state.0, OTHER).err(), Some(Error::Damaged));
}

#[test]
fn a_stage_never_uses_paths_as_ids_or_shares_storage_with_the_project() {
    let state = discovered();
    for id in [
        "../inventory",
        "inventory_demo",
        "inventory_0123456789abcdef0123456789abcdeF",
        "inventory_0123456789abcdef0123456789abc/..",
        "candidate_0123456789abcdef0123456789abcdef",
        "inventory_0123456789abcdef0123456789abcdef0",
    ] {
        assert_eq!(inventory(&state.0, id).err(), Some(Error::InvalidId));
        assert_eq!(
            save_inventory(&state.0, id, root(), SHA),
            Err(Error::InvalidId)
        );
    }
    for path in [
        Path::new("relative"),
        Path::new("/work/../dir"),
        Path::new("/work/\0dir"),
        &PathBuf::from(format!("/{}", "x".repeat(4095))),
        &state.0.join("project"),
        state.0.parent().unwrap(),
    ] {
        assert_eq!(save_inventory(&state.0, ID, path, SHA), Err(Error::Project));
    }
    // Nothing was saved, so there is nothing to restore.
    assert!(!Error::Project.to_string().contains("backup"));
    assert!(!state.0.join(name(ID, "inventory_").unwrap()).exists());
}

#[test]
fn both_commands_check_the_exact_manifest_bytes() {
    let state = discovered();
    let manifest = state.0.join(ID).join("manifest.json");
    let changed = &MANIFEST[..MANIFEST.len() - 1];
    fs::write(&manifest, changed).unwrap();
    assert_eq!(
        save_inventory(&state.0, ID, root(), SHA),
        Err(Error::Damaged)
    );
    fs::write(&manifest, MANIFEST).unwrap();
    save_inventory(&state.0, ID, root(), SHA).unwrap();
    fs::write(&manifest, changed).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
    fs::remove_file(&manifest).unwrap();
    symlink(state.0.join(OTHER).join("manifest.json"), manifest).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
}

#[test]
fn the_inventory_binding_is_immutable_and_partial_writes_are_invisible() {
    let (state, path) = stored();
    let lock = lock(&state.0).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Busy));
    assert_eq!(
        save_inventory(&state.0, OTHER, root(), SHA),
        Err(Error::Busy)
    );
    drop(lock);
    let other = Path::new("/elsewhere");
    for again in [root(), other] {
        let refused = save_inventory(&state.0, ID, again, SHA);
        assert_eq!(refused, Err(Error::Conflict));
    }
    // Publishing itself never replaces a file either.
    let held = super::lock(&state.0).unwrap();
    let file = name(ID, "inventory_").unwrap();
    let saved: Record = load(&held, &file).unwrap();
    assert_eq!(publish(&held, &file, &saved), Err(Error::Storage));
    drop(held);
    assert_eq!(inventory(&state.0, ID).unwrap().root, root());
    let tmp = state
        .0
        .join(format!(".{}.tmp", name(ID, "inventory_").unwrap()));
    fs::remove_file(path).unwrap();
    fs::write(&tmp, b"partial").unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Unknown));
    save_inventory(&state.0, ID, other, SHA).unwrap();
    assert_eq!(inventory(&state.0, ID).unwrap().root, other);
    assert_eq!(fs::read(tmp).unwrap(), b"partial");
    save_inventory(&state.0, OTHER, root(), SHA).unwrap();
}

#[test]
fn the_inventory_binding_requires_a_private_regular_file() {
    let (state, path) = stored();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let copy = state.0.join("copy");
    fs::hard_link(&path, &copy).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    fs::remove_file(&path).unwrap();
    symlink(&copy, &path).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    fs::remove_file(&path).unwrap();
    fs::rename(copy, path).unwrap();
    fs::set_permissions(&state.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
}

#[test]
fn changed_and_unsupported_inventory_bindings_are_refused() {
    let (state, path) = stored();
    let original = fs::read(&path).unwrap();
    let write = |value: &Value| fs::write(&path, value.to_string()).unwrap();
    let mut entry: Value = serde_json::from_slice(&original).unwrap();
    entry["record"]["root"] = json!(b"/elsewhere");
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
    // The next format may hold more. It is not damaged, but too new to read.
    entry["record"]["format"] = json!("inventory-stage-2");
    entry["record"]["branch"] = json!("main");
    entry["digest"] = json!(digest(&entry["record"]));
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Version));
    assert_eq!(
        save_inventory(&state.0, ID, root(), SHA),
        Err(Error::Version)
    );
    // Without a matching digest nothing in the record can be believed.
    entry["digest"] = json!(SHA);
    write(&entry);
    let error = inventory(&state.0, ID).err().unwrap();
    assert_eq!(error, Error::Damaged);
    assert!(error.to_string().contains("trusted backup"));
    assert!(!error.to_string().contains("free space"));
    let mut entry: Value = serde_json::from_slice(&original).unwrap();
    entry["permission"] = json!(true);
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
    let mut entry: Value = serde_json::from_slice(&original).unwrap();
    entry["record"]["permission"] = json!(true);
    entry["digest"] = json!(digest(&entry["record"]));
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
    let duplicate = String::from_utf8(original.clone()).unwrap().replacen(
        "\"root\":",
        "\"root\":[],\"root\":",
        1,
    );
    fs::write(&path, duplicate).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
    for root in [
        &b"work"[..],
        b"/work/../dir",
        state.0.as_os_str().as_bytes(),
    ] {
        let mut entry: Value = serde_json::from_slice(&original).unwrap();
        entry["record"]["root"] = json!(root);
        entry["digest"] = json!(digest(&entry["record"]));
        write(&entry);
        assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
    }
    let mut padded = original;
    padded.push(b' ');
    fs::write(path, padded).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
}

#[test]
fn a_large_record_is_only_too_new_in_another_format() {
    let (state, path) = stored();
    let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let reopen = |format: &str, size: usize| {
        let mut entry = original.clone();
        entry["record"]["format"] = json!(format);
        entry["record"]["more"] = json!("");
        entry["digest"] = json!(digest(&entry["record"]));
        let more = "x".repeat(size - entry.to_string().len());
        entry["record"]["more"] = json!(more);
        entry["digest"] = json!(digest(&entry["record"]));
        assert_eq!(entry.to_string().len(), size);
        fs::write(&path, entry.to_string()).unwrap();
        inventory(&state.0, ID).err()
    };
    let newer = "inventory-stage-2";
    assert_eq!(reopen(newer, Record::LIMIT + 1), Some(Error::Version));
    assert_eq!(reopen(newer, MOST), Some(Error::Version));
    assert_eq!(reopen(newer, MOST + 1), Some(Error::Damaged));

    // This version neither writes nor reads more than its own limit. A path of
    // this length could not be saved, but publishing does not know that.
    let lock = lock(&state.0).unwrap();
    let mut record = Record {
        format: Record::FORMAT.into(),
        inventory_id: ID.into(),
        root: vec![b'a'; 100],
        manifest_digest: SHA.to_owned().try_into().unwrap(),
    };
    let size = |record: &Record| json!({"record": record, "digest": SHA}).to_string().len();
    // Each byte takes two digits and a comma.
    let fits = 100 + (Record::LIMIT - size(&record)) / 3;
    record.root = vec![b'a'; fits];
    assert!((Record::LIMIT - 2..=Record::LIMIT).contains(&size(&record)));
    publish(&lock, "fits", &record).unwrap();
    assert!(load::<Record>(&lock, "fits").is_ok());
    record.root.push(b'a');
    assert_eq!(publish(&lock, "large", &record), Err(Error::Storage));
    assert!(!state.0.join("large").exists());
    let entry = json!({"record": record, "digest": digest(&json!(record))});
    fs::write(&path, entry.to_string()).unwrap();
    let file = path.file_name().unwrap().to_str().unwrap();
    assert_eq!(load::<Record>(&lock, file).err(), Some(Error::Damaged));
}

const SUITE: &str = "suite_0000000000000000000000000000000a";
const PLAN: &str = "plan_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn second_plan(namespace: char) -> Locked {
    let mut config = request();
    config.stamp.namespace = namespace.to_string().repeat(32).try_into().unwrap();
    config.config.repetitions = 2;
    let draft = Fixture::load().propose(config, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

fn change_binding(state: &Path, id: &str, field: &str, replacement: &str) {
    let path = state.join(format!("stage_{id}.json"));
    let mut entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    entry["record"][field] = json!(replacement);
    entry["digest"] = json!(digest(&entry["record"]));
    fs::write(path, entry.to_string()).unwrap();
}

#[test]
fn two_locked_plans_share_one_suite_and_keep_their_own_schedules() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let first = locked();
    let second = second_plan('c');
    assert_eq!(save_plan(dir, &first), Err(Error::Unknown));
    assert_eq!(save_suite(dir, &frozen).unwrap(), SUITE);
    assert_eq!(save_suite(dir, &frozen).unwrap(), SUITE);
    assert_eq!(save_plan(dir, &first).unwrap(), PLAN);
    assert_eq!(save_plan(dir, &first).unwrap(), PLAN);
    let examples: [Value; 2] = serde_json::from_str(include_str!("frozen.example.json")).unwrap();
    for (id, expected) in [SUITE, PLAN].into_iter().zip(examples) {
        let bytes = fs::read(dir.join(format!("stage_{id}.json"))).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
    }
    let other = save_plan(dir, &second).unwrap();
    assert_ne!(other, PLAN);
    assert_eq!(suite(dir, PLAN).err(), Some(Error::InvalidId));
    assert_eq!(plan(dir, SUITE).err(), Some(Error::InvalidId));
    assert_eq!(plan(dir, "plan_../../oops").err(), Some(Error::InvalidId));
    assert!(frozen.objects() == suite(dir, SUITE).unwrap().objects());
    let store = suite::Store::open(&dir.join(SUITE)).unwrap();
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Busy));
    assert_eq!(suite(dir, SUITE).err(), Some(Error::Busy));
    for expected in [&first, &second] {
        assert!(store.plan(expected.draft().digest()).is_ok());
    }
    drop(store);
    for (id, expected) in [(PLAN, first), (other.as_str(), second)] {
        let opened = plan(dir, id).unwrap();
        assert_eq!(opened.schedule(), expected.schedule());
        assert!(opened.objects() == expected.objects());
    }
}

#[test]
fn a_saved_subscription_plan_keeps_its_call_and_repeat_limits() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let original = subscription_plan();
    save_suite(dir, &frozen).unwrap();
    let id = save_plan(dir, &original).unwrap();
    let reopened = plan(dir, &id).unwrap();
    let terms = reopened.subscription().unwrap();
    assert_eq!(terms.calls_per_attempt, 3);
    assert_eq!(terms.max_retries, 1);
    assert!(reopened.objects() == original.objects());
}

#[test]
fn a_frozen_stage_cannot_rebind_an_id_or_change_its_parent() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let first = locked();
    let collision = second_plan('b');
    let mut different = Fixture::load();
    *different.case("heavy", "prompt") = json!("Change the rate.");
    let changed = different.suite(&mut Parcel).unwrap();
    assert_ne!(changed.digest(), frozen.digest());
    save_suite(dir, &frozen).unwrap();
    assert_eq!(save_suite(dir, &changed), Err(Error::Conflict));
    save_plan(dir, &first).unwrap();
    assert_eq!(save_plan(dir, &collision), Err(Error::Conflict));
    let mut store = suite::Store::open(&dir.join(SUITE)).unwrap();
    assert_eq!(
        store.suite(changed.digest()).err(),
        Some(suite::Error::Unknown)
    );
    assert_eq!(
        store.plan(collision.draft().digest()).err(),
        Some(suite::Error::Unknown)
    );
    // Even a registered replacement cannot become an existing plan's parent.
    store.save_suite(&changed).unwrap();
    drop(store);
    change_binding(dir, SUITE, "object_digest", changed.digest());
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Damaged));
    assert_eq!(save_plan(dir, &second_plan('c')), Err(Error::Damaged));
    change_binding(dir, SUITE, "object_digest", frozen.digest());
    change_binding(dir, SUITE, "suite_id", "../other");
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Damaged));
    change_binding(dir, SUITE, "suite_id", SUITE);
    change_binding(dir, SUITE, "id", "another");
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Damaged));
}

#[test]
fn only_a_committed_store_with_an_index_can_be_reopened() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let path = dir.join(SUITE);
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let first = locked();
    // Simulate a stop in between the SQLite commit and publishing the index.
    let mut store = suite::Store::create(&path).unwrap();
    store.save_suite(&frozen).unwrap();
    store.save_plan(&first).unwrap();
    drop(store);
    assert_eq!(suite(dir, SUITE).err(), Some(Error::Unknown));
    save_suite(dir, &frozen).unwrap();
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Unknown));
    save_plan(dir, &first).unwrap();
    assert_eq!(plan(dir, PLAN).unwrap().schedule(), first.schedule());

    // Both indexes survive but their objects are missing.
    fs::rename(&path, dir.join("old")).unwrap();
    suite::Store::create(&path).unwrap();
    assert_eq!(save_suite(dir, &frozen), Err(Error::SuiteStorage));
    suite::Store::open(&path)
        .unwrap()
        .save_suite(&frozen)
        .unwrap();
    assert_eq!(save_plan(dir, &first), Err(Error::SuiteStorage));
}

#[test]
fn an_id_is_published_only_after_all_its_objects_are_stored() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let path = dir.join(SUITE);
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let first = locked();
    let index = |id: &str| dir.join(format!("stage_{id}.json"));
    // Wrong bytes under the right digest make the commit fail.
    let plant = |digest: &str| {
        let db = storage::connect(&path.join("suites.sqlite3")).unwrap();
        db.execute("INSERT INTO object VALUES(?,x'00')", [digest])
            .unwrap();
    };
    suite::Store::create(&path).unwrap();
    plant(frozen.digest());
    assert_eq!(save_suite(dir, &frozen), Err(Error::SuiteStorage));
    assert!(!index(SUITE).exists());

    fs::rename(&path, dir.join("old")).unwrap();
    save_suite(dir, &frozen).unwrap();
    plant(first.draft().digest());
    assert_eq!(save_plan(dir, &first), Err(Error::SuiteStorage));
    assert!(!index(PLAN).exists());
}

#[test]
fn a_plan_alone_cannot_register_its_suite() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let path = dir.join(SUITE);
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let first = locked();
    let second = second_plan('c');
    save_suite(dir, &frozen).unwrap();
    save_plan(dir, &first).unwrap();
    // Restore a database with a complete, replayable plan but no suite root.
    fs::rename(&path, dir.join("old")).unwrap();
    let mut store = suite::Store::create(&path).unwrap();
    store.save_plan(&first).unwrap();
    assert!(store.plan(first.draft().digest()).is_ok());
    assert!(!store.has_suite(frozen.digest()).unwrap());
    assert!(!store.has_suite(first.draft().digest()).unwrap());
    drop(store);
    assert_eq!(plan(dir, PLAN).err(), Some(Error::SuiteStorage));
    assert_eq!(save_plan(dir, &first), Err(Error::SuiteStorage));
    assert_eq!(save_plan(dir, &second), Err(Error::SuiteStorage));
    let store = suite::Store::open(&path).unwrap();
    assert_eq!(
        store.plan(second.draft().digest()).err(),
        Some(suite::Error::Unknown)
    );
    drop(store);
    change_binding(dir, SUITE, "object_digest", first.draft().digest());
    assert_eq!(plan(dir, PLAN).err(), Some(Error::SuiteStorage));
}

#[test]
fn a_damaged_suite_database_calls_for_recovery() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    save_suite(dir, &frozen).unwrap();
    save_plan(dir, &locked()).unwrap();
    let path = dir.join(SUITE).join("suites.sqlite3");
    let db = storage::connect(&path).unwrap();
    db.execute_batch("PRAGMA user_version=2").unwrap();
    drop(db);
    let error = plan(dir, PLAN).err().unwrap();
    assert_eq!(error, Error::SuiteVersion);
    assert!(error.to_string().contains("suite database"));
    assert!(error.to_string().contains("restore"));

    fs::remove_file(&path).unwrap();
    let error = suite(dir, SUITE).err().unwrap();
    assert_eq!(error, Error::SuiteStorage);
    assert!(error.to_string().contains("suite database"));
    assert!(error.to_string().contains("Restore"));
    assert_eq!(plan(dir, PLAN).err(), Some(Error::SuiteStorage));
    assert_eq!(save_suite(dir, &frozen), Err(Error::SuiteStorage));
    assert_eq!(save_plan(dir, &second_plan('d')), Err(Error::SuiteStorage));
    assert_eq!(
        plan(dir, &format!("plan_{}", "d".repeat(32))).err(),
        Some(Error::Unknown)
    );
    assert!(!path.exists());
}

#[test]
fn an_index_is_not_proof_of_the_stored_objects() {
    let state = Scratch::new();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let first = locked();
    let second = second_plan('c');
    save_suite(dir, &frozen).unwrap();
    save_plan(dir, &first).unwrap();
    let other = save_plan(dir, &second).unwrap();
    let index = dir.join(format!("stage_{PLAN}.json"));
    let original = fs::read(&index).unwrap();
    let mut entry: Value = serde_json::from_slice(&original).unwrap();
    entry["record"]["approval"] = json!(true);
    entry["digest"] = json!(digest(&entry["record"]));
    fs::write(&index, entry.to_string()).unwrap();
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Damaged));
    fs::write(index, original).unwrap();
    change_binding(dir, PLAN, "object_digest", second.draft().digest());
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Damaged));
    change_binding(dir, PLAN, "id", &other);
    assert_eq!(plan(dir, PLAN).err(), Some(Error::Damaged));
    change_binding(dir, &other, "format", "frozen-stage-2");
    change_binding(dir, &other, "parent", PLAN);
    assert_eq!(plan(dir, &other).err(), Some(Error::Version));
    assert_eq!(save_plan(dir, &second), Err(Error::Version));
    let alias = format!("suite_{}", "d".repeat(32));
    suite::Store::create(&dir.join(&alias))
        .unwrap()
        .save_suite(&frozen)
        .unwrap();
    fs::copy(
        dir.join(format!("stage_{SUITE}.json")),
        dir.join(format!("stage_{alias}.json")),
    )
    .unwrap();
    change_binding(dir, &alias, "id", &alias);
    change_binding(dir, &alias, "suite_id", &alias);
    assert_eq!(suite(dir, &alias).err(), Some(Error::Damaged));
}

const ENVIRONMENT: &str = "environment_0123456789abcdef0123456789abcdef";

fn example() -> Value {
    serde_json::from_str(include_str!("environment.example.json")).unwrap()
}

/// The inventory in the example belongs to another manifest than [`MANIFEST`].
fn prepared() -> (Scratch, Environment) {
    let state = discovered();
    let record = &mut example()["record"];
    record["prepared"]["manifest_digest"] = json!(SHA);
    let bytes = record["prepared"].to_string();
    save_inventory(&state.0, ID, root(), SHA).unwrap();
    let environment = Environment {
        inventory_id: ID.into(),
        prepared: modernflowbench_core::suite::prepared::Record::read(
            bytes.as_bytes(),
            &digest(&record["prepared"]),
        )
        .unwrap(),
        service: None,
        toolchain: Some("/opt/rust".into()),
        artifact: Sha::try_from(record["artifact_digest"].as_str().unwrap().to_owned()).unwrap(),
    };
    (state, environment)
}

#[test]
fn an_environment_comes_back_with_everything_that_was_prepared() {
    let (state, mut before) = prepared();
    let dir = state.0.as_path();
    environment::save(dir, ENVIRONMENT, &before).unwrap();
    let path = dir.join(format!("stage_{ENVIRONMENT}.json"));
    let entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut expected = example();
    expected["record"]["prepared"]["manifest_digest"] = json!(SHA);
    expected["record"]["prepared_digest"] = json!(digest(&expected["record"]["prepared"]));
    assert_eq!(entry["record"], expected["record"]);
    let again = environment(dir, ENVIRONMENT).unwrap();
    assert_eq!(again.inventory_id, ID);
    assert_eq!(again.prepared, before.prepared);
    assert_eq!(again.toolchain, before.toolchain);
    assert_eq!(again.artifact, before.artifact);
    assert_eq!(again.service, None);
    let (first, second) = (
        save_environment(dir, &before).unwrap(),
        save_environment(dir, &before).unwrap(),
    );
    assert_ne!(first, second);
    assert!(environment(dir, &first).is_ok());
    assert_eq!(
        environment::save(dir, ENVIRONMENT, &before),
        Err(Error::Storage)
    );

    // Nothing that does not belong together can be saved.
    before.service = Some(json!({}));
    assert_eq!(save_environment(dir, &before), Err(Error::Damaged));
    before.service = None;
    before.toolchain = Some("opt/rust".into());
    assert_eq!(save_environment(dir, &before), Err(Error::Damaged));
    before.toolchain = Some("/opt/\0rust".into());
    assert_eq!(save_environment(dir, &before), Err(Error::Damaged));
    for (length, expected) in [(4095, None), (4096, Some(Error::Damaged))] {
        before.toolchain = Some(format!("/{}", "x".repeat(length - 1)).into());
        assert_eq!(save_environment(dir, &before).err(), expected);
    }
    before.toolchain = None;
    before.inventory_id = OTHER.into();
    assert_eq!(save_environment(dir, &before), Err(Error::Unknown));
}

#[test]
fn an_environment_stays_bound_to_its_inventory_service_and_record() {
    let (state, before) = prepared();
    let dir = state.0.as_path();
    environment::save(dir, ENVIRONMENT, &before).unwrap();
    let path = dir.join(format!("stage_{ENVIRONMENT}.json"));
    let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let reopen = |change: &dyn Fn(&mut Value)| {
        let mut entry = original.clone();
        change(&mut entry["record"]);
        entry["digest"] = json!(digest(&entry["record"]));
        fs::write(&path, entry.to_string()).unwrap();
        environment(dir, ENVIRONMENT).err()
    };
    assert_eq!(reopen(&|_| ()), None);
    for change in [
        &|r: &mut Value| r["id"] = json!(ENVIRONMENT.replace('0', "1")),
        &|r: &mut Value| r["prepared"]["limits"]["tasks"] = json!(47),
        &|r: &mut Value| r["service"] = json!({"port_env": "PORT"}),
        &|r: &mut Value| r["toolchain"] = json!(b"opt"),
        &|r: &mut Value| r["toolchain"] = json!(b"/opt/../rust"),
        &|r: &mut Value| r["toolchain"] = json!(b"/opt/\0rust"),
        &|r: &mut Value| drop(r.as_object_mut().unwrap().remove("toolchain")),
        &|r: &mut Value| drop(r.as_object_mut().unwrap().remove("service")),
        &|r: &mut Value| r["approved"] = json!(true),
        &|r: &mut Value| {
            r["prepared"]["manifest_digest"] = json!("a".repeat(64));
            r["prepared_digest"] = json!(digest(&r["prepared"]));
        },
    ] as [&dyn Fn(&mut Value); 10]
    {
        assert_eq!(reopen(change), Some(Error::Damaged));
    }
    let newer = reopen(&|r| r["format"] = json!("environment-stage-2"));
    assert_eq!(newer, Some(Error::Version));
    // The digest covers only the last of two equal keys.
    let repeated = original
        .to_string()
        .replacen("\"limits\":", "\"limits\":{},\"limits\":", 1);
    assert_eq!(serde_json::from_str::<Value>(&repeated).unwrap(), original);
    fs::write(&path, repeated).unwrap();
    assert_eq!(environment(dir, ENVIRONMENT).err(), Some(Error::Damaged));
    assert_eq!(environment(dir, ID).err(), Some(Error::InvalidId));
}

#[test]
fn an_environment_can_pin_many_tools() {
    let (state, mut environment) = prepared();
    let mut record = json!(environment.prepared);
    let pin = record["tools"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    let pin = pin.clone();
    for number in 0..300 {
        record["tools"][format!("/usr/lib/synthetic/{number}")] = pin.clone();
    }
    let bytes = record.to_string();
    assert!(bytes.len() > Record::LIMIT);
    environment.prepared =
        modernflowbench_core::suite::prepared::Record::read(bytes.as_bytes(), &digest(&record))
            .unwrap();
    let id = save_environment(&state.0, &environment).unwrap();
    let again = super::environment(&state.0, &id).unwrap();
    assert_eq!(again.prepared, environment.prepared);
}

fn authored() -> Authored {
    let example = include_bytes!("../../../bench-core/src/suite/authored.example.json");
    Authored::read(example).unwrap()
}

fn set() -> Namespace {
    "0123456789abcdef".repeat(2).try_into().unwrap()
}

#[test]
fn cases_come_back_as_written_and_stay_bound_to_their_environment() {
    let (state, environment) = prepared();
    let dir = state.0.as_path();
    let save = |file: &Authored| cases::save(dir, &set(), ENVIRONMENT, file);
    assert_eq!(save(&authored()), Err(Error::Unknown));
    environment::save(dir, ENVIRONMENT, &environment).unwrap();
    save(&authored()).unwrap();
    let path = dir.join(format!("stage_cases_{}.json", &*set()));
    let entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let example: Value = serde_json::from_str(include_str!("cases.example.json")).unwrap();
    assert_eq!(entry, example);
    let again = super::cases(dir, &set()).unwrap();
    assert_eq!(again.environment_id, ENVIRONMENT);
    assert_eq!(again.authored.document(), authored().document());
    assert_eq!(save(&authored()), Err(Error::Storage));
    let first = save_cases(dir, ENVIRONMENT, &authored()).unwrap();
    assert_ne!(first, save_cases(dir, ENVIRONMENT, &authored()).unwrap());
    assert!(super::cases(dir, &first).is_ok());

    // What nobody can read must not become a candidate.
    let mut broken = authored().document().clone();
    broken["cases"][1]["prompt"] = json!(1);
    let broken = Authored::parse(broken).unwrap();
    let refused = save_cases(dir, ENVIRONMENT, &broken).err();
    assert_eq!(refused, Some(Error::Damaged));

    let reopen = |change: &dyn Fn(&mut Value)| {
        let mut entry = example.clone();
        change(&mut entry["record"]);
        entry["digest"] = json!(digest(&entry["record"]));
        fs::write(&path, entry.to_string()).unwrap();
        super::cases(dir, &set()).err()
    };
    assert_eq!(reopen(&|_| ()), None);
    let other = |id: &str| id.replace('0', "1");
    for (change, expected) in [
        (
            &|r: &mut Value| r["id"] = json!(other(r["id"].as_str().unwrap())),
            Error::Damaged,
        ),
        (
            &|r| r["environment_id"] = json!(other(ENVIRONMENT)),
            Error::Unknown,
        ),
        (
            &|r| r["cases"]["cases"][0]["prompt"] = json!(1),
            Error::Damaged,
        ),
        (&|r| r["cases"]["format"] = json!("other"), Error::Damaged),
        (&|r| r["validated"] = json!(true), Error::Damaged),
        (&|r| r["format"] = json!("cases-stage-2"), Error::Version),
    ] as [(&dyn Fn(&mut Value), Error); 6]
    {
        assert_eq!(reopen(change), Some(expected));
    }
}

#[test]
fn cases_can_be_larger_than_any_other_record() {
    let (state, environment) = prepared();
    let dir = state.0.as_path();
    environment::save(dir, ENVIRONMENT, &environment).unwrap();
    let mut large = authored().document().clone();
    // More than the most that is read of a record in another format.
    large["cases"][0]["partial"]["src/lib.rs"]["data"] = json!("x".repeat(MOST));
    let file = Authored::parse(large.clone()).unwrap();
    let saved = save_cases(dir, ENVIRONMENT, &file).unwrap();
    let again = super::cases(dir, &saved).unwrap();
    assert!(again.authored.document() == &large);
}

fn tried() -> Tried {
    let subject = format!("{:x}", Sha256::digest(b"synthetic check"));
    Tried {
        environment_id: ENVIRONMENT.into(),
        set: set(),
        positions: [1, 3].into(),
        subject: subject.try_into().unwrap(),
    }
}

#[test]
fn a_validation_keeps_its_evidence_but_is_no_suite_yet() {
    let (state, environment) = prepared();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    let name = Namespace::try_from(format!("{:0>32}", "a")).unwrap();
    let save = |tried: &Tried| save_validation(dir, &name, tried, &frozen);
    assert_eq!(save(&tried()), Err(Error::Unknown), "no environment");
    environment::save(dir, ENVIRONMENT, &environment).unwrap();
    let other = save_validation(dir, &set(), &tried(), &frozen);
    assert_eq!(other, Err(Error::Conflict), "the IDs carry another name");
    assert!(!dir.join(SUITE).exists());
    save(&tried()).unwrap();
    let path = dir.join(format!("stage_validation_{}.json", &*name));
    let entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let example: Value = serde_json::from_str(include_str!("validation.example.json")).unwrap();
    assert_eq!(entry, example);
    assert_eq!(save(&tried()), Err(Error::Conflict));

    let (again, evidence) = validation(dir, &name).unwrap();
    assert_eq!(again, tried());
    assert!(evidence.objects() == frozen.objects());
    assert_eq!(suite(dir, SUITE).err(), Some(Error::Unknown));
    assert_eq!(save_suite(dir, &evidence).unwrap(), SUITE);
    assert!(suite(dir, SUITE).is_ok() && validation(dir, &name).is_ok());
    assert_eq!(validation(dir, &set()).err(), Some(Error::Unknown));

    let reopen = |change: &dyn Fn(&mut Value)| {
        let mut entry = example.clone();
        change(&mut entry["record"]);
        entry["digest"] = json!(digest(&entry["record"]));
        fs::write(&path, entry.to_string()).unwrap();
        validation(dir, &name).err()
    };
    assert_eq!(reopen(&|_| ()), None);
    for (change, expected) in [
        (
            &|r: &mut Value| r["id"] = json!(format!("validation_{}", &*set())),
            Error::Damaged,
        ),
        (&|r| r["cases_id"] = json!("cases_1"), Error::Damaged),
        (&|r| r["positions"] = json!([]), Error::Damaged),
        (&|r| r["approved"] = json!(true), Error::Damaged),
        (&|r| r["subject"] = json!("a"), Error::Damaged),
        (
            &|r| r["object_digest"] = json!("a".repeat(64)),
            Error::SuiteStorage,
        ),
        (
            &|r| r["format"] = json!("validation-stage-2"),
            Error::Version,
        ),
    ] as [(&dyn Fn(&mut Value), Error); 7]
    {
        assert_eq!(reopen(change), Some(expected));
    }
}

#[test]
fn a_validation_can_name_every_case_of_the_largest_file() {
    let (state, environment) = prepared();
    let dir = state.0.as_path();
    environment::save(dir, ENVIRONMENT, &environment).unwrap();
    let all = Tried {
        positions: (1..=1000).collect(),
        ..tried()
    };
    let name = Namespace::try_from(format!("{:0>32}", "a")).unwrap();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    save_validation(dir, &name, &all, &frozen).unwrap();
    assert_eq!(validation(dir, &name).unwrap().0, all);
}

/// The evidence of another validation cannot take the place of this one.
#[test]
fn a_validation_stays_with_the_suite_of_its_own_name() {
    let (state, environment) = prepared();
    let dir = state.0.as_path();
    environment::save(dir, ENVIRONMENT, &environment).unwrap();
    let name = Namespace::try_from(format!("{:0>32}", "a")).unwrap();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    save_validation(dir, &name, &tried(), &frozen).unwrap();
    let [from, to] = ["suite_", "stage_validation_"].map(|kind| {
        let place = |name: &Namespace| dir.join(format!("{kind}{}", &**name));
        (place(&name), place(&set()))
    });
    fs::rename(from.0, from.1).unwrap();
    let mut entry: Value =
        serde_json::from_slice(&fs::read(to.0.with_added_extension("json")).unwrap()).unwrap();
    entry["record"]["id"] = json!(format!("validation_{}", &*set()));
    entry["digest"] = json!(digest(&entry["record"]));
    let mut file = OpenOptions::new();
    let file = file.write(true).create_new(true).mode(0o600);
    let mut file = file.open(to.1.with_added_extension("json")).unwrap();
    file.write_all(entry.to_string().as_bytes()).unwrap();
    assert_eq!(validation(dir, &set()).err(), Some(Error::Damaged));
}

#[test]
fn a_plan_id_never_exists_without_the_names_behind_its_digests() {
    let (state, environment) = prepared();
    let dir = state.0.as_path();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    save_suite(dir, &frozen).unwrap();
    let agent = crate::preset::tests::preset();
    let plan = crate::preset::tests::plan(&agent);
    let names = Launch {
        environment_id: ENVIRONMENT.into(),
        agent: agent.clone(),
    };
    let save = |launch: &Launch| save_launch(dir, &plan, launch);
    assert_eq!(save(&names), Err(Error::Unknown), "no environment");
    environment::save(dir, ENVIRONMENT, &environment).unwrap();
    let mut other = names.clone();
    other.agent.model = "other".into();
    assert_eq!(save(&other), Err(Error::Conflict), "another plan's agent");

    // The names are written first. If the plan fails after that, it has no ID.
    let id = plan_id(&plan);
    fs::rename(dir.join(SUITE), dir.join("moved")).unwrap();
    assert!(save(&names).is_err());
    assert_eq!(super::plan(dir, &id).err(), Some(Error::Unknown));
    let path = dir.join(format!("stage_{}.json", id.replace("plan", "launch")));
    let entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut example: Value = serde_json::from_str(include_str!("launch.example.json")).unwrap();
    example["record"]["id"] = json!(id.replace("plan", "launch"));
    example["record"]["plan_digest"] = json!(plan.draft().digest());
    example["digest"] = json!(digest(&example["record"]));
    assert_eq!(entry, example);

    fs::rename(dir.join("moved"), dir.join(SUITE)).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(save(&names).unwrap(), id);
    let (again, launch) = launch(dir, &id).unwrap();
    assert!(again.objects() == plan.objects());
    assert_eq!(launch, names);

    let reopen = |change: &dyn Fn(&mut Value)| {
        let mut entry = entry.clone();
        change(&mut entry["record"]);
        entry["digest"] = json!(digest(&entry["record"]));
        fs::write(&path, entry.to_string()).unwrap();
        super::launch(dir, &id).err()
    };
    assert_eq!(reopen(&|_| ()), None);
    // An earlier version did not ask for it, and its plans stay readable.
    let without = |record: &mut Value| {
        let agent = record["agent"].as_object_mut().unwrap();
        assert!(agent.remove("context_tokens").is_some());
    };
    assert_eq!(reopen(&without), None);
    for (field, value) in [
        ("/id", json!(format!("launch_{}", &*set()))),
        ("/plan_digest", json!("a".repeat(64))),
        ("/agent/model", json!("other")),
        ("/agent/subscription/account", json!("other")),
        ("/agent/limits/home_mib", json!(0)),
        ("/agent/context_tokens", json!(1)),
        ("/agent/program", json!("opencode")),
    ] {
        let set = |record: &mut Value| *record.pointer_mut(field).unwrap() = value.clone();
        assert_eq!(reopen(&set), Some(Error::Damaged), "{field}");
    }
    fs::remove_file(&path).unwrap();
    assert_eq!(super::launch(dir, &id).err(), Some(Error::Unknown));
}

fn plan_id(plan: &Locked) -> String {
    frozen::plan_id(plan).unwrap()
}
