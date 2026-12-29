//! Independent plans may overlap. A single plan retains its original order.
use super::*;
use crate::{
    admission::{self, Claim, Controller, worker::fresh},
    supervisor::Limits as Resources,
};
use sandbox::Room;
use std::cell::RefCell;

impl From<admission::Error> for Error {
    fn from(e: admission::Error) -> Self {
        Self::Admission(e)
    }
}

impl<'p> Runner<'p> {
    /// Run in an existing admission pool. Budget all persistent evidence
    /// in the policy's fixed growth and use the same volume for both journals.
    pub fn create_pooled(
        pool: &Path,
        dir: &Path,
        plan: &'p Locked,
        stamp: Stamp,
        worker: &[u8],
        limits: Limits,
    ) -> Result<Self> {
        Self::create_on(
            Pooled::host(pool, dir, dir.parent().ok_or(Error::Storage)?)?,
            dir,
            plan,
            stamp,
            worker,
            limits,
        )
    }

    /// Stop an unfinished service before reconciling its resource claims.
    pub fn open_pooled(pool: &Path, dir: &Path, plan: &'p Locked) -> Result<Self> {
        Self::open_on(Pooled::host(pool, dir, dir)?, dir, plan)
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Phase {
    Handoff,
    Running,
    Stopped,
}

pub(super) struct Pooled {
    dir: PathBuf,
    pool: PathBuf,
    identity: Id,
    slot: RefCell<Option<Slot>>,
}

struct Slot {
    owner: Controller,
    attempt: Id,
    group: String,
    deadline: i64,
    checked: i64,
}

fn demand(limits: &Limits) -> Result<Resources> {
    Ok(Resources {
        cpu_millis: limits.cpu_percent.checked_mul(10).ok_or(Error::Space)?,
        ram_bytes: limits.memory_bytes,
        processes: limits.tasks,
        // Capture, journal rollback and room for the stage and metadata.
        scratch_bytes: 2 * MAX_BYTES as u64 + (16 << 20),
        files: 8,
    })
}

impl Pooled {
    fn host(pool: &Path, dir: &Path, volume: &Path) -> Result<Box<dyn Host>> {
        Ok(Box::new(Self {
            dir: dir.into(),
            pool: pool.into(),
            identity: admission::identity(pool, volume)?,
            slot: RefCell::default(),
        }))
    }

    pub(super) fn reconcile(&self, db: &Connection) -> Result<()> {
        let ids = db
            .prepare("SELECT attempt FROM lease")?
            .query_map([], |r| Ok(Id::bind(("trial", r.get::<_, String>(0)?))))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let owner = fresh(|| Controller::open(&self.pool))?;
        owner.verify_returned(self.identity, &ids)?;
        Ok(())
    }

    pub(super) fn reserve(&self, turn: &Turn, limits: &Limits, seconds: u64) -> Result<()> {
        let owner = fresh(|| Controller::open(&self.pool))?;
        let attempt = Id::bind(("trial", &*turn.attempt));
        let group = owner.job(self.identity, &service(&turn.attempt))?;
        let deadline = seconds
            .checked_mul(1000)
            .and_then(|ms| i64::try_from(ms).ok())
            .and_then(|ms| boot_ms().checked_add(ms))
            .ok_or(admission::Error::Expired)?;
        owner.reserve_job(&Claim {
            attempt,
            limits: demand(limits)?,
            deadline_boot_ms: deadline,
            scratch: Some(self.dir.clone()),
        })?;
        self.slot.replace(Some(Slot {
            owner,
            attempt,
            group,
            deadline,
            checked: 0,
        }));
        Ok(())
    }

    pub(super) fn unexpired(&self) -> Ended<()> {
        if self
            .slot
            .borrow()
            .as_ref()
            .is_none_or(|s| boot_ms() >= s.deadline)
        {
            return Err((End::Interrupted, "admission expired".into()));
        }
        Ok(())
    }

    pub(super) fn check(&self, phase: Phase) -> Ended<()> {
        let mut slot = self.slot.borrow_mut();
        let interrupted = |error| (End::Interrupted, format!("admission {error:?}"));
        let slot = slot
            .as_mut()
            .ok_or_else(|| interrupted(admission::Error::Lost))?;
        let now = boot_ms();
        if phase != Phase::Running || now - slot.checked >= 100 {
            slot.owner
                .monitor(slot.attempt, phase == Phase::Handoff)
                .map_err(interrupted)?;
            // A slow observation must not immediately trigger another one.
            slot.checked = boot_ms();
        }
        if boot_ms() >= slot.deadline {
            return Err(interrupted(admission::Error::Expired));
        }
        Ok(())
    }

    pub(super) fn release(&self) -> Result<()> {
        let Some(slot) = self.slot.take() else {
            return Ok(());
        };
        Ok(slot.owner.return_job(slot.attempt)?)
    }
}

impl Host for Pooled {
    fn pool(&self) -> Option<&Self> {
        Some(self)
    }
    fn digest(&self) -> String {
        modernflowbench_core::inventory::digest(&serde_json::json!([
            "pooled-trial-1",
            Systemd.digest(),
            sandbox::pinned_start(),
            self.identity.hex()
        ]))
    }
    fn ready(&self) -> Result<()> {
        Systemd.ready()
    }
    fn clear(&self, name: &str) -> Result<Proof> {
        let token = name
            .strip_prefix("mfb-trial-")
            .and_then(|n| n.strip_suffix(".service"))
            .ok_or(Error::Stale)?;
        let id = Id::bind(("trial", token));
        let owner = fresh(|| Controller::open(&self.pool))?;
        match owner.binding(self.identity, id, name)? {
            None => Ok(Proof::Absent),
            Some((path, pin)) => sandbox::clear_pinned(&path, &pin),
        }
    }
    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>> {
        let slot = self.slot.borrow();
        let slot = slot.as_ref().ok_or(Error::Stale)?;
        let (owner, id) = (&slot.owner, slot.attempt);
        let pin = fresh(|| owner.stage_input(id, &id.0))?;
        fresh(|| owner.prepare(id, &slot.group))?;
        let (room, worker, bytes) = Systemd::launch(spec, Some((pin, &slot.group)))?;
        start(owner, id, spec, worker, bytes)?;
        Ok(room)
    }
}

fn start(owner: &Controller, id: Id, spec: &Spec<'_>, worker: File, bytes: u64) -> Result<()> {
    // Bubblewrap has copied the worker with --ro-bind-data. The waiting
    // shell still has the original memfd open on descriptor 4.
    worker.set_len(0)?;
    fresh(|| owner.record_files(id, bytes, spec.memory))?;
    fresh(|| owner.start(id))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pooled_start_frees_the_worker_copy_and_respects_the_group_limit() {
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::os::unix::fs::MetadataExt;
        let (dir, owner, id) = admission::tests::waiting_trial();
        let plan = modernflowbench_core::suite::fixture::locked();
        let spec = Spec {
            name: "one",
            worker: b"adapter",
            start: plan.start(&plan.schedule()[0].arm_id).unwrap(),
            limits: &super::super::tests::setup().limits,
            memory: 60,
            seconds: 10,
        };
        let mut worker = File::from(memfd_create("worker", MemfdFlags::CLOEXEC).unwrap());
        worker.write_all(spec.worker).unwrap();
        let shell = worker.try_clone().unwrap();
        assert!(shell.metadata().unwrap().blocks() > 0);
        start(&owner, id, &spec, worker, 45).unwrap();
        assert_eq!(shell.metadata().unwrap().blocks(), 0);
        let db = crate::broker::storage::connect(&dir.0.join("pool.sqlite3")).unwrap();
        let credit: u64 = db
            .query_row(
                "SELECT bytes FROM initial_files JOIN ready USING(attempt) WHERE attempt=?",
                [id.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(credit, 40);
    }

    #[test]
    fn claims_cover_all_trial_limits() {
        let mut limits = super::super::tests::setup().limits;
        limits.cpu_percent = 75;
        assert_eq!(
            demand(&limits).unwrap(),
            Resources {
                cpu_millis: 750,
                ram_bytes: 1 << 28,
                processes: 32,
                scratch_bytes: 144 << 20,
                files: 8,
            }
        );
        limits.cpu_percent = u64::MAX;
        assert_eq!(demand(&limits), Err(Error::Space));
    }
}
