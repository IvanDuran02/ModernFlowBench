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

#[derive(Clone, Copy, PartialEq, Eq)]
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

fn interrupted(error: admission::Error) -> (End, String) {
    (End::Interrupted, format!("admission {error:?}"))
}

/// What one trial needs of this computer.
pub(crate) fn demand(limits: &Limits) -> Result<Resources> {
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

    pub(super) fn reserve(&self, turn: &Turn, limits: Resources, seconds: u64) -> Result<()> {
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
            limits,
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
        fresh(|| self.observe(phase)).map_err(interrupted)
    }

    fn observe(&self, phase: Phase) -> std::result::Result<(), admission::Error> {
        let mut slot = self.slot.borrow_mut();
        let slot = slot.as_mut().ok_or(admission::Error::Lost)?;
        let now = boot_ms();
        if phase != Phase::Running || now - slot.checked >= 100 {
            slot.owner.observe(slot.attempt, phase == Phase::Handoff)?;
            // A slow observation must not immediately trigger another one.
            slot.checked = boot_ms();
        }
        if boot_ms() >= slot.deadline {
            return Err(admission::Error::Expired);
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

// Keep 40 s of the 60 s grace period for shutdown (up to 30 s) and
// collection. The service, pool, lease and login can expire at different
// times. All must cover the full trial.
const CLEANUP_MS: i64 = 40_000;

/// Latest time to stop a worker that leaves enough of that for the cleanup.
pub(super) fn latest_stop(
    pool: Option<&Pooled>,
    approval: Option<&Inference<'_>>,
    service_end: i64,
) -> Ended<i64> {
    let mut end = service_end;
    if let Some(pool) = pool {
        let slot = pool.slot.borrow();
        end = end.min(
            slot.as_ref()
                .ok_or_else(|| interrupted(admission::Error::Lost))?
                .deadline,
        );
    }
    if let Some(a) = approval {
        let covered = if a.lease.declared() {
            a.broker.subscription_deadline(&a.lease)
        } else {
            a.broker.handoff_deadline(&a.lease, a.request_cap)
        }
        .map_err(|error| (End::Interrupted, format!("{error:?}")))?;
        end = end.min(covered);
    }
    Ok(end - CLEANUP_MS)
}

fn latest_start(
    pool: Option<&Pooled>,
    approval: Option<&Inference<'_>>,
    seconds: u64,
    service_end: i64,
) -> Ended<i64> {
    Ok(latest_stop(pool, approval, service_end)? - 1000 * seconds as i64)
}

fn check(cancel: &AtomicBool, now: i64, until: i64) -> Ended<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err((End::Cancelled, "cancelled".into()));
    }
    if now >= until {
        return Err((End::Interrupted, "deadline before handoff".into()));
    }
    Ok(())
}

pub(super) fn before_launch(
    pool: Option<&Pooled>,
    approval: Option<&Inference<'_>>,
    cancel: &AtomicBool,
    seconds: u64,
    service_end: i64,
    open_ms: i64,
) -> Ended<()> {
    if let Some(pool) = pool {
        pool.check(Phase::Handoff)?;
    }
    let until = latest_start(pool, approval, seconds, service_end)?;
    check(cancel, boot_ms(), until).map_err(|(end, mut detail)| {
        if end == End::Interrupted && open_ms >= 1000 * GRACE_SECONDS as i64 - CLEANUP_MS {
            detail = format!(
                "opening the sandbox took too long ({}.{:03} seconds)",
                open_ms / 1000,
                open_ms % 1000
            );
        }
        (end, detail)
    })
}

fn wait_until(began: i64, latest: i64) -> i64 {
    latest.min(began + 10_000)
}

// The durable launch uses up the cell. Start the worker clock only
// after the last uncontested reading, with consent still in force.
pub(super) fn handoff(
    pool: Option<&Pooled>,
    approval: Option<&Inference<'_>>,
    cancel: &AtomicBool,
    seconds: u64,
    service_end: i64,
) -> Ended<Reading> {
    #[cfg(test)]
    let waiting = tests::WAITING.take();
    #[cfg(test)]
    let pool = pool.or(waiting.as_ref());

    let began = boot_ms();
    loop {
        let latest = latest_start(pool, approval, seconds, service_end)?;
        let until = wait_until(began, latest);
        check(cancel, boot_ms(), until)?;
        if let Some(pool) = pool {
            match pool.observe(Phase::Handoff) {
                Err(error) if admission::worker::retry_reading(error) => {
                    std::thread::sleep(sandbox::TICK);
                    continue;
                }
                Err(error) => return Err(interrupted(error)),
                Ok(()) => (),
            }
        }
        let start = Reading::now();
        check(cancel, start.ms(), until)?;
        return Ok(start);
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
use tests::boot_ms;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admission::tests::HOOK;
    use std::cell::Cell;

    thread_local! {
        pub(super) static WAITING: Cell<Option<Pooled>> = const { Cell::new(None) };
        static REPORTS: Cell<u32> = const { Cell::new(0) };
        /// How long others go on reporting, from the first reading on.
        static UNTIL: Cell<i64> = const { Cell::new(0) };
        static DURING: Cell<i64> = const { Cell::new(0) };
        static ELAPSED: Cell<i64> = const { Cell::new(0) };
    }

    pub(super) fn boot_ms() -> i64 {
        broker::boot_ms() + ELAPSED.get()
    }

    /// Longer than the whole trial of one second. A number of readings could
    /// take more than the ten seconds of the handoff on a busy computer.
    fn compete(owner: &Controller) {
        owner.pressure().unwrap();
        if UNTIL.get() == 0 {
            UNTIL.set(boot_ms() + 1_100);
        }
        if boot_ms() < UNTIL.get() {
            HOOK.set(Some(compete));
        }
    }

    fn waiting() -> (crate::broker::tests::Scratch, Pooled) {
        let (dir, owner, attempt) = admission::tests::pending_handoff();
        let slot = Slot {
            owner,
            attempt,
            group: String::new(),
            deadline: boot_ms() + 60_000,
            checked: boot_ms(),
        };
        let pool = Pooled {
            dir: dir.0.clone(),
            pool: dir.0.clone(),
            identity: Id::of(b"pool"),
            slot: RefCell::new(Some(slot)),
            machine: None,
        };
        (dir, pool)
    }

    #[test]
    fn a_recorded_launch_waits_for_an_uncontested_handoff() {
        use super::super::tests::{Fake, check_end_with_detail, hasty, saved};
        let plan = hasty();
        for end in [End::Collected, End::Timeout] {
            check_end_with_detail(end, None, "after a long handoff", || {
                let fake = Fake::new(move |inside, _| {
                    // Only the first line releases this worker. Use the
                    // harness's absolute clock for its first command.
                    let start = boot_ms();
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    let report = serde_json::json!({"format":"activity-report-1","commands":[{
                        "start_ms":start,"end_ms":boot_ms(),"steps":["pytest"],"cwd":"/work",
                        "status":"passed","start_state":1,"end_state":1
                    }],"final_state":1});
                    fs::write(saved(inside), report.to_string()).unwrap();
                    if end == End::Collected {
                        inside.answer();
                    } else {
                        assert_eq!(inside.line(), None);
                    }
                });
                let mut runner = fake.create(&plan).unwrap();
                let turn = runner.turn().unwrap().unwrap();
                // Attach the pool only for the final check.
                let (_dir, pool) = waiting();
                WAITING.set(Some(pool));
                HOOK.set(Some(compete));
                let trial = runner.run(turn, None, &AtomicBool::new(false)).unwrap();
                assert!(UNTIL.take() != 0 && HOOK.take().is_none());
                let duration = trial.report().duration_ms.unwrap();
                let receipt = runner.receipts().unwrap().remove(0);
                let activity = runner.activity(&receipt).unwrap().unwrap();
                let seen = activity.observed().get().unwrap();
                assert_eq!(seen.duration_ms, duration);
                assert!(seen.model.is_empty() && seen.between_calls.is_empty());
                assert!(seen.provider_limit.is_empty() && seen.file_states.is_empty());
                if trial.report().paused_ms == Some(0) {
                    assert_eq!(duration >= 1000, end == End::Timeout);
                    assert!(seen.pauses.is_empty());
                    let check = &activity.commands().unwrap()[0];
                    assert!(check.start_ms < 1000);
                    let summary = activity.summary();
                    let first = &summary.checks.get().unwrap().first_check_ms;
                    assert_eq!(first.get(), Ok(&check.start_ms));
                    let split = summary.split.get().unwrap();
                    assert_eq!(split.checks_ms, check.end_ms - check.start_ms);
                    assert_eq!(split.checks_ms + split.idle_ms, duration);
                }
                trial
            });
        }
    }

    #[test]
    fn a_retry_cannot_restart_the_ten_second_wait() {
        let (_dir, pool) = waiting();
        let cancel = AtomicBool::new(false);
        let service_end = boot_ms() + 61_000;
        HOOK.set(Some(|owner| {
            owner.pressure().unwrap();
            // Advancing the clock takes us to the wait limit. The service
            // and reservation would still have time for another reading.
            ELAPSED.set(10_000);
            HOOK.set(Some(|_| panic!("extra reading after the wait expired")));
        }));
        let result = handoff(Some(&pool), None, &cancel, 1, service_end);
        assert_eq!(ELAPSED.take(), 10_000);
        HOOK.take();
        assert_eq!(
            result.err(),
            Some((End::Interrupted, "deadline before handoff".into()))
        );
    }

    #[test]
    fn a_worker_still_waiting_for_its_first_line_cannot_time_out() {
        use super::super::tests::{Fake, hasty};
        let plan = hasty();
        let fake = Fake::new(|_, _| panic!("worker started"));
        let mut runner = fake.create(&plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let (_dir, pool) = waiting();
        // The reservation has time left, but not for the plan plus cleanup.
        pool.slot.borrow_mut().as_mut().unwrap().deadline = boot_ms() + 40_500;
        WAITING.set(Some(pool));
        let trial = runner.run(turn, None, &AtomicBool::new(false)).unwrap();
        let r = trial.report();
        assert_eq!(r.end, End::Interrupted);
        assert_eq!(r.detail.as_deref(), Some("deadline before handoff"));
        assert_eq!((r.duration_ms, r.paused_ms), (Some(0), Some(0)));
        assert_eq!(r.pause_reason(), None);
        let receipt = runner.receipts().unwrap().remove(0);
        let activity = runner.activity(&receipt).unwrap().unwrap();
        let seen = activity.observed().get().unwrap();
        assert_eq!(seen.duration_ms, 0);
        assert_eq!(seen.cutoff_ms, None);
        assert!(seen.pauses.is_empty() && seen.file_states.is_empty());
        assert_eq!(
            activity.commands().unwrap_err(),
            modernflowbench_core::suite::activity::Reason::NotReported
        );
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        assert_eq!(
            runner
                .trial(&runner.receipts().unwrap()[0])
                .unwrap()
                .report(),
            r
        );

        // Even a deadline passed between the final reading and the first
        // socket write cannot turn an unstarted worker into a failed answer.
        let (stream, mut worker) = UnixStream::pair().unwrap();
        worker.set_nonblocking(true).unwrap();
        let mut quiet = |_| {};
        let mut talk = Talk {
            program: None,
            pool: None,
            db: &Connection::open_in_memory().unwrap(),
            plan: &plan,
            stream: &stream,
            session: "one",
            heard: Default::default(),
            halt: &|_| true,
            after: 0,
            offline: Default::default(),
            breaks: Default::default(),
            cancel: &AtomicBool::new(false),
            watch: Watch::scripted(&[(10, 10)], TimeLimit::at(10)),
            timing: Default::default(),
            on_wait: RefCell::new(&mut quiet),
            remaining: 0,
            pending: None,
            summary: None,
            operations: 0,
            recorder: None,
        };
        assert_eq!(talk.run(b"task\n", None).unwrap_err().0, End::Interrupted);
        assert_eq!(
            worker.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn nobody_waits_for_a_reply_without_time_or_memory() {
        use crate::broker::Left;
        let (dir, pool) = waiting();
        let cancel = AtomicBool::new(false);
        let plan = modernflowbench_core::suite::fixture::locked();
        let db = Connection::open_in_memory().unwrap();
        let (stream, _worker) = UnixStream::pair().unwrap();
        let now = boot_ms();
        let left = |pool, deadline, last_reply| {
            let mut quiet = |_| {};
            let talk = Talk {
                program: None,
                pool,
                db: &db,
                plan: &plan,
                stream: &stream,
                session: "one",
                heard: Default::default(),
                halt: &|_| true,
                after: last_reply - deadline,
                offline: Default::default(),
                breaks: Default::default(),
                cancel: &cancel,
                watch: Watch::new(Reading::now(), TimeLimit::at(deadline)),
                timing: Default::default(),
                on_wait: RefCell::new(&mut quiet),
                remaining: 0,
                pending: None,
                summary: None,
                operations: 0,
                recorder: None,
            };
            talk.left()
        };
        let Left { send, reply } = left(None, now + 60_000, now + 80_000).unwrap();
        assert!((55..=60).contains(&send.as_secs()) && (75..=80).contains(&reply.as_secs()));
        // Too late to send, but not for a reply to what was sent before.
        let late = left(Some(&pool), now, now + 20_000).unwrap();
        assert!(late.send.is_zero() && late.reply.as_secs() >= 15);
        assert_eq!(left(None, now - 1, now), None);
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(left(None, now + 60_000, now + 80_000), None);
        cancel.store(false, Ordering::Relaxed);
        admission::tests::group(&dir.0, "memory.current", "106");
        pool.slot.borrow_mut().as_mut().unwrap().checked = 0;
        assert_eq!(left(Some(&pool), now + 50_000, now + 55_000), None);
    }

    #[test]
    fn the_service_and_lease_must_cover_work_and_cleanup() {
        use super::super::tests::{Account, Fake};
        let cancel = AtomicBool::new(false);
        let plan = modernflowbench_core::suite::fixture::locked();
        let fake = Fake::new(|_, _| unreachable!());
        let turn = fake.create(&plan).unwrap().turn().unwrap().unwrap();
        let account = Account::new(100, 10);
        let mut script = |_: &str| unreachable!();
        let mut a = account.inference(&turn, &mut script).unwrap();
        assert_eq!(wait_until(100, 159_000), 10_100);
        assert_eq!(wait_until(100, 2_000), 2_000);
        let deadline = a.lease.terms().deadline_boot_ms;
        let err = Some((End::Interrupted, "deadline before handoff".into()));
        assert_eq!(
            handoff(None, None, &cancel, 1, boot_ms() + 40_500).err(),
            err
        );
        // The service has time but the synthetic lease only lasts 1800 s.
        assert_eq!(
            handoff(None, Some(&a), &cancel, 1800, deadline + 60_000).err(),
            err
        );
        // The synthetic account only guarantees requests of up to two units.
        a.request_cap = 3;
        assert_eq!(
            latest_start(None, Some(&a), 1, deadline),
            Err((End::Interrupted, "Unenforceable".into()))
        );
        let (_dir, pool) = waiting();
        // A reading that took the last of the available time is unusable.
        HOOK.set(Some(|_| {
            std::thread::sleep(std::time::Duration::from_millis(250))
        }));
        assert_eq!(
            handoff(Some(&pool), None, &cancel, 1, boot_ms() + 41_200).err(),
            err
        );
        HOOK.take();
    }

    #[test]
    fn the_pool_check_can_notice_cancellation_before_launch() {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        let (_dir, pool) = waiting();
        HOOK.set(Some(|_| CANCEL.store(true, Ordering::Relaxed)));
        let ready = before_launch(Some(&pool), None, &CANCEL, 1, boot_ms() + 61_000, 0);
        assert!(CANCEL.swap(false, Ordering::Relaxed));
        assert_eq!(ready, Err((End::Cancelled, "cancelled".into())));
    }

    #[test]
    fn the_launch_requires_a_current_reading_and_enough_pool_time() {
        let (_dir, pool) = waiting();
        let cancel = AtomicBool::new(false);
        let ready = || before_launch(Some(&pool), None, &cancel, 1, boot_ms() + 61_000, 0);
        // A competing report can keep a running worker going. It cannot
        // authorize a launch. The check must read again.
        HOOK.set(Some(|owner| {
            owner.pressure().unwrap();
            HOOK.set(Some(|_| REPORTS.set(2)));
        }));
        ready().unwrap();
        assert_eq!(REPORTS.get(), 2);
        pool.slot.borrow_mut().as_mut().unwrap().deadline = boot_ms() + 40_500;
        assert_eq!(
            ready(),
            Err((End::Interrupted, "deadline before handoff".into()))
        );
    }

    #[test]
    fn a_handoff_wait_stops_on_lost_consent_cancellation_or_emergency() {
        use super::super::tests::{Account, Fake};
        let (dir, pool) = waiting();
        let cancel = AtomicBool::new(false);
        let plan = modernflowbench_core::suite::fixture::locked();
        let fake = Fake::new(|_, _| unreachable!());
        let turn = fake.create(&plan).unwrap().turn().unwrap().unwrap();
        let account = Account::new(100, 10);
        let mut script = |_: &str| unreachable!();
        let approval = account.inference(&turn, &mut script).unwrap();
        approval.broker.revoke(&approval.lease).unwrap();
        let wait = |a| {
            handoff(Some(&pool), a, &cancel, 1, boot_ms() + 60_000)
                .err()
                .unwrap()
        };
        HOOK.set(Some(|_| panic!("late pressure check")));
        assert_eq!(wait(Some(&approval)).0, End::Interrupted);
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(wait(None).0, End::Cancelled);
        HOOK.take();
        cancel.store(false, Ordering::Relaxed);
        admission::tests::group(&dir.0, "memory.current", "106");
        // An actual emergency is final. A retry would see another reading.
        HOOK.set(Some(|_| HOOK.set(Some(|_| panic!("retried emergency")))));
        assert_eq!(wait(None), interrupted(admission::Error::Interrupted));
        HOOK.take();
    }

    #[test]
    fn a_missing_counter_during_handoff_is_measured_again() {
        let (_dir, pool) = waiting();
        HOOK.set(Some(admission::tests::miss_one_counter));
        handoff(
            Some(&pool),
            None,
            &AtomicBool::new(false),
            1,
            boot_ms() + 60_000,
        )
        .unwrap();
        assert!(HOOK.take().is_none());
    }

    #[test]
    fn the_monitor_interval_starts_after_the_measurement() {
        let (_dir, pool) = waiting();
        HOOK.set(Some(|_| {
            std::thread::sleep(std::time::Duration::from_millis(2));
            DURING.set(boot_ms());
        }));
        pool.check(Phase::Handoff).unwrap();
        assert!(DURING.get() > 0);
        assert!(pool.slot.borrow().as_ref().unwrap().checked >= DURING.get());

        // The next running check is due 100 ms after that observation.
        pool.slot.borrow_mut().as_mut().unwrap().checked -= 100;
        HOOK.set(Some(|_| DURING.set(0)));
        pool.check(Phase::Running).unwrap();
        assert_eq!(DURING.get(), 0);
    }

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

    /// Everything of the fake sandbox, but in a pool.
    struct Mixed(super::super::tests::Fake, Pooled);

    impl Host for Mixed {
        fn pool(&self) -> Option<&Pooled> {
            Some(&self.1)
        }
        fn ready(&self) -> Result<()> {
            self.0.ready()
        }
        fn digest(&self) -> String {
            self.1.digest()
        }
        fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>> {
            self.0.open(spec)
        }
        fn clear(&self, name: &str) -> Result<Proof> {
            self.0.clear(name)
        }
    }

    /// Such a program never ran in one, so its sandbox is not there.
    #[test]
    fn a_pool_does_not_end_an_installed_program() {
        use super::super::tests::{Fake, installed, never, setup};
        let plan = installed::plan("gpt-5");
        let fake = Fake::new(|_, _| ());
        let path = fake.dir().with_file_name("program");
        installed::executable(&path, b"installed");
        let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
        let mut runner = installed::start(&fake, &plan, agent, setup().limits);
        runner.crash = Some("launched");
        let turn = runner.turn().unwrap().unwrap();
        assert!(runner.run(turn, None, &never()).is_err());
        drop(runner);
        fake.events();
        let (dir, _owner, identity) = admission::tests::waiting_trial();
        let pool = Pooled {
            dir: fake.dir(),
            pool: dir.0.clone(),
            identity,
            slot: RefCell::default(),
            machine: None,
        };
        let host = Box::new(Mixed(fake.clone(), pool));
        let opened = Runner::open_on(host, &fake.dir(), &plan);
        assert_eq!(opened.err(), Some(Error::Version));
        assert!(fake.events().is_empty());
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
            extra: &Extra::default(),
            version: wire::SCRIPT,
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
        pool.reserve(&turn, demand(&limits).unwrap(), 60).unwrap();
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
