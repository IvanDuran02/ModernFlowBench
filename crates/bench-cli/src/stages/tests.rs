use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{
    Locked,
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
        assert_eq!(save_inventory(&state.0, ID, path, SHA), Err(Error::Damaged));
    }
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
    assert_eq!(publish(&held, &file, "other"), Err(Error::Storage));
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
    let mut padded = original;
    padded.resize(LIMIT + 1, b' ');
    fs::write(path, padded).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Damaged));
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
