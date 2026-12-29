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
    #[cfg(test)]
    machine: Option<tests::Machine>,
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
            #[cfg(test)]
            machine: None,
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

    fn controller(&self) -> Result<Controller> {
        #[cfg(test)]
        if let Some(machine) = &self.machine {
            return Ok(machine.owner.take().unwrap());
        }
        Ok(fresh(|| Controller::open(&self.pool))?)
    }

    fn launch(
        &self,
        spec: &Spec<'_>,
        pin: File,
        group: &str,
    ) -> Result<(Box<dyn Room>, File, u64)> {
        #[cfg(test)]
        if let Some(machine) = &self.machine {
            return machine.launch(&self.pool, spec);
        }
        Systemd::launch(spec, Some((pin, group)))
    }

    pub(super) fn reserve(&self, turn: &Turn, limits: &Limits, seconds: u64) -> Result<()> {
        let owner = self.controller()?;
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
        owner.prepare_job(id, &slot.group)?;
        let (room, worker, bytes) = self.launch(spec, pin, &slot.group)?;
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

    use std::cell::Cell;

    // Replace only the host readings and the systemd sandbox. The test
    // goes through the same Pooled::reserve and Host::open as the runner.
    pub(super) struct Machine {
        pub(super) owner: Cell<Option<Controller>>,
        fake: super::super::tests::Fake,
        worker: File,
    }

    impl Machine {
        pub(super) fn launch(
            &self,
            dir: &Path,
            spec: &Spec<'_>,
        ) -> Result<(Box<dyn Room>, File, u64)> {
            admission::tests::populate(dir, spec.name);
            Ok((self.fake.open(spec)?, self.worker.try_clone()?, 45))
        }
    }

    #[test]
    fn pooled_start_frees_the_worker_copy_and_respects_the_group_limit() {
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::os::unix::fs::MetadataExt;
        let (dir, owner, identity) = admission::tests::waiting_trial();
        let plan = modernflowbench_core::suite::fixture::locked();
        let fake = super::super::tests::Fake::new(|_, _| unreachable!());
        let runner = fake.create(&plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut limits = super::super::tests::setup().limits;
        limits.memory_bytes = 100;
        let spec = Spec {
            name: &service(&turn.attempt),
            worker: b"worker",
            start: plan.start(&turn.place.arm_id).unwrap(),
            limits: &limits,
            memory: 60,
            seconds: 10,
        };
        let mut worker = File::from(memfd_create("worker", MemfdFlags::CLOEXEC).unwrap());
        worker.write_all(spec.worker).unwrap();
        let shell = worker.try_clone().unwrap();
        assert!(shell.metadata().unwrap().blocks() > 0);
        let pool = Pooled {
            dir: dir.0.clone(),
            pool: dir.0.clone(),
            identity,
            slot: RefCell::default(),
            machine: Some(Machine {
                owner: Cell::new(Some(owner)),
                fake,
                worker,
            }),
        };
        pool.reserve(&turn, &limits, 60).unwrap();
        let room = pool.open(&spec).unwrap();
        room.stop(None).unwrap();
        assert_eq!(shell.metadata().unwrap().blocks(), 0);
        let id = Id::bind(("trial", &*turn.attempt));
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
                scratch_bytes: 208 << 20,
                files: 8,
            }
        );
        limits.cpu_percent = u64::MAX;
        assert_eq!(demand(&limits), Err(Error::Space));
    }
}
