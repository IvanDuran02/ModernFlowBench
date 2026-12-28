//! Import folders, private storage and working copies for authored suites.
//! Library only: no command can run a suite or plan yet.
use crate::broker::{
    self,
    storage::{self, DirectoryLock, connect, schema},
};
use modernflowbench_core::suite::{
    Cases, Environment, Locked, MAX_BLOB, MAX_JSON, Namespace, Objects, Refusal, Start, Suite, Tree,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    cell::Cell,
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    marker::PhantomData,
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

const NAME: &str = "suites.sqlite3";
const V1: &str = include_str!("v1.sql");

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Refused(Refusal),
    /// The folder or database is missing, unsafe or damaged.
    Storage,
    /// This folder already has a store. Open it instead.
    Exists,
    /// The database was written by an unsupported version, or changed since.
    Version,
    /// Another process is using this store.
    Busy,
    /// No suite or plan with this digest was saved here.
    Unknown,
}
pub type Result<T> = std::result::Result<T, Error>;

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl From<broker::Error> for Error {
    fn from(error: broker::Error) -> Self {
        match error {
            broker::Error::Busy => Self::Busy,
            _ => Self::Storage,
        }
    }
}

/// Import `cases.json` and `blobs/<sha256>` from an authored folder. Links and
/// special files are refused, and nothing in the folder is executed.
pub fn import(environment: Environment, folder: &Path) -> Result<Cases> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let root = openat2(CWD, folder, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS);
    let root = root.map_err(io::Error::from)?;
    let manifest = read(&root, "cases.json", MAX_JSON).ok_or(Error::Storage)?;
    let blob = |id: &str| read(&root, &format!("blobs/{id}"), MAX_BLOB);
    Ok(environment.import(&manifest, blob)?)
}

fn read(root: impl AsFd, path: &str, max: usize) -> Option<Vec<u8>> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let inside = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    let handle = File::from(openat2(root, path, flags, Mode::empty(), inside).ok()?);
    let meta = handle.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > max as u64 {
        return None;
    }
    // Reopen the checked inode, so that a FIFO can never take its place.
    let file = File::open(format!("/proc/self/fd/{}", handle.as_raw_fd())).ok()?;
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= max).then_some(bytes)
}

/// Frozen suites and locked plans in a private folder with one owner.
pub struct Store {
    db: Connection,
    copies: PathBuf,
    next: Cell<u64>,
    // Drop after SQLite has closed.
    _lock: DirectoryLock,
}

impl Store {
    /// Set up a store in an existing folder that only this user can access.
    /// Everything that is already in the folder stays as it is.
    pub fn create(dir: &Path) -> Result<Self> {
        let lock = storage::lock(dir)?;
        if dir.join(NAME).symlink_metadata().is_ok() {
            return Err(Error::Exists);
        }
        let mut token = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut token)?;
        let token: String = token.iter().map(|b| format!("{b:02x}")).collect();
        let new = dir.join(format!("suites-{token}.new"));
        let mut options = OpenOptions::new();
        let options = options.write(true).create_new(true).mode(0o600);
        let file = options.open(&new)?;
        if let Err(error) = install(dir, &new, &file, &token) {
            let _ = fs::remove_file(&new);
            return Err(error);
        }
        Self::load(dir, lock)
    }

    /// Open a store that [`Store::create`] set up. Only trial files that a
    /// crash left in it are deleted, and nothing before the store is verified.
    pub fn open(dir: &Path) -> Result<Self> {
        Self::load(dir, storage::lock(dir)?)
    }

    fn load(dir: &Path, lock: DirectoryLock) -> Result<Self> {
        let db = connect(&dir.join(NAME))?;
        let reference = Connection::open_in_memory()?;
        reference.execute_batch(V1)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != 1 || schema(&db)? != schema(&reference)? {
            return Err(Error::Version);
        }
        let token: String = db.query_row("SELECT token FROM store", [], |r| r.get(0))?;
        let token = Namespace::try_from(token).map_err(|_| Error::Storage)?;
        let copies = dir.join(format!("copies-{}", &*token));
        clear(&copies)?;
        folder(&copies)?;
        Ok(Self {
            db,
            copies,
            next: Cell::new(0),
            _lock: lock,
        })
    }

    pub fn save_suite(&mut self, suite: &Suite) -> Result<()> {
        self.save("suite", suite.digest(), suite.objects())
    }
    pub fn save_plan(&mut self, plan: &Locked) -> Result<()> {
        self.save("plan", plan.draft().digest(), &plan.objects())
    }
    fn save(&mut self, kind: &str, id: &str, objects: &Objects) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Existing rows are never replaced. Saving is only complete if they are
        // right, so damage is reported now and not when someone needs the plan.
        {
            let mut insert = tx.prepare("INSERT INTO object VALUES(?,?) ON CONFLICT DO NOTHING")?;
            let mut same = tx.prepare("SELECT 1 FROM object WHERE id=? AND bytes=?")?;
            for (id, bytes) in objects.iter() {
                if insert.execute(params![id, bytes])? == 0 && !same.exists(params![id, bytes])? {
                    return Err(Error::Storage);
                }
            }
        }
        let insert = "INSERT INTO root VALUES(?,?) ON CONFLICT DO NOTHING";
        tx.execute(insert, [id, kind])?;
        if !known(&tx, kind, id)? {
            return Err(Error::Storage);
        }
        Ok(tx.commit()?)
    }

    /// Rebuild a saved suite. Every byte is checked against `digest`.
    pub fn suite(&self, digest: &str) -> Result<Suite> {
        if !known(&self.db, "suite", digest)? {
            return Err(Error::Unknown);
        }
        Ok(Suite::reopen(digest, |id| self.object(id))?)
    }
    /// Rebuild a saved plan. Every byte is checked against `digest`.
    pub fn plan(&self, digest: &str) -> Result<Locked> {
        if !known(&self.db, "plan", digest)? {
            return Err(Error::Unknown);
        }
        Ok(Locked::reopen(digest, |id| self.object(id))?)
    }
    fn object(&self, id: &str) -> Option<Vec<u8>> {
        let sql = "SELECT bytes FROM object WHERE id=?";
        let row = self.db.query_row(sql, [id], |row| row.get(0));
        row.optional().ok().flatten()
    }

    /// Write a separate, writable copy of what an arm starts with. Nothing in
    /// it is shared with the store or with another copy.
    pub fn copy(&self, start: &Start) -> Result<TrialFiles<'_>> {
        let n = self.next.replace(self.next.get() + 1);
        let path = self.copies.join(n.to_string());
        folder(&path)?;
        // Dropping `copy` on an error deletes whatever was written.
        let copy = TrialFiles {
            path,
            store: PhantomData,
        };
        write(&copy.source(), &start.source)?;
        write(&copy.home(), &start.home)?;
        Ok(copy)
    }
}

fn known(db: &Connection, kind: &str, digest: &str) -> Result<bool> {
    let sql = "SELECT 1 FROM root WHERE id=? AND kind=?";
    Ok(db.prepare(sql)?.exists([digest, kind])?)
}

/// Fill the new database, then put it in place in one step.
fn install(dir: &Path, new: &Path, file: &File, token: &str) -> Result<()> {
    let db = connect(new)?;
    db.execute_batch(V1)?;
    db.execute("INSERT INTO store VALUES(1,?)", [token])?;
    drop(db);
    file.sync_all()?;
    fs::rename(new, dir.join(NAME))?;
    Ok(File::open(dir)?.sync_all()?)
}

fn folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

/// Delete a folder, including read-only folders that a trial left in it.
fn clear(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            unlock(path)?;
            fs::remove_dir_all(path)
        }
        result => result,
    }
}

fn unlock(path: &Path) -> io::Result<()> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Ok(folder) = openat2(CWD, path, flags, Mode::empty(), ResolveFlags::empty()) else {
        // Links and files need no permission of their own to be deleted.
        return Ok(());
    };
    let handle = format!("/proc/self/fd/{}", folder.as_raw_fd());
    fs::set_permissions(handle, Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(path)? {
        unlock(&entry?.path())?;
    }
    Ok(())
}

/// Tree paths cannot leave `root`, and `create_new` never follows a link.
fn write(root: &Path, tree: &Tree) -> io::Result<()> {
    let mut folders = DirBuilder::new();
    folders.mode(0o700).recursive(true).create(root)?;
    for (path, file) in tree.files() {
        let path = root.join(path);
        folders.create(path.parent().unwrap_or(root))?;
        let mode = if file.exec() { 0o700 } else { 0o600 };
        let mut options = OpenOptions::new();
        let mut target = options.write(true).create_new(true).mode(mode).open(path)?;
        target.write_all(file.bytes())?;
    }
    Ok(())
}

/// Files for one trial. They are deleted when this is dropped.
pub struct TrialFiles<'a> {
    path: PathBuf,
    // The lock of the store has to outlive its copies.
    store: PhantomData<&'a Store>,
}

impl TrialFiles<'_> {
    #[must_use]
    pub fn source(&self) -> PathBuf {
        self.path.join("source")
    }
    #[must_use]
    pub fn home(&self) -> PathBuf {
        self.path.join("home")
    }
}
impl Drop for TrialFiles<'_> {
    fn drop(&mut self) {
        // The next owner of the store deletes anything that remains.
        let _ = clear(&self.path);
    }
}

#[cfg(test)]
mod lab;
#[cfg(test)]
mod tests;
