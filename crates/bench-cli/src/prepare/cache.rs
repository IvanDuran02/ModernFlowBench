//! Disposable per-trust-scope copies. An active build owns all of its bytes
//! in a Tree and never holds a lease on an evictable database row.
use super::{Error, Proposal, Result, packages::complete};
use crate::{
    broker::{
        self, Id,
        storage::{self, DirectoryLock},
    },
    suite,
    supervisor::CacheKey,
};
use modernflowbench_core::suite::{File, Tree, prepared::Record};
use rusqlite::{Connection, params};
use std::{
    collections::BTreeMap,
    fs::{DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    time::SystemTime,
};

const SCHEMA: &str = "
PRAGMA auto_vacuum=FULL;
PRAGMA user_version=1;
CREATE TABLE archives(
    bundle TEXT NOT NULL, file TEXT NOT NULL, body BLOB NOT NULL,
    saved INTEGER NOT NULL, used INTEGER NOT NULL, tick INTEGER NOT NULL,
    PRIMARY KEY(bundle,file)
) STRICT;";

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub bytes: u64,
    pub entries: u32,
    pub idle_seconds: u32,
}

#[derive(Debug)]
pub struct Usage {
    pub bytes: u64,
    pub entries: u32,
    pub database_bytes: u64,
}

pub struct Cache {
    db: Connection,
    _lock: DirectoryLock,
    trust: Id,
    budget: Budget,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl From<rusqlite::types::FromSqlError> for Error {
    fn from(_: rusqlite::types::FromSqlError) -> Self {
        Self::Storage
    }
}

fn now() -> Result<u64> {
    Ok(SystemTime::UNIX_EPOCH
        .elapsed()
        .map_err(|_| Error::Storage)?
        .as_secs())
}

/// Say whose folder this is, before anything else is in it. So a command that
/// ends at any moment leaves nothing that the next one cannot tell from the
/// folder of somebody else.
fn mark(dir: &Path, lock: &DirectoryLock, trust: &Id) -> Result<()> {
    let owner = format!("ModernFlowBench packages 1 {}\n", trust.hex());
    let found = suite::read(lock.folder(), "owner", 128);
    if found.as_deref() == Some(owner.as_bytes()) {
        return Ok(());
    }
    let names = dir.read_dir().map_err(|_| Error::Storage)?;
    let names: std::io::Result<Vec<_>> = names.map(|entry| Ok(entry?.file_name())).collect();
    let begun = match names.map_err(|_| Error::Storage)?.as_slice() {
        [] => true,
        // Only the start of the same text.
        [name] if name == "owner" => found.is_some_and(|text| owner.as_bytes().starts_with(&text)),
        _ => false,
    };
    if !begun {
        return Err(Error::CacheOwner);
    }
    let mut new = OpenOptions::new();
    new.write(true).create(true).truncate(true).mode(0o600);
    let mut file = new.open(dir.join("owner")).map_err(|_| Error::Storage)?;
    point(2)?;
    file.write_all(owner.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| lock.folder().sync_all())
        .map_err(|_| Error::Storage)?;
    point(3)
}

#[cfg(test)]
thread_local! {
    /// Where the next creation ends, as if somebody had killed the command.
    pub(super) static END: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

fn point(_step: u8) -> Result<()> {
    #[cfg(test)]
    if END.get() == _step {
        return Err(Error::Storage);
    }
    Ok(())
}

impl Cache {
    /// The caller chooses a dedicated, private folder outside the project.
    /// A cache belonging to a different trust scope must never be trimmed.
    pub fn open(dir: &Path, trust: Id, budget: Budget) -> Result<Self> {
        if budget.bytes > i64::MAX as u64 || budget.idle_seconds == 0 {
            return Err(Error::Limit("cache policy"));
        }
        match DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(_) => return Err(Error::Storage),
        }
        let lock = storage::lock(dir).map_err(|error| match error {
            broker::Error::Busy => Error::Busy,
            _ => Error::Storage,
        })?;
        point(1)?;
        mark(dir, &lock, &trust)?;
        let path = dir.join("packages.sqlite3");
        let mut new = OpenOptions::new();
        match new.write(true).create_new(true).mode(0o600).open(&path) {
            Ok(_) => point(4)?,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(_) => return Err(Error::Storage),
        }
        let mut db = storage::connect(&path).map_err(|_| Error::Storage)?;
        if storage::empty(&db).map_err(|_| Error::Storage)? {
            let tx = db.transaction()?;
            tx.execute_batch(SCHEMA)?;
            point(5)?;
            tx.commit()?;
        }
        drop(db);
        let db = storage::database(&path, SCHEMA).map_err(|_| Error::Storage)?;
        let cache = Self {
            db,
            _lock: lock,
            trust,
            budget,
        };
        cache.trim(now()?)?;
        Ok(cache)
    }

    pub fn usage(&self) -> Result<Usage> {
        self.trim(now()?)?;
        Ok(self.db.query_row(
            "SELECT coalesce(sum(length(body)),0),count(*),
             (SELECT page_count FROM pragma_page_count)*(SELECT page_size FROM pragma_page_size)
             FROM archives",
            [],
            |r| {
                Ok(Usage {
                    bytes: r.get(0)?,
                    entries: r.get(1)?,
                    database_bytes: r.get(2)?,
                })
            },
        )?)
    }

    fn fits(&self, entries: usize, bytes: u64) -> Result<()> {
        if entries > self.budget.entries as usize {
            return Err(Error::Limit("cache entries"));
        }
        if bytes > self.budget.bytes {
            return Err(Error::Limit("cache bytes"));
        }
        Ok(())
    }

    /// No checkout or arm identity. The recipe names the exact archives.
    pub(super) fn key(&self, r: &Record) -> String {
        let key = CacheKey {
            trust: self.trust,
            recipe: Id::bind((&r.recipe, &r.driver_digest, &r.limits)),
            platform: Id::bind(&r.platform),
            toolchain: Id::bind(&r.tools),
        };
        Id::bind(("cargo-archives-1", key, &r.lockfiles)).hex()
    }

    /// When a set for this build was stored, in seconds. This reads no archive.
    pub fn saved(&self, record: &Record) -> Result<Option<u64>> {
        Ok(self.db.query_row(
            "SELECT min(saved) FROM archives WHERE bundle=?1",
            [&self.key(record)],
            |r| r.get(0),
        )?)
    }

    /// The archives of this build and when they were stored. They still have to
    /// be exactly those that Cargo.lock names. A set that is not is as good as
    /// gone, and the next [`Cache::save`] replaces it. The result stays valid
    /// even if the stored set is removed.
    pub fn restore(&mut self, record: &Record) -> Result<Option<(Tree, u64)>> {
        let key = self.key(record);
        let time = now()?;
        self.trim(time)?;
        let Some(saved) = self.saved(record)? else {
            return Ok(None);
        };
        let mut files = BTreeMap::new();
        let mut rows = self
            .db
            .prepare("SELECT file,body FROM archives WHERE bundle=?1")?;
        let mut rows = rows.query([&key])?;
        while let Some(row) = rows.next()? {
            files.insert(row.get(0)?, File::new(false, row.get_ref(1)?.as_blob()?));
        }
        drop(rows);
        let Some(tree) = complete(record, files) else {
            return Ok(None);
        };
        self.db.execute(
            "UPDATE archives SET used=?1,tick=(SELECT max(tick)+1 FROM archives) WHERE bundle=?2",
            params![time, key],
        )?;
        Ok(Some((tree, saved)))
    }

    /// Store the archives of this build, all or none of them.
    pub fn save(&mut self, proposal: &Proposal) -> Result<()> {
        let files = proposal.start.home.files();
        let bytes = files.values().map(|file| file.bytes().len() as u64).sum();
        self.fits(files.len(), bytes)?;
        let time = now()?;
        let key = self.key(proposal.review());
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM archives WHERE bundle=?1", [&key])?;
        let tick: i64 = tx.query_row("SELECT coalesce(max(tick),0)+1 FROM archives", [], |r| {
            r.get(0)
        })?;
        for (name, file) in files {
            tx.execute(
                "INSERT INTO archives VALUES(?1,?2,?3,?4,?4,?5)",
                params![key, name, file.bytes(), time, tick],
            )?;
        }
        trim(&tx, self.budget, time)?;
        tx.commit()?;
        Ok(())
    }

    fn trim(&self, time: u64) -> Result<()> {
        trim(&self.db, self.budget, time)
    }

    /// As if the disk had room for only so many more pages.
    #[cfg(test)]
    pub(super) fn fill(&self, more: u32) {
        let pages = |r: &rusqlite::Row<'_>| r.get::<_, u32>(0);
        let used = self.db.query_row("PRAGMA page_count", [], pages).unwrap();
        let set = format!("PRAGMA max_page_count={}", used + more);
        self.db.query_row(&set, [], pages).unwrap();
    }
}

fn trim(db: &Connection, budget: Budget, time: u64) -> Result<()> {
    db.execute(
        "DELETE FROM archives WHERE used+?1<=?2",
        params![budget.idle_seconds, time],
    )?;
    // A tick identifies one complete bundle, even on same-second hits.
    // The window includes every peer with the same tick, so no partial
    // bundle survives. Count actual BLOB lengths, never caller estimates.
    db.execute(
        "WITH recent AS (
            SELECT bundle, count(*) OVER w AS n, sum(length(body)) OVER w AS bytes
            FROM archives WINDOW w AS (ORDER BY tick DESC)
         ) DELETE FROM archives WHERE bundle IN
         (SELECT bundle FROM recent WHERE n>?1 OR bytes>?2)",
        params![budget.entries, budget.bytes],
    )?;
    Ok(())
}
