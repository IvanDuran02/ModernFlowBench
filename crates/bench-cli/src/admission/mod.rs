//! Concurrent admission for trusted controllers on one Linux computer.
mod computer;
mod output;
mod staging;
pub(crate) mod worker;
pub use output::{Capture, Output};
pub use staging::Usage;
pub use worker::Observation;
#[cfg(test)]
pub(crate) mod tests;

use crate::broker::{
    self, Id,
    storage::{self, DirectoryLock},
};
use crate::supervisor::{Clock, Limits, Pool, Pressure};
pub use computer::free;
use computer::{Computer, normalized};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior::Immediate, params,
};
use rustix::fs::{self as linux, AtFlags, CWD, Mode, OFlags, RenameFlags};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const DATABASE: &str = "pool.sqlite3";
const DAY: i64 = modernflowbench_core::suite::MAX_LEASE_SECONDS as i64 * 1000;
type Result<T> = std::result::Result<T, Error>;
pub type Levels = [(Pool, Pressure); 5];

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Busy,
    Storage,
    /// Preserve the old pool and use its matching reader to finish live jobs.
    Version,
    Exists,
    Computer,
    Invalid,
    Volume,
    Group,
    Lost,
    Expired,
    Interrupted,
    OutputLimit,
    Duplicate,
    Ownership,
    Running,
    Unmeasured(&'static str),
    Short(Pool, u64),
    Paused(Pool, u64),
    Emergency(Pool, u64),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version => f.write_str(
                "Unsupported admission pool. Finish old jobs with the matching version, then create a new pool.",
            ),
            other => write!(f, "{other:?}"),
        }
    }
}
impl From<broker::Error> for Error {
    fn from(e: broker::Error) -> Self {
        match e {
            broker::Error::Busy => Self::Busy,
            _ => Self::Storage,
        }
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        broker::Error::from(e).into()
    }
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

pub struct Policy {
    pub parent: String,
    pub ceilings: Limits,
    pub emergency: Limits,
    pub growth: Limits,
}
pub struct Claim {
    pub attempt: Id,
    pub limits: Limits,
    pub scratch: Option<PathBuf>,
    pub deadline_boot_ms: i64,
}

fn random() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn point(_step: &str, _after: bool) {
    #[cfg(test)]
    tests::interrupt(_step, _after);
}

fn install(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("v1.sql"))?;
    db.execute_batch(include_str!("v2.sql"))?;
    db.execute_batch(include_str!("v3.sql"))?;
    db.execute_batch(include_str!("v4.sql"))?;
    db.execute_batch(include_str!("v5.sql"))?;
    db.execute_batch(include_str!("v6.sql"))?;
    db.execute_batch(include_str!("v7.sql"))?;
    for table in [
        "instance",
        "pool",
        "policy",
        "lease",
        "term",
        "start",
        "ready",
        "initial_files",
        "release",
        "lost",
        "stage",
        "published",
        "removing",
        "reclaimed",
        "discarded",
    ] {
        for action in ["UPDATE", "DELETE"] {
            db.execute_batch(&format!(
                "CREATE TRIGGER {action}_{table} BEFORE {action} ON {table}
                BEGIN SELECT RAISE(ABORT,'append only'); END;"
            ))?;
        }
    }
    Ok(())
}

pub fn create(dir: &Path, policy: &Policy) -> Result<()> {
    initialize(dir, policy, &Computer::host())
}

fn initialize(dir: &Path, policy: &Policy, computer: &Computer) -> Result<()> {
    let root = storage::protected(dir)?;
    if dir.join(DATABASE).try_exists()? {
        return Err(Error::Exists);
    }
    let machine = computer.machine()?;
    if !normalized(&policy.parent) {
        return Err(Error::Invalid);
    }
    let rows = policy.ceilings.fields().map(|(_, n)| n);
    let values = rows.into_iter().enumerate().map(|(i, c)| {
        (
            i,
            c,
            policy.emergency.fields()[i].1,
            policy.growth.fields()[i].1,
        )
    });
    for (_, c, e, g) in values.clone() {
        if c == 0 || e == 0 || u128::from(c) + u128::from(e) + u128::from(g) > i64::MAX as u128 {
            return Err(Error::Invalid);
        }
    }
    let name = format!("bootstrap-{}.new", Id::of(&random()?).hex());
    let path = dir.join(&name);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let mut db = storage::connect(&path)?;
    let tx = db.transaction_with_behavior(Immediate)?;
    install(&tx)?;
    tx.execute("INSERT INTO pool VALUES(1,?,?)", (&machine, &policy.parent))?;
    tx.execute("INSERT INTO instance VALUES(1,?)", [random()?])?;
    for (i, c, e, g) in values {
        tx.execute("INSERT INTO policy VALUES(?,?,?,?)", (i, c, e, g))?;
        tx.execute("INSERT INTO pressure VALUES(?,0,0)", [i])?;
    }
    commit(tx, "stage")?;
    drop(db);
    file.sync_all()?;
    point("create", false);
    linux::renameat_with(
        &root,
        name.as_str(),
        &root,
        DATABASE,
        RenameFlags::NOREPLACE,
    )
    .map_err(|e| {
        if e == rustix::io::Errno::EXIST {
            Error::Exists
        } else {
            Error::Storage
        }
    })?;
    root.sync_all()?;
    point("create", true);
    Ok(())
}

fn commit(tx: Transaction, step: &str) -> Result<()> {
    point(step, false);
    tx.commit()?;
    point(step, true);
    Ok(())
}

pub struct Controller {
    dir: PathBuf,
    folder: File,
    database: File,
    computer: Computer,
    parent: String,
    boot: String,
    id: String,
    clock: Clock,
    interrupted: RefCell<HashSet<[u8; 32]>>,
    _lock: DirectoryLock,
}

// Competing controllers leave short gaps between writers. A long backoff
// can miss every gap until the reading expires, even during the opening
// checks. Keep the five seconds of total sleep in one-millisecond steps.
fn retry_lock(previous: i32) -> bool {
    retry_lock_with(previous, std::thread::sleep)
}

fn retry_lock_with(previous: i32, sleep: impl FnOnce(std::time::Duration)) -> bool {
    if previous >= 5000 {
        return false;
    }
    sleep(std::time::Duration::from_millis(1));
    true
}

fn connect(dir: &Path, computer: &Computer) -> Result<(Connection, String)> {
    let db = storage::connect_with_retry(&dir.join(DATABASE), Some(retry_lock))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let reference = Connection::open_in_memory()?;
    install(&reference)?;
    if version != 7 || storage::schema(&db)? != storage::schema(&reference)? {
        return Err(Error::Version);
    }
    let (machine, parent): (String, String) =
        db.query_row("SELECT machine,parent FROM pool", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if machine != computer.machine()? {
        return Err(Error::Computer);
    }
    if !normalized(&parent) {
        return Err(Error::Storage);
    }
    Ok((db, parent))
}

fn instance(db: &Connection) -> Result<Id> {
    Ok(Id(db.query_row("SELECT nonce FROM instance", [], |r| {
        r.get(0)
    })?))
}

pub(crate) fn identity(dir: &Path, volume: &Path) -> Result<Id> {
    if storage::protected(dir)?.metadata()?.dev() != volume.metadata()?.dev() {
        return Err(Error::Volume);
    }
    instance(&connect(dir, &Computer::host())?.0)
}

impl Controller {
    pub(crate) fn verify_returned(&self, pool: Id, attempts: &[Id]) -> Result<()> {
        let db = self.db()?;
        if instance(&db)? != pool {
            return Err(Error::Computer);
        }
        let mut query = db.prepare("SELECT 1 FROM release WHERE attempt=?")?;
        for id in attempts {
            if !query.exists([id.0])? {
                return Err(Error::Running);
            }
        }
        Ok(())
    }

    // A name alone cannot identify a service. Pin its published inode
    // before inspecting the processes in the recorded group.
    pub(crate) fn binding(&self, pool: Id, id: Id, name: &str) -> Result<Option<(String, File)>> {
        let job = self.job(pool, name)?;
        let db = self.db()?;
        let bound: Option<String> = db
            .query_row(
                "SELECT job FROM active WHERE attempt=? AND boot=?",
                (id.0, &self.boot),
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(path) = bound else { return Ok(None) };
        if job != path || !self.inside(&path) {
            return Err(Error::Ownership);
        }
        if !self.computer.populated(&path)? {
            return Ok(None);
        }
        let file = File::from(
            linux::openat2(
                &self.folder,
                staging::name(id),
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                linux::ResolveFlags::NO_XDEV,
            )
            .map_err(|_| Error::Ownership)?,
        );
        let m = file.metadata()?;
        if !m.is_file()
            || m.nlink() != 1
            || !db
                .prepare(
                    "SELECT 1 FROM stage JOIN published USING(attempt)
             WHERE attempt=? AND device=? AND inode=? AND changed=? AND nanos=?
             AND attempt NOT IN (SELECT attempt FROM removing)",
                )?
                .exists(params![
                    id.0,
                    m.dev().to_string(),
                    m.ino().to_string(),
                    m.ctime(),
                    m.ctime_nsec()
                ])?
        {
            return Err(Error::Ownership);
        }
        Ok(Some((job, file)))
    }

    pub(crate) fn job(&self, pool: Id, name: &str) -> Result<String> {
        if instance(&self.db()?)? != pool {
            return Err(Error::Computer);
        }
        Ok(format!("{}/{name}", self.parent))
    }

    pub fn open(dir: &Path) -> Result<Self> {
        Self::on(dir, Computer::host())
    }

    fn on(dir: &Path, computer: Computer) -> Result<Self> {
        let folder = storage::protected(dir)?;
        let database = File::from(
            linux::openat(
                &folder,
                DATABASE,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let (mut db, parent) = connect(dir, &computer)?;
        computer.groups()?;
        if db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
            || db.prepare("PRAGMA foreign_key_check")?.exists([])?
            || db
                .prepare("SELECT 1 FROM active WHERE deadline IS NULL")?
                .exists([])?
        {
            return Err(Error::Storage);
        }
        let boot = computer.boot()?;
        let nonce = random()?;
        let id = Id::of(&nonce).hex();
        let mut file = File::from(
            linux::openat(
                &folder,
                ".",
                OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(io::Error::from)?,
        );
        file.write_all(&nonce)?;
        file.sync_all()?;
        let lock = DirectoryLock::new(file)?;
        point("link", false);
        linux::linkat(
            CWD,
            lock.path(),
            &folder,
            format!("controller-{id}"),
            AtFlags::SYMLINK_FOLLOW,
        )
        .map_err(io::Error::from)?;
        folder.sync_all()?;
        point("link", true);
        let owner = Self {
            dir: dir.into(),
            folder,
            database,
            computer,
            parent,
            boot,
            id,
            clock: Clock::default(),
            interrupted: RefCell::default(),
            _lock: lock,
        };
        owner.recover(&mut db)?;
        Ok(owner)
    }

    fn db(&self) -> Result<Connection> {
        storage::protected(&self.dir)?;
        if !storage::is_at(&self.folder, &self.dir)
            || !storage::is_at(&self.database, &self.dir.join(DATABASE))
        {
            return Err(Error::Storage);
        }
        let (db, parent) = connect(&self.dir, &self.computer)?;
        // An in-place restore can keep both inodes and the schema but
        // change which group these reservations protect.
        if self.boot != self.computer.boot()?
            || self.parent != parent
            || db
                .prepare("SELECT 1 FROM lost WHERE controller=?")?
                .exists([&self.id])?
        {
            return Err(Error::Lost);
        }
        Ok(db)
    }

    fn begin<'a>(&self, db: &'a mut Connection) -> Result<Transaction<'a>> {
        let tx = db.transaction_with_behavior(Immediate)?;
        if tx
            .prepare("SELECT 1 FROM lost WHERE controller=?")?
            .exists([&self.id])?
        {
            return Err(Error::Lost);
        }
        Ok(tx)
    }

    fn recover(&self, db: &mut Connection) -> Result<()> {
        // A reboot ends the processes, never the files. Only this recovery
        // path can proceed without the former controller's lock.
        if db
            .prepare("SELECT 1 FROM active WHERE boot!=?")?
            .exists([&self.boot])?
        {
            let _guard = storage::lock(&self.dir)?;
            let attempts = db
                .prepare("SELECT attempt FROM active WHERE boot!=? ORDER BY number")?
                .query_map([&self.boot], |r| Ok(Id(r.get(0)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for attempt in attempts {
                self.cleanup(db, attempt)?;
                let tx = self.begin(db)?;
                tx.execute("INSERT INTO release VALUES(?,'restarted')", [attempt.0])?;
                commit(tx, "restarted")?;
            }
        }
        // Always fence before observing jobs. No start can race the proof.
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let Some(id) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("controller-"))
            else {
                continue;
            };
            if id == self.id || id.len() != 64 {
                continue;
            }
            let file = OpenOptions::new()
                .read(true)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                .open(&path);
            let file = match file {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                f => f?,
            };
            let lock = match DirectoryLock::new(file) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                l => l?,
            };
            #[cfg(test)]
            tests::after_lock(&path);
            let mut nonce = [0; 32];
            let meta = lock.folder().metadata()?;
            if !storage::is_at(lock.folder(), &path)
                || !meta.is_file()
                || meta.nlink() != 1
                || meta.len() != 32
                || lock.folder().read_exact(&mut nonce).is_err()
                || Id::of(&nonce).hex() != id
            {
                continue;
            }
            let tx = self.begin(db)?;
            tx.execute("INSERT OR IGNORE INTO lost VALUES(?)", [id])?;
            commit(tx, "lost")?;
            self.reconcile(db, id)?;
            if !db
                .prepare("SELECT 1 FROM active WHERE controller=?")?
                .exists([id])?
            {
                point("remove", false);
                fs::remove_file(path)?;
                self.folder.sync_all()?;
                point("remove", true);
            }
        }
        Ok(())
    }

    fn reconcile(&self, db: &mut Connection, id: &str) -> Result<()> {
        // Group names can recur after a reboot. Keep this proof local to
        // the current boot even if the earlier reboot pass missed a row.
        let jobs = db
            .prepare("SELECT attempt,job FROM active WHERE controller=? AND boot=?")?
            .query_map((id, &self.boot), |r| {
                Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (attempt, job) in jobs {
            let proof = match job {
                None => "unstarted",
                Some(path) if self.inside(&path) && self.computer.populated(&path) == Ok(false) => {
                    "ended"
                }
                _ => continue,
            };
            self.cleanup(db, Id(attempt))?;
            let tx = self.begin(db)?;
            tx.execute("INSERT INTO release VALUES(?,?)", (attempt, proof))?;
            commit(tx, proof)?;
        }
        Ok(())
    }

    fn inside(&self, job: &str) -> bool {
        normalized(job) && job != self.parent && Path::new(job).starts_with(&self.parent)
    }

    pub fn order(&self) -> Result<Vec<Id>> {
        let mut db = self.db()?;
        self.recover(&mut db)?;
        let tx = self.begin(&mut db)?;
        self.ordered(&tx)
    }

    fn ordered(&self, tx: &Transaction<'_>) -> Result<Vec<Id>> {
        let mut query = tx.prepare(
            "SELECT attempt FROM active ORDER BY (fenced OR deadline<=?) DESC,number DESC",
        )?;
        Ok(query
            .query_map([self.clock.now()], |r| Ok(Id(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn owned(&self, db: &Connection, attempt: Id) -> Result<(i64, Option<String>, Limits)> {
        db.query_row(
            "SELECT deadline,job,cpu,ram,processes,scratch,files FROM active
            WHERE attempt=? AND controller=? AND boot=?",
            (attempt.0, &self.id, &self.boot),
            |r| Ok((r.get(0)?, r.get(1)?, limits(r)?)),
        )
        .optional()?
        .ok_or(Error::Ownership)
    }

    pub fn renew(&self, attempt: Id, deadline: i64) -> Result<()> {
        let mut db = self.db()?;
        let tx = self.begin(&mut db)?;
        let (old, _, _) = self.owned(&tx, attempt)?;
        let now = self.clock.now();
        self.valid(attempt, old, now)?;
        if deadline <= old || deadline > now.saturating_add(DAY) {
            return Err(Error::Expired);
        }
        tx.execute("INSERT INTO term VALUES(?,?)", (attempt.0, deadline))?;
        self.checked_commit(tx, "renew", Some((attempt, old)), None)
    }

    pub fn release(&self, attempt: Id) -> Result<()> {
        let mut db = self.db()?;
        let (_, job, _) = self.owned(&db, attempt)?;
        let proof = match job.as_deref() {
            None => "unstarted",
            Some(path) if self.inside(path) && self.computer.populated(path) == Ok(false) => {
                "ended"
            }
            _ => return Err(Error::Running),
        };
        self.cleanup(&mut db, attempt)?;
        #[cfg(test)]
        tests::after_proof(self, attempt);
        let tx = self.begin(&mut db)?;
        if self.owned(&tx, attempt)?.1 != job {
            return Err(Error::Running);
        }
        tx.execute("INSERT INTO release VALUES(?,?)", (attempt.0, proof))?;
        commit(tx, "release")
    }
}

fn limits(r: &rusqlite::Row) -> rusqlite::Result<Limits> {
    Ok(Limits {
        cpu_millis: r.get("cpu")?,
        ram_bytes: r.get("ram")?,
        processes: r.get("processes")?,
        scratch_bytes: r.get("scratch")?,
        files: r.get("files")?,
    })
}

struct Reading {
    at: i64,
    revision: Revision,
    free: Limits,
    total: Limits,
    used: HashMap<i64, Limits>,
}

struct Revision {
    pressure: i64,
    allocations: i64,
}

fn revision(db: &Connection) -> Result<Revision> {
    Ok(db.query_row(
        "SELECT sum(revision), (SELECT count(*) FROM release)
            +(SELECT count(*) FROM published)+(SELECT count(*) FROM removing)
            +(SELECT count(*) FROM initial_files) FROM pressure",
        [],
        |r| {
            Ok(Revision {
                pressure: r.get(0)?,
                allocations: r.get(1)?,
            })
        },
    )?)
}

enum Check {
    Pressure,
    Running,
    Reserve(Limits),
    Start(Limits),
}

impl Controller {
    fn measure(&self, db: &Connection) -> Result<Reading> {
        let revision = revision(db)?;
        let jobs = db
            .prepare("SELECT number,job FROM active WHERE job IS NOT NULL")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let at = self.clock.now();
        let mut used = HashMap::new();
        for (number, job) in &jobs {
            if !self.inside(job) {
                return Err(Error::Storage);
            }
            used.insert(*number, self.computer.used(job)?);
        }
        // Only a sealed, published allocation can earn disk credit. The
        // revision invalidates this observation before removal can start.
        let mut stages = db.prepare(
            "SELECT number,attempt,allocated,device,inode,changed,nanos FROM active
            JOIN stage USING(attempt) JOIN published USING(attempt)
            WHERE attempt NOT IN (SELECT attempt FROM removing)",
        )?;
        let mut rows = stages.query([])?;
        while let Some(r) = rows.next()? {
            let id = Id(r.get(1)?);
            let size: u64 = r.get(2)?;
            let meta =
                fs::symlink_metadata(self.dir.join(staging::name(id))).map_err(|_| Error::Busy)?;
            if !meta.is_file()
                || meta.nlink() != 1
                || meta.blocks().checked_mul(512) != Some(size)
                || meta.dev().to_string() != r.get::<_, String>(3)?
                || meta.ino().to_string() != r.get::<_, String>(4)?
                || (meta.ctime(), meta.ctime_nsec()) != (r.get(5)?, r.get(6)?)
            {
                return Err(Error::Ownership);
            }
            let usage = used.entry(r.get(0)?).or_default();
            usage.scratch_bytes = size;
            usage.files = 1;
        }
        drop(rows);
        drop(stages);
        #[cfg(test)]
        tests::during_measure(self);
        let (free, total) = self.computer.available(&self.folder, &self.parent)?;
        for (number, job) in jobs {
            let after = self.computer.used(&job)?;
            let before = used.get_mut(&number).unwrap();
            before.ram_bytes = before.ram_bytes.min(after.ram_bytes);
            before.processes = before.processes.min(after.processes);
        }
        Ok(Reading {
            at,
            revision,
            free,
            total,
            used,
        })
    }

    /// Report trusted quota counters while staging or running a group.
    /// This is a pressure signal only. It never increases available capacity.
    pub fn report_scratch(&self, attempt: Id, bytes: u64, files: u64) -> Result<[Pressure; 2]> {
        let mut db = self.db()?;
        let tx = self.begin(&mut db)?;
        let (_, job, limits) = self.owned(&tx, attempt)?;
        if job.is_none() || limits.scratch_bytes == 0 {
            return Err(Error::Invalid);
        }
        let stage = tx
            .query_row(
                "SELECT allocated FROM stage WHERE attempt=?",
                [attempt.0],
                |r| r.get::<_, u64>(0),
            )
            .optional()?;
        let bytes = bytes
            .checked_add(stage.unwrap_or(0))
            .ok_or(Error::Invalid)?;
        let files = files
            .checked_add(u64::from(stage.is_some()))
            .ok_or(Error::Invalid)?;
        let levels = Self::scratch_levels(&tx, attempt, limits, bytes, files)?;
        commit(tx, "scratch")?;
        Ok(levels)
    }

    fn scratch_levels(
        tx: &Connection,
        attempt: Id,
        limits: Limits,
        bytes: u64,
        files: u64,
    ) -> Result<[Pressure; 2]> {
        let mut levels = [Pressure::Normal; 2];
        for (index, (used, cap)) in [(bytes, limits.scratch_bytes), (files, limits.files)]
            .into_iter()
            .enumerate()
        {
            let resource = index + 3;
            let old: u8 = tx
                .query_row(
                    "SELECT level FROM scratch_pressure WHERE attempt=? AND resource=?",
                    (attempt.0, resource),
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            let level = pressure_level(used, cap, old);
            let needed = if level == Pressure::Pause {
                // Largest whole amount strictly below 80 percent.
                used - ((u128::from(cap) * 80 - 1) / 100) as u64
            } else {
                0
            };
            tx.execute(
                "INSERT INTO scratch_pressure VALUES(?,?,?,?)
                 ON CONFLICT(attempt,resource) DO UPDATE SET level=excluded.level,needed=excluded.needed",
                (attempt.0, resource, level as u8, needed))?;
            levels[index] = level;
        }
        Ok(levels)
    }

    pub fn pressure(&self) -> Result<Levels> {
        let mut db = self.db()?;
        let reading = self.measure(&db)?;
        let tx = self.begin(&mut db)?;
        let levels = reading.assess(&tx, self.clock.now(), Check::Pressure)?.0;
        self.checked_commit(tx, "pressure", None, Some(&reading))?;
        Ok(levels)
    }

    pub fn reserve(&self, claim: &Claim) -> Result<Levels> {
        let mut db = self.db()?;
        self.recover(&mut db)?;
        let l = claim.limits;
        if l.cpu_millis == 0
            || l.ram_bytes == 0
            || l.processes == 0
            || l.fields().iter().any(|(_, n)| *n > i64::MAX as u64)
            || (l.scratch_bytes > 0) != claim.scratch.is_some()
            || (l.files > 0) != claim.scratch.is_some()
        {
            return Err(Error::Invalid);
        }
        if let Some(path) = &claim.scratch {
            let meta = path.metadata().map_err(|_| Error::Volume)?;
            if !meta.is_dir() || meta.dev() != self.folder.metadata()?.dev() {
                return Err(Error::Volume);
            }
        }
        let reading = self.measure(&db)?;
        let tx = self.begin(&mut db)?;
        let id = claim.attempt.0;
        if tx
            .prepare("SELECT 1 FROM lease WHERE attempt=?")?
            .exists([id])?
        {
            return Err(Error::Duplicate);
        }
        let now = self.clock.now();
        self.valid(claim.attempt, claim.deadline_boot_ms, now)?;
        if claim.deadline_boot_ms > now.saturating_add(DAY) {
            return Err(Error::Expired);
        }
        let (levels, refusal) = reading.assess(&tx, now, Check::Reserve(l))?;
        if let Some(error) = refusal {
            self.checked_commit(tx, "pressure", None, Some(&reading))?;
            return Err(error);
        }
        tx.execute(
            "INSERT INTO lease(attempt,controller,boot,cpu,ram,processes,scratch,files)
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                id,
                self.id,
                self.boot,
                l.cpu_millis,
                l.ram_bytes,
                l.processes,
                l.scratch_bytes,
                l.files
            ],
        )?;
        tx.execute("INSERT INTO term VALUES(?,?)", (id, claim.deadline_boot_ms))?;
        self.checked_commit(
            tx,
            "reserve",
            Some((claim.attempt, claim.deadline_boot_ms)),
            Some(&reading),
        )?;
        Ok(levels)
    }

    /// Commit the group name before creating any processes in it.
    pub fn prepare(&self, attempt: Id, job: &str) -> Result<Levels> {
        let mut db = self.db()?;
        if !self.inside(job) || self.computer.populated(job)? {
            return Err(Error::Group);
        }
        let reading = self.measure(&db)?;
        let tx = self.begin(&mut db)?;
        let (deadline, bound, l) = self.owned(&tx, attempt)?;
        if bound.is_some() {
            return Err(Error::Duplicate);
        }
        if tx
            .prepare("SELECT 1 FROM start WHERE job=?")?
            .exists([job])?
        {
            return Err(Error::Group);
        }
        let mut groups = tx.prepare("SELECT job FROM active WHERE job IS NOT NULL")?;
        for other in groups.query_map([], |r| r.get::<_, String>(0))? {
            let other = other?;
            if Path::new(&other).starts_with(job) || Path::new(job).starts_with(other) {
                return Err(Error::Group);
            }
        }
        drop(groups);
        self.authorize(tx, reading, attempt, deadline, l, Some(job))
    }

    /// Only the pooled launcher can attest to a completed write and a checked
    /// memory.max. Even if the worker deletes every file, its group cannot
    /// spend that part of the claim. All arms have the same hard group limit.
    pub(crate) fn record_files(&self, attempt: Id, allocated: u64, memory_max: u64) -> Result<()> {
        let mut db = self.db()?;
        let tx = self.begin(&mut db)?;
        let (_, _, limits) = self.owned(&tx, attempt)?;
        let room = limits
            .ram_bytes
            .checked_sub(memory_max)
            .ok_or(Error::Group)?;
        let credit = allocated.min(room);
        tx.execute("INSERT INTO initial_files VALUES(?,?)", (attempt.0, credit))?;
        commit(tx, "initial_files")
    }

    /// The prepared group must be waiting for its first instruction.
    pub fn start(&self, attempt: Id) -> Result<Levels> {
        let mut db = self.db()?;
        let (_, job, _) = self.owned(&db, attempt)?;
        let job = job.ok_or(Error::Group)?;
        let reading = self.measure(&db)?;
        if !self.computer.populated(&job)? {
            return Err(Error::Group);
        }
        let tx = self.begin(&mut db)?;
        let (deadline, _, l) = self.owned(&tx, attempt)?;
        if tx
            .prepare("SELECT 1 FROM ready WHERE attempt=?")?
            .exists([attempt.0])?
        {
            return Err(Error::Duplicate);
        }
        self.authorize(tx, reading, attempt, deadline, l, None)
    }

    fn authorize(
        &self,
        tx: Transaction<'_>,
        reading: Reading,
        attempt: Id,
        deadline: i64,
        l: Limits,
        prepare: Option<&str>,
    ) -> Result<Levels> {
        let now = self.clock.now();
        self.valid(attempt, deadline, now)?;
        if tx.prepare("SELECT 1 FROM stage WHERE attempt=? AND
            (attempt NOT IN (SELECT attempt FROM published) OR attempt IN (SELECT attempt FROM removing))")?
            .exists([attempt.0])? {
            return Err(Error::Ownership);
        }
        let (levels, refusal) = reading.assess(&tx, now, Check::Start(l))?;
        if let Some(error) = refusal {
            self.checked_commit(tx, "pressure", None, Some(&reading))?;
            return Err(error);
        }
        let step = if let Some(job) = prepare {
            tx.execute("INSERT INTO start VALUES(?,?)", (attempt.0, job))?;
            "prepare"
        } else {
            tx.execute("INSERT INTO ready VALUES(?)", [attempt.0])?;
            "start"
        };
        self.checked_commit(tx, step, Some((attempt, deadline)), Some(&reading))?;
        Ok(levels)
    }

    fn valid(&self, id: Id, deadline: i64, now: i64) -> Result<()> {
        if self.interrupted.borrow().contains(&id.0) {
            return Err(Error::Interrupted);
        }
        if now >= deadline {
            return Err(Error::Expired);
        }
        Ok(())
    }

    // A pause can span SQLite's final lock acquisition or the sync itself.
    // Only this controller can ever act on a committed term or authorization.
    fn checked_commit(
        &self,
        tx: Transaction<'_>,
        step: &str,
        lease: Option<(Id, i64)>,
        reading: Option<&Reading>,
    ) -> Result<()> {
        let check = || {
            let now = self.clock.now();
            if let Some((id, deadline)) = lease {
                self.valid(id, deadline, now)?;
            }
            if reading.is_some_and(|r| r.stale(now)) {
                return Err(Error::Busy);
            }
            Ok(())
        };
        point(step, false);
        #[cfg(test)]
        tests::delay(self, false);
        check()?;
        tx.commit()?;
        point(step, true);
        #[cfg(test)]
        tests::delay(self, true);
        check().map_err(|error| {
            if let Some((id, _)) = lease {
                self.interrupted.borrow_mut().insert(id.0);
                Error::Interrupted
            } else {
                error
            }
        })
    }
}

fn pressure_level(used: u64, cap: u64, old: u8) -> Pressure {
    let at = |percent: u128| u128::from(used) * 100 >= u128::from(cap) * percent;
    if at(90) || (old >= 2 && at(80)) {
        Pressure::Pause
    } else if at(80) || (old >= 1 && at(70)) {
        Pressure::SuppressDiagnostics
    } else {
        Pressure::Normal
    }
}

impl Reading {
    fn stale(&self, now: i64) -> bool {
        now < self.at || now - self.at > 1000
    }

    // A new lease since measurement gets no usage credit. A released lease
    // disappears from both sums. Never credit a reused group name.
    fn assess(&self, tx: &Connection, now: i64, check: Check) -> Result<(Levels, Option<Error>)> {
        let current = revision(tx)?;
        let changed = current.allocations != self.revision.allocations;
        let overlap = changed || current.pressure != self.revision.pressure;
        if self.stale(now) || (overlap && !matches!(check, Check::Running)) {
            return Err(Error::Busy);
        }
        let (claim, starting) = match check {
            Check::Reserve(l) => (l, false),
            Check::Start(l) => (l, true),
            Check::Pressure | Check::Running => (Limits::default(), false),
        };
        let mut held = [0u64; 5];
        let mut outstanding = [0u64; 5];
        let mut active = tx.prepare(
            "SELECT number,cpu,ram,processes,scratch,files,coalesce(bytes,0) FROM active
             LEFT JOIN initial_files USING(attempt)",
        )?;
        for row in active.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, limits(r)?, r.get::<_, u64>(6)?))
        })? {
            let (number, limits, files) = row?;
            let mut usage = self.used.get(&number).copied().unwrap_or_default();
            usage.ram_bytes = usage.ram_bytes.saturating_add(files);
            let used = usage.fields();
            for (i, (_, amount)) in limits.fields().into_iter().enumerate() {
                held[i] = held[i].checked_add(amount).ok_or(Error::Storage)?;
                outstanding[i] = outstanding[i]
                    .checked_add(amount.saturating_sub(used[i].1))
                    .ok_or(Error::Storage)?;
            }
        }
        // A released diagnostic still occupies policy capacity. Its actual
        // storage is already absent from the free-space reading.
        let retained: u64 = tx.query_row(
            "SELECT coalesce(sum(length(excerpt)),0)
            FROM diagnostic JOIN release USING(attempt)",
            [],
            |r| r.get(0),
        )?;
        let mut levels = self.free.fields().map(|(pool, _)| (pool, Pressure::Normal));
        let mut emergency = None;
        let mut refusal = None;
        for (i, (pool, free)) in self.free.fields().into_iter().enumerate() {
            let (cap, reserve, growth, old): (u64, u64, u64, u8) = tx.query_row(
                "SELECT ceiling,emergency,growth,level FROM policy
                 JOIN pressure USING(resource) WHERE resource=?",
                [i],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let margin = reserve.checked_add(growth).ok_or(Error::Storage)?;
            // Reconcile only our own consumption. Neither asynchronous samples
            // nor an oversized child counter can raise an ancestor's limit.
            let credit = held[i] - outstanding[i];
            let supply = free.saturating_add(credit).min(self.total.fields()[i].1);
            let gone = cap.saturating_sub(supply.saturating_sub(margin));
            let host = if free < reserve || (old == 3 && free <= margin + cap / 10) {
                emergency.get_or_insert(Error::Emergency(pool, margin + cap / 10 + 1 - free));
                Pressure::Emergency
            } else {
                pressure_level(gone, cap, old)
            };
            // Only an already running job may lose a pressure race. Its own
            // fresh reading must agree on emergencies. Suppress diagnostics
            // without publishing a superseded level or freeing any capacity.
            if overlap {
                if (old == Pressure::Emergency as u8) != (host == Pressure::Emergency)
                    || (changed && host == Pressure::Emergency)
                {
                    return Err(Error::Busy);
                }
                levels[i].1 = if host == Pressure::Emergency {
                    host
                } else {
                    Pressure::SuppressDiagnostics
                };
                continue;
            }
            if old != host as u8 || host != Pressure::Normal {
                tx.execute(
                    "UPDATE pressure SET level=?,revision=revision+1 WHERE resource=?",
                    (host as u8, i),
                )?;
            }
            let mut level = host;
            let mut needed = if host == Pressure::Pause {
                margin + cap / 5 + 1 - supply
            } else {
                0
            };
            if matches!(pool, Pool::ScratchBytes | Pool::Files) {
                let (worst, reclaim): (u8, u64) = tx.query_row(
                    "SELECT coalesce(max(level),0),coalesce(sum(needed),0)
                     FROM scratch_pressure JOIN active USING(attempt) WHERE resource=?",
                    [i],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if worst > host as u8 {
                    level = if worst == 2 {
                        Pressure::Pause
                    } else {
                        Pressure::SuppressDiagnostics
                    };
                }
                needed = needed.max(reclaim);
            }
            levels[i].1 = level;
            let demand = claim.fields()[i].1;
            if demand == 0 || refusal.is_some() {
                continue;
            }
            let extra = if starting { 0 } else { demand };
            let persistent = if pool == Pool::ScratchBytes {
                retained
            } else {
                0
            };
            let ceiling = held[i]
                .checked_add(persistent)
                .and_then(|n| n.checked_add(extra))
                .ok_or(Error::Storage)?
                .saturating_sub(cap);
            let live = margin
                .checked_add(held[i])
                .and_then(|n| n.checked_add(extra))
                .ok_or(Error::Storage)?
                .saturating_sub(supply);
            let short = ceiling.max(live);
            if !starting && level == Pressure::Pause {
                refusal = Some(Error::Paused(pool, needed));
            } else if short > 0 {
                refusal = Some(Error::Short(pool, short));
            }
        }
        Ok((levels, emergency.or(refusal)))
    }
}
