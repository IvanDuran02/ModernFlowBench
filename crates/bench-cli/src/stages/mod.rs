//! Private lookups between commands. No record here grants permission to run.
mod cases;
mod environment;
mod frozen;
mod launch;
mod validation;
use crate::{broker, broker::storage, suite};
pub use cases::{Cases, cases, save_cases};
pub use environment::{Environment, environment, save_environment};
pub use frozen::{plan, save_plan, save_suite, suite};
pub use launch::{Launch, launch, save_launch};
use modernflowbench_core::{
    inventory::digest,
    suite::{Namespace, Sha},
};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, openat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::MetadataExt,
        },
    },
    path::{Component, Path, PathBuf},
    time::Duration,
};
pub use validation::{Tried, save_validation, validation};

/// The most that is ever read. A newer format may need more than the limit of
/// this version, and still has to be told apart from a damaged record.
const MOST: usize = 3 << 20;

/// A private record in a file of its own, written once under its final name.
pub(crate) trait Stored: Serialize + serde::de::DeserializeOwned {
    const FORMAT: &'static str;
    const LIMIT: usize = 24 * 1024;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidId,
    Unknown,
    Conflict,
    Busy,
    Version,
    /// The bytes are readable and private but cannot be right.
    Damaged,
    /// This project folder can never be saved.
    Project,
    Storage,
    SuiteStorage,
    SuiteVersion,
}
type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidId => "Use the exact ID returned by the previous stage.",
            Self::Unknown => "No saved stage has this ID. Check the ID or repeat that stage.",
            Self::Conflict => "This ID is already in use. Use the saved stage, or repeat the stage to get a fresh ID.",
            Self::Busy => "Another command is using the store. Try again when it finishes.",
            Self::Version => "This stage needs a different version of ModernFlowBench. Use the version that saved it.",
            Self::Damaged => "The saved data for this ID are damaged or do not belong together. Repeating this command cannot help. Restore them from a trusted backup, or repeat the stage that made them to get a fresh ID.",
            Self::Project => "This project folder cannot be used. Its path has to be absolute, without `..` and at most 4,095 bytes long. The folder must not contain ModernFlowBench's private state or lie inside it.",
            Self::Storage => "Cannot save or verify the stage. Check private storage permissions and free space, then repeat the stage.",
            Self::SuiteStorage => "Cannot open or verify the saved suite database. Check permissions and free space. Restore the complete store from backup or freeze a new suite.",
            Self::SuiteVersion => "The saved suite database has an unexpected format. Use the version that saved it or restore the complete store from backup.",
        })
    }
}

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

impl Stored for Record {
    const FORMAT: &'static str = "inventory-stage-1";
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

/// 32 hexadecimal digits for a new ID.
pub(crate) fn random() -> io::Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

pub(crate) fn lock(state: &Path) -> Result<storage::DirectoryLock> {
    storage::lock(state).map_err(|error| match error {
        broker::Error::Busy => Error::Busy,
        _ => Error::Storage,
    })
}

/// Another command can hold this lock while it verifies a whole suite. Wait up
/// to 30 seconds for it instead of losing a long scan or an answer.
pub(crate) fn patient<T>(mut save: impl FnMut() -> Result<T>) -> Result<T> {
    for _ in 0..1500 {
        match save() {
            Err(Error::Busy) => std::thread::sleep(Duration::from_millis(20)),
            other => return other,
        }
    }
    save()
}

/// Open the checked inode rather than reopening its name.
fn read(dir: &File, name: &str, limit: usize) -> Result<Vec<u8>> {
    let handle = suite::regular(dir, name).ok_or(Error::Storage)?;
    let meta = handle.metadata()?;
    if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::Storage);
    }
    let file = File::open(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Error::Damaged);
    }
    Ok(bytes)
}

/// An absolute path that Linux can open as it is.
fn direct(path: &Path) -> bool {
    path.is_absolute()
        && path.as_os_str().len() <= 4095
        && !path.as_os_str().as_bytes().contains(&0)
        && path.components().all(|part| part != Component::ParentDir)
}

/// A project never shares a folder with private state.
fn separate(root: &Path, state: &Path) -> bool {
    direct(root) && !root.starts_with(state) && !state.starts_with(root)
}

impl Record {
    fn check(&self, state: &Path, dir: &File, id: &str) -> Result<()> {
        let root = Path::new(std::ffi::OsStr::from_bytes(&self.root));
        if self.inventory_id != id || !separate(root, state) {
            return Err(Error::Damaged);
        }
        let manifest = read(dir, &format!("{id}/manifest.json"), Self::LIMIT)?;
        if format!("{:x}", Sha256::digest(&manifest)) != *self.manifest_digest {
            return Err(Error::Damaged);
        }
        Ok(())
    }
}

/// Bind the exact results of discovery before returning the ID to the caller.
/// Leave the published inventory itself unchanged. Every discovery has an ID
/// of its own, so a second save is a conflict even with the same values.
pub fn save_inventory(state: &Path, id: &str, root: &Path, manifest_digest: &str) -> Result<()> {
    let name = name(id, "inventory_")?;
    if !separate(root, state) {
        return Err(Error::Project);
    }
    let lock = lock(state)?;
    let dir = lock.folder();
    let record = Record {
        format: Record::FORMAT.into(),
        inventory_id: id.into(),
        root: root.as_os_str().as_bytes().to_owned(),
        manifest_digest: Sha::try_from(manifest_digest.to_owned()).map_err(|_| Error::Storage)?,
    };
    record.check(state, dir, id)?;
    match load::<Record>(&lock, &name) {
        Err(Error::Unknown) => publish(&lock, &name, &record),
        Ok(_) => Err(Error::Conflict),
        Err(error) => Err(error),
    }
}

pub(crate) fn publish<T: Stored>(
    lock: &storage::DirectoryLock,
    name: &str,
    record: &T,
) -> Result<()> {
    let dir = lock.folder();
    let entry = Entry {
        digest: digest(&serde_json::json!(record)),
        record,
    };
    let bytes = serde_json::to_vec(&entry).map_err(|_| Error::Storage)?;
    if bytes.len() > T::LIMIT {
        return Err(Error::Storage);
    }
    // A stop before publication leaves no temporary name to block a retry.
    let mut file = File::from(
        openat(
            dir,
            ".",
            OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(io::Error::from)?,
    );
    file.write_all(&bytes)?;
    file.sync_all()?;
    linkat(
        CWD,
        format!("/proc/self/fd/{}", file.as_raw_fd()),
        dir,
        name,
        AtFlags::SYMLINK_FOLLOW,
    )
    .map_err(io::Error::from)?;
    Ok(dir.sync_all()?)
}

/// An intact record of another format needs another version. Only the fields
/// of this exact format are read, and none may be added to it.
pub(crate) fn load<T: Stored>(lock: &storage::DirectoryLock, name: &str) -> Result<T> {
    if let Err(error) = fs::symlink_metadata(lock.path().join(name))
        && error.kind() == io::ErrorKind::NotFound
    {
        return Err(Error::Unknown);
    }
    let bytes = read(lock.folder(), name, MOST.max(T::LIMIT))?;
    let entry: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Error::Damaged)?;
    let record = &entry["record"];
    if entry["digest"] != digest(record) {
        return Err(Error::Damaged);
    }
    if record["format"].as_str().ok_or(Error::Damaged)? != T::FORMAT {
        return Err(Error::Version);
    }
    // The first pass keeps one of two repeated keys and drops padding, so its
    // own text would be shorter. The order of the keys makes no difference.
    let exact = bytes.len() == entry.to_string().len();
    if !exact || bytes.len() > T::LIMIT {
        return Err(Error::Damaged);
    }
    // Read the bytes again to refuse extra fields.
    let entry: Entry<T> = serde_json::from_slice(&bytes).map_err(|_| Error::Damaged)?;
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
