//! One sealed staging file per attempt in the private pool. No user-supplied
//! path, no directory traversal and no shared writable worker handle.
use super::*;
use std::os::fd::AsRawFd;

const MAX_STAGE: usize = 1 << 20;

/// Diagnostic payload and staging allocation have separate lifetimes.
/// None means recovery saw only an absent name after an interruption.
#[derive(Debug, PartialEq, Eq)]
pub struct Usage {
    pub staged: u64,
    pub reclaimed: Option<u64>,
    pub retained: u64,
    pub discarded: Option<u64>,
    pub streamed: Option<u64>,
    pub digest: Option<Id>,
    pub suppressed: bool,
}

pub(super) fn name(id: Id) -> String {
    format!("stage-{}", id.hex())
}

fn allocated(meta: &fs::Metadata) -> Result<u64> {
    meta.blocks().checked_mul(512).ok_or(Error::Storage)
}

impl Controller {
    /// Publish one immutable private input before populating the group.
    /// Its claim must cover the file plus the largest retained excerpt.
    pub fn stage(&self, attempt: Id, input: &[u8]) -> Result<()> {
        self.stage_input(attempt, input).map(drop)
    }

    pub(crate) fn stage_input(&self, attempt: Id, input: &[u8]) -> Result<File> {
        let mut db = self.db()?;
        let (deadline, job, limits) = self.owned(&db, attempt)?;
        self.valid(attempt, deadline, self.clock.now())?;
        if input.len() > MAX_STAGE || job.is_some() || limits.files == 0 {
            return Err(Error::Invalid);
        }
        let reserve = limits
            .scratch_bytes
            .checked_sub(output::EXCERPT as u64)
            .ok_or(Error::Invalid)?;
        let bytes = [random()?.as_slice(), input].concat();
        let block = self.folder.metadata()?.blksize();
        if block == 0
            || (bytes.len() as u64)
                .checked_next_multiple_of(block)
                .is_none_or(|n| n > reserve)
        {
            return Err(Error::Invalid);
        }
        let reading = self.measure(&db)?;
        let tx = self.begin(&mut db)?;
        if tx
            .prepare("SELECT 1 FROM stage WHERE attempt=?")?
            .exists([attempt.0])?
        {
            return Err(Error::Duplicate);
        }
        let (_, refusal) = reading.assess(&tx, self.clock.now(), Check::Start(limits))?;
        self.checked_commit(tx, "allocate", Some((attempt, deadline)), Some(&reading))?;
        if let Some(error) = refusal {
            return Err(error);
        }
        let mut file = File::from(
            linux::openat(
                &self.folder,
                ".",
                OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(io::Error::from)?,
        );
        file.write_all(&bytes)?;
        file.sync_all()?;
        let m = file.metadata()?;
        let size = allocated(&m)?;
        if size == 0 || size > reserve {
            return Err(Error::Storage);
        }
        let tx = self.begin(&mut db)?;
        tx.execute(
            "INSERT INTO stage VALUES(?,?,?,?,?)",
            params![
                attempt.0,
                m.dev().to_string(),
                m.ino().to_string(),
                Id::of(&bytes).0,
                size
            ],
        )?;
        self.checked_commit(tx, "register", Some((attempt, deadline)), None)?;
        point("publish", false);
        linux::linkat(
            CWD,
            format!("/proc/self/fd/{}", file.as_raw_fd()),
            &self.folder,
            name(attempt),
            AtFlags::SYMLINK_FOLLOW,
        )
        .map_err(|_| Error::Ownership)?;
        self.folder.sync_all()?;
        point("publish", true);
        let m = file.metadata()?;
        let tx = self.begin(&mut db)?;
        tx.execute(
            "INSERT INTO published VALUES(?,?,?)",
            (attempt.0, m.ctime(), m.ctime_nsec()),
        )?;
        Self::scratch_levels(&tx, attempt, limits, size, 1)?;
        self.checked_commit(tx, "published", Some((attempt, deadline)), None)?;
        // The consumer inherits only this read-only description. Its flock
        // covers even a delayed launcher that outlives its controller.
        let input = File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        linux::flock(&input, linux::FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| Error::Busy)?;
        Ok(input)
    }

    /// Keep the complete stream digest and at most one private excerpt. This
    /// is storage evidence only. It cannot authorize a result or a grade.
    pub fn retain(&self, output: Output) -> Result<()> {
        let mut db = self.db()?;
        let id = output.attempt;
        let (deadline, job, limits) = self.owned(&db, id)?;
        self.valid(id, deadline, self.clock.now())?;
        let job = job.ok_or(Error::Group)?;
        if !self.inside(&job) || self.computer.populated(&job)? {
            return Err(Error::Running);
        }
        if output.excerpt.len() as u64 > limits.scratch_bytes {
            return Err(Error::Invalid);
        }
        let tx = self.begin(&mut db)?;
        if !tx
            .prepare("SELECT 1 FROM ready WHERE attempt=?")?
            .exists([id.0])?
        {
            return Err(Error::Group);
        }
        tx.execute(
            "INSERT INTO diagnostic VALUES(?,?,?,?,?)",
            params![
                id.0,
                output.bytes,
                output.digest.0,
                output.suppressed,
                output.excerpt
            ],
        )?;
        commit(tx, "retain")
    }

    /// Explicitly discard a released diagnostic excerpt. The digest, original
    /// lengths and all required records remain. SQLite can reuse those pages.
    pub fn discard_excerpt(&self, attempt: Id) -> Result<()> {
        let mut db = self.db()?;
        let tx = self.begin(&mut db)?;
        if !tx
            .prepare("SELECT 1 FROM diagnostic JOIN release USING(attempt) WHERE attempt=?")?
            .exists([attempt.0])?
        {
            return Err(Error::Ownership);
        }
        tx.execute(
            "INSERT OR IGNORE INTO discarded SELECT attempt,length(excerpt)
            FROM diagnostic WHERE attempt=?",
            [attempt.0],
        )?;
        commit(tx, "discard")
    }

    /// One released attempt at a time. An unreleased claim has no final usage.
    pub fn usage(&self, attempt: Id) -> Result<Option<Usage>> {
        Ok(self
            .db()?
            .query_row(
                "SELECT allocated, observed, length(excerpt), bytes, diagnostic.digest, suppressed, discarded.retained
             FROM release LEFT JOIN stage USING(attempt) LEFT JOIN reclaimed USING(attempt)
             LEFT JOIN diagnostic USING(attempt) LEFT JOIN discarded USING(attempt) WHERE attempt=?",
                [attempt.0],
                |r| {
                    let staged = r.get::<_, Option<u64>>(0)?.unwrap_or(0);
                    let observed = r.get::<_, Option<bool>>(1)?.unwrap_or(true);
                    Ok(Usage {
                        staged,
                        discarded: r.get(6)?,
                        reclaimed: observed.then_some(staged),
                        retained: r.get::<_, Option<u64>>(2)?.unwrap_or(0),
                        streamed: r.get(3)?,
                        digest: r.get::<_, Option<[u8; 32]>>(4)?.map(Id),
                        suppressed: r.get::<_, Option<bool>>(5)?.unwrap_or(false),
                    })
                },
            )
            .optional()?)
    }

    /// Called only after an end proof, under the owner's lock or after reboot
    /// under the pool recovery lock. A crash before linking leaves no name.
    pub(super) fn cleanup(&self, db: &mut Connection, id: Id) -> Result<()> {
        let record = db
            .query_row(
                "SELECT device,inode,digest,allocated,changed,nanos,removing.attempt IS NOT NULL
             FROM stage LEFT JOIN published USING(attempt) LEFT JOIN removing USING(attempt)
             WHERE attempt=? AND NOT EXISTS(SELECT 1 FROM reclaimed WHERE attempt=stage.attempt)",
                [id.0],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, [u8; 32]>(2)?,
                        r.get::<_, u64>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, bool>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((dev, ino, digest, size, changed, nanos, removing)) = record else {
            return Ok(());
        };
        let entry = name(id);
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let guard = match linux::openat2(
            &self.folder,
            entry.as_str(),
            flags,
            Mode::empty(),
            linux::ResolveFlags::NO_XDEV,
        ) {
            Err(rustix::io::Errno::NOENT) if removing || changed.is_none() => None,
            Ok(handle) => {
                let guard = File::from(handle);
                let m = guard.metadata()?;
                if !m.is_file()
                    || m.nlink() != 1
                    || m.mode() & 0o077 != 0
                    || m.uid() != rustix::process::geteuid().as_raw()
                    || dev != m.dev().to_string()
                    || ino != m.ino().to_string()
                    || size != allocated(&m)?
                    || m.len() > (MAX_STAGE + 32) as u64
                    || changed
                        .zip(nanos)
                        .is_some_and(|t| t != (m.ctime(), m.ctime_nsec()))
                {
                    return Err(Error::Ownership);
                }
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(format!("/proc/self/fd/{}", guard.as_raw_fd()))?;
                let lock = DirectoryLock::new(file).map_err(|_| Error::Busy)?;
                let mut bytes = Vec::new();
                lock.folder()
                    .take((MAX_STAGE + 33) as u64)
                    .read_to_end(&mut bytes)?;
                if Id::of(&bytes).0 != digest {
                    return Err(Error::Ownership);
                }
                Some(lock)
            }
            Err(_) => return Err(Error::Ownership),
        };
        // A delayed launcher can populate its group between the first
        // observation and acquiring the last inherited staging lock.
        let job: Option<String> = db
            .query_row(
                "SELECT job FROM active WHERE attempt=? AND boot=?",
                (id.0, &self.boot),
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if let Some(job) = job
            && self.computer.populated(&job) != Ok(false)
        {
            return Err(Error::Running);
        }
        if !removing {
            let tx = self.begin(db)?;
            tx.execute("INSERT INTO removing VALUES(?)", [id.0])?;
            commit(tx, "removing")?;
        }
        let observed = guard.is_some();
        if let Some(lock) = guard {
            let file = lock.folder();
            if !storage::is_at(file, &self.dir.join(&entry)) {
                return Err(Error::Ownership);
            }
            point("unlink", false);
            linux::unlinkat(&self.folder, entry.as_str(), AtFlags::empty())
                .map_err(io::Error::from)?;
            if file.metadata()?.nlink() != 0 {
                return Err(Error::Ownership);
            }
            file.set_len(0)?;
            file.sync_all()?;
            if allocated(&file.metadata()?)? != 0 {
                return Err(Error::Storage);
            }
            point("unlink", true);
        }
        self.folder.sync_all()?;
        if self.dir.join(&entry).try_exists()? {
            return Err(Error::Ownership);
        }
        let tx = self.begin(db)?;
        tx.execute("INSERT INTO reclaimed VALUES(?,?)", (id.0, observed))?;
        commit(tx, "reclaimed")
    }
}
