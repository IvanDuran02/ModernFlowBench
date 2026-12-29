//! Private lookups between commands. No record here grants permission to run.
mod frozen;
use crate::{broker, broker::storage, suite};
pub use frozen::{plan, save_plan, save_suite, suite};
use modernflowbench_core::{
    inventory::digest,
    suite::{Namespace, Sha},
};
use rustix::fs::{RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
};

const FORMAT: &str = "inventory-stage-1";
const LIMIT: usize = 24 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidId,
    Unknown,
    Conflict,
    Busy,
    Version,
    Storage,
}
type Result<T> = std::result::Result<T, Error>;

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

/// The absolute path may contain non-UTF-8 bytes. Never display it.
pub struct Source {
    pub root: PathBuf,
    pub manifest_digest: Sha,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    inventory_id: String,
    root: Vec<u8>,
    manifest_digest: Sha,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry<T> {
    record: T,
    digest: String,
}

fn name(id: &str, prefix: &str) -> Result<String> {
    let suffix = id.strip_prefix(prefix).ok_or(Error::InvalidId)?;
    Namespace::try_from(suffix.to_owned()).map_err(|_| Error::InvalidId)?;
    Ok(format!("stage_{id}.json"))
}

fn lock(state: &Path) -> Result<storage::DirectoryLock> {
    storage::lock(state).map_err(|error| match error {
        broker::Error::Busy => Error::Busy,
        _ => Error::Storage,
    })
}

/// Open the checked inode rather than reopening its name.
fn read(dir: &File, name: &str) -> Result<Vec<u8>> {
    let handle = suite::regular(dir, name).ok_or(Error::Storage)?;
    let meta = handle.metadata()?;
    if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::Storage);
    }
    let file = File::open(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(Error::Storage);
    }
    Ok(bytes)
}

impl Record {
    fn check(&self, state: &Path, dir: &File, id: &str) -> Result<()> {
        if self.format != FORMAT {
            return Err(Error::Version);
        }
        let root = Path::new(std::ffi::OsStr::from_bytes(&self.root));
        if self.inventory_id != id
            || self.root.len() > 4095
            || self.root.contains(&0)
            || !root.is_absolute()
            || root.components().any(|part| part == Component::ParentDir)
            || root.starts_with(state)
            || state.starts_with(root)
        {
            return Err(Error::Storage);
        }
        let manifest = read(dir, &format!("{id}/manifest.json"))?;
        if format!("{:x}", Sha256::digest(&manifest)) != *self.manifest_digest {
            return Err(Error::Storage);
        }
        Ok(())
    }
}

/// Bind the exact results of discovery before returning the ID to the caller.
/// Leave the published inventory itself unchanged.
pub fn save_inventory(state: &Path, id: &str, root: &Path, manifest_digest: &str) -> Result<()> {
    let name = name(id, "inventory_")?;
    let lock = lock(state)?;
    let dir = lock.folder();
    let record = Record {
        format: FORMAT.into(),
        inventory_id: id.into(),
        root: root.as_os_str().as_bytes().to_owned(),
        manifest_digest: Sha::try_from(manifest_digest.to_owned()).map_err(|_| Error::Storage)?,
    };
    record.check(state, dir, id)?;
    publish(&lock, &name, record)
}

fn publish<T: Serialize>(lock: &storage::DirectoryLock, name: &str, record: T) -> Result<()> {
    let dir = lock.folder();
    let entry = Entry {
        digest: digest(&serde_json::json!(record)),
        record,
    };
    let bytes = serde_json::to_vec(&entry).map_err(|_| Error::Storage)?;
    let tmp = format!(".{name}.tmp");
    let path = lock.path().join(&tmp);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    let published = file
        .write_all(&bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            renameat_with(dir, tmp.as_str(), dir, name, RenameFlags::NOREPLACE)
                .map_err(io::Error::from)
        });
    if published.is_err() {
        let _ = fs::remove_file(path);
        return Err(Error::Storage);
    }
    Ok(dir.sync_all()?)
}

fn load<T: serde::de::DeserializeOwned + Serialize>(
    lock: &storage::DirectoryLock,
    name: &str,
) -> Result<T> {
    if let Err(error) = fs::symlink_metadata(lock.path().join(name))
        && error.kind() == io::ErrorKind::NotFound
    {
        return Err(Error::Unknown);
    }
    let bytes = read(lock.folder(), name)?;
    let entry: Entry<T> = serde_json::from_slice(&bytes).map_err(|_| Error::Storage)?;
    if entry.digest != digest(&serde_json::json!(entry.record)) {
        return Err(Error::Storage);
    }
    Ok(entry.record)
}

/// Find the original source. Preparation still has to recapture the tree
/// and verify the scope and every file against this exact manifest digest.
pub fn inventory(state: &Path, id: &str) -> Result<Source> {
    let name = name(id, "inventory_")?;
    let lock = lock(state)?;
    let record: Record = load(&lock, &name)?;
    record.check(state, lock.folder(), id)?;
    Ok(Source {
        root: OsString::from_vec(record.root).into(),
        manifest_digest: record.manifest_digest,
    })
}

#[cfg(test)]
mod tests;
