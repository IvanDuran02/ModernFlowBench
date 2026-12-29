//! Disposable per-trust-scope copies. An active build owns all of its bytes
//! in a Tree and never holds a lease on an evictable database row.
use super::{Error, Proposal, Result, packages::verified, rust};
use crate::{
    broker::{
        Id,
        storage::{self, DirectoryLock},
    },
    suite,
    supervisor::CacheKey,
};
use modernflowbench_core::suite::{MAX_BYTES, Tree};
use rusqlite::{Connection, params};
use std::{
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
    used INTEGER NOT NULL, tick INTEGER NOT NULL,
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

fn now() -> Result<u64> {
    Ok(SystemTime::UNIX_EPOCH
        .elapsed()
        .map_err(|_| Error::Storage)?
        .as_secs())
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
        let lock = storage::lock(dir).map_err(|_| Error::Storage)?;
        let path = dir.join("packages.sqlite3");
        let owner = format!("ModernFlowBench packages 1 {}\n", trust.hex());
        // A failed first lock can leave an empty directory. Retry only
        // after checking ownership and taking the lock, never over data.
        if dir.read_dir().map_err(|_| Error::Storage)?.next().is_none() {
            let mut new = OpenOptions::new();
            new.write(true).create_new(true).mode(0o600);
            new.open(&path).map_err(|_| Error::Storage)?;
            storage::connect(&path)
                .map_err(|_| Error::Storage)?
                .execute_batch(SCHEMA)?;
            new.open(dir.join("owner"))
                .and_then(|mut f| f.write_all(owner.as_bytes()))
                .map_err(|_| Error::Storage)?;
        } else if suite::read(lock.folder(), "owner", 128).as_deref() != Some(owner.as_bytes()) {
            return Err(Error::CacheOwner);
        }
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

    pub(super) fn fits(&self, entries: usize, bytes: u64) -> Result<()> {
        if entries > self.budget.entries as usize {
            return Err(Error::Limit("cache entries"));
        }
        if bytes > self.budget.bytes.min(MAX_BYTES as u64) {
            return Err(Error::Limit("cache bytes"));
        }
        Ok(())
    }

    // No checkout or arm identity. The exact lockfiles bind the dependency closure.
    pub(super) fn key(&self, proposal: &Proposal) -> String {
        let r = proposal.review();
        let key = CacheKey {
            trust: self.trust,
            recipe: Id::bind((&r.recipe, &r.driver_digest, &r.limits)),
            platform: Id::bind(&r.platform),
            toolchain: Id::bind(&r.tools),
        };
        Id::bind(("cargo-archives-1", key, &r.lockfiles)).hex()
    }

    /// Return false on a miss. Never consult a package source or silently
    /// replace damaged data. Every package must still match the lockfile.
    pub fn restore(&mut self, proposal: &mut Proposal) -> Result<bool> {
        let packages = rust::packages(proposal)?;
        let key = self.key(proposal);
        let time = now()?;
        self.trim(time)?;
        let count: usize = self.db.query_row(
            "SELECT count(*) FROM archives WHERE bundle=?1",
            [&key],
            |r| r.get(0),
        )?;
        if count == 0 {
            return Ok(false);
        }
        if count != packages.len() {
            return Err(Error::Storage);
        }
        let tree = verified(&packages, |name, _| {
            Ok(self.db.query_row(
                "SELECT body FROM archives WHERE bundle=?1 AND file=?2",
                [&key, name],
                |r| r.get(0),
            )?)
        })?;
        self.db.execute(
            "UPDATE archives SET used=?1,tick=(SELECT max(tick)+1 FROM archives) WHERE bundle=?2",
            params![time, key],
        )?;
        proposal.attach(tree)?;
        Ok(true)
    }

    pub(super) fn save(&mut self, proposal: &Proposal, tree: &Tree) -> Result<()> {
        let time = now()?;
        let key = self.key(proposal);
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM archives WHERE bundle=?1", [&key])?;
        let tick: i64 = tx.query_row("SELECT coalesce(max(tick),0)+1 FROM archives", [], |r| {
            r.get(0)
        })?;
        for (name, file) in tree.files() {
            tx.execute(
                "INSERT INTO archives VALUES(?1,?2,?3,?4,?5)",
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
