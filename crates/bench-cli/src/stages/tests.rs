use super::*;
use crate::broker::tests::Scratch;
use serde_json::{Value, json};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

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
    let path = state.0.join(name(ID).unwrap());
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
    fs::rename(path, state.0.join(name(OTHER).unwrap())).unwrap();
    assert_eq!(inventory(&state.0, OTHER).err(), Some(Error::Storage));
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
        assert_eq!(save_inventory(&state.0, ID, path, SHA), Err(Error::Storage));
    }
    assert!(!state.0.join(name(ID).unwrap()).exists());
}

#[test]
fn both_commands_check_the_exact_manifest_bytes() {
    let state = discovered();
    let manifest = state.0.join(ID).join("manifest.json");
    let changed = &MANIFEST[..MANIFEST.len() - 1];
    fs::write(&manifest, changed).unwrap();
    assert_eq!(
        save_inventory(&state.0, ID, root(), SHA),
        Err(Error::Storage)
    );
    fs::write(&manifest, MANIFEST).unwrap();
    save_inventory(&state.0, ID, root(), SHA).unwrap();
    fs::write(&manifest, changed).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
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
    assert_eq!(
        save_inventory(&state.0, ID, other, SHA),
        Err(Error::Storage)
    );
    assert_eq!(inventory(&state.0, ID).unwrap().root, root());
    let tmp = state.0.join(format!(".{}.tmp", name(ID).unwrap()));
    fs::rename(path, &tmp).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Unknown));
    let before = fs::read(&tmp).unwrap();
    assert_eq!(
        save_inventory(&state.0, ID, other, SHA),
        Err(Error::Storage)
    );
    assert_eq!(fs::read(tmp).unwrap(), before);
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
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    entry["record"]["format"] = json!("inventory-stage-2");
    entry["digest"] = json!(digest(&entry["record"]));
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Version));
    let mut entry: Value = serde_json::from_slice(&original).unwrap();
    entry["permission"] = json!(true);
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    let mut entry: Value = serde_json::from_slice(&original).unwrap();
    entry["record"]["permission"] = json!(true);
    write(&entry);
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    let duplicate = String::from_utf8(original.clone()).unwrap().replacen(
        "\"root\":",
        "\"root\":[],\"root\":",
        1,
    );
    fs::write(&path, duplicate).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
    let mut padded = original;
    padded.resize(LIMIT + 1, b' ');
    fs::write(path, padded).unwrap();
    assert_eq!(inventory(&state.0, ID).err(), Some(Error::Storage));
}
