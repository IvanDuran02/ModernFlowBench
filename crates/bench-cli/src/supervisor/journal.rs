use super::*;
use crate::broker::storage;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior::Immediate, params};
use rustix::fs::{RenameFlags, renameat_with};
use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};

const DATABASE: &str = "supervisor.sqlite3";

const SQL: &str = include_str!("v1.sql");
const TABLES: [&str; 8] = [
    "job",
    "image",
    "published",
    "dispatch",
    "usage",
    "capture",
    "stopping",
    "released",
];

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}
impl From<crate::broker::Error> for Error {
    fn from(err: crate::broker::Error) -> Self {
        match err {
            crate::broker::Error::Busy => Self::Busy,
            _ => Self::Storage,
        }
    }
}

fn install(db: &Connection) -> Result<()> {
    db.execute_batch(SQL)?;
    for table in TABLES {
        for action in ["UPDATE", "DELETE"] {
            db.execute_batch(&format!(
                "CREATE TRIGGER {action}_{table} BEFORE {action} ON {table}
                BEGIN SELECT RAISE(ABORT,'append only'); END;"
            ))?;
        }
    }
    Ok(())
}

// Build under a fresh private name. A crash before publication cannot
// poison the final name. Never adopt or unlink a previous staging file.
fn stage(dir: &Path, runner: Id) -> Result<String> {
    let name = format!("bootstrap-{}.new", random_id()?.hex());
    let path = dir.join(&name);
    let file = OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(&path)?;
    let mut db = storage::connect(&path)?;
    let tx = db.transaction_with_behavior(Immediate)?;
    install(&tx)?;
    tx.execute("INSERT INTO runner VALUES(1,?,1)", [runner.hex()])?;
    tx.commit()?;
    drop(db);
    file.sync_all()?;
    Ok(name)
}

impl Supervisor {
    /// The directory is provisioned by the trusted runner outside checkouts.
    /// A single owner coordinates this capacity. Never use alternate roots.
    pub fn create(dir: &Path, runner: Id) -> Result<Self> {
        Self::open(dir, runner, true)
    }
    pub fn resume(dir: &Path, runner: Id) -> Result<Self> {
        Self::open(dir, runner, false)
    }

    fn open(dir: &Path, runner: Id, new: bool) -> Result<Self> {
        let lock = storage::lock(dir)?;
        let root = File::open(dir)?;
        let path = dir.join(DATABASE);
        if new {
            match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(Error::Storage),
            }
            let name = stage(dir, runner)?;
            renameat_with(
                &root,
                name.as_str(),
                &root,
                DATABASE,
                RenameFlags::NOREPLACE,
            )
            .map_err(|_| Error::Storage)?;
            root.sync_all()?;
        }
        let mut db = storage::connect(&path)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let reference = Connection::open_in_memory()?;
        install(&reference)?;
        if version != 1 || storage::schema(&db)? != storage::schema(&reference)? {
            return Err(Error::Version);
        }
        let integrity: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(Error::Storage);
        }
        let tx = db.transaction_with_behavior(Immediate)?;
        let epoch = tx.query_row(
            "UPDATE runner SET epoch=epoch+1 WHERE identity=? RETURNING epoch",
            [runner.hex()],
            |r| r.get(0),
        )?;
        tx.commit()?;
        let mut runner = Self {
            clock: Clock::default(),
            db,
            root,
            runner,
            epoch,
            session: random_id()?,
            boot: Id::of(&std::fs::read("/proc/sys/kernel/random/boot_id")?),
            _lock: lock,
            #[cfg(test)]
            hook: None,
            #[cfg(test)]
            vm_ready: None,
        };
        runner.recover()?;
        Ok(runner)
    }

    pub(super) fn reserve(&mut self, grant: &Grant, live: Capacity) -> Result<Lease> {
        let j = grant.job;
        if grant.session != self.session {
            return Err(Error::Approval);
        }
        let nonce = random_id()?;
        let attempt = j.attempt.hex();
        let key = j.cache.digest().hex();
        let binding = j.binding(self.runner);
        let tx = self.db.transaction_with_behavior(Immediate)?;
        if tx.prepare("SELECT 1 FROM active")?.exists([])? {
            return Err(Error::Busy);
        }
        if tx
            .prepare("SELECT 1 FROM job WHERE attempt=?")?
            .exists([&attempt])?
        {
            return Err(Error::Duplicate);
        }
        if tx.query_row("SELECT count(*) FROM job", [], |r| r.get::<_, i64>(0))? >= 4096 {
            return Err(Error::Storage);
        }
        live.admit(j.limits)?;
        let dependency: Option<Vec<u8>> = tx
            .query_row("SELECT header FROM cache WHERE key=?", [&key], |r| r.get(0))
            .optional()?;
        let warm = dependency.is_some();
        let mut snapshot = j.fixture.snapshot();
        if let Some(header) = dependency {
            if header != snapshot.dependency() {
                return Err(Error::Ownership);
            }
            snapshot = snapshot.with_cached_header(header);
        } else {
            if !grant.provision {
                return Err(Error::Approval);
            }
            if tx.query_row("SELECT count(*) FROM cache", [], |r| r.get::<_, i64>(0))? >= 64 {
                return Err(Error::Storage);
            }
            tx.execute(
                "INSERT INTO cache VALUES(?,?)",
                params![key, snapshot.dependency()],
            )?;
        }
        if self.clock.now() >= j.deadline_boot_ms {
            return Err(Error::Expired);
        }
        let l = j.limits;
        tx.execute(
            "INSERT INTO job VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                attempt,
                nonce.hex(),
                binding.hex(),
                self.epoch,
                self.boot.hex(),
                j.deadline_boot_ms,
                l.cpu_millis,
                l.ram_bytes,
                l.processes,
                l.scratch_bytes,
                l.files,
                key,
                warm
            ],
        )?;
        tx.commit()?;
        Ok(Lease {
            attempt,
            nonce,
            binding,
            warm,
            snapshot,
            held: None,
        })
    }

    pub(super) fn fence(&self, lease: &Lease) -> Result<()> {
        let deadline: i64 = self.db.query_row(
            "SELECT deadline FROM active JOIN runner ON active.epoch=runner.epoch
             WHERE attempt=? AND nonce=? AND binding=? AND boot=? AND active.epoch=?
             AND NOT EXISTS(SELECT 1 FROM stopping WHERE attempt=active.attempt)",
            params![
                lease.attempt,
                lease.nonce.hex(),
                lease.binding.hex(),
                self.boot.hex(),
                self.epoch
            ],
            |r| r.get(0),
        )?;
        if self.clock.now() >= deadline {
            return Err(Error::Expired);
        }
        Ok(())
    }

    /// Restart never reissues a dispatch or turns partial evidence into success.
    pub fn recover(&mut self) -> Result<()> {
        let pending: Option<String> = self
            .db
            .query_row("SELECT attempt FROM active", [], |r| r.get(0))
            .optional()?;
        if let Some(attempt) = pending {
            self.release(&attempt, None, None)?;
        }
        self.ensure_empty()
    }

    pub(super) fn release(
        &self,
        attempt: &str,
        receipt: Option<Id>,
        held: Option<File>,
    ) -> Result<()> {
        if !self
            .db
            .prepare("SELECT 1 FROM active WHERE attempt=?")?
            .exists([attempt])?
        {
            return Err(Error::Ownership);
        }
        // Directory ownership alone cannot prove that an independently
        // supervised runtime stopped. Never record stop intent while busy.
        let stopping = self
            .db
            .prepare("SELECT 1 FROM stopping WHERE attempt=?")?
            .exists([attempt])?;
        let locked = if let Some(file) = held {
            // Local execution never handed this description to a runtime.
            // Revalidate the published name before committing stop intent.
            self.verify_image(attempt, false)?.ok_or(Error::Ownership)?;
            Some(file)
        } else {
            self.claim_image(attempt, stopping)?
        };
        if !stopping {
            self.db
                .execute("INSERT INTO stopping VALUES(?)", [attempt])?;
            self.point("stopping");
        }
        self.remove_image(attempt, locked.as_ref())?;
        drop(locked);
        self.point("removed");
        // Cleanup is mandatory even when the clock expires during teardown.
        let deadline: i64 =
            self.db
                .query_row("SELECT deadline FROM job WHERE attempt=?", [attempt], |r| {
                    r.get(0)
                })?;
        let expired = receipt.is_some() && self.clock.now() >= deadline;
        let receipt = receipt.filter(|_| !expired);
        let reason = if receipt.is_some() {
            "finished"
        } else {
            "abandoned"
        };
        self.db.execute(
            "INSERT INTO released VALUES(?,?,?)",
            params![attempt, receipt.map(Id::hex), reason],
        )?;
        self.point("released");
        if expired {
            return Err(Error::Expired);
        }
        Ok(())
    }

    pub fn status(&self, attempt: Id) -> Result<Option<Status>> {
        Ok(self
            .db
            .query_row(
                "SELECT released.reason FROM job LEFT JOIN released USING(attempt) WHERE attempt=?",
                [attempt.hex()],
                |r| {
                    let state: Option<String> = r.get(0)?;
                    Ok(match state.as_deref() {
                        Some("finished") => Status::Finished,
                        Some(_) => Status::Abandoned,
                        None => Status::Held,
                    })
                },
            )
            .optional()?)
    }
}

#[test]
fn interrupted_bootstrap_preserves_staging_and_allows_fresh_create() {
    let dir = crate::broker::tests::Scratch::new();
    let runner = Id::of(b"lab");
    let name = stage(&dir.0, runner).unwrap();
    assert!(!dir.0.join(DATABASE).exists());
    let staged = dir.0.join(name);
    let bytes = std::fs::read(&staged).unwrap();
    let s = Supervisor::create(&dir.0, runner).unwrap();
    assert_eq!(
        s.db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
    drop(s);
    assert_eq!(
        Supervisor::create(&dir.0, runner).err(),
        Some(Error::Storage)
    );
    Supervisor::resume(&dir.0, runner).unwrap();
    assert_eq!(std::fs::read(staged).unwrap(), bytes);
}
