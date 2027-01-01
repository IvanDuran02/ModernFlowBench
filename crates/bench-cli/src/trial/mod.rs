//! Run the trials of a locked plan, one confined worker at a time. Library
//! only: no command can start a worker yet, and inference is synthetic.
//!
//! The coordinator writes down what it is about to do, starts a worker in a
//! disposable sandbox, answers its requests, stops everything in the sandbox,
//! and only then reads what the worker left.
mod disks;
mod extra;
mod files;
pub mod grading;
pub mod harness;
mod journal;
mod listen;
mod pooled;
mod recording;
mod sandbox;
mod subscription;
mod watch;
mod wire;

#[cfg(test)]
use crate::broker::Simulated;
use crate::broker::{
    self, Billing, Broker, CallMonitor, Id, Left, Outcome, Provider, Purpose, Request, Route,
    Scope, Status, boot_ms,
    storage::{DirectoryLock, is_at, lock},
};
use crate::prepare::{self, Installation, Tools};
use extra::Extra;
use files::Problem;
use harness::Installed;
use listen::{Approval, Calling, Halt, Heard, overfull};
#[cfg(test)]
use modernflowbench_core::suite::Tree;
use modernflowbench_core::suite::{
    Cell, End, Limits, Locked, MAX_BYTES, MAX_FILE, Missing, Namespace, Proof, Quota, Refusal,
    Report, Run, Setup, Sha, Stamp, Start, TRIAL_GRACE_SECONDS as GRACE_SECONDS, Trial, own_exit,
};
use recording::Recorder;
use rusqlite::Connection;
use sandbox::{Host, Spec, Systemd};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    fs::{self, DirBuilder, File},
    io::{self, Read},
    ops::ControlFlow,
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[cfg(test)]
use std::{collections::BTreeSet, io::Write};
use watch::{Mark, Reading, TimeLimit, Watch};

pub use disks::{Visible, visible};
pub use journal::{
    Receipt,
    computer::{Computer, Noted},
};
pub(crate) use pooled::demand;
pub(crate) use wire::MAX_REQUEST;

/// Memory that a worker needs at least, besides its own file and those of its
/// arm. The lab checks that this is enough for a script.
const LEAST_MEMORY: u64 = 32 << 20;
/// A worker that nobody listened to for this long may have needed that time.
const ABSENT_MS: i64 = 1000;
/// How long an attempt waits for a connection to its provider, and between
/// two tries.
const OFFLINE_MS: i64 = 60_000;
const RECONNECT_MS: i64 = 1000;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// A shared pool refused the claim or could not prove cleanup.
    Admission(crate::admission::Error),
    /// The turn failed and its reservation could not be returned.
    Cleanup(Box<Error>, Box<Error>),
    /// The plan or a stored record does not allow this.
    Refused(Refusal),
    /// The folder or database is missing, unsafe, damaged or full.
    Storage,
    /// There is already something at this path. Open it if it is a run.
    Exists,
    /// Another version of the journal or the sandbox started this run.
    Version,
    /// Another coordinator has this run open.
    Busy,
    /// Too little space for what a worker could leave.
    Space,
    /// This computer cannot start a sandbox, or cannot say whether an earlier
    /// one has ended. The worker of this turn did not get its task.
    Sandbox(&'static str),
    /// A tool of the prepared project is missing, has other bytes, or nobody
    /// prepared the project with it. No worker got a task.
    Tools(prepare::Error),
    /// Nobody can tell whether this service has ended.
    Stuck(String),
    /// The broker could not end the approval. The trial is recorded, unless
    /// this names another error.
    Unrevoked(Option<Box<Error>>),
    /// A new attempt was cancelled before reservation.
    Cancelled,
    /// No new task may start in this provider window.
    Provider {
        reason: broker::Error,
        message: String,
    },
    /// Another attempt took this turn.
    Stale,
    /// This permission belongs to something else or has ended, or the plan
    /// forbids it.
    Scope,
}
pub type Result<T> = std::result::Result<T, Error>;

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl From<broker::Error> for Error {
    fn from(error: broker::Error) -> Self {
        match error {
            broker::Error::Busy => Self::Busy,
            broker::Error::Version => Self::Version,
            _ => Self::Storage,
        }
    }
}

/// What the broker calls this plan.
pub(crate) fn plan_id(plan: &Locked) -> Id {
    Id::bind(("plan", plan.draft().digest()))
}

/// What the broker calls an attempt.
fn known_as(attempt: &str) -> Id {
    Id::bind(("trial", attempt))
}

/// One place in the schedule for one new attempt. It allows nothing yet.
#[derive(Debug, PartialEq, Eq)]
pub struct Turn {
    cell: usize,
    place: Cell,
    attempt: Namespace,
    retry_of: Option<Namespace>,
    /// Digest of the setup, because another run can have the same plan.
    run: String,
    plan: Id,
    data: Id,
}

impl Turn {
    #[must_use]
    pub fn place(&self) -> &Cell {
        &self.place
    }
    /// Its number in the schedule, from 1.
    #[must_use]
    pub fn position(&self) -> usize {
        self.cell + 1
    }
    /// Whether a limit of the provider ended an earlier attempt at this place.
    #[must_use]
    pub fn repeats(&self) -> bool {
        self.retry_of.is_some()
    }
    /// What someone has to approve before the worker of this attempt may use
    /// inference. The data is the same for all attempts, as the broker demands:
    /// every prompt and file of the plan, and the program that reads them.
    #[must_use]
    pub fn scope(&self, principal: Id, route: Route) -> Scope {
        Scope {
            principal,
            plan: self.plan,
            attempt: known_as(&self.attempt),
            data: self.data,
            purpose: Purpose::Pilot,
            route,
        }
    }
}

/// Permission for one attempt to use inference. It ends with this.
pub struct Inference<'a> {
    pub broker: &'a Broker,
    pub lease: broker::Lease,
    /// Most units that one request may use.
    pub request_cap: i64,
    /// Gets each request once, after both journals know it.
    pub provider: &'a mut dyn Provider,
}

impl Inference<'_> {
    fn quota(&self) -> Result<Quota> {
        let terms = self.lease.terms();
        let units = |n: i64| u64::try_from(n).map_err(|_| Error::Scope);
        // Replies that break off come on top. The worker never sees them.
        let allowance = match self.lease.declared() {
            true => terms.max_calls,
            false => terms.allowance,
        };
        Ok(Quota {
            requests: units(terms.max_calls)?,
            units: units(allowance)?,
            units_per_request: units(self.request_cap)?,
        })
    }

    fn valid(&self) -> Ended<()> {
        self.approval().valid()
    }
}

impl Drop for Inference<'_> {
    fn drop(&mut self) {
        let _ = self.broker.revoke(&self.lease);
    }
}

/// Something that an attempt waits for. Times are those of the boot clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The provider accepts nothing before this time.
    Pause(i64),
    /// The worker is done and its edit is taken. Its last request still has no
    /// reply, and only that says what it has used. Nobody waits after this time.
    Bill(i64),
}

/// The coordinator of one run. It has the only handle to its journal.
pub struct Runner<'p> {
    dir: PathBuf,
    plan: &'p Locked,
    run: Run,
    worker: Vec<u8>,
    program: Option<Installed>,
    /// The tools of the prepared project, as they were when somebody last
    /// read all of them.
    tools: RefCell<Tools>,
    extra: Extra,
    host: Box<dyn Host>,
    #[cfg(test)]
    crash: Option<&'static str>,
    lock: DirectoryLock,
    /// See [`Self::lost_a_reply`].
    lost: std::cell::Cell<bool>,
}

impl<'p> Runner<'p> {
    /// Start a run in a new folder. The path has to be absolute without `..`,
    /// and its parent has to exist. `worker` is an executable file that runs
    /// with nothing but `/usr` of this system. A prepared project needs its
    /// tools as well, see [`Self::create_installed`].
    pub fn create(
        dir: &Path,
        plan: &'p Locked,
        stamp: Stamp,
        worker: &[u8],
        limits: Limits,
    ) -> Result<Self> {
        Self::create_on(Box::new(Systemd), dir, plan, stamp, worker, limits)
    }
    /// Continue a run after its coordinator was closed or lost. An attempt
    /// that it did not finish is stopped first, and never repeated if its
    /// worker may have got the task.
    pub fn open(dir: &Path, plan: &'p Locked) -> Result<Self> {
        Self::open_on(Box::new(Systemd), dir, plan)
    }

    fn create_on(
        host: Box<dyn Host>,
        dir: &Path,
        plan: &'p Locked,
        stamp: Stamp,
        worker: &[u8],
        limits: Limits,
    ) -> Result<Self> {
        let none = Installation::default();
        Self::create_worker(host, dir, plan, stamp, (worker, None), none, limits)
    }

    fn create_worker(
        host: Box<dyn Host>,
        dir: &Path,
        plan: &'p Locked,
        stamp: Stamp,
        (worker, mut program): (&[u8], Option<Installed>),
        tools: Installation,
        limits: Limits,
    ) -> Result<Self> {
        if worker.is_empty() || worker.len() > MAX_FILE {
            return Err(Refusal::Limit("worker").into());
        }
        clean(plan, worker)?;
        host.ready()?;
        let mut extra = Extra::new(plan);
        extra.require(&tools)?;
        let sha = |hex: String| Sha::try_from(hex).map_err(Refusal::from);
        let settings = program.as_ref().map(Installed::settings_digest);
        let setup = Setup {
            stamp,
            worker_digest: match &program {
                Some(program) => program.verify(plan)?,
                None => sha(format!("{:x}", Sha256::digest(worker)))?,
            },
            sandbox_digest: sha(extra.sandbox(&*host, settings))?,
            limits,
        };
        let tools = extra.supply(&*host, plan, program.as_mut(), &tools)?;
        let computer = host.computer()?;
        let run = Run::new(plan, setup)?;
        memory(plan.draft().starts(), &run.setup().limits, worker)?;
        let mut objects = run.objects().clone();
        if program.is_none() {
            objects = objects.with_blob(worker);
        }
        // This makes a new folder or fails, so nothing in it can be older.
        let made = DirBuilder::new().mode(0o700).create(dir);
        made.map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => Error::Exists,
            _ => Error::Storage,
        })?;
        let lock = journal::install(
            dir,
            run.digest(),
            &objects,
            plan.subscription().map(|r| r.max_retries),
            program.is_some(),
            &computer,
        );
        Ok(Self {
            lock: lock.inspect_err(|_| journal::discard(dir))?,
            lost: Default::default(),
            dir: dir.into(),
            plan,
            run,
            worker: worker.to_vec(),
            program,
            tools: tools.into(),
            extra,
            host,
            #[cfg(test)]
            crash: None,
        })
    }

    fn open_on(host: Box<dyn Host>, dir: &Path, plan: &'p Locked) -> Result<Self> {
        Self::open_worker(host, dir, plan, None, Installation::default())
    }

    fn open_worker(
        host: Box<dyn Host>,
        dir: &Path,
        plan: &'p Locked,
        mut program: Option<Installed>,
        tools: Installation,
    ) -> Result<Self> {
        let lock = lock(dir)?;
        let db = journal::open_for(dir, plan)?;
        let object = |id: &str| journal::object(&db, id);
        let run = Run::reopen(plan, &journal::setup(&db)?, object)?;
        grading::require_open(dir, &run)?;
        let extra = Extra::new(plan);
        let digest = run.setup().worker_digest.clone();
        // A worker can leave a copy of the installed program among the objects.
        let script = match journal::installed(&db)? {
            Some(true) => None,
            _ => object(&digest).filter(|b| format!("{:x}", Sha256::digest(b)) == *digest),
        };
        // Later trials would not be comparable with the earlier ones.
        let settings = program.as_ref().map(|agent| match plan.subscription() {
            Some(route) => &route.settings_digest,
            None => agent.settings_digest(),
        });
        let same = extra.sandbox(&*host, settings) == *run.setup().sandbox_digest;
        // An ordinary plan does not pin its installed program, so an update of
        // that looks like another sandbox. A script never changes, and only
        // scripts run in a pool, which stops a sandbox in its own way.
        if !same && (script.is_some() || host.pool().is_some()) {
            return Err(Error::Version);
        }
        let mut runner = Self {
            program: None,
            tools: RefCell::default(),
            extra,
            worker: Vec::new(),
            dir: dir.into(),
            plan,
            run,
            host,
            #[cfg(test)]
            crash: None,
            lock,
            lost: Default::default(),
        };
        // What an earlier coordinator left has to end and be recorded, even if
        // no other worker can start with the files of today.
        runner.recover()?;
        if !same {
            return Err(Error::Version);
        }
        let worker = program.as_ref().map(Installed::relay).or(script);
        runner.worker = worker.ok_or_else(|| Refusal::Blob(digest.to_string()))?;
        if let Some(agent) = &program
            && agent.verify(plan)? != digest
        {
            return Err(Error::Version);
        }
        let extra = &mut runner.extra;
        let tools = extra.supply(&*runner.host, plan, program.as_mut(), &tools)?;
        (runner.program, runner.tools) = (program, tools.into());
        Ok(runner)
    }

    /// What each attempt takes from a pool.
    fn claim(&self) -> Result<crate::supervisor::Limits> {
        let attempt = pooled::demand(&self.run.setup().limits)?;
        Ok(self.extra.claim(attempt))
    }

    /// Whether an open sandbox still has the files that were checked for it.
    fn unchanged(&self) -> prepare::Result<()> {
        self.tools.borrow().check()?;
        self.extra.check()
    }

    /// Every operation opens the database again, so that it never answers from
    /// a file that someone has replaced.
    fn database(&self) -> Result<Connection> {
        if !is_at(self.lock.folder(), &self.dir) {
            return Err(Error::Storage);
        }
        let db = journal::open_for(&self.dir, self.plan)?;
        // A file of another run can have the same name.
        if journal::setup(&db)? != self.run.digest() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(db)
    }

    /// The next place in the schedule, or `None` after the last one.
    pub fn turn(&self) -> Result<Option<Turn>> {
        let db = self.database()?;
        // A launch without a result must be settled before the subscription
        // cursor can decide whether this place was used.
        if self.plan.subscription().is_some() && journal::unfinished(&db)?.is_some() {
            self.recover()?;
        }
        let cell = self.next(&db)?;
        let mut nonce = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let attempt = format!("{:032x}", u128::from_be_bytes(nonce));
        Ok(self.at(cell, attempt.try_into().map_err(Refusal::from)?))
    }
    fn next(&self, db: &Connection) -> Result<(usize, Option<Namespace>)> {
        if self.plan.subscription().is_none() {
            return Ok((journal::launched(db)?, None));
        }
        let (cell, previous) = journal::provider::next(db)?;
        if let Some(id) = &previous {
            let prior: String =
                db.query_row("SELECT record FROM result WHERE attempt=?", [&**id], |r| {
                    r.get(0)
                })?;
            let trial = self
                .run
                .trial(self.plan, &prior, None, |id| journal::object(db, id))?;
            journal::provider::verify(db, self.plan, &trial)?;
            if trial.report().cell != cell
                || &trial.report().attempt != id
                || trial
                    .provider()
                    .is_none_or(|p| p.provider_limit.is_none() || p.retry_of.is_some())
            {
                return Err(Refusal::Mismatch.into());
            }
        }
        Ok((cell, previous))
    }

    fn at(&self, (cell, retry_of): (usize, Option<Namespace>), attempt: Namespace) -> Option<Turn> {
        Some(Turn {
            cell,
            place: self.plan.schedule().get(cell)?.clone(),
            retry_of,
            attempt,
            run: self.run.digest().to_owned(),
            plan: plan_id(self.plan),
            data: self.data(),
        })
    }
    /// What leaves the computer: everything in the plan, and the program that
    /// reads it. The settings of an installed one decide what it sends.
    fn data(&self) -> Id {
        let plan = self.plan.draft().digest();
        let worker = &self.run.setup().worker_digest;
        match &self.program {
            Some(program) => Id::bind(("trial-data-2", plan, worker, program.settings_digest())),
            None => Id::bind(("trial-data-1", plan, worker)),
        }
    }
    /// Everything that a worker gets to see of the plan.
    fn visible(&self, place: &Cell) -> Result<(&'p str, &'p modernflowbench_core::suite::Start)> {
        let prompt = self.plan.prompt(&place.task_id);
        let found = prompt.zip(self.plan.start(&place.arm_id));
        Ok(found.ok_or(Refusal::Format("cell"))?)
    }

    /// The last attempt has a result, but nobody knows how its last call ended,
    /// or whether the connection was still there. The record alone cannot say
    /// that, because a slow model leaves the same call open. It looks nearly the
    /// same as well if the last call had no time left to go.
    #[must_use]
    pub fn lost_a_reply(&self) -> bool {
        self.lost.get()
    }

    /// Receipts of all attempts so far, in order.
    pub fn receipts(&self) -> Result<Vec<Receipt>> {
        journal::receipts(&self.database()?)
    }
    /// Read the private evidence separately. Plans locked without rules have none.
    pub fn activity(
        &self,
        receipt: &Receipt,
    ) -> Result<Option<modernflowbench_core::suite::activity::Activity>> {
        journal::activity(
            &self.database()?,
            &self.trial(receipt)?,
            self.plan.activity_rules_digest(),
        )
    }

    /// Derive the records behind a receipt again.
    pub fn trial(&self, receipt: &Receipt) -> Result<Trial> {
        let db = self.database()?;
        let object = |id: &str| journal::object(&db, id);
        let (attempt, capture) = (&receipt.attempt, receipt.capture.as_deref());
        let trial = self.run.trial(self.plan, attempt, capture, object)?;
        journal::provider::verify(&db, self.plan, &trial)?;
        Ok(trial)
    }

    /// Run one worker to its end. After most errors it either never started, or
    /// nobody knows yet how it ended. Then its sandbox is stopped, and the next
    /// call or [`Runner::open`] records that. The approval ends in any case, and
    /// only [`Error::Unrevoked`] says that it could not.
    pub fn run(
        &mut self,
        turn: Turn,
        inference: Option<Inference<'_>>,
        cancel: &AtomicBool,
    ) -> Result<Trial> {
        if self.plan.subscription().is_some() {
            return Err(Error::Scope);
        }
        self.run_with(turn, inference, cancel, &mut |_| {})
    }

    fn run_with(
        &mut self,
        turn: Turn,
        mut inference: Option<Inference<'_>>,
        cancel: &AtomicBool,
        on_wait: &mut dyn FnMut(Wait),
    ) -> Result<Trial> {
        let mut result = self.carry_out(&turn, inference.as_mut(), cancel, on_wait);
        if let Some(pool) = self.host.pool()
            && let Err(error) = pool.release()
        {
            result = Err(match result {
                Err(prior) => Error::Cleanup(Box::new(prior), Box::new(error)),
                Ok(_) => error,
            });
        }
        match inference.map(|own| own.broker.revoke(&own.lease)) {
            Some(Err(_)) => Err(Error::Unrevoked(result.err().map(Box::new))),
            _ => result,
        }
    }

    /// When the time of an attempt is over that starts now.
    fn limit(&self, began: i64) -> TimeLimit {
        let back = self.plan.subscription();
        let back = back.and_then(|route| route.provider_wait_seconds);
        TimeLimit {
            first: began + 1000 * self.plan.timeout_seconds() as i64,
            back: back.map(|seconds| 1000 * seconds as i64),
        }
    }

    fn carry_out(
        &self,
        turn: &Turn,
        mut inference: Option<&mut Inference<'_>>,
        cancel: &AtomicBool,
        on_wait: &mut dyn FnMut(Wait),
    ) -> Result<Trial> {
        self.lost.set(false);
        self.recover()?;
        self.plan.check_controls()?;
        clean(self.plan, &self.worker)?;
        if let Some(program) = &self.program {
            program.verify(self.plan)?;
        }
        self.tools.borrow_mut().refresh().map_err(Error::Tools)?;
        self.extra.check().map_err(Error::Tools)?;
        let db = self.database()?;
        // A turn of another run can have the same number.
        let next = self.at(self.next(&db)?, turn.attempt.clone());
        if next.as_ref() != Some(turn) {
            return Err(Error::Stale);
        }
        // Every arm gets the same, and for all of its time.
        let approved = inference.as_deref().map(Inference::quota).transpose()?;
        if approved != self.run.setup().limits.inference {
            return Err(Error::Scope);
        }
        // Nobody knows before how long it has to wait for its provider.
        let seconds = self.plan.longest_seconds();
        if let Some(inference) = &inference {
            let through = boot_ms() + 1000 * (seconds + GRACE_SECONDS) as i64;
            let scope = inference.lease.scope();
            // The plan has no money to spend, and nothing could enforce more.
            let paid = scope.route.billing != Billing::Subscription;
            if paid || scope != turn.scope(scope.principal, scope.route) {
                return Err(Error::Scope);
            }
            let (lease, cap) = (&inference.lease, inference.request_cap);
            if self.plan.subscription().is_some() {
                inference
                    .broker
                    .subscription_deadline(lease)
                    .map_err(|error| self.provider_stop(error, turn))?;
            } else {
                let valid = inference.broker.validate_new_lease(lease, cap, through);
                valid.map_err(|error| match error {
                    broker::Error::Storage => Error::Storage,
                    _ => Error::Scope,
                })?;
            }
        }
        let space = rustix::fs::fstatvfs(self.lock.folder()).map_err(io::Error::from)?;
        if space.f_bavail.saturating_mul(space.f_frsize) < 2 * MAX_BYTES as u64 {
            return Err(Error::Space);
        }
        self.host.ready()?;
        let (prompt, start) = self.visible(&turn.place)?;
        let model = self.plan.draft().review()["expected"]["model_id"].as_str();
        let task = wire::task(
            harness::version(self.program.as_ref()),
            &turn.attempt,
            model,
            prompt,
        )
        .ok_or(Refusal::Limit("prompt"))?;
        let setup = self.run.setup();
        let memory = memory(self.plan.draft().starts(), &setup.limits, &self.worker)?;
        let mut report = Report {
            attempt: turn.attempt.clone(),
            cell: turn.cell,
            end: End::NotStarted,
            detail: None,
            duration_ms: None,
            paused_ms: None,
            omitted: None,
            operations: Vec::new(),
            answer: None,
            exit_code: None,
            oom_kills: None,
            proof: Proof::Absent,
        };

        let pool = self.host.pool();
        if let Some(pool) = pool {
            pool.reserve(turn, self.claim()?, seconds + GRACE_SECONDS)?;
        }
        if self.plan.subscription().is_some() {
            let window = inference.as_ref().ok_or(Error::Scope)?.lease.window();
            journal::provider::lease(&db, turn, &boot()?, &window.hex())?;
        } else {
            journal::lease(&db, &turn.attempt, turn.cell, &boot()?)?;
        }
        self.point("leased")?;
        let name = service(&turn.attempt);
        let opening = boot_ms();
        #[cfg(test)]
        let opening = opening - tests::OPENING_MS.take();
        let service_end = opening + 1000 * (seconds + GRACE_SECONDS) as i64;
        let opened = self.host.open(&Spec {
            name: &name,
            worker: &self.worker,
            extra: &self.extra,
            version: harness::version(self.program.as_ref()),
            start,
            limits: &setup.limits,
            memory,
            seconds: seconds + GRACE_SECONDS,
        });
        let open_ms = boot_ms() - opening;
        // Until the launch is written down, the worker has not got its task and
        // this place in the schedule stays free.
        let room = match opened {
            Ok(room) if !cancel.load(Ordering::Relaxed) => room,
            Ok(room) => {
                report.proof = room.stop(None)?.proof;
                report.detail = Some("cancelled".into());
                return self.finish(report, None, None);
            }
            Err(error) => {
                report.proof = self.host.clear(&name)?;
                report.detail = Some(format!("{error:?}"));
                self.finish(report, None, None)?;
                return Err(error);
            }
        };
        self.point("opened")?;
        journal::computer::note(&db, turn.cell, None, &self.host.computer()?)?;
        // Opening can consume the time needed to run and stop the worker.
        if let Err((_, detail)) = pooled::before_launch(
            pool,
            inference.as_deref(),
            cancel,
            seconds,
            service_end,
            open_ms,
        ) {
            report.proof = room.stop(None)?.proof;
            report.detail = Some(detail);
            return self.finish(report, None, None);
        }
        if self.program.as_ref().is_some_and(Installed::changed) {
            report.proof = room.stop(None)?.proof;
            report.detail = Some(harness::CHANGED.into());
            return self.finish(report, None, None);
        }
        // The sandbox may hold another file than the path leads to by now,
        // even if that one has the approved bytes again.
        if let Err(error) = self.unchanged() {
            report.proof = room.stop(None)?.proof;
            report.detail = Some(extra::changed(&error));
            return self.finish(report, None, None);
        }
        // A pause during preparation leaves this place free. After launch
        // it blocks only new sends, including the very first one.
        if let Some(a) = inference.as_deref()
            && a.lease.declared()
        {
            let record = || journal::launch(&db, &turn.attempt);
            match a.broker.record_launch(&a.lease, record) {
                Ok(written) => written?,
                Err(reason) => {
                    report.proof = room.stop(None)?.proof;
                    report.detail = Some(subscription::notice(
                        reason,
                        self.plan.schedule().len() - turn.cell,
                    ));
                    return self.finish(report, None, None);
                }
            }
        } else {
            journal::launch(&db, &turn.attempt)?;
        }
        self.point("launched")?;

        let start_time =
            match pooled::handoff(pool, inference.as_deref(), cancel, seconds, service_end) {
                Ok(start) => start,
                Err((end, detail)) => {
                    let stopped = room.stop(None)?;
                    report.detail = Some(detail);
                    report.proof = stopped.proof;
                    report.end = end;
                    // The coordinator was present but the worker never started.
                    report.duration_ms = Some(0);
                    report.paused_ms = Some(0);
                    (report.exit_code, report.oom_kills) = (stopped.exit_code, stopped.oom_kills);
                    let timing = journal::provider::Timing {
                        stopped_ms: Some(stopped.at),
                        ..Default::default()
                    };
                    return self.finish_timed(report, None, None, timing);
                }
            };
        // Activity, the watch and the deadline share one origin. Waiting
        // for the pool after the launch record is outside the worker's time.
        let began = start_time.ms();
        #[cfg(test)]
        let began = began - tests::WAITED.get();
        let limit = self.limit(began);
        if let Some(approval) = &mut inference {
            approval.lease.begin_attempt(began);
        }
        // Later than that, the worker could outlive its sandbox or approval.
        let latest = pooled::latest_stop(pool, inference.as_deref(), service_end);
        let after = latest.map_or(0, |latest| latest - limit.last());
        let record = self.plan.activity_rules_digest().is_some() && recording::enabled();
        let sampler = if record && inference.is_some() {
            recording::sampler::Sampler::start(room.sample_root(), self.plan.generated_dirs())
        } else {
            None
        };
        let plan = self.plan;
        let edit = |project: &File| files::capture(project, &start.source, Some(plan));
        let edited = Mutex::new(None);
        // Nothing may change after the answer, however long the last call takes.
        let halt = |watch: &Watch| {
            let Some(at) = room.halt(watch) else {
                return false;
            };
            watch.end(at);
            if at < watch.deadline() {
                *edited.lock().unwrap() = room.sample_root().as_ref().map(edit);
            }
            true
        };
        let mut talk = Talk {
            program: self.program.as_ref(),
            pool,
            db: &db,
            plan: self.plan,
            stream: room.stream(),
            halt: &halt,
            session: &turn.attempt,
            heard: Mutex::default(),
            after,
            offline: Default::default(),
            breaks: Default::default(),
            cancel,
            watch: Watch::new(start_time, limit),
            timing: Default::default(),
            on_wait: RefCell::new(on_wait),
            pending: None,
            summary: None,
            operations: 0,
            remaining: self.plan.schedule().len()
                - turn.cell
                - usize::from(
                    turn.retry_of.is_some()
                        || self.plan.subscription().is_none_or(|p| p.max_retries == 0),
                ),
            recorder: record.then(|| {
                let mut recorder = Recorder::new(began);
                recorder.sampler = sampler;
                recorder
            }),
        };
        #[cfg(test)]
        {
            talk.watch.waited_before(tests::WAITED.take());
            talk.operations = tests::UNSENT_ROWS.take().map_or(0, |rows| rows());
            talk.offline.set(tests::OFFLINE.take());
            talk.breaks.all = tests::BROKEN.take();
        }
        let mut ended = talk.run(&task, inference.as_deref_mut());
        let closed = matches!(ended, Err((End::Exited, _)));
        // A worker can close the conversation and go on. If its answer is
        // here already, nobody has to wait and see.
        let approval = inference.as_deref().map(Inference::approval);
        let left_early = closed && talk.goes_on(approval, |watch| room.ended(watch));
        let mut timing = talk.timing;
        // Something can still spoil this answer, but the call stays open.
        self.lost.set(timing.lost && ended.is_ok());
        let recorder = talk.recorder;
        let watch = talk.watch;
        timing.wait_ms = watch.waited_ms();
        // No wait can move it any more.
        let deadline = watch.deadline();
        let absent = watch.absent();
        let pending = talk.pending;
        // After a good summary OpenCode always asks for the next step.
        let summarized = pending.is_none() && talk.summary == Some(true);
        let mut heard = talk.heard.into_inner().unwrap();
        self.point("answered")?;
        // Any other end knew of it already.
        if closed && let Some(end) = heard.end.take() {
            ended = end;
        }
        // Everything else can take time, so it has to wait.
        let stopped = room.stop(Some(&watch))?;
        let unclear = stopped.oom_kills != Some(0) || absent;
        // A worker may have written while the provider was busy. Look for
        // markers across the boundary between the partial line and the socket.
        if timing.limit.is_some()
            || matches!(
                ended,
                Err((End::Exited | End::Protocol | End::Refused | End::Timeout, _))
            )
        {
            heard.received.extend(stopped.unread);
            // An answer may precede both a refusal and the worker's own
            // exit. Even an accepted reply may have found a closed socket.
            if !unclear
                && (timing.limit.is_some() || matches!(ended, Err((End::Exited, _))))
                && let Some((_, cap)) = pending
                && let Some(result) = heard
                    .next(self.program.as_ref(), self.plan, &turn.attempt, cap)
                    .or_else(|| (stopped.more || heard.full).then(overfull))
            {
                timing.limit = None;
                ended = match result {
                    // We have no arrival timestamp for a queued line. The
                    // normal capture check applies the same bound to answers.
                    Err((End::Protocol | End::Refused, _)) if stopped.at >= deadline => {
                        Err((End::Interrupted, "stopped after the deadline".into()))
                    }
                    other => other,
                };
            }
            if ended.is_err() && self.plan.leaks(&heard.received) {
                timing.limit = None;
                ended = Err(marked("request"));
            }
        }
        // With no conclusive message, let the ordinary exit rules decide.
        if timing.limit.is_some() && (stopped.exit_code.is_some() || unclear) {
            timing.limit = None;
            ended = Err((End::Exited, "no answer".into()));
        }
        // Cancellation or revocation can race with the last socket operation
        // or the stop itself. Never hide an unsettled dispatch.
        let limit = timing.limit.take();
        if limit.is_some()
            || matches!(
                ended,
                Ok(_) | Err((End::Exited | End::Timeout | End::Protocol | End::Refused, _))
            )
        {
            // All of this was decided when the sandbox stopped, if that was
            // earlier. The wait for a bill cannot take the result back.
            let decided = heard.halted;
            let pool = pool.filter(|_| !decided);
            let checked = pool.map(|p| p.check(pooled::Phase::Stopped));
            if !decided && cancel.load(Ordering::Relaxed) {
                ended = Err((End::Cancelled, "cancelled".into()));
            } else if let Some(Err(pressure)) = checked {
                ended = Err(pressure);
            } else if self.program.as_ref().is_some_and(Installed::changed) {
                ended = Err((End::Interrupted, harness::CHANGED.into()));
            } else if let Err(error) = self.unchanged() {
                // Nobody knows which bytes the worker saw in between.
                ended = Err((End::Interrupted, extra::changed(&error)));
            } else if !decided
                && let Some(approval) = inference
                && let Err(reason) = approval.valid()
            {
                ended = Err(reason);
            } else {
                timing.limit = limit;
            }
        }
        timing.unchanged = self.program.as_ref().is_some_and(|agent| !agent.changed());
        report.operations = journal::operations(&db, &turn.attempt)?;
        report.proof = stopped.proof;
        report.duration_ms = u64::try_from(stopped.at - began).ok();
        report.paused_ms = report.duration_ms.map(|ms| watch.paused_ms(ms));
        (report.exit_code, report.oom_kills) = (stopped.exit_code, stopped.oom_kills);
        let project = stopped.project;
        self.point("stopped")?;
        let mut left = None;
        match ended {
            Ok(answer) => {
                report.answer = Some(answer);
                // The worker may have used the time for more changes.
                let files = if stopped.at < deadline {
                    let edited = edited.into_inner().unwrap();
                    edited.unwrap_or_else(|| edit(&project))
                } else {
                    Err(Problem::Host("stopped after the deadline".into()))
                };
                let (end, problem) = match files {
                    Ok((source, omitted)) => {
                        report.omitted = self.plan.generated_dirs().map(|_| omitted);
                        left = Some(source);
                        (End::Collected, None)
                    }
                    Err(Problem::Rule(text)) => (End::Unusable, Some(text)),
                    Err(Problem::Host(text)) => (End::Interrupted, Some(text)),
                };
                // Names of files can be anything, even commands for a terminal.
                let problem = problem.map(|text| text.escape_debug().to_string());
                (report.end, report.detail) = (end, problem);
            }
            // The worker is not to blame if something else can be the reason.
            Err((end @ (End::Exited | End::Timeout), detail)) => {
                let killed = report.oom_kills.is_some_and(|kills| kills > 0);
                let other = |text: &str| (End::Interrupted, text.to_owned());
                let (end, detail) = match (end, report.exit_code) {
                    (End::Timeout, _) if heard.unheard => {
                        other("nobody could listen during a call")
                    }
                    // Nobody may blame the model for a worker without memory.
                    _ if killed && timing.late => (End::Unsettled, detail),
                    _ if killed => (End::OutOfMemory, detail),
                    _ if absent => other("nobody listened for a while"),
                    _ if left_early && self.program.is_some() => harness::broken_exchange(),
                    _ if left_early => (End::Protocol, "closed the conversation".into()),
                    (End::Exited, None) => other("ended from outside"),
                    _ if report.oom_kills.is_none() => other("may have lacked memory"),
                    (_, Some(126 | 127)) => other("may not have started"),
                    (_, Some(code)) if !own_exit(code) => other("ended by a signal"),
                    (End::Exited, _) if summarized => {
                        (end, "no answer after a summary of the conversation".into())
                    }
                    _ => (end, detail),
                };
                (report.end, report.detail) = (end, Some(detail));
            }
            Err((end, detail)) => (report.end, report.detail) = (end, Some(detail)),
        }
        if report.end == End::Timeout && timing.unconnected {
            self.lost.set(true);
        }
        drop(project);
        let evidence = recorder.map(|recorder| recorder.finish(&report, &watch, stopped.scratch));
        timing.stopped_ms = Some(stopped.at);
        self.finish_timed(report, left.as_ref(), evidence, timing)
    }

    /// Record how an attempt ended. Nothing of it runs any more.
    fn finish(
        &self,
        report: Report,
        left: Option<&files::Source>,
        evidence: Option<recording::Evidence>,
    ) -> Result<Trial> {
        self.finish_timed(report, left, evidence, journal::provider::Timing::default())
    }

    fn finish_timed(
        &self,
        mut report: Report,
        left: Option<&files::Source>,
        evidence: Option<recording::Evidence>,
        timing: journal::provider::Timing,
    ) -> Result<Trial> {
        let record = |report: Report, files| {
            if self.plan.subscription().is_some() {
                let mut provider =
                    journal::provider::evidence(&self.database()?, &report, &timing)?;
                if timing.unchanged
                    && let Some(agent) = &self.program
                {
                    provider.observed = agent.observed(&provider.calls);
                }
                Ok(self
                    .run
                    .record_subscription(self.plan, report, files, provider)?)
            } else {
                Ok(self.run.record_files(self.plan, report, files)?)
            }
        };
        let trial = match record(report.clone(), left) {
            // The files are too much for the project, or do not fit into it.
            Err(Error::Refused(refusal)) if left.is_some() => {
                report.omitted = None;
                (report.end, report.detail) = (End::Unusable, Some(format!("{refusal:?}")));
                record(report, None)?
            }
            other => other?,
        };
        self.point("collected")?;
        // The folder can be somewhere else by now.
        let pin = self
            .plan
            .activity_rules_digest()
            .filter(|_| recording::enabled());
        let activity = pin
            .map(|pin| recording::document(&trial, pin, evidence))
            .transpose()?;
        let mut db = self.database()?;
        // Nothing may launch after the last trial, so this cannot wait.
        if trial.report().end != End::NotStarted {
            let (cell, attempt) = (trial.report().cell, &trial.report().attempt);
            journal::computer::note(&db, cell, Some(attempt), &self.host.computer()?)?;
        }
        journal::finish(&mut db, &trial, activity.as_ref(), timing.stopped_ms)?;
        self.point("committed")?;
        Ok(trial)
    }

    /// Finish the attempt of a coordinator that did not. Its worker may have
    /// done anything, so its files do not count.
    fn recover(&self) -> Result<()> {
        let db = self.database()?;
        let reconcile = || self.host.pool().map_or(Ok(()), |pool| pool.reconcile(&db));
        let Some(lease) = journal::unfinished(&db)? else {
            return reconcile();
        };
        let proof = if lease.boot == boot()? {
            self.host.clear(&service(&lease.attempt))?
        } else {
            Proof::Restarted
        };
        reconcile()?;
        let report = Report {
            operations: journal::operations(&db, &lease.attempt)?,
            attempt: lease.attempt.try_into().map_err(Refusal::from)?,
            cell: lease.cell,
            end: if lease.launched {
                End::Interrupted
            } else {
                End::NotStarted
            },
            detail: None,
            duration_ms: None,
            paused_ms: None,
            omitted: None,
            answer: None,
            exit_code: None,
            oom_kills: None,
            proof,
        };
        self.finish(report, None, None).map(drop)
    }

    /// Tests lose the coordinator here.
    #[cfg(test)]
    fn point(&self, name: &str) -> Result<()> {
        if name == "launched"
            && let Some(action) = tests::LAUNCHED.take()
        {
            action();
        }
        if self.host.pool().is_some()
            && std::env::var("MFB_POOL_KILL").is_ok_and(|step| step == name)
        {
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL)
                .unwrap();
        }
        match self.crash {
            Some(crash) if crash == name => Err(Error::Stuck(name.into())),
            _ => Ok(()),
        }
    }
    #[cfg(not(test))]
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    fn point(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// What is left of the memory limit for each worker. The same for every arm, as
/// if all of them had the files of the largest one. Otherwise an arm could fail
/// because it has more files.
fn memory<'a>(
    arms: impl Iterator<Item = &'a Start>,
    limits: &Limits,
    worker: &[u8],
) -> Result<u64> {
    let files = arms.map(sandbox::memory).max().unwrap_or(0);
    let left = limits.memory_bytes.checked_sub(files);
    let least = LEAST_MEMORY + worker.len() as u64;
    // The kernel would silently round anything else.
    let sizes = [
        limits.project_bytes,
        limits.home_bytes,
        limits.scratch_bytes,
    ];
    let whole = |size: &u64| size.is_multiple_of(sandbox::page());
    let whole = sizes.iter().chain([&limits.memory_bytes]).all(whole);
    let left = left.filter(|left| whole && *left >= least);
    Ok(left.ok_or(Refusal::Config("limits"))?)
}

/// A worker with a grader marker could show it to the agent that it runs.
fn clean(plan: &Locked, worker: &[u8]) -> Result<()> {
    if plan.leaks(worker) {
        return Err(Refusal::Leak("worker".into()).into());
    }
    Ok(())
}

/// Name of the service for one attempt. After a crash it leads to whatever
/// still runs.
fn service(attempt: &str) -> String {
    format!("mfb-trial-{attempt}.service")
}

/// Nothing survives a restart of the computer.
fn boot() -> Result<String> {
    let id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(id.trim_end().to_owned())
}

/// Whether a socket only had nothing to do for a while.
fn again(error: &io::Error) -> bool {
    use io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    matches!(error.kind(), Interrupted | TimedOut | WouldBlock)
}

/// The conversation with one worker. It ends at the first message that is not
/// allowed, so a refused worker cannot keep asking.
struct Talk<'a> {
    program: Option<&'a Installed>,
    pool: Option<&'a pooled::Pooled>,
    db: &'a Connection,
    plan: &'a Locked,
    stream: &'a UnixStream,
    halt: &'a Halt<'a>,
    session: &'a str,
    heard: Mutex<Heard>,
    /// Worker request number and cap until its reply has been delivered.
    pending: Option<(u64, u64)>,
    /// Whether the last request asked for a summary of the conversation, if
    /// this program's way of asking is known.
    summary: Option<bool>,
    /// A reply to a request that was sent in time may still arrive this long
    /// after the deadline.
    after: i64,
    /// Start of the first try to reach a provider that nobody has reached since.
    offline: std::cell::Cell<Option<i64>>,
    breaks: subscription::Breaks,
    cancel: &'a AtomicBool,
    watch: Watch,
    recorder: Option<Recorder>,
    timing: journal::provider::Timing,
    on_wait: RefCell<&'a mut dyn FnMut(Wait)>,
    remaining: usize,
    operations: u64,
}

type Ended<T> = std::result::Result<T, (End, String)>;

/// What the broker decided about a request, and the reply if there is one.
struct Exchange {
    result: broker::Result<broker::Charge>,
    text: String,
    /// Why the broker does not know how much of the allowance it used.
    unknown: Option<Missing>,
    /// The model was provably still writing after the deadline.
    late: bool,
    /// A provider got the request.
    sent: bool,
}

fn marked(what: &str) -> (End, String) {
    let detail = format!("the {what} has a grader marker");
    (End::Interrupted, detail)
}

/// The worker is not to blame, and the request has cost nothing.
fn no_connection() -> (End, String) {
    let detail = "No connection to the provider. The last request was not sent.";
    (End::Interrupted, detail.into())
}

/// Apply the same protocol checks to live and queued messages. Continue with
/// the input of a request, or break with the answer.
fn decode(
    program: Option<&Installed>,
    plan: &Locked,
    session: &str,
    number: u64,
    line: &[u8],
) -> Ended<ControlFlow<String, String>> {
    let message = wire::message(harness::version(program), session, line);
    // A marker in the answer is checked at grading, alongside the files.
    let request = match &message {
        Some(wire::Message::Infer { input: text, .. } | wire::Message::Answer(_, text)) => {
            text.as_bytes()
        }
        Some(_) => &[],
        None => line,
    };
    if plan.leaks(request) {
        return Err(marked("request"));
    }
    let wrong = || (End::Protocol, format!("message {number}"));
    match message.ok_or_else(wrong)? {
        wire::Message::Answer(answer, _) => Ok(ControlFlow::Break(answer)),
        wire::Message::BrokenExchange => Err(harness::broken_exchange()),
        wire::Message::Infer { id, .. } if id != number => Err(wrong()),
        wire::Message::Infer { input, .. } => Ok(ControlFlow::Continue(input)),
    }
}

impl Talk<'_> {
    /// A late reply cannot help the worker any more. But only with it is there
    /// proof that the model was too slow, and not the connection.
    fn left(&self) -> Option<Left> {
        if let Some(pool) = self.pool {
            pool.check(pooled::Phase::Running).ok()?;
        }
        match self.valid() {
            Ok(()) | Err((End::Timeout, _)) => (),
            Err(_) => return None,
        }
        let now = boot_ms();
        let left = |until: i64| Duration::from_millis((until - now).max(0) as u64);
        let left = Left {
            send: left(self.watch.deadline()),
            reply: left(self.last_reply()),
        };
        (left.reply > Duration::ZERO).then_some(left)
    }

    fn last_reply(&self) -> i64 {
        self.watch.deadline() + self.after
    }

    /// Returns the answer of the worker, or why there is none.
    fn run(&mut self, task: &[u8], mut inference: Option<&mut Inference<'_>>) -> Ended<String> {
        let mut ended = self.converse(task, inference.as_deref_mut());
        let approval = inference.as_deref().map(Inference::approval);
        // A provider limit only ends an attempt that could still have gone on.
        if self.timing.limit.is_some()
            && let Some(end) = self.rest_of_line(approval)
        {
            self.timing.limit = None;
            ended = end;
        }
        // It can also end right after a pause.
        self.watch.look();
        ended
    }

    fn converse(
        &mut self,
        task: &[u8],
        mut inference: Option<&mut Inference<'_>>,
    ) -> Ended<String> {
        // Until this line is sent the worker cannot run.
        self.send(b"\n", inference.as_deref())
            .map_err(|reason| match reason {
                (End::Timeout, _) => (End::Interrupted, "deadline before first write".into()),
                other => other,
            })?;
        self.send(task, inference.as_deref())?;
        let version = harness::version(self.program);
        for number in 1.. {
            let line = self.receive(inference.as_deref())?;
            let received_at = self.recorder.as_ref().map(|_| boot_ms());
            let input = match decode(self.program, self.plan, self.session, number, &line)? {
                ControlFlow::Break(answer) => return Ok(answer),
                ControlFlow::Continue(input) => input,
            };
            if let (Some(recorder), Some(received_at)) = (&mut self.recorder, received_at) {
                recorder.request(received_at);
            }
            let refused = || (End::Refused, "inference was not approved".to_owned());
            let inference = inference.as_mut().ok_or_else(refused)?;
            // The broker refuses that as well, but this comes before the journal.
            let cap = inference.lease.terms().max_calls as u64;
            if number > cap {
                return Err((End::Refused, "too many requests".into()));
            }
            let input = harness::approved(self.program, self.plan, input)?;
            self.summary = self.program.and_then(|agent| agent.summarizes(&input));
            self.pending = Some((number, cap));
            self.heard.get_mut().unwrap().after(number);
            let text = match self.infer(inference, number, &input)? {
                ControlFlow::Break(answer) => return Ok(answer),
                ControlFlow::Continue(text) => text,
            };
            // After the deadline no reply can help the worker, whatever it says.
            self.valid()?;
            let output = wire::output(version, self.session, number, &text);
            // The worker is not to blame for what a provider returns.
            let wrong = || {
                (
                    End::Interrupted,
                    "the reply is empty, too long or has a NUL".into(),
                )
            };
            let output = output.ok_or_else(wrong)?;
            if self.program.is_some() {
                harness::check_reply(self.plan, &text)?;
            }
            // The worker can go on before this has returned.
            let sent_at = boot_ms();
            self.send(&output, Some(inference))?;
            #[cfg(test)]
            tests::sent();
            // It has finished without reading all of this.
            if self.heard.get_mut().unwrap().over()
                && let Some(end) = self.over(Some(inference.approval()))
            {
                return end;
            }
            self.pending = None;
            if let Some(recorder) = &mut self.recorder {
                recorder.delivered(sent_at);
            }
        }
        unreachable!("the loop only returns")
    }

    /// The reply, or the answer if the worker has given it in the meantime.
    fn infer(
        &mut self,
        to: &mut Inference<'_>,
        number: u64,
        input: &str,
    ) -> Ended<ControlFlow<String, String>> {
        if self.plan.subscription().is_some() {
            return self.subscribed(to, number, input);
        }
        let request = Request {
            scope: to.lease.scope(),
            request: Id::bind((number, input)),
            request_cap: to.request_cap,
        };
        let Exchange { result, text, .. } = self.dispatch(to, request, input)?;
        // Only the journal of the broker knows whether anything was sent.
        let entry = to.broker.entry(request.operation());
        let sent = !matches!(entry, Err(broker::Error::Denied));
        let settled = entry.is_ok_and(|entry| matches!(entry.status, Status::Settled(_)));
        // This record has no place for the outcome of a single call.
        if let Err(error) = &result
            && sent
            && !settled
        {
            return Err((End::Unsettled, format!("{error:?}")));
        }
        // Nothing but the number of its requests is up to the worker. This one
        // came before all that it has written since, also before an answer.
        if let Err(error @ broker::Error::Exhausted) = &result {
            return Err((End::Refused, format!("{error:?}")));
        }
        if let Some(end) = self.over(Some(to.approval())) {
            return end.map(ControlFlow::Break);
        }
        let Err(error) = result else {
            return match self.plan.leaks(text.as_bytes()) {
                true => Err(marked("reply")),
                false => Ok(ControlFlow::Continue(text)),
            };
        };
        let detail = format!("{error:?}");
        match error {
            // It was too late, for the trial or only for the approval.
            broker::Error::Expired => self.valid()?,
            broker::Error::Unreachable => return Err(no_connection()),
            _ => (),
        }
        Err((End::Interrupted, detail))
    }

    /// Record a request in both journals, then send it. If this coordinator is
    /// lost in between or during the call, its successor knows the request, and
    /// nobody sends it again.
    fn dispatch(&self, to: &mut Inference<'_>, request: Request, input: &str) -> Ended<Exchange> {
        let (mut text, mut unknown) = (String::new(), None);
        let (mut late, mut sent) = (false, false);
        let monitor = Calling {
            talk: self,
            approval: Some(Approval {
                broker: to.broker,
                lease: &to.lease,
                cap: to.request_cap,
            }),
        };
        let provider = &mut *to.provider;
        let send = |call: &broker::Call<'_>| {
            sent = true;
            let mut outcome = provider.send(input, call);
            // The broker only needs the receipt. Even a reply that nobody may
            // use any more says what the call has used.
            match &mut outcome {
                Outcome::Accepted { reply, units, .. } => {
                    text = std::mem::take(reply);
                    unknown = units.is_none().then_some(Missing::Missing);
                }
                Outcome::Billed { reply, .. } => {
                    text = std::mem::take(reply);
                    unknown = Some(Missing::Disputed);
                }
                // Earlier it would prove nothing about the deadline.
                Outcome::Late => late = matches!(self.valid(), Err((End::Timeout, _))),
                _ => (),
            }
            outcome
        };
        journal::operation(self.db, self.session, &request.operation().hex())
            .map_err(|error| (End::Interrupted, format!("{error:?}")))?;
        #[cfg(test)]
        tests::recorded();
        // Both journals can take time, so the broker asks once more.
        let result = to.broker.infer_while(&to.lease, request, &monitor, send);
        Ok(Exchange {
            result,
            text,
            unknown,
            late,
            sent,
        })
    }

    /// Fails as soon as this attempt has to end.
    fn valid(&self) -> Ended<()> {
        if let Some(pool) = self.pool {
            pool.unexpired()?;
        }
        let over = self.watch.over();
        if self.cancel.load(Ordering::Relaxed) {
            return Err((End::Cancelled, "cancelled".into()));
        }
        if over {
            return Err((End::Timeout, "no answer in time".into()));
        }
        Ok(())
    }

    /// The next line. A worker that never ends it gets no more memory.
    fn receive(&mut self, inference: Option<&Inference<'_>>) -> Ended<Vec<u8>> {
        let mut part = [0; 1 << 14];
        let mut searched = 0;
        loop {
            let received = &mut self.heard.get_mut().unwrap().received;
            let end = received[searched..].iter().position(|b| *b == b'\n');
            // An answer that comes too late does not count.
            self.check(inference)?;
            let end = end.map(|end| end + searched);
            let received = &mut self.heard.get_mut().unwrap().received;
            let size = end.unwrap_or(received.len()) + 1;
            if let Some(reason) = harness::oversized(self.program, size) {
                return Err(reason);
            }
            if let Some(end) = end {
                let rest = received.split_off(end + 1);
                let mut line = std::mem::replace(received, rest);
                line.pop();
                return Ok(line);
            }
            searched = received.len();
            match self.stream.read(&mut part) {
                Ok(0) => return Err((End::Exited, "no answer".into())),
                Ok(n) => received.extend(&part[..n]),
                Err(error) if again(&error) => (),
                Err(_) => return Err((End::Exited, "no answer".into())),
            }
        }
    }

    // The broker holds its lock during the final dispatch check, so that
    // callback uses valid() alone. Socket I/O also checks the approval.
    fn check(&self, inference: Option<&Inference<'_>>) -> Ended<()> {
        if let Some(pool) = self.pool {
            pool.check(pooled::Phase::Running)?;
        }
        if let Some(approval) = inference {
            approval.valid()?;
        }
        self.valid()
    }

    /// A worker that does not read cannot hold this up. One that is over after
    /// an open request does not have to get all of it.
    fn send(&mut self, mut bytes: &[u8], inference: Option<&Inference<'_>>) -> Ended<()> {
        while !bytes.is_empty() {
            self.check(inference)?;
            match sandbox::offered(self.stream, bytes) {
                Ok(n) => bytes = &bytes[n..],
                Err(error) if again(&error) => {
                    // An answer can come at any moment of this wait.
                    let approval = inference.map(Inference::approval);
                    let listens = self.pending.is_some() && self.hear(approval);
                    if self.heard.get_mut().unwrap().over() {
                        return Ok(());
                    }
                    #[cfg(test)]
                    tests::waiting();
                    listen::writable(self.stream, listens);
                }
                Err(_) => return Err((End::Exited, "does not read".into())),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod lab;
#[cfg(test)]
mod pilot;
#[cfg(test)]
pub(crate) mod tests;
