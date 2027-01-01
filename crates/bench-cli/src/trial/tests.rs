//! The coordinator against a sandbox in this process. Its workers are threads,
//! and every event is noted together with what the journal says at that time.
pub(crate) mod agent;
mod between;
pub(super) mod computer;
pub(super) mod installed;
pub(super) mod packages;
pub(super) mod prepared;
use super::{
    sandbox::{Room, Stopped},
    *,
};
use crate::broker::{
    Enforcement, Session, Terms,
    tests::{Scratch, expire_before_sending},
};
use crate::prepare::{
    Copies, Offline,
    tests::packages::{roomy, unpacked},
};
use computer::{computer, older};
use modernflowbench_core::suite::{
    MAX_FILES,
    fixture::{self, Fixture, Parcel, locked, request},
    prepared::Preparation,
};
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex, OnceLock, atomic::AtomicU64, mpsc},
    thread::{JoinHandle, sleep, spawn},
    time::{Duration, Instant},
};

const WORKER: &[u8] = b"worker";

type OnStop = Box<dyn FnOnce(&mut Stopped, i64)>;

thread_local! {
    /// Writes operations of the next attempt once it has its task. Returns how many.
    pub(super) static UNSENT_ROWS: std::cell::Cell<Option<Box<dyn FnOnce() -> u64>>> = const { std::cell::Cell::new(None) };
    /// Since when the next attempt has had no connection.
    pub(crate) static OFFLINE: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
    /// Replies that broke off before the first request.
    pub(super) static BROKEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static OPENING_MS: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    /// The attempt began this much earlier, and it only waited so far.
    pub(super) static WAITED: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    static ON_OPEN: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static STOPPED: std::cell::Cell<Option<OnStop>> = const { std::cell::Cell::new(None) };
    /// How often the runner waited for a sandbox to end on its own.
    static LINGERED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static ON_LINGER: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    pub(super) static LAUNCHED: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    /// Runs once, when the coordinator waits for the provider or for the rest of
    /// a line.
    static ON_PAUSE: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    /// Runs once, after the next look at what the worker has sent.
    static ON_LOOK: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    /// Runs once, when the provider has returned and nothing is written down.
    pub(super) static RETURNED: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    /// Runs once, when a reply is sent and the worker may already have read it.
    static SENT: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    /// The pauses before a request is sent again. Tests don't wait as long.
    pub(crate) static RESEND_MS: std::cell::Cell<[i64; 2]> = const { std::cell::Cell::new([1_000, 2_000]) };
    /// The next call finds nobody who can listen meanwhile.
    static UNHEARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Runs whenever the journal of the run has a request that the broker does
    /// not know yet.
    pub(super) static RECORDED: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

pub(super) fn waiting() {
    if let Some(action) = ON_PAUSE.take() {
        action();
    }
}

pub(super) fn looked() {
    if let Some(action) = ON_LOOK.take() {
        action();
    }
}

pub(super) fn returned() {
    if let Some(action) = RETURNED.take() {
        action();
    }
}

pub(super) fn sent() {
    if let Some(action) = SENT.take() {
        action();
    }
}

pub(super) fn listening() -> std::io::Result<()> {
    match UNHEARD.take() {
        true => Err(std::io::ErrorKind::WouldBlock.into()),
        false => Ok(()),
    }
}

pub(super) fn recorded() {
    RECORDED.with_borrow_mut(|action| action.as_mut().map(|action| action()));
}

/// Most test workers run without access to inference.
pub(super) fn setup() -> Setup {
    let mut setup = fixture::setup();
    setup.limits.inference = None;
    setup
}

/// What a worker has.
pub(super) struct Inside {
    stream: UnixStream,
    project: PathBuf,
    home: PathBuf,
    session: String,
}

impl Inside {
    pub(super) fn line(&mut self) -> Option<String> {
        let (mut line, mut byte) = (Vec::new(), [0]);
        while self.stream.read(&mut byte).ok()? == 1 {
            if byte == *b"\n" {
                return String::from_utf8(line).ok();
            }
            line.push(byte[0]);
        }
        None
    }
    fn write(&mut self, bytes: &[u8]) {
        let _ = self.stream.write_all(bytes);
    }
    fn send(&mut self, name: &str, value: &Value) {
        let line = json!({"version":2,"session":self.session,name:value});
        self.write(format!("{line}\n").as_bytes());
    }
    pub(super) fn answer(&mut self) {
        self.send("answer", &json!("done"));
    }
    /// An answer with spaces up to this length.
    fn padded(&mut self, length: usize) {
        let line = json!({"version":2,"session":self.session,"answer":"done"});
        let spaces = " ".repeat(length - 1 - line.to_string().len());
        self.write(format!("{line}{spaces}\n").as_bytes());
    }
    /// Ask for inference and return what came back, if anything did.
    fn ask(&mut self, id: u64) -> Option<Value> {
        self.send("infer", &json!({"id":id,"input":"question"}));
        serde_json::from_str(&self.line()?).ok()
    }
}

type Work = dyn Fn(&mut Inside, &Value) + Send + Sync;

struct Shared {
    scratch: Scratch,
    work: Box<Work>,
    events: Mutex<Vec<String>>,
    /// The next sandbox does not start.
    broken: AtomicBool,
    /// Something that every sandbox needs is missing.
    missing: AtomicBool,
    /// Exit code of every worker, and how many the kernel has killed.
    exit: Mutex<(Option<u64>, Option<u64>)>,
    /// What the kernel has counted in the next sandboxes, then as above.
    counts: Mutex<std::collections::VecDeque<sandbox::Counts>>,
    /// Workers go on after the conversation.
    lasting: AtomicBool,
    /// What each worker got.
    memory: Mutex<Vec<u64>>,
    /// How long the last sandbox may live.
    seconds: AtomicU64,
    supplied: Mutex<Vec<[Vec<String>; 2]>>,
    computer: Mutex<Computer>,
    /// Bytes that have to stay free next to copies of tools.
    reserve: AtomicU64,
    /// The run, if it is not in its usual folder.
    place: Mutex<Option<PathBuf>>,
    /// Runs when a sandbox stops.
    stopping: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Shared {
    fn dir(&self) -> PathBuf {
        let place = self.place.lock().unwrap().clone();
        place.unwrap_or_else(|| self.scratch.0.join("run"))
    }
    /// Note an event with the number of leases, launches and results so far.
    fn note(&self, event: &str) {
        let db = journal::open(&self.dir()).unwrap();
        let count = |table| {
            let sql = format!("SELECT count(*) FROM {table}");
            db.query_row(&sql, [], |row| row.get::<_, i64>(0)).unwrap()
        };
        let counts = [count("lease"), count("launch"), count("result")];
        let mut events = self.events.lock().unwrap();
        events.push(format!("{event} {counts:?}"));
    }
}

#[derive(Clone)]
pub(super) struct Fake(Arc<Shared>, &'static str);

impl Fake {
    pub(super) fn new(work: impl Fn(&mut Inside, &Value) + Send + Sync + 'static) -> Self {
        let shared = Shared {
            scratch: Scratch::new(),
            work: Box::new(work),
            events: Mutex::default(),
            broken: AtomicBool::new(false),
            missing: AtomicBool::new(false),
            exit: Mutex::new((Some(0), Some(0))),
            counts: Mutex::default(),
            lasting: AtomicBool::new(false),
            memory: Mutex::default(),
            seconds: AtomicU64::new(0),
            supplied: Mutex::default(),
            computer: Mutex::new(computer("one", 1, 1)),
            reserve: AtomicU64::new(0),
            place: Mutex::default(),
            stopping: Mutex::default(),
        };
        Self(Arc::new(shared), "fake-1")
    }
    pub(super) fn dir(&self) -> PathBuf {
        self.0.dir()
    }
    pub(super) fn create<'p>(&self, plan: &'p Locked) -> Result<Runner<'p>> {
        self.create_with(plan, WORKER, setup().limits)
    }
    fn create_for<'p>(&self, plan: &'p Locked, account: &Account) -> Result<Runner<'p>> {
        self.create_with(plan, WORKER, account.limits())
    }
    fn create_with<'p>(
        &self,
        plan: &'p Locked,
        worker: &[u8],
        limits: Limits,
    ) -> Result<Runner<'p>> {
        let host = Box::new(self.clone());
        Runner::create_on(host, &self.dir(), plan, setup().stamp, worker, limits)
    }
    fn open<'p>(&self, plan: &'p Locked) -> Result<Runner<'p>> {
        Runner::open_on(Box::new(self.clone()), &self.dir(), plan)
    }
    pub(super) fn events(&self) -> Vec<String> {
        std::mem::take(&mut self.0.events.lock().unwrap())
    }
}

struct FakeRoom {
    fake: Fake,
    stream: UnixStream,
    project: PathBuf,
    worker: Mutex<Option<JoinHandle<()>>>,
    halted: OnceLock<i64>,
}

impl FakeRoom {
    fn end(&self, watch: Option<&Watch>) -> i64 {
        *self.halted.get_or_init(|| {
            self.fake.0.note("stop");
            self.stream.shutdown(std::net::Shutdown::Both).unwrap();
            if let Some(check) = &*self.fake.0.stopping.lock().unwrap() {
                check();
            }
            let worker = self.worker.lock().unwrap().take();
            worker.unwrap().join().expect("worker");
            watch.map_or_else(boot_ms, Watch::look)
        })
    }
}

impl Host for Fake {
    fn ready(&self) -> Result<()> {
        match self.0.missing.load(Ordering::Relaxed) {
            true => Err(Error::Sandbox("needs a user session")),
            false => Ok(()),
        }
    }
    fn digest(&self) -> String {
        format!("{:x}", Sha256::digest(self.1))
    }
    fn computer(&self) -> Result<Computer> {
        Ok(self.0.computer.lock().unwrap().clone())
    }
    fn copies(&self) -> Copies {
        Copies {
            base: self.0.scratch.0.clone(),
            reserve: self.0.reserve.load(Ordering::Relaxed),
            ..Copies::default()
        }
    }
    /// The real one starts a sandbox.
    fn unpack(&self, _: &Tools, prepared: &Preparation) -> Result<Offline<'static>> {
        let (record, archives) = (&prepared.record, &prepared.packages);
        unpacked(&self.copies(), record, archives, roomy()).map_err(Error::Tools)
    }
    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>> {
        self.0.note("open");
        if spec.version == wire::SCRIPT {
            assert_eq!(spec.worker, WORKER);
        }
        self.0.memory.lock().unwrap().push(spec.memory);
        self.0.seconds.store(spec.seconds, Ordering::Relaxed);
        let supplied = spec.extra.arguments();
        self.0.supplied.lock().unwrap().push(supplied);
        if self.0.broken.swap(false, Ordering::Relaxed) {
            return Err(Error::Sandbox("did not start"));
        }
        let session = spec.name.strip_prefix("mfb-trial-").unwrap();
        let session = session.strip_suffix(".service").unwrap().to_owned();
        let root = self.0.scratch.0.join(&session);
        let [project, home] = ["work", "home"].map(|name| root.join(name));
        fs::create_dir_all(root.join("tmp"))?;
        for (folder, files) in [(&project, &spec.start.source), (&home, &spec.start.home)] {
            fs::create_dir_all(folder)?;
            crate::suite::write(folder, files).unwrap();
        }
        let (stream, inside) = UnixStream::pair()?;
        for limit in [UnixStream::set_read_timeout, UnixStream::set_write_timeout] {
            limit(&stream, Some(sandbox::TICK))?;
        }
        let mut inside = Inside {
            stream: inside,
            project: project.clone(),
            home,
            session,
        };
        let fake = self.clone();
        let worker = spawn(move || {
            if inside.line().is_some_and(|line| line.is_empty()) {
                fake.0.note("start");
                let task = inside.line().unwrap();
                (fake.0.work)(&mut inside, &serde_json::from_str(&task).unwrap());
            }
        });
        if let Some(action) = ON_OPEN.take() {
            action();
        }
        Ok(Box::new(FakeRoom {
            fake: self.clone(),
            stream,
            project,
            worker: Mutex::new(Some(worker)),
            halted: OnceLock::new(),
        }))
    }
    fn clear(&self, _: &str) -> Result<Proof> {
        self.0.note("clear");
        Ok(Proof::Absent)
    }
}

impl Room for FakeRoom {
    fn sample_root(&self) -> Option<File> {
        if self.halted.get().is_some() {
            // A copy after the answer takes time, which is not the worker's.
            sleep(Duration::from_millis(20));
        }
        File::open(&self.project).ok()
    }
    fn stream(&self) -> &UnixStream {
        &self.stream
    }
    fn ended(&self, _: &Watch) -> bool {
        LINGERED.set(LINGERED.get() + 1);
        if let Some(action) = ON_LINGER.take() {
            action();
        }
        !self.fake.0.lasting.load(Ordering::Relaxed)
    }
    fn halt(&self, watch: &Watch) -> Option<i64> {
        Some(self.end(Some(watch)))
    }
    fn stop(self: Box<Self>, watch: Option<&Watch>) -> Result<Stopped> {
        let at = self.end(watch);
        let (exit_code, oom_kills) = *self.fake.0.exit.lock().unwrap();
        let next = self.fake.0.counts.lock().unwrap().pop_front();
        let (unread, more) = sandbox::unread(&self.stream);
        let mut stopped = Stopped {
            proof: Proof::Emptied,
            at,
            exit_code,
            counts: next.unwrap_or(sandbox::Counts {
                oom_kills,
                refused_processes: Some(0),
            }),
            project: File::open(&self.project)?,
            scratch: File::open(self.project.with_file_name("tmp")).ok(),
            unread,
            more,
        };
        if let Some(check) = STOPPED.take() {
            check(&mut stopped, watch.unwrap().start_ms());
        }
        Ok(stopped)
    }
}

/// Until when the provider asks to wait. No test that uses this has a worker
/// that is done early.
pub(super) fn pause_until(wait: Wait) -> i64 {
    let Wait::Pause(until) = wait else {
        panic!("only the bill is missing")
    };
    until
}
pub(super) fn never() -> AtomicBool {
    AtomicBool::new(false)
}
fn run_next(runner: &mut Runner<'_>) -> Result<Trial> {
    let turn = runner.turn()?.expect("a free place");
    runner.run(turn, None, &never())
}
/// The same with an approval.
fn run_asking(runner: &mut Runner<'_>, account: &Account) -> Result<Trial> {
    let turn = runner.turn()?.expect("a free place");
    let mut script = |_: &str| (demand(), "text".into());
    let inference = account.inference(&turn, &mut script).expect("an approval");
    runner.run(turn, Some(inference), &never())
}
/// A plan whose workers have one second.
pub(super) fn hasty() -> Locked {
    let mut request = request();
    request.config.timeout_seconds = 1;
    lock_plan(request)
}
fn another_plan() -> Locked {
    let mut request = request();
    request.seed += 1;
    lock_plan(request)
}
pub(super) fn lock_plan(request: modernflowbench_core::suite::Request) -> Locked {
    let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

#[test]
fn a_new_trial_on_the_first_output_policy_records_only_totals() {
    let plan = fixture::totals_plan();
    let fake = Fake::new(|inside, _| {
        for name in ["target", ".tox"] {
            let dir = inside.project.join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("file"), "data").unwrap();
        }
        inside.answer();
    });
    let trial = run_next(&mut fake.create(&plan).unwrap()).unwrap();
    assert_eq!(trial.report().end, End::Collected, "{:?}", trial.report());
    assert_eq!(
        trial.edit().unwrap().patch().paths().collect::<Vec<_>>(),
        [".tox/file"]
    );
    assert_eq!(json!(trial.report().omitted), json!({"files":1,"bytes":4}));
    let runner = fake.open(&plan).unwrap();
    let reopened = runner.trial(&runner.receipts().unwrap()[0]).unwrap();
    assert_eq!(reopened.report(), trial.report());
    assert_eq!(reopened.attempt(), trial.attempt());
}

#[test]
fn capture_uses_the_plan_even_if_the_worker_rewrites_ignore_rules() {
    let mut fixture = Fixture::load();
    fixture.0["project"]["a/dist/tracked"] = json!("old");
    let draft = fixture.propose(request(), &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    let fake = Fake::new(|inside, _| {
        let root = &inside.project;
        fs::write(root.join(".gitignore"), "*\n!b/dist/\n").unwrap();
        fs::write(root.join("a/dist/tracked"), "edited").unwrap();
        fs::create_dir_all(root.join("b/dist")).unwrap();
        fs::write(root.join("b/dist/planted"), "poison").unwrap();
        std::os::unix::fs::symlink("/usr", root.join("b/dist/link")).unwrap();
        inside.answer();
    });
    let mut runner = fake.create(&plan).unwrap();
    for _ in plan.schedule() {
        let trial = run_next(&mut runner).unwrap();
        let patch = trial.edit().unwrap().patch();
        assert_eq!(
            patch.paths().collect::<Vec<_>>(),
            [".gitignore", "a/dist/tracked"]
        );
        assert!(trial.objects().iter().all(|(_, bytes)| bytes != b"poison"));
        let omitted = trial.report().omitted.as_ref().unwrap();
        assert_eq!((omitted.files, omitted.bytes), (2, 10));
        let result = trial.result().unwrap().files();
        assert_eq!(result["a/dist/tracked"].bytes(), b"edited");
        assert!(!result.contains_key("b/dist/planted"));
    }
}

#[test]
fn every_place_is_used_once_and_in_order() {
    let plan = locked();
    let tasks = Arc::new(Mutex::new(Vec::new()));
    let seen = tasks.clone();
    let fake = Fake::new(move |inside, task| {
        let list =
            |folder: &Path| files::read(&File::open(folder).unwrap(), &Tree::default()).unwrap();
        let (project, home) = (list(&inside.project), list(&inside.home));
        seen.lock().unwrap().push((task.clone(), project, home));
        fs::write(inside.project.join("new"), "text").unwrap();
        inside.answer();
    });
    let mut runner = fake.create(&plan).unwrap();
    let mut trials = Vec::new();
    for (cell, place) in plan.schedule().iter().enumerate() {
        let turn = runner.turn().unwrap().unwrap();
        assert_eq!(turn.place(), place);
        let trial = runner.run(turn, None, &never()).unwrap();
        let report = trial.report();
        let ended = (report.cell, report.end, report.proof);
        assert_eq!(ended, (cell, End::Collected, Proof::Emptied));
        assert!(report.duration_ms.is_some() && report.detail.is_none());
        assert_eq!(report.paused_ms, Some(0));
        assert_eq!(report.pause_reason(), None);
        let edit = trial.edit().unwrap();
        assert_eq!(edit.patch().paths().collect::<Vec<_>>(), ["new"]);
        // The launch is in the journal before the worker starts, and nothing
        // is read before everything has stopped.
        let n = cell + 1;
        let events = [
            format!("open [{n}, {cell}, {cell}]"),
            format!("start [{n}, {n}, {cell}]"),
            format!("stop [{n}, {n}, {cell}]"),
        ];
        assert_eq!(fake.events(), events);

        let (task, project, home) = tasks.lock().unwrap().pop().unwrap();
        let start = plan.start(&place.arm_id).unwrap();
        assert_eq!((&project, &home), (&start.source, &start.home));
        let prompt = plan.prompt(&place.task_id);
        let expected = json!({"version":2,"session":&*report.attempt,"model":"model",
            "prompt":prompt});
        assert_eq!(task, expected);
        trials.push(trial);
    }
    assert!(runner.turn().unwrap().is_none());
    let mut sessions: Vec<_> = trials.iter().map(|t| &*t.report().attempt).collect();
    sessions.sort_unstable();
    sessions.dedup();
    assert_eq!(sessions.len(), plan.schedule().len());

    drop(runner);
    let runner = fake.open(&plan).unwrap();
    assert!(runner.turn().unwrap().is_none());
    let receipts = runner.receipts().unwrap();
    assert_eq!(receipts.len(), trials.len());
    for (receipt, trial) in receipts.iter().zip(&trials) {
        let again = runner.trial(receipt).unwrap();
        assert_eq!(again.report(), trial.report());
        assert_eq!(again.result(), trial.result());
    }
    // No attempt can take over what another one has captured.
    let mut swapped = receipts[0].clone();
    swapped.capture = receipts[1].capture.clone();
    let refused = runner.trial(&swapped).err();
    assert_eq!(refused, Some(Refusal::Mismatch.into()));
}

/// Whenever the coordinator is lost, its successor records an end without
/// starting anything again, and goes on with the next free place.
#[test]
fn a_lost_coordinator_repeats_nothing() {
    let plan = locked();
    for (point, launched) in [
        ("leased", false),
        ("opened", false),
        ("launched", true),
        ("answered", true),
        ("stopped", true),
        ("collected", true),
    ] {
        for twice in [false, true] {
            let fake = Fake::new(|inside, _| {
                inside.ask(1);
                inside.answer();
            });
            let account = Account::new(1, 1);
            let mut runner = fake.create_for(&plan, &account).unwrap();
            let mut script = |_: &str| (demand(), "text".into());
            run_asking(&mut runner, &Account::new(1, 1)).unwrap();
            fake.events();
            let turn = runner.turn().unwrap().unwrap();
            let attempt = turn.attempt.clone();
            runner.crash = Some(point);
            let inference = account.inference(&turn, &mut script).ok();
            let lost = runner.run(turn, inference, &never()).err();
            assert_eq!(lost, Some(Error::Stuck(point.into())));
            fake.events();
            if twice {
                // The successor is lost too, just before it records the end.
                runner.crash = Some("collected");
                let turn = runner.turn().unwrap().unwrap();
                let lost = runner.run(turn, None, &never()).err();
                assert_eq!(lost, Some(Error::Stuck("collected".into())));
                assert_eq!(
                    fake.events(),
                    [format!("clear [2, {}, 1]", 1 + i32::from(launched))]
                );
            }
            drop(runner);

            let mut runner = fake.open(&plan).unwrap();
            assert_eq!(
                fake.events(),
                [format!("clear [2, {}, 1]", 1 + i32::from(launched))]
            );
            let receipts = runner.receipts().unwrap();
            assert_eq!(receipts.len(), 2);
            let trial = runner.trial(&receipts[1]).unwrap();
            let report = trial.report();
            let end = if launched {
                End::Interrupted
            } else {
                End::NotStarted
            };
            assert_eq!((report.end, report.cell), (end, 1), "{point}");
            assert_eq!((report.duration_ms, report.paused_ms), (None, None));
            let reason = if launched {
                "coordinator_lost"
            } else {
                "not_applicable"
            };
            assert_eq!(report.pause_reason(), Some(reason));
            let lost = runner.activity(&receipts[1]).unwrap().unwrap();
            assert_eq!(json!(lost.observed())["reason"], reason);
            assert_eq!(json!(lost.summary())["split"]["reason"], reason);
            assert_eq!((&report.attempt, report.proof), (&attempt, Proof::Absent));
            assert!(trial.edit().is_none() && report.answer.is_none());
            // What it asked for is known, and the broker knows the rest.
            let asked = account.broker.journal(None).unwrap();
            let asked: Vec<_> = asked.iter().map(|entry| entry.operation.hex()).collect();
            let noted: Vec<_> = report.operations.iter().map(|id| id.to_string()).collect();
            assert_eq!(noted, asked, "{point}");
            assert_eq!(asked.len(), usize::from(launched && point != "launched"));

            let next = 1 + usize::from(launched);
            let trial = run_asking(&mut runner, &Account::new(1, 1)).unwrap();
            assert_eq!(trial.report().cell, next);
        }
    }
}

#[test]
fn nothing_survives_a_restart_of_the_computer() {
    let plan = locked();
    let fake = Fake::new(|_, _| ());
    let runner = fake.create(&plan).unwrap();
    let attempt = "e".repeat(32);
    let db = runner.database().unwrap();
    journal::lease(&db, &attempt, 0, "another boot").unwrap();
    journal::launch(&db, &attempt).unwrap();
    drop((db, runner));
    let runner = fake.open(&plan).unwrap();
    let receipts = runner.receipts().unwrap();
    let trial = runner.trial(&receipts[0]).unwrap();
    let ended = (trial.report().end, trial.report().proof);
    assert_eq!(ended, (End::Interrupted, Proof::Restarted));
    // Another service could have the same name now.
    assert_eq!(fake.events(), Vec::<String>::new());
}

#[test]
fn a_run_belongs_to_one_plan_folder_and_coordinator() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let limits = setup().limits;
    let huge = vec![0; MAX_FILE + 1];
    for worker in [&b""[..], &huge] {
        let refused = fake.create_with(&plan, worker, limits.clone()).err();
        assert_eq!(refused, Some(Refusal::Limit("worker").into()));
    }
    let mut wrong = limits;
    wrong.tasks = 0;
    let refused = fake.create_with(&plan, WORKER, wrong).err();
    assert_eq!(refused, Some(Refusal::Config("limits").into()));
    assert_eq!(fake.open(&plan).err(), Some(Error::Storage));
    assert!(!fake.dir().exists());

    // Such a path can lead to another place later.
    let name = fake.0.scratch.0.file_name().unwrap();
    let dir = fake.0.scratch.0.join("..").join(name).join("run");
    let host = Box::new(fake.clone());
    let refused = Runner::create_on(host, &dir, &plan, setup().stamp, WORKER, setup().limits);
    assert_eq!(refused.err(), Some(Error::Storage));
    assert!(!fake.dir().exists());

    let mut runner = fake.create(&plan).unwrap();
    assert_eq!(fake.create(&plan).err(), Some(Error::Exists));
    assert_eq!(fake.open(&plan).err(), Some(Error::Busy));
    let [old, turn] = [(); 2].map(|()| runner.turn().unwrap().unwrap());
    runner.run(turn, None, &never()).unwrap();
    let before = runner.receipts().unwrap();
    assert_eq!(runner.run(old, None, &never()).err(), Some(Error::Stale));
    assert_eq!(runner.receipts().unwrap(), before);
    // The other plan uses another order.
    let two = another_plan();
    let foreign = Fake::new(|_, _| ());
    let mut foreign = foreign.create(&two).unwrap();
    run_next(&mut foreign).unwrap();
    let foreign = foreign.turn().unwrap().unwrap();
    assert_eq!(runner.turn().unwrap().unwrap().cell, foreign.cell);
    assert_eq!(
        runner.run(foreign, None, &never()).err(),
        Some(Error::Stale)
    );
    assert_eq!(runner.receipts().unwrap(), before);

    // Someone puts another folder in its place.
    let (dir, aside) = (fake.dir(), fake.0.scratch.0.join("aside"));
    let turn = runner.turn().unwrap().unwrap();
    fs::rename(&dir, &aside).unwrap();
    DirBuilder::new().mode(0o700).create(&dir).unwrap();
    fs::copy(aside.join("run.sqlite3"), dir.join("run.sqlite3")).unwrap();
    assert_eq!(runner.receipts().err(), Some(Error::Storage));
    assert_eq!(runner.run(turn, None, &never()).err(), Some(Error::Storage));
    fs::remove_dir_all(&dir).unwrap();
    fs::rename(&aside, &dir).unwrap();
    drop(runner);

    let other = Fake(fake.0.clone(), "fake-2");
    assert_eq!(other.open(&plan).err(), Some(Error::Version));
    assert_eq!(fake.open(&hasty()).err(), Some(Refusal::Mismatch.into()));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(fake.open(&plan).err(), Some(Error::Storage));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(fake.open(&plan).unwrap().receipts().unwrap(), before);
}

#[test]
fn the_journal_refuses_a_second_launch() {
    let plan = locked();
    let fake = Fake::new(|_, _| ());
    let runner = fake.create(&plan).unwrap();
    let db = runner.database().unwrap();
    let ids = ["a", "b"].map(|digit| digit.repeat(32));
    let [first, second] = ids.each_ref().map(String::as_str);
    let refused = Err(Error::Storage);
    assert_eq!(journal::launch(&db, first), refused);
    assert_eq!(journal::lease(&db, first, 1, "boot"), refused);
    journal::lease(&db, first, 0, "boot").unwrap();
    assert_eq!(journal::lease(&db, second, 0, "boot"), refused);
    journal::launch(&db, first).unwrap();
    assert_eq!(journal::launch(&db, first), refused);
    assert_eq!(journal::lease(&db, second, 1, "boot"), refused);
    for change in [
        "UPDATE lease SET boot='x'",
        "DELETE FROM launch",
        "DELETE FROM lease",
        "UPDATE run SET setup=setup",
        "INSERT INTO operation SELECT max(id),'b' FROM object",
        "DELETE FROM object",
        "INSERT INTO result SELECT 'b',id,NULL FROM object LIMIT 1",
    ] {
        db.execute(change, []).unwrap_err();
    }
    // Without a launch there is no edit, and after a result nothing else.
    journal::operation(&db, first, &"1".repeat(64)).unwrap();
    let ended = "INSERT INTO result SELECT ?,max(id),NULL FROM object";
    db.execute(ended, [first]).unwrap();
    assert_eq!(journal::operation(&db, first, &"2".repeat(64)), refused);
    journal::lease(&db, second, 1, "boot").unwrap();
    let edit = "INSERT INTO result SELECT ?,min(id),min(id) FROM object";
    db.execute(edit, [second]).unwrap_err();
    let failed = "INSERT INTO result SELECT ?,min(id),NULL FROM object";
    db.execute(failed, [second]).unwrap();
    assert_eq!(journal::launch(&db, second), refused);
}

#[test]
fn every_end_has_its_own_name() {
    let plan = locked();
    type Case<'a> = (&'a str, fn(&mut Inside), End, &'a str);
    let table: [Case; 13] = [
        ("silent exit", |_| (), End::Exited, "no answer"),
        (
            "half a line",
            |inside| inside.write(b"{\"version\":2"),
            End::Exited,
            "no answer",
        ),
        (
            "no JSON",
            |inside| inside.write(b"done\n"),
            End::Protocol,
            "message 1",
        ),
        (
            "another session",
            |inside| {
                inside.session = "0".repeat(32);
                inside.answer();
            },
            End::Protocol,
            "message 1",
        ),
        (
            "a tool of the host",
            |inside| inside.send("run", &json!("id")),
            End::Protocol,
            "message 1",
        ),
        (
            "an endless line",
            |inside| inside.write(&vec![b' '; wire::MAX_FRAME + 1]),
            End::Protocol,
            "a line is too long",
        ),
        (
            "a line that is one byte too long",
            |inside| inside.padded(wire::MAX_FRAME + 1),
            End::Protocol,
            "a line is too long",
        ),
        (
            "the longest line",
            |inside| inside.padded(wire::MAX_FRAME),
            End::Collected,
            "",
        ),
        (
            "inference without approval",
            |inside| assert_eq!(inside.ask(1), None),
            End::Refused,
            "inference was not approved",
        ),
        (
            "a link",
            |inside| {
                std::os::unix::fs::symlink("/", inside.project.join("link")).unwrap();
                inside.answer();
            },
            End::Unusable,
            "link: new project links are not allowed",
        ),
        (
            "a name that a terminal would obey",
            |inside| {
                std::os::unix::fs::symlink("/", inside.project.join("\x1b[2J")).unwrap();
                inside.answer();
            },
            End::Unusable,
            "\\u{1b}[2J: new project links are not allowed",
        ),
        (
            "a file instead of a folder",
            |inside| {
                fs::remove_dir_all(inside.project.join("src")).unwrap();
                fs::write(inside.project.join("src"), "").unwrap();
                inside.answer();
            },
            End::Collected,
            "",
        ),
        (
            "an answer and more",
            |inside| {
                inside.answer();
                inside.write(b"more\n");
            },
            End::Collected,
            "",
        ),
    ];
    for (name, work, end, detail) in table {
        let fake = Fake::new(move |inside, _| work(inside));
        let mut runner = fake.create(&plan).unwrap();
        let trial = run_next(&mut runner).unwrap();
        let report = trial.report();
        assert_eq!(report.end, end, "{name}: {:?}", report.detail);
        assert_eq!(
            report.detail.as_deref().unwrap_or_default(),
            detail,
            "{name}"
        );
        assert_eq!(trial.edit().is_some(), end == End::Collected, "{name}");
        assert_eq!((report.exit_code, report.oom_kills), (Some(0), Some(0)));
        // The place is used up, whatever happened.
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1, "{name}");
        let receipt = &runner.receipts().unwrap()[0];
        assert_eq!(runner.trial(receipt).unwrap().report(), report);
    }
}

/// Every arm lacks some files, so its worker can add more than the complete
/// project can take.
#[test]
fn an_edit_that_does_not_fit_the_project_is_unusable() {
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        let project = File::open(&inside.project).unwrap();
        let used = files::read(&project, &Tree::default())
            .unwrap()
            .files()
            .len();
        for n in used..MAX_FILES {
            File::create(inside.project.join(format!("n{n}"))).unwrap();
        }
        assert_eq!(
            files::read(&project, &Tree::default())
                .unwrap()
                .files()
                .len(),
            MAX_FILES
        );
        inside.answer();
    });
    let trial = run_next(&mut fake.create(&plan).unwrap()).unwrap();
    assert_eq!(trial.report().end, End::Unusable);
    let detail = trial.report().detail.as_deref();
    assert!(detail.is_some_and(|text| text.contains("20,000") && text.contains("smaller")));
}

#[test]
fn a_changed_worker_is_not_started() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let runner = fake.create(&plan).unwrap();
    let digest = &runner.run.setup().worker_digest;
    let db = runner.database().unwrap();
    let get = "SELECT sql FROM sqlite_schema WHERE name='object_update'";
    let trigger: String = db.query_row(get, [], |row| row.get(0)).unwrap();
    db.execute("DROP TRIGGER object_update", []).unwrap();
    let change = "UPDATE object SET bytes=x'00' WHERE id=?";
    assert_eq!(db.execute(change, [&**digest]).unwrap(), 1);
    assert_eq!(runner.turn().err(), Some(Error::Version));
    db.execute(&trigger, []).unwrap();
    let blob = Refusal::Blob(digest.to_string());
    drop((db, runner));
    assert_eq!(fake.open(&plan).err(), Some(blob.into()));
}

/// Only a worker that ended on its own has given up.
#[test]
fn a_worker_is_not_blamed_for_what_others_did() {
    let plan = locked();
    let silent: fn(&mut Inside) = |_| ();
    let table = [
        (silent, false, (Some(1), Some(0)), Ok(End::Exited)),
        (silent, false, (Some(255), Some(0)), Ok(End::Exited)),
        // Nobody could count what the kernel killed.
        (
            silent,
            false,
            (Some(1), None),
            Err("may have lacked memory"),
        ),
        // Anyone can send a signal.
        (
            silent,
            false,
            (Some(129), Some(0)),
            Err("ended by a signal"),
        ),
        (
            silent,
            false,
            (Some(143), Some(0)),
            Err("ended by a signal"),
        ),
        // The shell could not start it, or it ended like that itself.
        (
            silent,
            false,
            (Some(126), Some(0)),
            Err("may not have started"),
        ),
        (
            silent,
            false,
            (Some(127), Some(0)),
            Err("may not have started"),
        ),
        (silent, false, (Some(137), Some(1)), Ok(End::OutOfMemory)),
        (silent, false, (None, Some(2)), Ok(End::OutOfMemory)),
        (silent, false, (None, Some(0)), Err("ended from outside")),
        (silent, false, (None, None), Err("ended from outside")),
        // It has closed the conversation itself.
        (silent, true, (None, Some(0)), Ok(End::Protocol)),
        (silent, true, (None, Some(1)), Ok(End::OutOfMemory)),
        // These have an answer, or a reason of their own.
        (Inside::answer, true, (None, Some(1)), Ok(End::Collected)),
        (
            |inside| inside.write(b"\n"),
            true,
            (None, Some(1)),
            Ok(End::Protocol),
        ),
    ];
    for (n, (work, lasting, exit, end)) in table.into_iter().enumerate() {
        let fake = Fake::new(move |inside, _| work(inside));
        fake.0.lasting.store(lasting, Ordering::Relaxed);
        *fake.0.exit.lock().unwrap() = exit;
        let mut runner = fake.create(&plan).unwrap();
        let trial = run_next(&mut runner).unwrap();
        let report = trial.report();
        assert_eq!(
            (report.end, report.exit_code, report.oom_kills),
            (end.unwrap_or(End::Interrupted), exit.0, exit.1),
            "{n}"
        );
        if let Err(reason) = end {
            assert_eq!(report.detail.as_deref(), Some(reason), "{n}");
        }
        let receipt = &runner.receipts().unwrap()[0];
        assert_eq!(runner.trial(receipt).unwrap().report(), report);
    }
}

// A long journal flush can hide a timeout or a closed socket. Only the
// cleanup lab supplies the precise detail expected from a closed socket.
fn matches_end(
    expected: End,
    exit_detail: Option<&str>,
    end: End,
    detail: Option<&str>,
    paused_ms: Option<u64>,
) -> bool {
    if end == expected && exit_detail.is_none_or(|wanted| detail == Some(wanted)) {
        // A stall during shutdown is recorded after the verdict is known.
        // A cancellation or memory kill also keeps its own verdict.
        return matches!(paused_ms, Some(0 | 1_000..));
    }
    (expected == End::Timeout || exit_detail.is_some())
        && end == End::Interrupted
        && detail == Some("nobody listened for a while")
        && matches!(paused_ms, Some(1_000..))
}

fn check_end(expected: End, case: impl std::fmt::Debug, run: impl Fn() -> Trial) {
    check_end_with_detail(expected, None, case, run);
}

// A genuine stall cannot prove the ordinary outcome. Check the verdict and
// detail on both samples, and require the second sample to be uninterrupted.
pub(super) fn check_end_with_detail(
    expected: End,
    exit_detail: Option<&str>,
    case: impl std::fmt::Debug,
    run: impl Fn() -> Trial,
) {
    for sample in 1..=2 {
        let trial = run();
        let report = trial.report();
        let detail = report.detail.as_deref();
        assert!(
            matches_end(expected, exit_detail, report.end, detail, report.paused_ms),
            "expected {expected:?} {exit_detail:?} for {case:?}, got {report:?}"
        );
        if report.paused_ms == Some(0) {
            return;
        }
        assert_eq!(sample, 1, "second sample for {case:?} {report:?}");
    }
}

/// Whether the computer stood still for so long that the runner could not blame
/// the worker for the end.
pub(super) fn stalled(trial: &Trial) -> bool {
    let report = trial.report();
    let detail = report.detail.as_deref();
    report.end == End::Interrupted
        && matches_end(End::Timeout, None, report.end, detail, report.paused_ms)
}

/// Run a case once more if it returns nothing because its trial was stalled. The
/// second run has to show something.
pub(super) fn twice<T>(mut case: impl FnMut() -> Option<T>) -> T {
    case().or_else(&mut case).expect("both trials were stalled")
}

/// Cases that mostly wait do not have to wait one after the other.
fn at_once<T: Sync>(cases: &[T], run: impl Fn(&T) -> Option<()> + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(|| twice(|| run(case)));
        }
    });
}

#[test]
fn only_a_measured_stall_can_replace_a_timeout() {
    use End::{Cancelled, Interrupted, OutOfMemory, Timeout};
    let gap = Some("nobody listened for a while");
    for end in [Timeout, OutOfMemory, Interrupted, Cancelled] {
        assert!(matches_end(end, None, end, None, Some(0)));
        assert!(matches_end(end, None, end, None, Some(1_000)));
        assert!(matches_end(end, None, end, None, Some(1_205)));
        assert!(!matches_end(end, None, end, None, Some(999)));
        assert!(!matches_end(end, None, end, None, None));
    }
    assert!(matches_end(Timeout, None, Interrupted, gap, Some(1_000)));
    assert!(matches_end(Timeout, None, Interrupted, gap, Some(1_100)));
    for paused in [None, Some(0), Some(999)] {
        assert!(!matches_end(Timeout, None, Interrupted, gap, paused));
    }
    for detail in [None, Some("Storage"), Some("nobody listened")] {
        assert!(!matches_end(
            Timeout,
            None,
            Interrupted,
            detail,
            Some(1_000)
        ));
    }
    assert!(!matches_end(Cancelled, None, Interrupted, gap, Some(1_000)));
    assert!(!matches_end(Timeout, None, Cancelled, gap, Some(1_000)));
}

#[test]
fn only_a_measured_stall_can_replace_an_exit() {
    use End::{Exited, Interrupted, Protocol};
    let gap = Some("nobody listened for a while");
    for (end, reason) in [
        (Protocol, "closed the conversation"),
        (Interrupted, "ended from outside"),
        (Interrupted, "ended by a signal"),
        (Exited, "no answer"),
    ] {
        let matches = |actual, detail, ms| matches_end(end, Some(reason), actual, detail, ms);
        for ms in [Some(0), Some(1_100)] {
            assert!(matches(end, Some(reason), ms));
            assert!(!matches(end, Some("wrong reason"), ms));
            assert!(!matches(End::Timeout, Some(reason), ms));
        }
        for ms in [None, Some(0), Some(999)] {
            assert!(!matches(Interrupted, gap, ms));
        }
        assert!(matches(Interrupted, gap, Some(1_000)));
        assert!(!matches(Interrupted, Some("nobody listened"), Some(1_000)));
    }
    // A malformed message is unrelated to a closed socket.
    assert!(!matches_end(Protocol, None, Interrupted, gap, Some(1_000)));
}

/// It may have waited for something that the kernel killed. The time of a
/// provider belongs to its workflow.
#[test]
fn a_late_worker_is_not_always_to_blame() {
    let plan = hasty();
    let wait = &|exit| {
        let fake = Fake::new(|inside, _| assert_eq!(inside.ask(1), None));
        *fake.0.exit.lock().unwrap() = exit;
        let account = Account::new(1, 1);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut slow = |_: &str| {
            sleep(Duration::from_millis(1200));
            (demand(), "text".to_owned())
        };
        let inference = account.inference(&turn, &mut slow).unwrap();
        runner.run(turn, Some(inference), &never()).unwrap()
    };
    let cases = [
        ((None, Some(0)), End::Timeout),
        ((None, Some(1)), End::OutOfMemory),
        ((None, None), End::Interrupted),
        // It ended while the provider was busy.
        ((Some(1), Some(0)), End::Timeout),
        ((Some(127), Some(0)), End::Interrupted),
        ((Some(129), Some(0)), End::Interrupted),
    ];
    std::thread::scope(|scope| {
        for (exit, end) in cases {
            scope.spawn(move || check_end(end, exit, || wait(exit)));
        }
    });
}

#[test]
fn a_missing_requirement_is_reported_first() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let missing = Some(Error::Sandbox("needs a user session"));
    fake.0.missing.store(true, Ordering::Relaxed);
    assert_eq!(fake.create(&plan).err(), missing);
    assert!(!fake.dir().exists());
    fake.0.missing.store(false, Ordering::Relaxed);
    let mut runner = fake.create(&plan).unwrap();
    fake.0.missing.store(true, Ordering::Relaxed);
    assert_eq!(run_next(&mut runner).err(), missing);
    assert!(runner.receipts().unwrap().is_empty());
    assert_eq!(fake.events(), Vec::<String>::new());
    fake.0.missing.store(false, Ordering::Relaxed);
    run_next(&mut runner).unwrap();
}

#[test]
fn a_sandbox_that_does_not_start_leaves_the_place_free() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = fake.create(&plan).unwrap();
    fake.0.broken.store(true, Ordering::Relaxed);
    let failed = run_next(&mut runner).err();
    assert_eq!(failed, Some(Error::Sandbox("did not start")));
    assert_eq!(fake.events(), ["open [1, 0, 0]", "clear [1, 0, 0]"]);
    let receipt = &runner.receipts().unwrap()[0];
    let trial = runner.trial(receipt).unwrap();
    assert_eq!(trial.report().end, End::NotStarted);
    assert_eq!(run_next(&mut runner).unwrap().report().cell, 0);
}

fn check_broker_wait(report: &Report, expected: End) {
    // A stall during the conversation can interrupt a timeout. A stall
    // during shutdown adds to the pause but leaves the outcome alone.
    if expected == End::Timeout && report.end == End::Interrupted {
        assert_eq!(
            report.detail.as_deref(),
            Some("nobody listened for a while"),
            "{report:?}"
        );
        assert!(matches!(report.paused_ms, Some(1_000..)), "{report:?}");
    } else {
        assert_eq!(report.end, expected, "{report:?}");
        assert!(matches!(report.paused_ms, Some(0 | 1_000..)), "{report:?}");
    }
}

#[test]
fn pending_replies_do_not_block_other_trials_or_their_deadlines_or_cancellation() {
    let account = Account::new(6, 1);
    let plan = locked();
    let ask = |n| {
        let fake = Fake::new(|inside, _| {
            if inside.ask(1).is_some() {
                inside.answer();
            }
        });
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let trial = run_asking(&mut runner, &account).unwrap();
        check_broker_wait(trial.report(), End::Collected);
        if n != 5 {
            assert!(trial.report().duration_ms.unwrap() >= 1_000);
        }
    };
    broker::tests::concurrent::with_pending_calls(&account.broker, 4, &ask, || {
        ask(5);
        assert_eq!(account.broker.calls(), Ok(5));
        let plan = hasty();
        for end in [End::Cancelled, End::Timeout] {
            let cancel = Arc::new(never());
            let worker = cancel.clone();
            let fake = Fake::new(move |inside, _| {
                worker.store(end == End::Cancelled, Ordering::Relaxed);
                assert_eq!(inside.line(), None);
            });
            let mut runner = fake.create_for(&plan, &account).unwrap();
            let turn = runner.turn().unwrap().unwrap();
            let mut script = unused;
            let approval = account.inference(&turn, &mut script).unwrap();
            let trial = runner.run(turn, Some(approval), &cancel).unwrap();
            check_broker_wait(trial.report(), end);
        }
    });
    assert_eq!(account.broker.calls(), Ok(5));
}

#[test]
fn a_slow_broker_reply_counts_towards_the_deadline() {
    let plan = hasty();
    let sample = |expected| {
        let account = Account::new(1, 1);
        let cancel = Arc::new(never());
        let signal = cancel.clone();
        broker::tests::concurrent::before_reply(&account.broker, move || match expected {
            End::Timeout => sleep(Duration::from_secs(2)),
            _ => signal.store(true, Ordering::Relaxed),
        });
        let fake = Fake::new(|inside, _| assert_eq!(inside.ask(1), None));
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| (demand(), "text".to_owned());
        let approval = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(approval), &cancel).unwrap();
        let report = trial.report();
        let calls = account.broker.calls().unwrap();
        // A stall before dispatch leaves no provider to wait for.
        if calls == 0 {
            assert_eq!(report.end, End::Interrupted, "{report:?}");
            check_broker_wait(report, End::Timeout);
            return false;
        }
        check_broker_wait(report, expected);
        if expected == End::Timeout {
            assert!(report.duration_ms.unwrap() >= 2_000);
        }
        assert_eq!(calls, 1);
        assert_eq!(
            account.broker.journal(None).unwrap()[0].status,
            Status::Settled(broker::Charge::Included(1))
        );
        report.paused_ms == Some(0)
    };
    // Require one ordinary wait for each outcome. Check a genuine stall
    // too, then take one more independent sample if necessary.
    for expected in [End::Timeout, End::Cancelled] {
        assert!(
            sample(expected) || sample(expected),
            "{expected:?} stalled twice"
        );
    }
}

#[test]
fn a_worker_cannot_outlast_its_time_or_a_cancellation() {
    let plan = hasty();
    type Script = fn(&mut Inside, &Value);
    let works: [(&str, Script); 3] = [
        ("silence", |inside, _| assert_eq!(inside.line(), None)),
        ("request flood", |inside, _| {
            for id in 1.. {
                if inside.ask(id).is_none() {
                    break;
                }
            }
        }),
        ("late answer", |inside, _| {
            sleep(Duration::from_millis(1200));
            inside.answer();
        }),
    ];
    let run = &|case: &str, work: Script| {
        let fake = Fake::new(work);
        let account = Account::new(1 << 40, 1 << 40);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| {
            sleep(Duration::from_millis(100));
            (demand(), "text".into())
        };
        let inference = account.inference(&turn, &mut script);
        let began = Instant::now();
        let trial = runner.run(turn, inference.ok(), &never()).unwrap();
        let report = trial.report();
        assert!(
            matches!(report.duration_ms, Some(1000..5000)),
            "{case} {report:?}"
        );
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{case} {report:?}"
        );
        trial
    };
    std::thread::scope(|scope| {
        for (case, work) in works {
            scope.spawn(move || check_end(End::Timeout, case, || run(case, work)));
        }
    });

    // Before the launch the place stays free. Later it does not.
    let plan = locked();
    let cancel = Arc::new(AtomicBool::new(true));
    let inner = cancel.clone();
    let fake = Fake::new(move |inside, _| {
        inner.store(true, Ordering::Relaxed);
        assert_eq!(inside.line(), None);
    });
    let mut runner = fake.create(&plan).unwrap();
    for end in [End::NotStarted, End::Cancelled] {
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner.run(turn, None, &cancel).unwrap();
        assert_eq!((trial.report().end, trial.report().cell), (end, 0));
        assert_eq!(trial.report().detail.as_deref(), Some("cancelled"));
        cancel.store(false, Ordering::Relaxed);
    }
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);

    // Cancellation during open stops the sandbox before another consent
    // check. Waiting for the later check would report revocation instead.
    let account = Arc::new(Account::new(1, 1));
    let fake = Fake::new(|_, _| panic!("cancelled worker started"));
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let mut script = unused;
    let approval = account.inference(&turn, &mut script).unwrap();
    let (signal, login) = (cancel.clone(), account.clone());
    ON_OPEN.set(Some(Box::new(move || {
        signal.store(true, Ordering::Relaxed);
        login.broker.sign_out().unwrap();
    })));
    let trial = runner.run(turn, Some(approval), &cancel).unwrap();
    assert_eq!(trial.report().end, End::NotStarted);
    assert_eq!(trial.report().detail.as_deref(), Some("cancelled"));
    assert_eq!(runner.turn().unwrap().unwrap().cell, 0);
    assert_eq!(account.broker.calls(), Ok(0));
}

/// A read can end in EOF after the last poll. Cancellation can also
/// arrive while the coordinator is stopping a worker that already answered.
#[test]
fn cancellation_counts_until_the_worker_has_stopped() {
    let plan = locked();
    for action in ["eof", "answer", "invalid", "unsettled"] {
        let cancel = Arc::new(never());
        let during_read = cancel.clone();
        let fake = Fake::new(move |inside, _| match action {
            "eof" => {
                sleep(Duration::from_millis(10));
                during_read.store(true, Ordering::Relaxed);
            }
            "answer" => inside.answer(),
            "invalid" => inside.write(b"invalid\n"),
            _ => assert_eq!(inside.ask(1), None),
        });
        let stopping = cancel.clone();
        *fake.0.stopping.lock().unwrap() =
            Some(Box::new(move || stopping.store(true, Ordering::Relaxed)));
        let account = Account::new(1, 1);
        let uncertain = action == "unsettled";
        let mut runner = if uncertain {
            fake.create_for(&plan, &account)
        } else {
            fake.create(&plan)
        }
        .unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut lost = |_: &str| (Simulated::Lost { units: 1 }, "reply".into());
        let inference = uncertain.then(|| account.inference(&turn, &mut lost).unwrap());
        let trial = runner.run(turn, inference, &cancel).unwrap();
        let expected = if uncertain {
            End::Unsettled
        } else {
            End::Cancelled
        };
        assert_eq!(trial.report().end, expected, "{action}");
        assert_eq!(trial.report().operations.len(), usize::from(uncertain));
        assert!(trial.report().answer.is_none() && trial.result().is_none());
    }
}

/// The record of an older plan has no place for the outcome of a single call, so
/// an answer next to an open one cannot count there. What a settled reply says
/// does not matter, because the worker never got it.
#[test]
fn an_older_plan_counts_an_early_answer_only_if_its_call_is_settled() {
    let plan = locked();
    for (settled, text) in [
        (true, "text".into()),
        (true, subscriptions::canary()),
        (false, "text".into()),
    ] {
        let fake = Fake::new(|inside, _| {
            inside.send("infer", &json!({"id":1,"input":"question"}));
            inside.answer();
            assert_eq!(inside.line(), None);
        });
        let account = Account::new(1, 1);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let shared = fake.clone();
        broker::tests::concurrent::before_reply(&account.broker, move || {
            let stopped = |event: &String| event.starts_with("stop");
            let start = Instant::now();
            while !shared.0.events.lock().unwrap().iter().any(stopped) {
                assert!(start.elapsed() < Duration::from_secs(20));
                sleep(Duration::from_millis(5));
            }
        });
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| match settled {
            true => (demand(), text.clone()),
            false => (Simulated::Lost { units: 1 }, text.clone()),
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let end = if settled {
            End::Collected
        } else {
            End::Unsettled
        };
        assert_eq!(trial.report().end, end);
        assert_eq!(trial.report().answer.is_some(), settled);
        assert_eq!(account.broker.calls(), Ok(1));
        assert_eq!(trial.cut_off(), None);
    }
}

/// Somebody else can use a journal for longer than a trial may take. The worker
/// cannot do anything about that.
#[test]
fn nothing_is_sent_while_a_journal_is_busy() {
    let plan = hasty();
    let check = &|broker: bool, broken: bool| {
        let account = Account::new(1, 1);
        let journal = Arc::new(Mutex::new(account.journal()));
        let used = journal.clone();
        let fake = Fake::new(move |inside, _| {
            busy(&used.lock().unwrap(), broken);
            assert_eq!(inside.ask(1), None);
        });
        if !broker {
            *journal.lock().unwrap() = fake.dir().join("run.sqlite3");
        }
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let trial = run_asking(&mut runner, &account).unwrap();
        let report = trial.report();
        assert_eq!(report.end, End::Interrupted);
        let detail = if broken { "Storage" } else { "nobody listened" };
        assert!(report.detail.as_ref().unwrap().starts_with(detail));
        assert_eq!(report.operations.len(), 1);
        assert_eq!(account.broker.calls(), Ok(0));
        if !broken {
            // Nobody has to reconcile it.
            let scope = Scope {
                attempt: id(1),
                ..trial_scope(&runner)
            };
            account.lease(scope).unwrap();
        }
    };
    std::thread::scope(|scope| {
        for (broker, broken) in [(true, false), (true, true), (false, false)] {
            scope.spawn(move || check(broker, broken));
        }
    });
}

/// It may have given up because nobody listened. An answer still counts.
#[test]
fn a_pause_is_not_held_against_a_worker() {
    let plan = locked();
    let check = &|answers: bool, lasting: bool| {
        let end = [End::Interrupted, End::Collected][usize::from(answers)];
        let fake = Fake::new(move |inside, _| {
            assert!(inside.ask(1).is_some());
            if answers {
                inside.answer();
            }
        });
        fake.0.lasting.store(lasting, Ordering::Relaxed);
        *fake.0.exit.lock().unwrap() = (Some(1), Some(0));
        let account = Account::new(1, 1);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| {
            busy(&account.journal(), false);
            (demand(), "text".to_owned())
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        assert_eq!(trial.report().end, end);
        let report = trial.report();
        assert!((1_000..=report.duration_ms.unwrap()).contains(&report.paused_ms.unwrap()));
        let receipt = &runner.receipts().unwrap()[0];
        assert_eq!(runner.trial(receipt).unwrap().report(), report);
    };
    std::thread::scope(|scope| {
        for (answers, lasting) in [(false, false), (false, true), (true, false)] {
            scope.spawn(move || check(answers, lasting));
        }
    });
}

/// Simulate a coordinator that only resumes from its last read at EOF.
/// Unlike the sandbox socket this one has no periodic wakeup.
#[test]
fn a_pause_during_the_final_read_is_seen() {
    let (stream, mut worker) = UnixStream::pair().unwrap();
    let plan = locked();
    let db = Connection::open_in_memory().unwrap();
    let child = spawn(move || {
        let mut start = [0; 2];
        worker.read_exact(&mut start).unwrap();
        sleep(Duration::from_millis(ABSENT_MS as u64 + 200));
    });
    let mut quiet = |_| {};
    let mut talk = Talk {
        program: None,
        pool: None,
        db: &db,
        plan: &plan,
        stream: &stream,
        session: "session",
        heard: Default::default(),
        halt: &|_| true,
        after: 60_000,
        offline: Default::default(),
        breaks: Default::default(),
        cancel: &never(),
        timing: Default::default(),
        on_wait: RefCell::new(&mut quiet),
        remaining: 0,
        pending: None,
        summary: None,
        operations: 0,
        recorder: None,
        watch: Watch::new(Reading::now(), TimeLimit::at(boot_ms() + 10_000)),
    };
    assert_eq!(talk.run(b"x", None).unwrap_err().0, End::Exited);
    child.join().unwrap();
    assert!(talk.watch.absent());
}

/// This whole process, for more than a second. A sleep looks the same.
fn stand_still() {
    let process = std::process::id();
    let wake = format!("sleep 1.3; kill -CONT {process}");
    let mut waker = std::process::Command::new("/bin/sh");
    let mut waker = waker.args(["-c", &wake]).spawn().unwrap();
    let signal = rustix::process::Signal::STOP;
    rustix::process::kill_process(rustix::process::getpid(), signal).unwrap();
    waker.wait().unwrap();
}

/// Only a process of its own can stand still without disturbing others.
#[test]
fn a_pause_is_not_the_time_of_a_provider() {
    const CHILD: &str = "MFB_TEST_PAUSE";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let name = "trial::tests::a_pause_is_not_the_time_of_a_provider";
        crate::suite::tests::ran_one_test(child.args(["--exact", name]).env(CHILD, "1"));
        return;
    }
    let plan = hasty();
    let fake = Fake::new(|inside, _| assert_eq!(inside.ask(1), None));
    let account = Account::new(1, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    RECORDED.set(Some(Box::new(stand_still)));
    let trial = run_asking(&mut runner, &account).unwrap();
    RECORDED.take();
    assert!(trial.report().paused_ms >= Some(1_000));
    let ended = (trial.report().end, trial.report().detail.as_deref());
    assert_eq!(
        ended,
        (End::Interrupted, Some("nobody listened for a while"))
    );
    assert_eq!(account.broker.calls(), Ok(0));

    // Now stop the coordinator after the handoff, during the broker's wait.
    let trial = broker::tests::concurrent::while_pending(
        &account.broker,
        || {
            let fake = Fake::new(|inside, _| assert_eq!(inside.ask(1), None));
            let mut runner = fake.create_for(&plan, &account).unwrap();
            run_asking(&mut runner, &account).unwrap()
        },
        stand_still,
    );
    let report = trial.report();
    assert!(report.paused_ms.unwrap() >= 1_000);
    assert_eq!(report.end, End::Interrupted);
    assert_eq!(
        report.detail.as_deref(),
        Some("nobody listened for a while")
    );
    assert_eq!(account.broker.calls(), Ok(1));
}

/// Somebody else uses this journal for more than a second, and may leave one
/// that refuses every request.
fn busy(journal: &Path, broken: bool) {
    let other = Connection::open(journal).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    if broken {
        let refuse = "CREATE TRIGGER broken BEFORE INSERT ON dispatch
            BEGIN SELECT RAISE(ABORT,'broken'); END";
        other.execute_batch(refuse).unwrap();
    }
    spawn(move || {
        sleep(Duration::from_millis(1200));
        other.execute_batch("COMMIT").unwrap();
    });
}

fn trial_scope(runner: &Runner<'_>) -> Scope {
    let turn = runner.turn().unwrap().unwrap();
    turn.scope(id(1), route(Billing::Subscription))
}

/// The files count as they are when nothing can change them any more, and so
/// does the time.
#[test]
fn changes_after_the_deadline_do_not_count() {
    let plan = hasty();
    for (late, end) in [(false, End::Collected), (true, End::Interrupted)] {
        let fake = Fake::new(|inside, _| inside.answer());
        *fake.0.stopping.lock().unwrap() = Some(Box::new(move || {
            if late {
                sleep(Duration::from_millis(1100));
            }
        }));
        let trial = run_next(&mut fake.create(&plan).unwrap()).unwrap();
        let report = trial.report();
        assert_eq!(report.end, end);
        assert!(report.answer.is_some());
        assert_eq!(report.duration_ms.unwrap() >= 1000, late);
        assert_eq!(report.paused_ms.unwrap() >= 1000, late);
        assert_eq!(trial.edit().is_some(), !late);
    }
}

/// Only a process of its own can run out of handles without disturbing others.
#[test]
fn a_worker_is_not_blamed_if_its_files_cannot_be_read() {
    const CHILD: &str = "MFB_TEST_HANDLES";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let name = "trial::tests::a_worker_is_not_blamed_if_its_files_cannot_be_read";
        crate::suite::tests::ran_one_test(child.args(["--exact", name]).env(CHILD, "1"));
        return;
    }
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        let folder = inside.project.join("d/".repeat(55));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("file"), "text").unwrap();
        inside.answer();
    });
    let mut runner = fake.create(&plan).unwrap();
    let limit = |current| rustix::process::Rlimit {
        current: Some(current),
        maximum: rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum,
    };
    for (handles, end) in [(48, End::Interrupted), (256, End::Collected)] {
        rustix::process::setrlimit(rustix::process::Resource::Nofile, limit(handles)).unwrap();
        let trial = run_next(&mut runner).unwrap();
        assert_eq!(trial.report().end, end, "{:?}", trial.report().detail);
    }
}

/// A trial can end while a request is written down.
#[test]
fn nothing_is_sent_after_the_end() {
    let plan = hasty();
    let prepare = |end| {
        let cancel = Arc::new(never());
        let fake = Fake::new(|inside, _| {
            sleep(Duration::from_millis(600));
            assert_eq!(inside.ask(1), None);
        });
        let account = Account::new(1, 1);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let stop = cancel.clone();
        RECORDED.set(Some(Box::new(move || match end {
            End::Timeout => sleep(Duration::from_millis(500)),
            _ => stop.store(true, Ordering::Relaxed),
        })));
        let script = &mut unused;
        let inference = account.inference(&turn, script).unwrap();
        let trial = runner.run(turn, Some(inference), &cancel).unwrap();
        assert_eq!(trial.report().operations.len(), 1);
        assert_eq!(account.broker.calls(), Ok(0));
        trial
    };
    for end in [End::Timeout, End::Cancelled] {
        check_end(end, "preparing a request", || prepare(end));
    }
}

#[test]
fn an_approval_that_does_not_end_is_reported() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let account = Account::new(1, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let mut script = unused;
    let inference = account.inference(&turn, &mut script).unwrap();
    let journal = Connection::open(account.scratch.0.join("runner.sqlite3")).unwrap();
    let broken = "CREATE TRIGGER broken BEFORE UPDATE ON lease
        BEGIN SELECT RAISE(ABORT,'broken'); END";
    journal.execute(broken, []).unwrap();
    let failed = runner.run(turn, Some(inference), &never()).err();
    assert_eq!(failed, Some(Error::Unrevoked(None)));
    // The trial itself went well.
    let receipt = &runner.receipts().unwrap()[0];
    assert_eq!(runner.trial(receipt).unwrap().report().end, End::Collected);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);

    // The same goes for a worker that never started.
    let approve = |turn: &Turn| {
        let account = Account::new(1, 1);
        let lease = account.lease(turn.scope(id(1), route(Billing::Subscription)));
        (account, lease.unwrap())
    };
    let turn = runner.turn().unwrap().unwrap();
    let (account, lease) = approve(&turn);
    let journal = Connection::open(account.scratch.0.join("runner.sqlite3")).unwrap();
    journal.execute(broken, []).unwrap();
    let broker = &account.broker;
    let script = &mut unused;
    let inference = Inference {
        broker,
        lease,
        request_cap: 1,
        provider: script,
    };
    let failed = runner.run(turn, Some(inference), &AtomicBool::new(true));
    assert_eq!(failed.err(), Some(Error::Unrevoked(None)));
    let receipt = &runner.receipts().unwrap()[1];
    assert_eq!(runner.trial(receipt).unwrap().report().end, End::NotStarted);

    // Another broker cannot end it, and has never approved it.
    let turn = runner.turn().unwrap().unwrap();
    let (account, lease) = approve(&turn);
    let (another, _) = approve(&turn);
    let broker = &another.broker;
    let inference = Inference {
        broker,
        lease,
        request_cap: 1,
        provider: script,
    };
    let failed = runner.run(turn, Some(inference), &never()).err();
    let scope = Some(Box::new(Error::Scope));
    assert_eq!(failed, Some(Error::Unrevoked(scope)));
    assert_eq!(runner.receipts().unwrap().len(), 2);
    drop(account);
}

#[test]
fn a_slow_open_leaves_the_place_free_when_time_is_short() {
    use modernflowbench_core::suite::activity::Reason;
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = fake.create(&plan).unwrap();
    OPENING_MS.set(18_000);
    assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
    OPENING_MS.set(21_000);
    let trial = run_next(&mut runner).unwrap();
    let report = trial.report();
    assert_eq!(report.end, End::NotStarted, "{report:?}");
    assert_eq!(runner.turn().unwrap().unwrap().cell, report.cell);
    assert_eq!(report.pause_reason(), Some("not_applicable"));
    let receipt = runner.receipts().unwrap().pop().unwrap();
    let activity = runner.activity(&receipt).unwrap().unwrap();
    assert_eq!(activity.observed().get(), Err(Reason::NotApplicable));
    assert_eq!(activity.commands().unwrap_err(), Reason::NotApplicable);
    let elapsed = report
        .detail
        .as_deref()
        .unwrap()
        .strip_prefix("opening the sandbox took too long (")
        .unwrap()
        .strip_suffix(" seconds)")
        .unwrap();
    assert!(elapsed.parse::<f64>().unwrap() >= 21.0);
    assert_eq!(run_next(&mut runner).unwrap().report().cell, report.cell);
}

#[test]
fn a_shortened_login_must_still_cover_the_trial() {
    let plan = locked();
    for (when, expected) in [(&ON_OPEN, End::NotStarted), (&LAUNCHED, End::Interrupted)] {
        let account = Arc::new(Account::new(1, 1));
        let fake = Fake::new(|_, _| panic!("worker started"));
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let login = account.clone();
        // Opening took only a second and a half. The login alone is short.
        OPENING_MS.set(1_500);
        when.set(Some(Box::new(move || {
            login
                .broker
                .refresh(Session {
                    route: route(Billing::Subscription),
                    window: id(10),
                    expires_boot_ms: boot_ms() + 30_000,
                    guaranteed_through_ms: boot_ms() + 3_600_000,
                    proof: Some(Enforcement::IncludedOnly {
                        max_enforceable_request_units: 2,
                    }),
                })
                .unwrap();
        })));
        let trial = run_asking(&mut runner, &account).unwrap();
        let r = trial.report();
        assert_eq!(r.end, expected);
        assert_eq!(r.detail.as_deref(), Some("deadline before handoff"));
        let launched = expected == End::Interrupted;
        assert_eq!(r.duration_ms, launched.then_some(0));
        assert_eq!(runner.turn().unwrap().unwrap().cell, usize::from(launched));
        assert_eq!(account.broker.calls(), Ok(0));
    }
}

#[test]
fn a_peer_throttle_after_launch_does_not_end_the_trial() {
    use crate::broker::tests::set_time;
    let plan = locked();
    let account = Arc::new(Account::new(2, 1));
    let now = boot_ms();
    set_time(&account.broker, now);
    let worker = account.clone();
    let fake = Fake::new(move |inside, _| {
        set_time(&worker.broker, now + 800);
        inside.ask(1).unwrap();
        inside.answer();
    });
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let other = runner.turn().unwrap().unwrap();
    let scope = other.scope(id(1), route(Billing::Subscription));
    let peer = account.lease(scope).unwrap();
    let sender = account.clone();
    LAUNCHED.set(Some(Box::new(move || {
        let request = Request {
            scope,
            request: id(2),
            request_cap: 1,
        };
        let retry_at_boot_ms = now + 300;
        let throttle = Simulated::Throttled { retry_at_boot_ms };
        assert_eq!(
            sender.broker.infer(&peer, request, throttle),
            Err(broker::Error::Throttled(retry_at_boot_ms))
        );
    })));
    let trial = run_asking(&mut runner, &account).unwrap();
    assert_eq!(trial.report().end, End::Collected, "{:?}", trial.report());
    assert_eq!(account.broker.calls(), Ok(2));
}

/// An approval that has ended is noticed before a place is used up.
#[test]
fn an_approval_has_to_be_valid_at_the_start() {
    let plan = locked();
    let fake = Fake::new(|_, _| ());
    let account = Account::new(1, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let mut script = unused;
    // One that nobody uses ends as well, so there is enough for the next.
    let turn = runner.turn().unwrap().unwrap();
    drop(account.inference(&turn, &mut script).unwrap());
    let turn = runner.turn().unwrap().unwrap();
    let inference = account.inference(&turn, &mut script).unwrap();
    account.broker.sign_out().unwrap();
    let refused = runner.run(turn, Some(inference), &never()).err();
    assert_eq!(refused, Some(Error::Scope));

    // An arm with another allowance or less time could win or lose by that.
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(runner.run(turn, None, &never()).err(), Some(Error::Scope));
    for (n, change) in [
        |terms: &mut Terms, _: &mut i64| terms.allowance = 2,
        |terms: &mut Terms, _: &mut i64| terms.max_calls -= 1,
        |_: &mut Terms, cap: &mut i64| *cap = 2,
        |_: &mut Terms, cap: &mut i64| *cap = 0,
        |_: &mut Terms, cap: &mut i64| *cap = -1,
        |terms: &mut Terms, _: &mut i64| terms.deadline_boot_ms = boot_ms() + 60_000,
    ]
    .into_iter()
    .enumerate()
    {
        let account = Account::new(2, 1);
        let turn = runner.turn().unwrap().unwrap();
        let mut terms = account.terms(turn.scope(id(1), route(Billing::Subscription)));
        let mut request_cap = 1;
        change(&mut terms, &mut request_cap);
        let consent = account.broker.approve(terms, true, true).unwrap();
        let inference = Inference {
            broker: &account.broker,
            lease: account.broker.reserve(terms, consent).unwrap(),
            request_cap,
            provider: &mut script,
        };
        let refused = runner.run(turn, Some(inference), &never()).err();
        assert_eq!(refused, Some(Error::Scope), "{n}");
    }

    // Approval alone cannot keep an expiring login alive.
    let account = Account::new(1, 1);
    let turn = runner.turn().unwrap().unwrap();
    let inference = account.inference(&turn, &mut script).unwrap();
    account
        .broker
        .refresh(Session {
            route: route(Billing::Subscription),
            window: id(10),
            expires_boot_ms: boot_ms() + 60_000,
            guaranteed_through_ms: boot_ms() + 3_600_000,
            proof: Some(Enforcement::IncludedOnly {
                max_enforceable_request_units: 2,
            }),
        })
        .unwrap();
    assert_eq!(
        runner.run(turn, Some(inference), &never()).err(),
        Some(Error::Scope)
    );

    // Nor may an earlier request take a part of it, or be missing here.
    for earlier in [demand(), Simulated::Lost { units: 1 }] {
        let account = Account::new(1, 1);
        let turn = runner.turn().unwrap().unwrap();
        let inference = account.inference(&turn, &mut script).unwrap();
        let request = Request {
            scope: inference.lease.scope(),
            request: id(9),
            request_cap: 1,
        };
        let _ = account.broker.infer(&inference.lease, request, earlier);
        assert_eq!(account.broker.calls(), Ok(1));
        let refused = runner.run(turn, Some(inference), &never()).err();
        assert_eq!(refused, Some(Error::Scope));
    }
    assert_eq!(fake.events(), Vec::<String>::new());
    assert!(runner.receipts().unwrap().is_empty());
}

#[test]
fn every_arm_gets_the_same_inference_after_reopening() {
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        inside.ask(1).unwrap();
        inside.ask(2).unwrap();
        inside.answer();
    });
    let account = Account::new(2 * plan.schedule().len() as i64, 2);
    drop(fake.create_for(&plan, &account).unwrap());
    for cell in 0..plan.schedule().len() {
        let mut runner = fake.open(&plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = unused;
        let mut inference = account.inference(&turn, &mut script).unwrap();
        inference.request_cap = 2;
        assert_eq!(
            runner.run(turn, Some(inference), &never()).err(),
            Some(Error::Scope)
        );
        let trial = run_asking(&mut runner, &account).unwrap();
        let report = trial.report();
        assert_eq!(
            (report.cell, report.end, report.operations.len()),
            (cell, End::Collected, 2)
        );
    }
    assert_eq!(account.broker.calls(), Ok(2 * plan.schedule().len() as u64));
}

#[test]
fn revocation_ends_the_conversation() {
    // Give the first reply time to arrive even after a stall. We still
    // require revocation to end an ordinary wait within one second.
    let mut request = request();
    request.config.timeout_seconds = 5;
    let plan = lock_plan(request);
    let run = |action: &'static str, delay_ms| {
        let (send, wait) = mpsc::channel();
        let account = Arc::new(Account::new(2, 2));
        let other = account.clone();
        let fake = Fake::new(move |inside, _| {
            inside.ask(1).unwrap();
            if action != "stopping" {
                other.broker.sign_out().unwrap();
            }
            match action {
                "wait" => {
                    // The stream closes before the sandbox finishes stopping.
                    let start = Instant::now();
                    assert_eq!(inside.line(), None);
                    send.send(start.elapsed()).unwrap();
                }
                "ask" => assert_eq!(inside.ask(2), None),
                _ => inside.answer(),
            }
        });
        if delay_ms > 0 {
            *fake.0.stopping.lock().unwrap() =
                Some(Box::new(move || sleep(Duration::from_millis(delay_ms))));
        }
        if action == "stopping" {
            let other = account.clone();
            *fake.0.stopping.lock().unwrap() =
                Some(Box::new(move || other.broker.sign_out().unwrap()));
        }
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut calls = 0;
        let mut script = |_: &str| {
            calls += 1;
            (demand(), "reply".into())
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        let waited = wait.try_recv().ok();
        let context = format!("{action} waited {waited:?}, stop delay {delay_ms} ms, {report:?}");
        assert_eq!(
            (report.end, report.detail.as_deref()),
            (End::Interrupted, Some("Revoked")),
            "{context}"
        );
        assert!(
            report.answer.is_none() && trial.result().is_none(),
            "{context}"
        );
        assert_eq!(
            (report.operations.len(), calls, account.broker.calls()),
            (1, 1, Ok(1)),
            "{context}"
        );
        if action == "wait" {
            let paused = report.paused_ms.unwrap();
            assert!(delay_ms == 0 || paused >= 1000, "{context}");
            // Only a measured stall can excuse a slow poll on the first try.
            let limit = Duration::from_millis(1000 + paused.saturating_sub(delay_ms));
            assert!(waited.is_some_and(|time| time < limit), "{context}");
        }
        (trial, waited)
    };
    // Require a prompt EOF even if every shutdown stalls. A pause after
    // the worker saw EOF cannot cast doubt on the conversation poll.
    for delay_ms in [0, 1100] {
        for sample in 1..=2 {
            let (trial, waited) = run("wait", delay_ms);
            if waited.unwrap() < Duration::from_secs(1) {
                break;
            }
            assert_eq!(
                sample,
                1,
                "wait {waited:?}, stop delay {delay_ms} ms, {:?}",
                trial.report()
            );
        }
    }
    for action in ["answer", "ask", "stopping"] {
        check_end(End::Interrupted, action, || run(action, 0).0);
    }
}

/// No part of the conversation may carry anything from the grader.
#[test]
fn no_grader_marker_reaches_a_worker() {
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let marker = marker.as_str().unwrap().to_owned();
    let plan = locked();
    let fake = Fake::new(|_, _| ());
    let worker = format!("#!/bin/sh\n# {marker}\n");
    let refused = fake.create_with(&plan, worker.as_bytes(), setup().limits);
    let leak = Some(Refusal::Leak("worker".into()).into());
    assert_eq!(refused.err(), leak);
    assert!(!fake.dir().exists());

    // A run that has one already can be opened, but starts nothing.
    let worker = worker.as_bytes();
    let digest = Sha::try_from(format!("{:x}", Sha256::digest(worker))).unwrap();
    let sandbox_digest = fake.digest().try_into().unwrap();
    let old = Setup {
        worker_digest: digest,
        sandbox_digest,
        ..setup()
    };
    let old = Run::new(&plan, old).unwrap();
    let objects = old.objects().clone().with_blob(worker);
    DirBuilder::new().mode(0o700).create(fake.dir()).unwrap();
    drop(
        journal::install(
            &fake.dir(),
            old.digest(),
            &objects,
            None,
            false,
            &computer("one", 1, 1),
        )
        .unwrap(),
    );
    let mut runner = fake.open(&plan).unwrap();
    assert_eq!(run_next(&mut runner).err(), leak);
    assert_eq!(runner.receipts(), Ok(vec![]));

    // It does not matter whether a message was read, too long or cut off.
    let spaces = " ".repeat(wire::MAX_FRAME);
    let first = r#"{"id":1,"input":"question"}"#;
    for (text, late) in [
        (marker.clone(), false),
        (format!("{marker}{spaces}"), false),
        (format!("{marker}{spaces}\n"), false),
        (format!("{first}\n{marker}\n"), false),
        (marker.clone(), true),
    ] {
        let fake = Fake::new(move |inside, _| {
            let session = &inside.session;
            let infer = format!(r#"{{"version":2,"session":"{session}","infer":{first}}}"#);
            inside.write(text.replace(first, &infer).as_bytes());
            if late {
                assert_eq!(inside.line(), None);
            }
        });
        let plan = if late { hasty() } else { locked() };
        let trial = run_next(&mut fake.create(&plan).unwrap()).unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
        let detail = trial.report().detail.as_deref();
        assert_eq!(detail, Some("the request has a grader marker"));
    }

    // The worker writes a marker only after the coordinator has started
    // the callback. It closes its socket before the reply, or the marker comes
    // after the deadline and only a look after the stop can find it.
    for closes in [true, false] {
        let (start, ready) = mpsc::channel();
        let ready = Mutex::new(ready);
        let (done, wrote) = mpsc::channel();
        let queued = marker.clone();
        let fake = Fake::new(move |inside, _| {
            inside.send("infer", &json!({"id":1, "input":"question"}));
            ready
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            inside.write(queued.as_bytes());
            if closes {
                inside.stream.shutdown(std::net::Shutdown::Both).unwrap();
            }
            done.send(()).unwrap();
            assert_eq!(inside.line(), None);
        });
        let account = Account::new(1, 1);
        let plan = if closes { locked() } else { hasty() };
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| {
            if !closes {
                sleep(Duration::from_millis(1_100));
            }
            start.send(()).unwrap();
            wrote.recv_timeout(Duration::from_secs(5)).unwrap();
            (demand(), "reply".into())
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
        assert_eq!(
            trial.report().detail.as_deref(),
            Some("the request has a grader marker")
        );
    }

    // Whatever is wrong with a request, this comes first.
    let request = |id: u64, input: &str| json!({"id":id,"input":input});
    for request in [request(1, &marker), request(2, &marker), json!([marker])] {
        let fake = Fake::new(move |inside, _| {
            inside.send("infer", &request);
            assert_eq!(inside.line(), None);
        });
        let trial = run_next(&mut fake.create(&plan).unwrap()).unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
    }

    // The request of a worker that has seen one is not sent either.
    for (what, calls) in [("reply", 1), ("request", 0)] {
        let input = if what == "request" { &*marker } else { "?" };
        let input = json!({"id":1,"input":input});
        let fake = Fake::new(move |inside, _| {
            inside.send("infer", &input);
            assert_eq!(inside.line(), None);
        });
        let account = Account::new(1, 1);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| (demand(), format!("See {marker}."));
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
        let detail = format!("the {what} has a grader marker");
        assert_eq!(trial.report().detail.as_ref(), Some(&detail));
        assert_eq!(account.broker.calls(), Ok(calls));
    }
}

/// Another run can have the same plan, worker and limits.
#[test]
fn a_journal_belongs_to_one_run() {
    let plan = locked();
    let [ours, theirs] = [(); 2].map(|()| Fake::new(|inside, _| inside.answer()));
    let mut runner = ours.create(&plan).unwrap();
    let mut stamp = setup().stamp;
    stamp.created_ms += 1;
    let host = Box::new(theirs.clone());
    let limits = setup().limits;
    drop(Runner::create_on(host, &theirs.dir(), &plan, stamp, WORKER, limits).unwrap());
    // A turn belongs to one of them as well.
    let foreign = theirs.open(&plan).unwrap().turn().unwrap().unwrap();
    let refused = runner.run(foreign, None, &never()).err();
    assert_eq!(refused, Some(Error::Stale));
    let turn = runner.turn().unwrap().unwrap();
    let [from, to] = [&theirs, &ours].map(|fake| fake.dir().join("run.sqlite3"));
    fs::copy(from, to).unwrap();
    let mismatch = Some(Error::Refused(Refusal::Mismatch));
    assert_eq!(runner.receipts().err(), mismatch);
    assert_eq!(runner.run(turn, None, &never()).err(), mismatch);
    assert_eq!(ours.events(), Vec::<String>::new());
}

/// The coordinator writes the files of an arm, so they are taken off the limit
/// for the rest. No run starts if too little is left for one of its arms.
#[test]
fn the_files_of_every_arm_fit_and_count() {
    let plan = locked();
    let limits = setup().limits;
    let page = rustix::param::page_size() as u64;
    let file = |len: usize| modernflowbench_core::suite::File::new(false, &vec![b'x'; len]);
    let tree = |rows: &[(&str, usize)]| {
        let rows = rows.iter().map(|(path, len)| ((*path).into(), file(*len)));
        Tree::new(rows.collect()).unwrap()
    };
    let start = modernflowbench_core::suite::Start {
        source: tree(&[("a", 1), ("b/c", page as usize + 1), ("b/empty", 0)]),
        home: tree(&[("d", page as usize)]),
    };
    // Three pages, one page, and five files and folders.
    let own = (5 * 1024_u64).next_multiple_of(page);
    assert_eq!(sandbox::memory(&start), 4 * page + own);

    let arms = plan.schedule().iter().map(|cell| &*cell.arm_id);
    let sizes = arms.map(|arm| sandbox::memory(plan.start(arm).unwrap()));
    let sizes: BTreeSet<u64> = sizes.collect();
    let (smallest, largest) = (sizes.first().unwrap(), sizes.last().unwrap());
    assert!(smallest < largest);
    // The first whole page that is enough.
    let least = (LEAST_MEMORY + WORKER.len() as u64).next_multiple_of(page);
    let with = |memory_bytes| Limits {
        memory_bytes,
        ..limits.clone()
    };
    let fake = Fake::new(|inside, _| inside.answer());
    let tight = [page, smallest + least, largest + least - page].map(with);
    let fine = || with(largest + least);
    let odd = |change: &dyn Fn(&mut Limits)| {
        let mut limits = fine();
        change(&mut limits);
        limits
    };
    // The kernel would round these up without telling anyone.
    let odd = [
        odd(&|limits| limits.memory_bytes += 1),
        odd(&|limits| limits.project_bytes = 1),
        odd(&|limits| limits.home_bytes += page / 2),
        odd(&|limits| limits.scratch_bytes = page - 1),
    ];
    for limits in tight.into_iter().chain(odd) {
        let refused = fake.create_with(&plan, WORKER, limits).err();
        assert_eq!(refused, Some(Refusal::Config("limits").into()));
        assert!(!fake.dir().exists());
    }
    let mut runner = fake.create_with(&plan, WORKER, fine()).unwrap();
    while runner.turn().unwrap().is_some() {
        run_next(&mut runner).unwrap();
    }
    // No arm has less memory for its work than another one.
    let given = std::mem::take(&mut *fake.0.memory.lock().unwrap());
    assert_eq!(given, vec![least; plan.schedule().len()]);
}

/// A synthetic subscription that may use so many units in total.
pub(super) struct Account {
    pub(super) broker: Broker,
    limit: i64,
    /// Of these, one attempt gets so many.
    each: i64,
    scratch: Scratch,
}

fn id(n: u8) -> Id {
    Id::of(&[n])
}
/// Every receipt of a provider has its own key.
pub(super) fn demand() -> Simulated {
    static KEYS: AtomicU64 = AtomicU64::new(0);
    let key = KEYS.fetch_add(1, Ordering::Relaxed);
    Simulated::Demand {
        provider_key: Id::of(&key.to_be_bytes()),
        units: 1,
    }
}
fn route(billing: Billing) -> Route {
    Route {
        provider: id(5),
        account: id(6),
        destination: id(7),
        harness_build: id(8),
        model_controls: id(9),
        billing,
    }
}

/// In one attempt.
const REQUESTS: i64 = 20;

impl Account {
    /// What every attempt gets.
    pub(super) fn limits(&self) -> Limits {
        let inference = Some(Quota {
            requests: REQUESTS as u64,
            units: self.each as u64,
            units_per_request: 1,
        });
        Limits {
            inference,
            ..setup().limits
        }
    }
    pub(super) fn new(limit: i64, each: i64) -> Self {
        Self::with(limit, each, Billing::Subscription)
    }
    fn journal(&self) -> PathBuf {
        self.scratch.0.join("runner.sqlite3")
    }
    fn with(limit: i64, each: i64, billing: Billing) -> Self {
        let scratch = Scratch::new();
        let broker = Broker::create(&scratch.0, id(0)).unwrap();
        let far = boot_ms() + 3_600_000;
        let session = Session {
            route: route(billing),
            window: id(10),
            expires_boot_ms: far,
            guaranteed_through_ms: far,
            proof: Some(match billing {
                Billing::Api => Enforcement::Metered {
                    max_enforceable_request_micros: 1,
                },
                Billing::Subscription => Enforcement::IncludedOnly {
                    max_enforceable_request_units: 2,
                },
            }),
        };
        broker.sign_in(session).unwrap();
        Self {
            broker,
            limit,
            each,
            scratch,
        }
    }
    fn terms(&self, scope: Scope) -> Terms {
        Terms {
            scope,
            window: id(10),
            plan_limit: self.limit,
            account_limit: self.limit,
            allowance: self.each,
            max_calls: REQUESTS,
            deadline_boot_ms: boot_ms() + 1_800_000,
            settle_by_boot_ms: boot_ms() + 2_400_000,
        }
    }
    fn lease(&self, scope: Scope) -> broker::Result<broker::Lease> {
        let terms = self.terms(scope);
        let consent = self.broker.approve(terms, true, true)?;
        self.broker.reserve(terms, consent)
    }
    pub(super) fn inference<'a>(
        &'a self,
        turn: &Turn,
        provider: &'a mut dyn Provider,
    ) -> broker::Result<Inference<'a>> {
        let scope = turn.scope(id(1), route(Billing::Subscription));
        Ok(Inference {
            broker: &self.broker,
            lease: self.lease(scope)?,
            request_cap: 1,
            provider,
        })
    }
}

#[test]
fn inference_needs_approval_for_exactly_this_attempt() {
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        let session = inside.session.clone();
        for id in 1..=2 {
            let text = format!("answer to question {id}");
            let reply = json!({"version":2,"session":session,"output":{"id":id,"text":text}});
            assert_eq!(inside.ask(id), Some(reply));
        }
        inside.answer();
    });
    let account = Account::new(2, 2);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    // Nothing that can take time happens before the sandbox stops.
    let ledger = account.scratch.0.join("runner.sqlite3");
    let active = move || {
        let ledger = Connection::open(&ledger).unwrap();
        let active = "SELECT count(*) FROM lease WHERE revoked=0";
        ledger.query_row(active, [], |row| row.get::<_, i64>(0))
    };
    let during = active.clone();
    *fake.0.stopping.lock().unwrap() = Some(Box::new(move || assert_eq!(during(), Ok(1))));
    let mut calls = 0;
    let mut script = |input: &str| {
        calls += 1;
        (demand(), format!("answer to {input} {calls}"))
    };
    let turn = runner.turn().unwrap().unwrap();
    let inference = account.inference(&turn, &mut script).unwrap();
    let trial = runner.run(turn, Some(inference), &never()).unwrap();
    assert_eq!(trial.report().end, End::Collected);
    assert_eq!(trial.report().operations.len(), 2);
    assert_eq!(account.broker.calls(), Ok(2));
    assert_eq!(active(), Ok(0));
    *fake.0.stopping.lock().unwrap() = None;

    // Approval of anything else does not count, and it ends anyway.
    let turns = [(); 5].map(|()| runner.turn().unwrap().unwrap());
    let another = runner.turn().unwrap().unwrap().attempt;
    for (n, turn) in turns.into_iter().enumerate() {
        let billing = [Billing::Subscription, Billing::Api][usize::from(n == 4)];
        let mut scope = turn.scope(id(1), route(billing));
        match n {
            0 => scope.attempt = Id::bind(("trial", &*another)),
            1 => scope.plan = id(1),
            2 => scope.data = id(1),
            3 => scope.purpose = Purpose::Evaluation,
            _ => (),
        }
        let account = Account::with(2, 2, billing);
        let inference = Inference {
            broker: &account.broker,
            lease: account.lease(scope).unwrap(),
            request_cap: 1,
            provider: &mut unused,
        };
        fake.events();
        let refused = runner.run(turn, Some(inference), &never()).err();
        assert_eq!(refused, Some(Error::Scope), "{n}");
        assert_eq!(fake.events(), Vec::<String>::new());
        let mut next = scope;
        next.attempt = id(1);
        account.lease(next).expect("the allowance is free again");
    }
}

/// One plan, one account, and an approval for each attempt.
#[test]
fn a_whole_run_stays_within_its_approval() {
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        inside.ask(1).unwrap();
        inside.answer();
    });
    let account = Account::new(plan.schedule().len() as i64, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let mut data = None;
    while let Some(turn) = runner.turn().unwrap() {
        let scope = turn.scope(id(1), route(Billing::Subscription));
        assert_eq!(*data.get_or_insert(scope.data), scope.data);
        let mut script = |_: &str| (demand(), "text".into());
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        assert_eq!(trial.report().end, End::Collected);
    }
    assert_eq!(account.broker.calls(), Ok(plan.schedule().len() as u64));
    // Another run of the plan would take more than what is left.
    let again = Fake::new(|_, _| ());
    let turn = again.create(&plan).unwrap().turn().unwrap().unwrap();
    let more = account.inference(&turn, &mut unused).err();
    assert_eq!(more, Some(broker::Error::Exhausted));

    // The same plan with another worker is another decision.
    let other = Fake::new(|_, _| ());
    let other = other.create_with(&plan, b"other", setup().limits).unwrap();
    let turn = other.turn().unwrap().unwrap();
    let scope = turn.scope(id(1), route(Billing::Subscription));
    assert_ne!(Some(scope.data), data);
    assert_eq!(account.lease(scope).err(), Some(broker::Error::Denied));
}

#[test]
fn a_failed_reply_write_cannot_discard_a_queued_answer() {
    let plan = locked();
    // What the worker had queued, and whether more of it was left unread.
    for (answered, more, end) in [
        (true, false, End::Collected),
        (true, true, End::Collected),
        (false, true, End::Interrupted),
        (false, false, End::Exited),
    ] {
        twice(|| {
            let (finished, wait) = mpsc::channel();
            let fake = Fake::new(move |worker, _| {
                worker.send("infer", &json!({"id":1,"input":"question"}));
                if answered {
                    worker.answer();
                }
                worker.stream.shutdown(std::net::Shutdown::Both).unwrap();
                finished.send(()).unwrap();
            });
            let account = Account::new(1, 1);
            let mut runner = fake.create_for(&plan, &account).unwrap();
            let turn = runner.turn().unwrap().unwrap();
            broker::tests::concurrent::before_reply(&account.broker, move || {
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            });
            STOPPED.set(Some(Box::new(move |stopped, _| stopped.more = more)));
            let mut script = |_: &str| (demand(), "text".to_owned());
            let inference = account.inference(&turn, &mut script).unwrap();
            let trial = runner.run(turn, Some(inference), &never()).unwrap();
            if stalled(&trial) {
                return None;
            }
            let report = trial.report();
            assert_eq!(report.end, end, "{:?}", report.detail);
            let answer = answered.then_some("done");
            assert_eq!(report.answer.as_deref(), answer);
            assert_eq!(report.exit_code, Some(0));
            assert_eq!(account.broker.calls(), Ok(1));
            Some(())
        });
    }
}

#[test]
fn a_refused_or_unsettled_request_ends_the_trial() {
    let plan = locked();
    let lost = |_: &str| (Simulated::Lost { units: 1 }, "text".to_owned());
    let paused = |_: &str| {
        let retry_at_boot_ms = boot_ms() + 600_000;
        (Simulated::Throttled { retry_at_boot_ms }, "text".to_owned())
    };
    let fine = |_: &str| (demand(), "text".to_owned());
    let long = |_: &str| (demand(), "x".repeat(wire::MAX_FRAME));
    let empty = |_: &str| (demand(), String::new());
    let binary = |_: &str| (demand(), "a\0b".to_owned());
    let wrong = "the reply is empty, too long or has a NUL";
    type Script<'a> = &'a dyn Fn(&str) -> (Simulated, String);
    // Request ids of the worker, and how many requests were sent.
    let table: [(Script, &[u64], End, &str, usize); 9] = [
        (&lost, &[1], End::Unsettled, "Uncertain", 1),
        (&paused, &[1], End::Unsettled, "Throttled", 1),
        (&long, &[1], End::Interrupted, wrong, 1),
        (&empty, &[1], End::Interrupted, wrong, 1),
        (&binary, &[1], End::Interrupted, wrong, 1),
        (&fine, &[1, 2], End::Refused, "Exhausted", 1),
        (&fine, &[1, 1], End::Protocol, "message 2", 1),
        (&fine, &[2], End::Protocol, "message 1", 0),
        (&fine, &[1, 3], End::Protocol, "message 2", 1),
    ];
    for (n, (script, ids, end, detail, sent)) in table.into_iter().enumerate() {
        let ids = ids.to_vec();
        let fake = Fake::new(move |inside, _| {
            let (last, rest) = ids.split_last().unwrap();
            for id in rest {
                assert!(inside.ask(*id).is_some());
            }
            // The conversation is over, so this answer comes too late.
            assert_eq!(inside.ask(*last), None);
            inside.answer();
        });
        let account = Account::new(1, 1);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |input: &str| script(input);
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        assert_eq!(report.end, end, "{n}: {:?}", report.detail);
        assert!(report.detail.as_ref().unwrap().starts_with(detail), "{n}");
        let asked = sent + usize::from(detail == "Exhausted");
        assert_eq!(report.operations.len(), asked, "{n}");
        assert_eq!(account.broker.calls(), Ok(sent as u64), "{n}");
        assert!(report.answer.is_none() && trial.edit().is_none(), "{n}");
        // Whatever was not used is there for the next attempt.
        let next = runner.turn().unwrap().unwrap();
        let next = account.inference(&next, &mut unused).err();
        let left = [None, Some(broker::Error::Exhausted)][sent];
        if detail == "Throttled" {
            assert!(matches!(next, Some(broker::Error::Throttled(_))));
        } else {
            assert_eq!(next, left, "{n}");
        }
    }
}

/// The same worker must not pass by chance, because its answer was already here
/// when somebody looked.
#[test]
fn a_request_beyond_the_approved_units_comes_before_an_answer() {
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        assert!(inside.ask(1).is_some());
        let line = |name: &str, value: Value| {
            let line = json!({"version":2,"session":inside.session,name:value});
            line.to_string() + "\n"
        };
        let ask = line("infer", json!({"id":2,"input":"question"}));
        let both = ask + &line("answer", json!("done"));
        inside.write(both.as_bytes());
        assert_eq!(inside.line(), None);
    });
    let account = Account::new(1, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let trial = run_asking(&mut runner, &account).unwrap();
    let report = trial.report();
    let ended = (report.end, report.detail.as_deref());
    assert_eq!(ended, (End::Refused, Some("Exhausted")));
    assert_eq!(report.operations.len(), 2);
    assert_eq!(account.broker.calls(), Ok(1));
}

/// A request that nobody could write down is not sent.
#[test]
fn a_request_needs_a_journal() {
    let plan = locked();
    let dir = Arc::new(Mutex::new(PathBuf::new()));
    let inner = dir.clone();
    let fake = Fake::new(move |inside, _| {
        let request = Id::bind((1, "question"));
        let attempt = Id::bind(("trial", &inside.session));
        let taken = Id::bind(("infer", attempt, request)).hex();
        let db = journal::open(&inner.lock().unwrap()).unwrap();
        journal::operation(&db, &inside.session, &taken).unwrap();
        assert_eq!(inside.ask(1), None);
    });
    *dir.lock().unwrap() = fake.dir();
    let account = Account::new(1, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let mut script = |_: &str| (demand(), "text".into());
    let inference = account.inference(&turn, &mut script).unwrap();
    let trial = runner.run(turn, Some(inference), &never()).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    assert_eq!(account.broker.calls(), Ok(0));
}

/// The broker knows that nothing was sent, so nothing is open.
#[test]
fn a_request_that_was_never_sent_is_settled() {
    let plan = locked();
    let fake = Fake::new(|inside, _| assert_eq!(inside.ask(1), None));
    let account = Account::new(1, 1);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    expire_before_sending(&account.broker);
    let turn = runner.turn().unwrap().unwrap();
    let mut script = |_: &str| (demand(), "text".into());
    let inference = account.inference(&turn, &mut script).unwrap();
    let trial = runner.run(turn, Some(inference), &never()).unwrap();
    let report = trial.report();
    let ended = (report.end, report.detail.as_deref());
    assert_eq!(ended, (End::Interrupted, Some("Expired")));
    assert_eq!(report.operations.len(), 1);
    assert_eq!(account.broker.calls(), Ok(0));
}

/// Neither the journal of the broker nor the approval is up to the worker.
#[test]
fn a_worker_is_not_blamed_for_the_broker() {
    let plan = locked();
    for (n, detail) in ["Storage", "Revoked", "Throttled"].into_iter().enumerate() {
        let fake = Fake::new(|inside, _| assert_eq!(inside.ask(1), None));
        let account = Arc::new(Account::new(2, 1));
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        // Another plan uses the same account.
        let other = Scope {
            plan: id(1),
            attempt: id(1),
            ..turn.scope(id(1), route(Billing::Subscription))
        };
        let approval = account.clone();
        RECORDED.set(Some(Box::new(move || {
            let account = &approval;
            if n == 0 {
                let ledger = account.scratch.0.join("runner.sqlite3");
                let broken = "CREATE TRIGGER broken BEFORE INSERT ON dispatch
                    BEGIN SELECT RAISE(ABORT,'broken'); END";
                let ledger = Connection::open(ledger).unwrap();
                ledger.execute(broken, []).unwrap();
            } else if n == 1 {
                account.broker.sign_out().unwrap();
            } else {
                let lease = account.lease(other).unwrap();
                let request = Request {
                    scope: other,
                    request: id(1),
                    request_cap: 1,
                };
                let retry_at_boot_ms = boot_ms() + 600_000;
                let paused = Simulated::Throttled { retry_at_boot_ms };
                account.broker.infer(&lease, request, paused).unwrap_err();
            }
        })));
        let script = &mut unused;
        let inference = account.inference(&turn, script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        assert_eq!(report.end, End::Interrupted);
        assert!(report.detail.as_ref().unwrap().starts_with(detail));
        // Only the other plan has sent anything.
        assert_eq!(account.broker.calls(), Ok(u64::from(n == 2)));
    }
}

/// The record of a trial has to hold all of its requests.
#[test]
fn a_worker_cannot_ask_for_ever() {
    let plan = locked();
    let fake = Fake::new(|inside, _| {
        let first = REQUESTS as u64 + 1;
        let refused = (1..=first).find(|id| inside.ask(*id).is_none());
        assert_eq!(refused, Some(first));
    });
    let account = Account::new(1 << 40, 1 << 40);
    let mut runner = fake.create_for(&plan, &account).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let mut script = |_: &str| (demand(), "text".into());
    let inference = account.inference(&turn, &mut script).unwrap();
    let trial = runner.run(turn, Some(inference), &never()).unwrap();
    let report = trial.report();
    let ended = (report.end, report.detail.as_deref());
    assert_eq!(ended, (End::Refused, Some("too many requests")));
    assert_eq!(report.operations.len(), REQUESTS as usize);
}

fn unused(_: &str) -> (Simulated, String) {
    unreachable!()
}

#[test]
fn managed_link_edits_never_decide_the_grade_of_any_arm() {
    use modernflowbench_core::suite::File as Source;
    use std::os::unix::fs::symlink;
    let mut fixture = Fixture::load();
    fixture.0["cases"]
        .as_array_mut()
        .unwrap()
        .retain(|case| case["candidate"]["task_id"] == "heavy");
    let prepare = |fixture: &Fixture| {
        let proposed = fixture.propose(request(), &mut Parcel).unwrap();
        let digest = proposed.digest().to_owned();
        (proposed.lock(&digest).unwrap(), fixture.tree().unwrap())
    };
    fixture.case("heavy", "oracle")["protected"] = json!(["tests/", "AGENTS.md", "README.md"]);
    let plain = prepare(&fixture);
    fixture.0["links"] = json!({"CLAUDE.md":"AGENTS.md", "price":"rates", "rates":"src/rates.def"});
    fixture.component("project_rules")["paths"] = json!(["AGENTS.md", "CLAUDE.md"]);
    let linked = prepare(&fixture);
    let solution = fixture.case("heavy", "solutions")["reference"]["src/rates.def"]["data"]
        .as_str()
        .unwrap()
        .to_owned();
    let unlink = |path: &Path| match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        result => result.unwrap(),
    };
    for change in [
        "delete target",
        "delete plain instructions",
        "restore link",
        "replace with text",
        "dangling managed",
        "dangling source",
        "source into managed",
        "delete source target",
        "loop through instructions",
        "replace target with folder",
        "link to docs",
        "absolute managed",
    ] {
        // The plain project has no links and only the bare arm lacks docs.
        let (plan, original) = if matches!(change, "link to docs" | "delete plain instructions") {
            &plain
        } else {
            &linked
        };
        for correct in [false, true] {
            let mut graded = original.files().clone();
            if correct {
                graded.insert(
                    "src/rates.def".into(),
                    Source::new(false, solution.as_bytes()),
                );
            }
            let fix = correct.then(|| solution.to_owned());
            let fake = Fake::new(move |inside, _| {
                let root = &inside.project;
                if let Some(text) = &fix {
                    fs::write(root.join("src/rates.def"), text).unwrap();
                }
                let link = root.join("CLAUDE.md");
                let target = root.join("AGENTS.md");
                match change {
                    "delete target" | "delete plain instructions" => unlink(&target),
                    "restore link" => {
                        unlink(&link);
                        fs::write(target, "new rules").unwrap();
                        symlink("AGENTS.md", link).unwrap();
                    }
                    "replace with text" => {
                        unlink(&link);
                        fs::write(link, "ordinary text").unwrap();
                    }
                    "dangling managed" => {
                        unlink(&link);
                        symlink("missing", link).unwrap();
                    }
                    "dangling source" | "source into managed" => {
                        unlink(&root.join("rates"));
                        let dest = if change == "dangling source" {
                            "missing"
                        } else {
                            "AGENTS.md"
                        };
                        symlink(dest, root.join("rates")).unwrap();
                    }
                    "delete source target" => unlink(&root.join("src/rates.def")),
                    "loop through instructions" => {
                        unlink(&target);
                        symlink("CLAUDE.md", target).unwrap();
                    }
                    "replace target with folder" => {
                        unlink(&target);
                        fs::create_dir(&target).unwrap();
                        fs::write(target.join("child"), "new rules").unwrap();
                    }
                    "link to docs" => {
                        let readme = root.join("README.md");
                        unlink(&readme);
                        symlink("docs", readme).unwrap();
                    }
                    "absolute managed" => {
                        unlink(&link);
                        symlink("/private/notes", link).unwrap();
                    }
                    _ => unreachable!(),
                }
                inside.answer();
            });
            let mut runner = fake.create(plan).unwrap();
            let mut arms = BTreeSet::new();
            let invalid = matches!(
                change,
                "dangling source" | "source into managed" | "delete source target"
            );
            for place in plan.schedule() {
                let arm = &place.arm_id;
                arms.insert(arm.as_str());
                let trial = run_next(&mut runner).unwrap();
                if invalid {
                    assert_eq!(trial.report().end, End::Unusable, "{arm}");
                    let path = if change == "source into managed" {
                        "rates"
                    } else {
                        "price"
                    };
                    let reason = Refusal::Link(path.into(), "A source link is missing its target.");
                    assert_eq!(
                        trial.report().detail,
                        Some(format!("{reason:?}")),
                        "{arm} {change}"
                    );
                    continue;
                }
                assert_eq!(
                    trial.report().end,
                    End::Collected,
                    "{arm} {change}: {:?}",
                    trial.report().detail
                );
                let edit = trial.edit().unwrap();
                let expected = match (change, arm.as_str()) {
                    ("delete target" | "delete plain instructions", "portable_current")
                    | ("restore link", "portable_current")
                    | ("loop through instructions", _) => vec!["AGENTS.md"],
                    ("delete target" | "delete plain instructions", _) => vec![],
                    ("restore link", _) => vec!["AGENTS.md", "CLAUDE.md"],
                    ("replace target with folder", "portable_current") => {
                        vec!["AGENTS.md", "AGENTS.md/child"]
                    }
                    ("replace target with folder", _) => vec!["AGENTS.md/child"],
                    ("link to docs", _) => vec!["README.md"],
                    _ => vec!["CLAUDE.md"],
                };
                assert_eq!(edit.managed(), expected, "{arm} {change}");
                if change == "dangling managed" {
                    let (_, file) = edit
                        .patch()
                        .files()
                        .find(|(name, _)| *name == "CLAUDE.md")
                        .unwrap();
                    assert_eq!(file.unwrap().target(), Some("missing"));
                }
                assert_eq!(trial.result().unwrap().files(), &graded, "{arm} {change}");
            }
            assert_eq!(
                arms,
                BTreeSet::from(["bare", "ordinary", "portable_current"])
            );
            let dir = runner.dir.clone();
            drop(runner);
            // Grade the reopened evidence from the journal, including the
            // dangling link that cannot appear in a complete project.
            let store = grading::Grades::open(&dir, plan).unwrap();
            let stamp = Stamp {
                namespace: "c".repeat(32).try_into().unwrap(),
                created_ms: 5,
            };
            let mut driver = Parcel;
            let mut checked = store.check(stamp, &mut driver).unwrap();
            let mut outcomes = Vec::new();
            for receipt in store.receipts().unwrap() {
                let grade = checked.grade(&receipt).unwrap().unwrap();
                outcomes.push(grade.record()["outcome"].clone());
            }
            assert_eq!(outcomes.len(), 3);
            assert!(
                outcomes.iter().all(|o| o == &outcomes[0]),
                "{change} {correct} {outcomes:?}"
            );
            assert_eq!(
                outcomes[0]["status"],
                if correct && !invalid { "pass" } else { "fail" }
            );
            assert_eq!(outcomes[0]["reason"] == "abandoned", invalid);
        }
    }
}

pub(super) fn saved(inside: &Inside) -> PathBuf {
    inside.project.with_file_name("tmp").join(recording::NAME)
}

mod activity {
    use super::*;
    use modernflowbench_core::suite::activity::{Activity, MAX_REPORT_BYTES, Reason};

    fn first(runner: &Runner<'_>) -> Activity {
        runner
            .activity(&runner.receipts().unwrap()[0])
            .unwrap()
            .unwrap()
    }

    #[test]
    fn background_lifetimes_remain_unknown_in_every_arm_even_at_a_cancelled_reply() {
        let plan = locked();
        for cancel_reply in [false, true] {
            let account = Account::new(3, 1);
            let fake = Fake::new(move |inside, _| {
                let start = boot_ms();
                sleep(Duration::from_millis(15));
                let end = boot_ms();
                let report = json!({"format":"activity-report-1","commands":[
                    {"start_ms":start,"end_ms":end,"status":"passed","start_state":1,"end_state":1,"steps":["pytest"],"cwd":"/"},
                    {"start_ms":end,"end_ms":null,"status":"running","start_state":1,"end_state":null,"steps":["serve"],"cwd":"/"}
                ],"final_state":null});
                fs::write(saved(inside), report.to_string()).unwrap();
                sleep(Duration::from_millis(30));
                if cancel_reply {
                    assert!(inside.ask(1).is_none());
                } else {
                    inside.answer();
                }
            });
            let mut runner = fake.create_for(&plan, &account).unwrap();
            let mut arms = BTreeSet::new();
            for i in 0..3 {
                let turn = runner.turn().unwrap().unwrap();
                arms.insert(turn.place().arm_id.clone());
                let cancel = Arc::new(never());
                if cancel_reply {
                    let flag = cancel.clone();
                    broker::tests::concurrent::before_reply(&account.broker, move || {
                        flag.store(true, Ordering::Relaxed)
                    });
                }
                let mut script = |_: &str| (demand(), "text".into());
                let inference = account.inference(&turn, &mut script).unwrap();
                let trial = runner.run(turn, Some(inference), &cancel).unwrap();
                assert_eq!(
                    trial.report().end,
                    if cancel_reply {
                        End::Cancelled
                    } else {
                        End::Collected
                    }
                );
                let activity = runner
                    .activity(&runner.receipts().unwrap()[i])
                    .unwrap()
                    .unwrap();
                let seen = activity.observed().get().unwrap();
                assert_eq!(seen.model.len(), usize::from(cancel_reply));
                assert_eq!(seen.cutoff_ms, None);
                assert_eq!(activity.commands().unwrap().len(), 1);
                let finished = &activity.commands().unwrap()[0];
                assert_eq!(activity.missing_end_from_ms(), Some(finished.end_ms));
                let summary = activity.summary();
                let split = summary.split.get().unwrap();
                assert!(split.unknown_ms > 0);
                assert_eq!(
                    split.unknown_ms
                        + split.model_ms
                        + split.idle_ms
                        + split.checks_ms
                        + split.paused_ms,
                    seen.duration_ms
                );
                assert_eq!(summary.checks.get().unwrap().passed, 1);
                assert_eq!(
                    summary.checks.get().unwrap().share.get(),
                    Err(Reason::MissingEnd)
                );
            }
            assert_eq!(arms.len(), 3);
        }
    }

    /// Keep a reply open until the next file sample and the margin after it. A
    /// busy machine can delay the sample past any fixed time.
    fn next_sample() -> impl Fn() + Clone + Send + 'static {
        let (sampled, samples) = mpsc::channel();
        recording::sampler::SAMPLED.set(Some(sampled));
        let samples = Arc::new(Mutex::new(samples));
        move || {
            // Without a sample the reply goes on, and the test misses the state.
            let _ = samples.lock().unwrap().recv_timeout(Duration::from_secs(5));
            sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_lone_check_writing_a_file_between_model_calls_keeps_its_result() {
        let plan = locked();
        let account = Account::new(2, 2);
        broker::tests::concurrent::before_reply(&account.broker, next_sample());
        let fake = Fake::new(|inside, _| {
            inside.ask(1).unwrap();
            let start = boot_ms();
            fs::write(inside.project.join("log"), "test output").unwrap();
            sleep(Duration::from_millis(20));
            let end = boot_ms();
            inside.ask(2).unwrap();
            let report = json!({"format":"activity-report-1","commands":[
                {"start_ms":start,"end_ms":end,"status":"passed","start_state":1,"end_state":2,"cwd":"/hidden","steps":["pytest secret"]}
            ],"final_state":2});
            fs::write(saved(inside), report.to_string()).unwrap();
            inside.answer();
        });
        let mut runner = fake.create_for(&plan, &account).unwrap();
        // The check starts before the coordinator does anything else.
        SENT.set(Some(Box::new(|| sleep(Duration::from_millis(15)))));
        let trial = run_asking(&mut runner, &account).unwrap();
        assert_eq!(trial.report().end, End::Collected);
        let activity = first(&runner);
        let seen = activity.observed().get().unwrap();
        assert_eq!(seen.model.len(), 2);
        assert!(seen.model[0][1] - seen.model[0][0] >= 100);
        let (ms, state) = &seen.file_states[0];
        assert_eq!(state.get(), Ok(&1));
        assert!(*ms >= seen.model[0][0] + 50 && *ms + 50 <= seen.model[0][1]);
        assert_eq!(seen.between_calls.len(), 1);
        let [from, to] = seen.between_calls[0];
        let check = &activity.commands().unwrap()[0];
        assert!(
            seen.model[0][1] <= from
                && from <= check.start_ms
                && check.end_ms <= to
                && to <= seen.model[1][0]
        );
        assert!(seen.provider_limit.is_empty());
        assert_eq!(seen.cutoff_ms, None);
        assert_eq!(Some(seen.duration_ms), trial.report().duration_ms);
        let summary = json!(activity.summary());
        assert_eq!(
            summary["checks"]["value"]["final_version"]["value"],
            "passed"
        );
        assert_eq!(
            summary["split"]["value"]["checks_ms"],
            check.end_ms - check.start_ms
        );
        let bytes = String::from_utf8(activity.bytes()).unwrap();
        assert!(!bytes.contains("secret") && !bytes.contains("hidden"));
        drop(runner);
        assert_eq!(first(&fake.open(&plan).unwrap()).bytes(), activity.bytes());
    }

    #[test]
    fn the_trial_and_activity_commit_together_or_neither_does() {
        let plan = locked();
        let source = Fake::new(|inside, _| inside.answer());
        let mut runner = source.create(&plan).unwrap();
        let trial = run_next(&mut runner).unwrap();
        let activity = first(&runner);
        let destination = Fake::new(|_, _| unreachable!());
        let other = destination.create(&plan).unwrap();
        let mut db = other.database().unwrap();
        let attempt = &trial.report().attempt;
        journal::lease(&db, attempt, 0, "boot").unwrap();
        journal::launch(&db, attempt).unwrap();
        db.execute_batch(
            "CREATE TEMP TRIGGER stop_activity BEFORE INSERT ON main.activity
            BEGIN SELECT RAISE(ABORT,'interrupted insert'); END;",
        )
        .unwrap();
        assert!(journal::finish(&mut db, &trial, Some(&activity), None).is_err());
        assert!(journal::receipts(&db).unwrap().is_empty());
        assert!(journal::unfinished(&db).unwrap().unwrap().launched);
        db.execute_batch("DROP TRIGGER stop_activity").unwrap();
        journal::finish(&mut db, &trial, Some(&activity), None).unwrap();
        assert_eq!(first(&other).bytes(), activity.bytes());
    }

    #[test]
    fn reading_activity_checks_the_duration_and_accepts_missing_observations() {
        use modernflowbench_core::suite::activity::Reading;
        let plan = locked();
        let source = Fake::new(|inside, _| inside.answer());
        let mut runner = source.create(&plan).unwrap();
        let trial = run_next(&mut runner).unwrap();
        let mut wrong = first(&runner).observed().get().unwrap().clone();
        wrong.duration_ms += 1;
        let pin = plan.activity_rules_digest().unwrap();
        for observed in [
            Reading::known(wrong),
            Reading::missing(Reason::Limit),
            Reading::missing(Reason::Unavailable),
        ] {
            let activity = Activity::record_pinned(
                trial.attempt().to_owned().try_into().unwrap(),
                observed.clone(),
                None,
                pin,
            )
            .unwrap();
            let destination = Fake::new(|_, _| unreachable!());
            let other = destination.create(&plan).unwrap();
            let mut db = other.database().unwrap();
            let attempt = &trial.report().attempt;
            journal::lease(&db, attempt, 0, "boot").unwrap();
            journal::launch(&db, attempt).unwrap();
            journal::finish(&mut db, &trial, Some(&activity), None).unwrap();
            let row = other.receipts().unwrap().remove(0);
            let read = other.activity(&row);
            if observed.get().is_ok() {
                assert!(matches!(read, Err(Error::Refused(Refusal::Mismatch))));
            } else {
                assert_eq!(read.unwrap().unwrap().observed(), &observed);
            }
        }
    }

    #[test]
    fn the_live_sampler_uses_the_plans_generated_folders() {
        let plan = locked();
        let account = Account::new(2, 2);
        let fake = Fake::new(|inside, _| {
            let output = inside.project.join("target");
            fs::create_dir(&output).unwrap();
            for (id, bytes) in [(1, "before"), (2, "after")] {
                fs::write(output.join("out"), bytes).unwrap();
                inside.ask(id).unwrap();
            }
            inside.answer();
        });
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let sampled = next_sample();
        let mut script = |_: &str| {
            sampled.clone()();
            (demand(), "text".into())
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        assert_eq!(trial.report().end, End::Collected);
        let activity = first(&runner);
        let states = &activity.observed().get().unwrap().file_states;
        let states: Vec<_> = states.iter().map(|(_, state)| state.get()).collect();
        assert_eq!(states, [Ok(&1); 3]);
    }

    #[test]
    fn a_running_check_overlaps_a_read_until_timeout_or_cancellation() {
        let plan = hasty();
        for expected in [End::Timeout, End::Cancelled] {
            let cancel = Arc::new(never());
            let trigger = cancel.clone();
            let fake = Fake::new(move |inside, _| {
                sleep(Duration::from_millis(50));
                let now = boot_ms();
                let report = json!({"format":"activity-report-1","commands":[
                    {"start_ms":now-30,"end_ms":now,"status":"passed","start_state":1,"end_state":1,"steps":["ls"],"cwd":"/work"},
                    {"start_ms":now-20,"end_ms":null,"status":"running","start_state":1,"end_state":null,"steps":["pytest"],"cwd":"/work"}
                ],"final_state":null});
                fs::write(saved(inside), report.to_string()).unwrap();
                if expected == End::Cancelled {
                    trigger.store(true, Ordering::Relaxed);
                }
                assert_eq!(inside.line(), None);
            });
            let mut runner = fake.create(&plan).unwrap();
            let turn = runner.turn().unwrap().unwrap();
            let trial = runner.run(turn, None, &cancel).unwrap();
            assert_eq!(trial.report().end, expected);
            let duration = trial.report().duration_ms.unwrap();
            let activity = first(&runner);
            assert_eq!(activity.observed().get().unwrap().cutoff_ms, Some(duration));
            let commands = activity.commands().unwrap();
            assert_eq!(commands[1].end_ms, duration);
            let summary = activity.summary();
            assert_eq!(summary.checks.get().unwrap().unfinished, 1);
            let split = summary.split.get().unwrap();
            assert_eq!(split.other_tools_ms, 10);
            assert_eq!(split.checks_ms, duration - commands[1].start_ms);
            assert_eq!(split.idle_ms, commands[0].start_ms);
            assert_eq!(
                split.idle_ms + split.other_tools_ms + split.checks_ms,
                duration
            );
        }
    }

    #[test]
    fn an_explicit_empty_command_list_accounts_for_the_whole_trial() {
        let plan = locked();
        let fake = Fake::new(|inside, _| {
            let report = json!({"format":"activity-report-1","commands":[],"final_state":1});
            fs::write(saved(inside), report.to_string()).unwrap();
            inside.answer();
        });
        let mut runner = fake.create(&plan).unwrap();
        let trial = run_next(&mut runner).unwrap();
        let summary = first(&runner).summary();
        let split = summary.split.get().unwrap();
        assert_eq!(
            Some(split.idle_ms + split.paused_ms),
            trial.report().duration_ms
        );
        assert_eq!(split.unknown_ms, 0);
    }

    #[test]
    fn an_unpinned_plan_recovers_a_version_one_journal_without_activity() {
        let plan = fixture::unpinned();
        let fake = Fake::new(|inside, _| inside.answer());
        let mut runner = fake.create(&plan).unwrap();
        let db = runner.database().unwrap();
        older(&db, 1);
        run_next(&mut runner).unwrap();
        runner.crash = Some("launched");
        assert_eq!(
            run_next(&mut runner).err(),
            Some(Error::Stuck("launched".into()))
        );
        drop(runner);
        let runner = fake.open(&plan).unwrap();
        let receipts = runner.receipts().unwrap();
        assert_eq!(receipts.len(), 2);
        for (row, end) in receipts.iter().zip([End::Collected, End::Interrupted]) {
            assert_eq!(runner.trial(row).unwrap().report().end, end);
            assert!(runner.activity(row).unwrap().is_none());
        }
        drop(runner);
        let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
        assert!(grades.activity(&receipts[0]).unwrap().is_none());
    }

    #[test]
    fn a_damaged_activity_cannot_change_the_grade() {
        let plan = locked();
        let fake = Fake::new(|inside, _| inside.answer());
        let mut runner = fake.create(&plan).unwrap();
        run_next(&mut runner).unwrap();
        let row = runner.receipts().unwrap().remove(0);
        let db = runner.database().unwrap();
        let restore: String = db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='object_update'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        db.execute_batch("DROP TRIGGER object_update; UPDATE object SET bytes=x'00' WHERE id=(SELECT digest FROM activity);").unwrap();
        db.execute_batch(&restore).unwrap();
        assert!(runner.activity(&row).is_err());
        runner.trial(&row).unwrap();
        drop(runner);
        let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
        assert!(grades.activity(&row).is_err());
        assert!(
            grades
                .check(setup().stamp, &mut Parcel)
                .unwrap()
                .grade(&row)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_committed_activity_survives_recovery_and_is_append_only() {
        let plan = locked();
        let fake = Fake::new(|inside, _| inside.answer());
        let mut runner = fake.create(&plan).unwrap();
        runner.crash = Some("committed");
        assert_eq!(
            run_next(&mut runner).err(),
            Some(Error::Stuck("committed".into()))
        );
        let expected = first(&runner).bytes();
        drop(runner);
        let runner = fake.open(&plan).unwrap();
        let db = runner.database().unwrap();
        for sql in ["DELETE FROM activity", "UPDATE activity SET digest=digest"] {
            assert!(db.execute(sql, []).is_err());
        }
        let read = first(&runner);
        assert_eq!(read.bytes(), expected);
        assert_eq!(read.commands(), Err(Reason::NotReported));
        assert_eq!(
            read.summary().split.get().unwrap().unknown_ms,
            read.observed().get().unwrap().duration_ms
        );
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    }

    #[test]
    fn recording_failures_cannot_decide_the_trial_or_its_grade() {
        let plan = locked();
        let run = |mode: usize| {
            let fake = Fake::new(move |inside, _| {
                fs::write(inside.project.join("file"), "an edit").unwrap();
                // An unsupported live entry. Remove it after the sample and
                // before capture. The worker gets the same project each time.
                // Keep the socket name short even under a long TMPDIR.
                let root = File::open(&inside.project).unwrap();
                let socket = files::path(&root).join("temporary");
                let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
                inside.ask(1).unwrap();
                drop(listener);
                fs::remove_file(socket).unwrap();
                let path = saved(inside);
                match mode {
                    0 | 1 => (),
                    2 => fs::write(path, br#"{"observed":{"duration_ms":9}}"#).unwrap(),
                    3 => fs::File::create(path)
                        .unwrap()
                        .set_len(MAX_REPORT_BYTES as u64 + 2)
                        .unwrap(),
                    4 => std::os::unix::fs::symlink(inside.project.join("file"), path).unwrap(),
                    5 => fs::create_dir(path).unwrap(),
                    6 => {
                        let at = boot_ms();
                        fs::write(path,json!({"format":"activity-report-1","commands":[
                            {"start_ms":at,"end_ms":at,"steps":["pytest"],"cwd":"/","status":"passed","start_state":1,"end_state":1}
                        ],"final_state":1}).to_string()).unwrap();
                    }
                    7 => {
                        fs::write(&path, b"private").unwrap();
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
                    }
                    _ => unreachable!(),
                }
                inside.answer();
            });
            let account = Account::new(1, 1);
            broker::tests::concurrent::before_reply(&account.broker, || {
                sleep(Duration::from_millis(180))
            });
            let mut runner = fake.create_for(&plan, &account).unwrap();
            let mut turn = runner.turn().unwrap().unwrap();
            turn.attempt = "b".repeat(32).try_into().unwrap();
            let mut script = |_: &str| (demand(), "text".to_owned());
            let inference = account.inference(&turn, &mut script).unwrap();
            let trial =
                recording::recording(mode != 0, || runner.run(turn, Some(inference), &never()))
                    .unwrap();
            assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
            let receipt = runner.receipts().unwrap().remove(0);
            assert_eq!(trial.report(), runner.trial(&receipt).unwrap().report());
            if mode != 0 {
                let activity = first(&runner);
                let seen = activity.observed().get().unwrap();
                assert_eq!(seen.cpu_ms.get(), Err(Reason::Unavailable));
                assert_eq!(seen.peak_memory_bytes.get(), Err(Reason::Unavailable));
                assert_eq!(Some(seen.duration_ms), trial.report().duration_ms);
                assert_eq!(seen.model.len(), 1);
                assert!(seen.provider_limit.is_empty());
                // The temporary entry is gone after the stop.
                let [(_, during), (stopped, left)] = &seen.file_states[..] else {
                    panic!("{:?}", seen.file_states)
                };
                assert_eq!(during.get(), Err(Reason::Unavailable));
                assert_eq!((*stopped, left.get()), (seen.duration_ms, Ok(&1)));
                match mode {
                    1 => assert_eq!(activity.commands(), Err(Reason::NotReported)),
                    3 => assert_eq!(activity.commands(), Err(Reason::Limit)),
                    6 => assert_eq!(activity.commands().unwrap().len(), 1),
                    7 => assert_eq!(activity.commands(), Err(Reason::Unavailable)),
                    _ => assert_eq!(activity.commands(), Err(Reason::InvalidReport)),
                }
            }
            drop(runner);
            let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
            if mode != 0 {
                assert!(grades.activity(&receipt).unwrap().is_some());
            }
            let grade = grades
                .check(setup().stamp, &mut Parcel)
                .unwrap()
                .grade(&receipt)
                .unwrap()
                .unwrap();
            // Identical attempt identity and file bytes. Elapsed time and
            // pauses are real clock readings from different launches.
            let mut report = trial.report().clone();
            report.duration_ms = None;
            report.paused_ms = None;
            (
                report,
                trial.result().cloned(),
                grade.record()["outcome"].clone(),
            )
        };
        let baseline = run(0);
        assert_eq!(baseline.0.end, End::Collected);
        assert!(baseline.1.is_some());
        for mode in 1..=7 {
            assert_eq!(run(mode), baseline, "case {mode}");
        }
    }
}

pub(super) mod subscriptions;
