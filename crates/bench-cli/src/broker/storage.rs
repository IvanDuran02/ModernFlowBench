//! One coordinator owns a protected local directory. The directory lock
//! spans external calls, but a SQLite write transaction never does.
use super::{Error, Id, Result};
use modernflowbench_core::suite::MAX_JSON;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, limits::Limit};
use rustix::fs::{FlockOperation, Mode, OFlags, ResolveFlags, flock, openat2};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};

pub(super) const V1: &str = include_str!("v1.sql");
const V2: &str = include_str!("v2.sql");
const V3: &str = include_str!("v3.sql");
const NAME: &str = "runner.sqlite3";
/// The largest document of a suite with its digest and what SQLite adds to a
/// row. No query reads more than that from a damaged file, not even its schema.
pub(crate) const MAX_ROW: i32 = MAX_JSON as i32 + 1024;

pub(super) struct Store {
    pub db: Connection,
    pub epoch: i64,
    pub boot: String,
    pub subscriptions: bool,
    // Drop after SQLite has closed.
    _lock: DirectoryLock,
}

pub(crate) struct DirectoryLock {
    handle: File,
    owner: u32,
}

impl DirectoryLock {
    /// Fails with `WouldBlock` while someone else has locked this folder.
    pub(crate) fn new(handle: File) -> io::Result<Self> {
        Self::take(handle, FlockOperation::NonBlockingLockExclusive)
    }
    /// Several owners can share a folder. Nobody can lock it alone meanwhile.
    pub(crate) fn shared(handle: File) -> io::Result<Self> {
        Self::take(handle, FlockOperation::NonBlockingLockShared)
    }
    fn take(handle: File, operation: FlockOperation) -> io::Result<Self> {
        flock(&handle, operation)?;
        let owner = std::process::id();
        Ok(Self { handle, owner })
    }
    /// Leads to the locked folder itself, even after it was renamed. Works in
    /// this process only, and only while the lock exists.
    pub(crate) fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.handle.as_raw_fd()).into()
    }
    pub(crate) fn folder(&self) -> &File {
        &self.handle
    }
}

/// Whether `path` leads to this open file or folder. Links are not followed.
pub(crate) fn is_at(handle: &File, path: &Path) -> bool {
    let id = |meta: fs::Metadata| (meta.dev(), meta.ino());
    let found = fs::symlink_metadata(path).map(id);
    found.is_ok_and(|found| handle.metadata().map(id).is_ok_and(|id| id == found))
}

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        // Concurrent process creation can duplicate the descriptor until exec.
        // Release the flock explicitly on every owner exit path, including
        // failed migration. An inherited copy must never unlock its parent.
        if self.owner == std::process::id() {
            let _ = flock(&self.handle, FlockOperation::Unlock);
        }
    }
}

pub(crate) fn protected(dir: &Path) -> Result<File> {
    let uid = rustix::process::geteuid().as_raw();
    if !dir.is_absolute() || dir.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Storage);
    }
    for path in dir.ancestors() {
        let m = fs::symlink_metadata(path)?;
        if !m.is_dir()
            || (m.uid() != 0 && m.uid() != uid)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
            || (path == dir && (m.uid() != uid || m.mode() & 0o077 != 0))
        {
            return Err(Error::Storage);
        }
    }
    Ok(File::open(dir)?)
}

pub(crate) fn lock(dir: &Path) -> Result<DirectoryLock> {
    DirectoryLock::new(protected(dir)?).map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock => Error::Busy,
        _ => Error::Storage,
    })
}

/// SQLite opens the files next to a database without looking at them first. It
/// would write through a hard link or a mount into another file, and wait for a
/// FIFO.
pub(crate) fn private(dir: &File, database: impl AsRef<OsStr>) -> Result<()> {
    // This looks at a file without opening it.
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let mut name = database.as_ref().to_owned();
        name.push(suffix);
        let file = openat2(dir, name, flags, Mode::empty(), ResolveFlags::NO_XDEV);
        let meta = match file.map_err(io::Error::from) {
            Err(error) if !suffix.is_empty() && error.kind() == io::ErrorKind::NotFound => continue,
            file => File::from(file?).metadata()?,
        };
        // A concurrent commit can unlink the journal between openat2 and stat.
        if disappeared(suffix, &meta) {
            continue;
        }
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.mode() & 0o077 != 0
            || meta.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(Error::Storage);
        }
    }
    Ok(())
}

fn disappeared(suffix: &str, meta: &fs::Metadata) -> bool {
    !suffix.is_empty() && meta.nlink() == 0
}

pub(crate) fn connect(path: &Path) -> Result<Connection> {
    connect_with_retry(path, None)
}

pub(crate) fn connect_with_retry(
    path: &Path,
    retry: Option<fn(i32) -> bool>,
) -> Result<Connection> {
    let (dir, name) = path.parent().zip(path.file_name()).ok_or(Error::Storage)?;
    private(&File::open(dir)?, name)?;
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    if retry.is_some() {
        db.busy_handler(retry)?;
    }
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_ROW)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;
        PRAGMA recursive_triggers=ON; PRAGMA synchronous=EXTRA; PRAGMA temp_store=MEMORY;",
    )?;
    let valid: bool = db.query_row(
        "SELECT (SELECT * FROM pragma_foreign_keys)=1
        AND (SELECT * FROM pragma_recursive_triggers)=1 AND (SELECT * FROM pragma_synchronous)=3
        AND (SELECT * FROM pragma_journal_mode)='delete'",
        [],
        |r| r.get(0),
    )?;
    if !valid {
        return Err(Error::Storage);
    }
    Ok(db)
}

/// Open a database that has exactly the supplied schema and version.
pub(crate) fn database(path: &Path, expected: &str) -> Result<Connection> {
    let db = connect(path)?;
    let reference = Connection::open_in_memory()?;
    reference.execute_batch(expected)?;
    let required: i64 = reference.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != required || schema(&db)? != schema(&reference)? {
        return Err(Error::Version);
    }
    Ok(db)
}

/// Whether nobody has written anything to this database yet.
pub(crate) fn empty(db: &Connection) -> Result<bool> {
    let sql = "SELECT (SELECT * FROM pragma_user_version)=0
        AND NOT EXISTS(SELECT 1 FROM sqlite_schema)";
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

pub(crate) fn schema(db: &Connection) -> Result<String> {
    Ok(db.query_row(
        "SELECT coalesce(group_concat(sql,char(10)),'') FROM
        (SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name)",
        [],
        |r| r.get(0),
    )?)
}

fn verify(db: &Connection, version: i64) -> Result<()> {
    let actual: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if actual != version {
        return Err(Error::Version);
    }
    let reference = Connection::open_in_memory()?;
    reference.execute_batch(V1)?;
    if version >= 2 {
        reference.execute_batch(V2)?;
    }
    if version == 3 {
        reference.execute_batch(V3)?;
    }
    if schema(&reference)? != schema(db)? {
        return Err(Error::Version);
    }
    let ok: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if ok != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Error::Storage);
    }
    Ok(())
}

// v1 was an unpublished design. Only an empty, intact bootstrap can migrate.
// Never rewrite an existing ledger in place or silently initialize on resume.
fn install(dir: &Path, runner: Id, migration: bool) -> Result<()> {
    let path = dir.join(NAME);
    let tmp = dir.join("runner.new");
    let source = if migration {
        let db = connect(&path)?;
        verify(&db, 1)?;
        let empty: bool = db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM coordinator)
            AND NOT EXISTS(SELECT 1 FROM lease) AND NOT EXISTS(SELECT 1 FROM pool)",
            [],
            |r| r.get(0),
        )?;
        if !empty {
            return Err(Error::Version);
        }
        drop(db);
        if path.metadata()?.len() > 1 << 20 {
            return Err(Error::Storage);
        }
        Some(fs::read(&path)?)
    } else {
        if path.try_exists()? {
            return Err(Error::Storage);
        }
        None
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        if let Some(bytes) = source.as_deref() {
            file.write_all(bytes)?;
        }
        let mut db = connect(&tmp)?;
        if !migration {
            db.execute_batch(V1)?;
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        tx.execute_batch(V2)?;
        tx.execute_batch(V3)?;
        tx.execute(
            "INSERT INTO coordinator VALUES (1,?,1,?)",
            (runner.hex(), source.as_deref().map(|v| Id::of(v).hex())),
        )?;
        tx.commit()?;
        verify(&db, 3)?;
        drop(db);
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(super) enum Access {
    New,
    Resume,
    Migrate,
}

impl Store {
    pub(super) fn start(dir: &Path, runner: Id, access: Access) -> Result<Self> {
        let handle = lock(dir)?;
        match access {
            Access::New => install(dir, runner, false)?,
            Access::Migrate => install(dir, runner, true)?,
            Access::Resume => (),
        }
        let mut db = connect(&dir.join(NAME))?;
        let version = db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        if !matches!(version, 2 | 3) {
            return Err(Error::Version);
        }
        verify(&db, version)?;
        let boot = Id::of(&fs::read("/proc/sys/kernel/random/boot_id")?).hex();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let epoch: i64 = tx.query_row(
            "UPDATE coordinator SET epoch=epoch+1 WHERE runner=? RETURNING epoch",
            [runner.hex()],
            |r| r.get(0),
        )?;
        tx.execute("UPDATE lease SET revoked=1 WHERE revoked=0", [])?;
        tx.execute(
            "UPDATE claim SET release_proof='recovered' WHERE release_proof IS NULL
            AND NOT EXISTS(SELECT 1 FROM unresolved WHERE lease_id=claim.lease_id)",
            [],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            epoch,
            boot,
            subscriptions: version == 3,
            _lock: handle,
        })
    }
}

#[test]
fn lock_ends_with_guard_even_if_a_child_still_holds_a_descriptor() {
    let dir = super::tests::Scratch::new();
    let owner = lock(&dir.0).unwrap();
    // Model an unrelated concurrent spawn between fork and close-on-exec.
    let inherited = owner.handle.try_clone().unwrap();
    assert!(matches!(lock(&dir.0), Err(Error::Busy)));
    drop(owner);
    let successor = lock(&dir.0).unwrap();
    drop(inherited);
    assert!(matches!(lock(&dir.0), Err(Error::Busy)));
    drop(successor);
}

#[test]
fn a_disappearing_rollback_journal_is_harmless() {
    let dir = super::tests::Scratch::new();
    let folder = protected(&dir.0).unwrap();
    let create = |name| {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.0.join(name))
            .unwrap()
    };
    create(NAME);
    let journal = "runner.sqlite3-journal";
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..2000 {
                create(journal);
                fs::remove_file(dir.0.join(journal)).unwrap();
            }
        });
        for _ in 0..2000 {
            private(&folder, NAME).unwrap();
        }
    });
    let file = create(journal);
    fs::remove_file(dir.0.join(journal)).unwrap();
    let meta = file.metadata().unwrap();
    assert!(disappeared("-journal", &meta));
    assert!(!disappeared("", &meta));
    fs::remove_file(dir.0.join(NAME)).unwrap();
    assert_eq!(private(&folder, NAME), Err(Error::Storage));
}
