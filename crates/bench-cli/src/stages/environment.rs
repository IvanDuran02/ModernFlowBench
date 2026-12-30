//! What a finished preparation leaves for the next commands. It keeps no copy
//! of the source. Reopening it starts nothing and allows nothing.
use super::{Error, MOST, Record, Result, Stored, direct, load, lock, name, publish, random};
use crate::broker::storage::DirectoryLock;
use modernflowbench_core::{
    inventory::digest,
    suite::{Sha, prepared},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

/// The toolchain path is private, like the project path in the inventory stage.
pub struct Environment {
    pub inventory_id: String,
    pub prepared: prepared::Record,
    pub service: Option<Value>,
    pub toolchain: Option<PathBuf>,
    pub artifact: Sha,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: String,
    id: String,
    inventory_id: String,
    prepared_digest: Sha,
    prepared: Value,
    // Without this, serde would read a missing field as null.
    #[serde(deserialize_with = "Option::deserialize")]
    service: Option<Value>,
    #[serde(deserialize_with = "Option::deserialize")]
    toolchain: Option<Vec<u8>>,
    artifact_digest: Sha,
}

impl Stored for Binding {
    const FORMAT: &'static str = "environment-stage-1";
    /// The prepared record alone may take 1 MiB.
    const LIMIT: usize = MOST;
}

impl Binding {
    /// The inventory, the service and the record have to belong together.
    fn open(self, lock: &DirectoryLock, id: &str) -> Result<Environment> {
        let bytes = self.prepared.to_string();
        let record = prepared::Record::read(bytes.as_bytes(), &self.prepared_digest)
            .map_err(|_| Error::Damaged)?;
        let source: Record = load(lock, &name(&self.inventory_id, "inventory_")?)?;
        // Stored as bytes because a path need not be UTF-8.
        let toolchain = self
            .toolchain
            .map(|path| PathBuf::from(OsString::from_vec(path)));
        if self.id != id
            || source.manifest_digest != record.manifest_digest
            || self.service.as_ref().map(digest).as_deref()
                != record.recipe.services_digest.as_deref()
            || !toolchain.as_deref().is_none_or(direct)
        {
            return Err(Error::Damaged);
        }
        Ok(Environment {
            inventory_id: self.inventory_id,
            prepared: record,
            service: self.service,
            toolchain,
            artifact: self.artifact_digest,
        })
    }
}

/// Every preparation gets an ID of its own, even with the same result.
pub fn save_environment(state: &Path, environment: &Environment) -> Result<String> {
    let id = format!("environment_{}", random()?);
    save(state, &id, environment)?;
    Ok(id)
}

pub(super) fn save(state: &Path, id: &str, environment: &Environment) -> Result<()> {
    let Environment {
        inventory_id,
        prepared,
        service,
        toolchain,
        artifact,
    } = environment;
    let binding = || Binding {
        format: Binding::FORMAT.into(),
        id: id.into(),
        inventory_id: inventory_id.clone(),
        prepared_digest: prepared.digest().try_into().expect("sha256"),
        prepared: json!(prepared),
        service: service.clone(),
        toolchain: toolchain
            .as_ref()
            .map(|path| path.as_os_str().as_bytes().to_owned()),
        artifact_digest: artifact.clone(),
    };
    let file = name(id, "environment_")?;
    let lock = lock(state)?;
    binding().open(&lock, id)?;
    publish(&lock, &file, &binding())
}

pub(super) fn find(lock: &DirectoryLock, id: &str) -> Result<Environment> {
    load::<Binding>(lock, &name(id, "environment_")?)?.open(lock, id)
}

/// Later commands still compare the source and every tool with this record.
pub fn environment(state: &Path, id: &str) -> Result<Environment> {
    find(&lock(state)?, id)
}
