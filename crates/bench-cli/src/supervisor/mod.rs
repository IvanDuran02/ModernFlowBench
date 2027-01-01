//! Single-job Linux supervisor for fixed synthetic inputs. No project
//! commands, arbitrary paths, installer, provider, or grading authority.
mod capacity;
mod inputs;

pub use capacity::{Capacity, Lack, Limits, Load, Pool, Pressure};
pub use inputs::{CacheKey, Fixture, Snapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Approval,
    Busy,
    Duplicate,
    Expired,
    Insufficient(Lack),
    Invalid,
    Ownership,
    Quota(Pool),
    Storage,
    Unsupported,
    Version,
    #[cfg(any(test, feature = "vm-lab"))]
    Vm(vm::Failure),
    #[cfg(any(test, feature = "vm-lab"))]
    VmBusy(vm::Failure),
}
type Result<T> = std::result::Result<T, Error>;

mod image;
mod journal;
#[cfg(any(test, feature = "vm-lab"))]
pub mod vm;

use crate::broker::{Id, boot_ms, storage::DirectoryLock};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::{fs::File, io::Read, path::Path};

fn random_id() -> Result<Id> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(Id::of(&bytes))
}

#[derive(Clone, Copy, Serialize)]
pub struct Job {
    pub principal: Id,
    pub plan: Id,
    pub attempt: Id,
    pub suite: Id,
    pub profile: Id,
    pub fixture: Fixture,
    pub cache: CacheKey,
    pub limits: Limits,
    pub deadline_boot_ms: i64,
}

impl Job {
    fn binding(self, runner: Id) -> Id {
        Id::bind((
            "job-1",
            runner,
            self,
            self.fixture.snapshot().digest(),
            self.cache.digest(),
        ))
    }
}

pub struct Grant {
    session: Id,
    job: Job,
    provision: bool,
}

struct Lease {
    attempt: String,
    nonce: Id,
    binding: Id,
    warm: bool,
    snapshot: Snapshot,
    held: Option<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Held,
    Abandoned,
    Finished,
}

/// A stopped synthetic worker receipt. Cannot grant live execution or grading.
#[derive(Debug)]
pub struct Receipt {
    pub warm: bool,
    pressure: Pressure,
    pub artifact: Id,
    seal: Id,
}

impl Receipt {
    pub fn pressure(&self) -> Pressure {
        self.pressure
    }
}

#[derive(Default)]
pub(crate) struct Clock {
    #[cfg(test)]
    pub(crate) override_ms: std::cell::Cell<Option<i64>>,
}

impl Clock {
    pub(crate) fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = self.override_ms.get() {
            return now;
        }
        boot_ms()
    }
}

pub struct Supervisor {
    clock: Clock,
    db: Connection,
    root: File,
    runner: Id,
    epoch: i64,
    session: Id,
    boot: Id,
    _lock: DirectoryLock,
    #[cfg(test)]
    hook: Option<fn(&str, &Clock)>,
    #[cfg(test)]
    vm_ready: Option<fn(&mut std::process::Child)>,
}

impl Supervisor {
    pub fn approve(
        &self,
        job: Job,
        capacity: Capacity,
        execute: bool,
        provision: bool,
    ) -> Result<Grant> {
        self.approve_class(job, capacity, execute, provision, Limits::FIXTURE, 300_000)
    }

    fn approve_class(
        &self,
        job: Job,
        capacity: Capacity,
        execute: bool,
        provision: bool,
        limits: Limits,
        max_ms: i64,
    ) -> Result<Grant> {
        if !execute {
            return Err(Error::Approval);
        }
        if job.limits != limits {
            return Err(Error::Unsupported);
        }
        let remaining = job.deadline_boot_ms.saturating_sub(self.clock.now());
        if remaining <= 0 || remaining > max_ms {
            return Err(Error::Expired);
        }
        capacity.admit(job.limits)?;
        Ok(Grant {
            session: self.session,
            job,
            provision,
        })
    }

    /// Trusted simulator only. The supervisor never invokes a worker command.
    /// Recheck live capacity separately at reservation and before allocation.
    pub fn run(
        &mut self,
        grant: Grant,
        mut live: impl FnMut() -> Capacity,
        load: Load,
    ) -> Result<Receipt> {
        self.ensure_empty()?;
        self.state_headroom()?;
        let mut lease = self.reserve(&grant, live())?;
        self.point("reserved");
        let result = self
            .dispatch(&mut lease, grant.job.limits, &mut live)
            .and_then(|()| self.execute(&lease, grant.job.limits, load));
        self.finish_local(lease, result)
    }

    fn finish_local(&self, lease: Lease, result: Result<Receipt>) -> Result<Receipt> {
        // Keep the original lock through unlink. A concurrent fork can hold
        // a copy until exec, even with CLOEXEC set on our descriptor.
        self.release(
            &lease.attempt,
            result.as_ref().ok().map(|r| r.seal),
            lease.held,
        )?;
        result
    }

    fn dispatch(
        &self,
        lease: &mut Lease,
        limits: Limits,
        live: &mut impl FnMut() -> Capacity,
    ) -> Result<()> {
        live().admit(limits)?;
        self.state_headroom()?;
        self.fence(lease)?;
        self.allocate(lease)?;
        lease.held = self.claim_image(&lease.attempt, false)?;
        lease.held.as_ref().ok_or(Error::Ownership)?;
        self.fence(lease)?;
        self.db
            .execute("INSERT INTO dispatch VALUES(?)", [&lease.attempt])?;
        self.point("dispatch");
        self.fence(lease)?;
        Ok(())
    }

    fn execute(&self, lease: &Lease, limits: Limits, load: Load) -> Result<Receipt> {
        let measured = load.peak;
        self.db.execute(
            "INSERT INTO usage VALUES(?,?,?,?,?,?,?,?)",
            params![
                lease.attempt,
                measured.cpu_millis.to_string(),
                measured.ram_bytes.to_string(),
                measured.processes.to_string(),
                measured.scratch_bytes.to_string(),
                measured.files.to_string(),
                load.written_bytes.to_string(),
                load.output_bytes.to_string()
            ],
        )?;
        self.point("measured");
        let pressure = load.assess(limits)?;
        // Synthetic preprocessing. Only a pinned header is ever substituted.
        let artifact = lease.snapshot.build();
        self.fence(lease)?;
        self.db.execute(
            "INSERT INTO capture VALUES(?,?)",
            params![lease.attempt, artifact.hex()],
        )?;
        self.point("captured");
        self.fence(lease)?;
        let seal = Id::bind((
            "stopped-1",
            lease.binding,
            lease.nonce,
            artifact,
            lease.warm,
            pressure,
        ));
        Ok(Receipt {
            warm: lease.warm,
            pressure,
            artifact,
            seal,
        })
    }

    pub fn verify(&self, job: Job, receipt: &Receipt) -> Result<bool> {
        let binding = job.binding(self.runner);
        Ok(self
            .db
            .prepare(
                "SELECT 1 FROM job JOIN released USING(attempt) JOIN capture USING(attempt)
            WHERE attempt=? AND binding=? AND artifact=? AND warm=? AND receipt=?",
            )?
            .exists(params![
                job.attempt.hex(),
                binding.hex(),
                receipt.artifact.hex(),
                receipt.warm,
                receipt.seal.hex()
            ])?)
    }

    fn state_headroom(&self) -> Result<()> {
        let stat = rustix::fs::statvfs(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&self.root)
        ))
        .map_err(|_| Error::Storage)?;
        Self::check_space(
            stat.f_bavail.saturating_mul(stat.f_frsize),
            stat.f_files,
            stat.f_favail,
        )
    }

    fn check_space(bytes: u64, total_inodes: u64, free_inodes: u64) -> Result<()> {
        if total_inodes == 0 {
            return Err(Error::Unsupported);
        }
        if bytes < (16 << 20) || free_inodes < 16 {
            return Err(Error::Storage);
        }
        Ok(())
    }

    fn point(&self, _name: &str) {
        #[cfg(test)]
        if let Some(hook) = self.hook {
            hook(_name, &self.clock);
        }
    }
}

#[cfg(test)]
mod tests;
