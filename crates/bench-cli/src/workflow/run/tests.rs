mod again;
mod copies;
mod limits;
mod lost;
mod other;
mod pause;
mod places;
mod power;
mod report;

use super::*;
use crate::{
    broker::{Billing, Call, Outcome, Refusal as Declined, Session, Simulated},
    prepare::tests::discovery::without_sandbox,
    trial::tests::{
        OFFLINE, OPENING_MS,
        agent::{Agents, Worker},
    },
    workflow::{
        plan::tests::{Desk, install},
        suite::check::tests::{CHANGED, Fake},
    },
};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    os::unix::fs::PermissionsExt,
    rc::Rc,
    sync::Arc,
};

mod go;
mod packages;
mod room;

const MUCH: u64 = 1 << 40;
const LITTLE: u64 = 1 << 30;
const UNKNOWN: &str = "The last call: answered in an unknown form.";
const SOLVED: &str = "/// The price of an order in cents.\npub fn cost(n: usize) -> usize {\n    (n - n / 10) * 7\n}\n";

type Opened = Box<dyn FnMut(usize)>;
type Change = fn(&mut Session);
type Ready = Box<dyn FnMut(usize, &Broker)>;
type Rename = fn(&mut Visible);

/// A locked plan of two tasks in three arms, and everything around a run that
/// would need a sandbox, an agent or an account.
struct Bench {
    desk: Desk,
    id: Namespace,
    agents: Agents,
    verifier: RefCell<Fake>,
    visible: RefCell<Visible>,
    /// Free memory, one value per look, and then always enough.
    free: RefCell<Vec<u64>>,
    /// The same for the disk that only the unpacked packages use.
    elsewhere: RefCell<Vec<u64>>,
    /// Whether other programs keep the processors busy. Then it is quiet. Each
    /// look takes a second.
    crowded: RefCell<Vec<Option<bool>>>,
    waits: Cell<usize>,
    /// What one look at the memory takes, and what happens at the first.
    pace: Cell<i64>,
    waited: RefCell<Option<Box<dyn FnOnce()>>>,
    /// Added to the clock.
    late: Cell<i64>,
    /// Runs when an open run is looked at for the next launch.
    opened: RefCell<Option<Opened>>,
    opens: Cell<usize>,
    /// Why the next runner or the next verifier does not open.
    missing: RefCell<Option<trial::Error>>,
    unjudged: RefCell<Option<suite::Stop>>,
    /// How often the agent or the tools were looked at, which takes a while.
    looks: Cell<usize>,
}

fn body() -> Value {
    json!({"model":"example/Model-1.5","reasoning_effort":"high","max_completion_tokens":32000,
        "stream":true,"stream_options":{"include_usage":true},
        "messages":[{"role":"user","content":"What now?"}],"tools":[]})
}

fn solve(worker: &mut Worker<'_>, _: &str) {
    if worker.ask(1, &body()).is_some() {
        worker.write("src/lib.rs", SOLVED);
        worker.answer();
    }
}

/// Somebody at the terminal, the provider, and what they saw.
struct Visit {
    answer: Option<Box<dyn FnMut() -> bool>>,
    model: Model,
    cancel: Arc<AtomicBool>,
    log: Vec<Event>,
    asked: Vec<String>,
    /// This computer stands still for so long during each wait for the provider.
    stall: Duration,
    stop_after: Option<usize>,
}

struct Model {
    reply: Box<dyn FnMut(usize) -> (Simulated, String)>,
    /// The replies to the calls with these numbers break off.
    breaks: Vec<usize>,
    /// Without a connection, the calls with these numbers never leave.
    unsent: Vec<usize>,
    /// At this call the model is still at work when the time runs out.
    slow: Option<usize>,
    /// At these calls there is still no connection when the time runs out.
    unconnected: Vec<usize>,
    /// Nothing comes back before the agent is done, and only the bill is
    /// missing.
    after: bool,
    told: Rc<Cell<bool>>,
    /// After this many calls the connection sends nothing more.
    stuck: Option<usize>,
    calls: usize,
    connected: usize,
    /// How often another launch is fine, and what happens right before one.
    ready: usize,
    before: Ready,
    refuse: Option<String>,
    window: u8,
    session: Box<dyn Fn(&mut Session)>,
    address: &'static str,
    seen: Vec<String>,
}

impl broker::Provider for Model {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        while self.after && !self.told.take() {
            assert!(call.left().is_some(), "nobody listened to the agent");
            sleep(Duration::from_millis(5));
        }
        if self.breaks.contains(&(self.calls + 1)) {
            self.calls += 1;
            return Outcome::Broken {
                retry_at_boot_ms: None,
            };
        }
        if self.unsent.contains(&(self.calls + 1)) {
            self.calls += 1;
            return Outcome::Unsent;
        }
        let slow = self.slow == Some(self.calls + 1);
        if slow || self.unconnected.contains(&(self.calls + 1)) {
            self.calls += 1;
            while call.left().is_some_and(|left| !left.send.is_zero()) {
                sleep(Duration::from_millis(10));
            }
            return match slow {
                true => Outcome::Late,
                false => Outcome::NoTime,
            };
        }
        broker::Provider::send(&mut |input: &str| self.reply(input), input, call)
    }
}

impl Model {
    fn reply(&mut self, input: &str) -> (Simulated, String) {
        assert!(input.contains("example/Model-1.5"), "{input}");
        self.calls += 1;
        let reply = (self.reply)(self.calls);
        if matches!(reply.0, Simulated::Refused(_)) {
            self.seen = vec![
                "429, no known type\n2 all fine".into(),
                "retry after 45 s".into(),
            ];
        }
        reply
    }
}

impl Provider for Model {
    fn notes(&self, to: &Account) -> Option<Vec<String>> {
        let known = to.destination == self.address;
        known.then(|| vec!["A stand-in that costs nothing.".into()])
    }
    fn asks(&self) -> bool {
        false
    }
    fn connect(&mut self, broker: &Broker, route: Route, to: &Account) -> Result<(), String> {
        assert_eq!(to.account, "personal");
        self.connected += 1;
        if let Some(text) = &self.refuse {
            return Err(text.clone());
        }
        assert_eq!(route.billing, Billing::Subscription);
        let mut session = Session {
            route,
            window: Id::of(&[self.window]),
            expires_boot_ms: boot_ms() + 2_000_000,
            proof: None,
            guaranteed_through_ms: 0,
        };
        (self.session)(&mut session);
        broker.sign_in(session).map_err(|e| format!("{e:?}"))
    }
    fn stopped(&self) -> Option<String> {
        let stuck = self.stuck.filter(|count| self.calls >= *count);
        stuck.map(|_| UNKNOWN.into())
    }
    fn ready(&mut self, broker: &Broker) -> Result<(), String> {
        (self.before)(self.calls, broker);
        let left = self.ready.checked_sub(1);
        self.ready = left.ok_or("The weekly limit is used up.")?;
        Ok(())
    }
    /// Most tests are about something else.
    fn used(&mut self, _: bool) -> Vec<String> {
        vec![]
    }
    fn seen(&mut self) -> Vec<String> {
        std::mem::take(&mut self.seen)
    }
}

fn accepted(n: usize) -> (Simulated, String) {
    let message = json!({"role":"assistant","content":"Edit it."});
    let text = json!({"choices":[{"message":message,"finish_reason":"stop"}]});
    // A provider never uses a name twice, not even for another command.
    let provider_key = Id::of(format!("{n} {:?}", std::time::Instant::now()).as_bytes());
    (
        Simulated::Demand {
            provider_key,
            units: 300,
        },
        text.to_string(),
    )
}

fn used_up() -> (Simulated, String) {
    let reset_boot_ms = Some(boot_ms() + 60_000);
    let limit = Declined::Allowance { reset_boot_ms };
    (Simulated::Refused(limit), String::new())
}

impl Visit {
    /// Nobody can answer.
    fn alone() -> Self {
        Self {
            answer: None,
            model: Model {
                reply: Box::new(accepted),
                breaks: vec![],
                unsent: vec![],
                slow: None,
                unconnected: vec![],
                after: false,
                told: Rc::default(),
                stuck: None,
                calls: 0,
                connected: 0,
                ready: usize::MAX,
                before: Box::new(|_, _| ()),
                refuse: None,
                window: 1,
                session: Box::new(|_| ()),
                address: "https://models.example.com/v1",
                seen: vec![],
            },
            cancel: Arc::default(),
            log: vec![],
            asked: vec![],
            stall: Duration::ZERO,
            stop_after: None,
        }
    }
    fn saying(answer: bool) -> Self {
        Self::doing(move || answer)
    }
    fn doing(answer: impl FnMut() -> bool + 'static) -> Self {
        Self {
            answer: Some(Box::new(answer)),
            ..Self::alone()
        }
    }
    /// Everything that happened, without the time of a recheck. An agent ends
    /// between each launch and its grade, and only the first test looks at it.
    fn events(&self) -> Vec<String> {
        let line = |event: &Event| {
            Some(match event {
                Event::Ended { .. } => return None,
                Event::Key => "key".into(),
                Event::Controls => "controls".into(),
                Event::Checked(_) => "checked".into(),
                Event::Launch { place, of, again } => {
                    format!("{} {place}/{of}", if *again { "again" } else { "launch" })
                }
                Event::Graded(n) => format!("graded {n}"),
                Event::Room(pool) => format!("{pool:?}"),
                Event::Repeats => "repeats".into(),
                Event::Crowded(seconds) => format!("crowded {seconds}"),
                Event::Wait(Wait::Pause(_)) => "pause".into(),
                Event::Wait(Wait::Bill(_)) => "bill".into(),
                Event::Paid => "paid".into(),
                Event::Limit(limit) => format!("{limit:?}"),
                Event::Lost { last } => if *last { "lost at last" } else { "lost" }.into(),
                Event::Used(lines) => lines.join("\n"),
            })
        };
        self.log.iter().filter_map(line).collect()
    }
}

impl Machine for Bench {
    fn install(&self, agent: &Preset) -> trial::Result<Installed> {
        self.looks.set(self.looks.get() + 1);
        install(agent)
    }
    fn visible(&self) -> trial::Result<Visible> {
        Ok(self.visible.borrow().clone())
    }
    fn tools(&self, toolchain: &Path) -> prepare::Result<Installation> {
        self.looks.set(self.looks.get() + 1);
        let (_, tools) = rust::library(toolchain, "any")?;
        Ok(without_sandbox(&self.desk.lab.case.dir.0)(tools))
    }
    fn create(&self, dir: &Path, job: &Job, stamp: Stamp) -> trial::Result<()> {
        self.missing.take().map_or(Ok(()), Err)?;
        let (agent, tools) = self.worker(job)?;
        let limits = job.agent.limits();
        self.agents
            .create(dir, &job.plan, stamp, agent, tools, limits)
    }
    fn open<'p>(&self, dir: &Path, job: &'p Job) -> trial::Result<Runner<'p>> {
        self.opens.set(self.opens.get() + 1);
        if let Some(action) = &mut *self.opened.borrow_mut() {
            action(self.opens.get());
        }
        self.missing.take().map_or(Ok(()), Err)?;
        let (agent, tools) = self.worker(job)?;
        self.agents.open(dir, &job.plan, agent, tools)
    }
    fn judge(
        &self,
        _: &Path,
        _: &Grading,
        work: &mut dyn FnMut(&mut dyn Judge) -> Option<Halt>,
    ) -> Result<Option<Halt>, suite::Stop> {
        self.unjudged.take().map_or(Ok(()), Err)?;
        Ok(work(&mut *self.verifier.borrow_mut()))
    }
    fn free(&self, folder: &Path) -> Result<Limits, suite::Stop> {
        let next = |looks: &RefCell<Vec<u64>>| {
            let mut looks = looks.borrow_mut();
            if looks.is_empty() {
                MUCH
            } else {
                looks.remove(0)
            }
        };
        let (ram_bytes, scratch_bytes) = if folder == self.state() {
            (next(&self.free), MUCH)
        } else {
            (MUCH, next(&self.elsewhere))
        };
        Ok(Limits {
            cpu_millis: 100_000,
            ram_bytes,
            processes: 1 << 20,
            scratch_bytes,
            files: 1 << 40,
        })
    }
    fn crowded(&self) -> Option<bool> {
        self.late.set(self.late.get() + 1000);
        let mut looks = self.crowded.borrow_mut();
        if looks.is_empty() {
            Some(false)
        } else {
            looks.remove(0)
        }
    }
    fn now(&self) -> i64 {
        boot_ms() + self.late.get()
    }
    fn wait(&self) {
        self.waits.set(self.waits.get() + 1);
        self.late.set(self.late.get() + self.pace.get());
        if let Some(action) = self.waited.take() {
            action();
        }
    }
}

/// Those of a computer without a label or an NIS domain.
fn names() -> Visible {
    Visible {
        disks: vec!["ann--laptop-root".into()],
        labels: vec![],
        kernel: "6.12.0".into(),
        domain: None,
    }
}

/// Somebody gives another name to each part of the computer.
const RENAMES: [(&str, Rename); 4] = [
    ("disk or folder  bens-usb", |v| {
        v.disks.push("bens-usb".into())
    }),
    ("disk label      ben", |v| v.labels.push("ben".into())),
    ("kernel          6.12.0-ben", |v| v.kernel += "-ben"),
    ("NIS domain      ben.example", |v| {
        v.domain = Some("ben.example".into())
    }),
];

impl Bench {
    fn new() -> Option<Self> {
        Self::with(solve)
    }
    fn with(work: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static) -> Option<Self> {
        Self::at(Desk::new()?, work)
    }
    /// Each attempt has only this much time.
    fn within(seconds: u64) -> Option<Self> {
        let mut desk = Desk::new()?;
        desk.selection.timeout_seconds = seconds;
        Self::at(desk, solve)
    }
    fn at(
        desk: Desk,
        work: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static,
    ) -> Option<Self> {
        let id = desk.lock(&mut |_| true).unwrap();
        let id = id["plan_".len()..].to_owned().try_into().unwrap();
        Some(Self {
            verifier: desk.fake().into(),
            agents: Agents::new(work),
            visible: names().into(),
            free: RefCell::default(),
            elsewhere: RefCell::default(),
            crowded: RefCell::default(),
            waits: Cell::default(),
            pace: Cell::new(1000),
            waited: RefCell::default(),
            late: Cell::default(),
            opened: RefCell::default(),
            opens: Cell::default(),
            missing: RefCell::default(),
            unjudged: RefCell::default(),
            looks: Cell::default(),
            desk,
            id,
        })
    }
    fn state(&self) -> &Path {
        self.desk.lab.state()
    }
    fn dir(&self) -> PathBuf {
        self.state().join(RUNS).join(format!("run_{}", &*self.id))
    }
    fn room(&self, looks: &[u64]) {
        self.free.replace(looks.to_vec());
    }
    fn go(&self, how: How, visit: &mut Visit) -> Result<Shown, Stop> {
        self.through(None, how, visit)
    }
    /// After the attempt at this place there is too little memory for its
    /// grade, and somebody stops.
    fn stop_before_grade(&self, place: usize, visit: &Visit) {
        self.stop_at(&[until(place), vec![LITTLE]].concat(), visit);
    }
    /// The same after that grade, when the command looks for another one.
    fn stop_after_grade(&self, place: usize, visit: &Visit) {
        self.stop_at(&[until(place), vec![MUCH, LITTLE]].concat(), visit);
    }
    fn stop_at(&self, looks: &[u64], visit: &Visit) {
        self.room(looks);
        let cancel = visit.cancel.clone();
        let stop = move || cancel.store(true, Ordering::Relaxed);
        self.waited.replace(Some(Box::new(stop)));
    }
    /// Another provider can stand in for the model of the visit.
    fn through(
        &self,
        provider: Option<&mut dyn Provider>,
        how: How,
        visit: &mut Visit,
    ) -> Result<Shown, Stop> {
        let Visit {
            answer,
            model,
            cancel,
            log,
            asked,
            stall,
            stop_after,
        } = visit;
        let person = answer.is_some();
        let told = model.told.clone();
        // Looks before the command or before the last yes.
        let looks = Cell::new(self.looks.get());
        let mut ask = |screen: &str| {
            asked.push(screen.to_owned());
            let yes = (answer.as_mut().unwrap())();
            looks.set(self.looks.get());
            yes
        };
        let mut tell = |event: Event| {
            // Whoever types a key too early has to hear it before any wait.
            if matches!(event, Event::Key) {
                assert_eq!(self.looks.get(), looks.get());
            }
            match event {
                Event::Wait(Wait::Pause(_)) => sleep(*stall),
                Event::Wait(Wait::Bill(_)) => told.set(true),
                _ => (),
            }
            log.push(event);
        };
        run_with(
            self,
            self.state(),
            &self.id,
            how,
            Hands {
                ask: person.then_some(&mut ask as Ask),
                provider: provider.unwrap_or(model),
                cancel,
                tell: &mut tell,
                stop_after: *stop_after,
            },
        )
    }
}

/// Looks at the memory until the attempt at this place has ended. Two are at the
/// start and two before the sign-in, then one each for the verifier, the
/// controls and the launch. Each other place needs three.
fn until(place: usize) -> Vec<u64> {
    vec![MUCH; 7 + 3 * (place - 1)]
}

fn places(progress: Option<Progress>) -> (usize, usize) {
    let progress = progress.expect("known counts");
    (progress.launched, progress.graded)
}

fn turn(place: usize) -> [String; 2] {
    [format!("launch {place}/6"), format!("graded {place}")]
}

#[test]
fn one_yes_grades_each_result_before_the_next_launch() {
    let Some(bench) = Bench::new() else { return };
    let grants = bench.desk.lab.grants();
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!((shown.places, places(shown.progress)), (6, (6, 6)));
    assert_eq!(shown.run_id, format!("run_{}", &*bench.id));
    let (plan, _) = stages::launch(bench.state(), &format!("plan_{}", &*bench.id)).unwrap();
    let grades = Grades::open_existing(&bench.dir(), &plan).unwrap().unwrap();
    let cells = grades.cells(None).unwrap();
    assert_eq!(cells[0].record()["run_id"], shown.run_id);
    drop(grades);
    let mut expected = vec!["controls".to_owned(), "checked".into()];
    expected.extend((1..=6).flat_map(turn));
    assert_eq!(visit.events(), expected);
    let told = |events: &&[Event]| {
        let [
            Event::Launch { .. },
            Event::Ended { seconds, calls },
            Event::Graded(_),
        ] = events
        else {
            return false;
        };
        seconds.is_some() && *calls == Some(1)
    };
    assert_eq!(visit.log.windows(3).filter(told).count(), 6);
    assert_eq!((visit.asked.len(), visit.model.calls), (1, 6));
    assert_eq!(visit.model.connected, 1);
    assert_eq!(bench.desk.lab.grants(), grants + 1);

    // A second one asks nothing and launches nothing.
    let mut visit = Visit::saying(true);
    for how in [How::First, How::Again] {
        let shown = bench.go(how, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(0)));
        assert_eq!(places(shown.progress), (6, 6));
    }
    assert!(visit.asked.is_empty() && visit.log.is_empty() && visit.model.connected == 0);
}

/// Files and folders of private state that only a run makes.
fn traces(bench: &Bench) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(bench.state())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name == RUNS || name.contains(LEDGER) || name.starts_with("grant_"))
        .collect();
    names.sort();
    names
}

#[test]
fn nothing_starts_without_a_yes_to_this_screen() {
    let Some(bench) = Bench::new() else { return };
    let before = traces(&bench);
    let refused = |mut visit: Visit| {
        let stop = bench.go(How::First, &mut visit).err().unwrap();
        assert!(visit.log.is_empty() && visit.model.connected == 0);
        assert_eq!(visit.model.calls, 0);
        assert_eq!(traces(&bench), before, "{stop:?}");
        stop
    };
    assert!(matches!(refused(Visit::alone()), Stop::Unattended));
    assert!(matches!(refused(Visit::saying(false)), Stop::Declined));
    let unknown = bench.go(How::Again, &mut Visit::saying(true)).err();
    assert!(matches!(unknown, Some(Stop::Unknown)), "{unknown:?}");

    let mut visit = Visit::saying(true);
    visit.model.address = "https://elsewhere.example.com";
    assert!(matches!(refused(visit), Stop::Unreachable));

    // Little memory now would only make the person wait after the yes.
    bench.room(&[LITTLE]);
    let room = refused(Visit::saying(true));
    assert!(
        matches!(room, Stop::Suite(suite::Stop::Room(Some(_)))),
        "{room:?}"
    );
}

#[test]
fn a_change_while_the_question_is_open_starts_nothing() {
    let Some(bench) = Bench::new() else { return };
    let bench = std::rc::Rc::new(bench);
    let before = traces(&bench);
    let program = bench.desk.program();
    let approved = fs::read(&program).unwrap();
    let toolchain = bench.desk.lab.case.root.with_file_name("rust");
    let cargo = toolchain.join("bin/cargo");
    let tool = fs::read(&cargo).unwrap();
    for change in ["0", "1", "2", "3", "agent", "tool", "plan"] {
        let (inside, path, file) = (bench.clone(), program.clone(), cargo.clone());
        let mut visit = Visit::doing(move || {
            match change {
                "agent" => fs::write(&path, "another program").unwrap(),
                "tool" => fs::write(&file, "another tool").unwrap(),
                "plan" => {
                    let name = format!("stage_launch_{}.json", &*inside.id);
                    fs::remove_file(inside.state().join(name)).unwrap();
                }
                name => {
                    let (_, rename) = RENAMES[name.parse::<usize>().unwrap()];
                    rename(&mut inside.visible.borrow_mut());
                }
            }
            true
        });
        let stop = bench.go(How::First, &mut visit).err().unwrap();
        let expected = match change {
            "agent" => matches!(stop, Stop::Agent),
            "tool" => {
                matches!(&stop, Stop::Suite(suite::Stop::Tool(Some(name))) if name.ends_with("cargo"))
            }
            "plan" => matches!(stop, Stop::Unknown),
            _ => matches!(stop, Stop::Changed),
        };
        assert!(expected, "{change}: {stop:?}");
        assert_eq!(visit.asked.len(), 1);
        assert_eq!(traces(&bench), before, "{change}");
        assert!(visit.model.connected == 0 && visit.log.is_empty());
        bench.visible.replace(names());
        fs::write(&program, &approved).unwrap();
        fs::write(&cargo, &tool).unwrap();
    }
}

/// An agent that does something else with its first tasks.
fn after(
    count: usize,
    first: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static,
) -> impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static {
    let left = std::sync::atomic::AtomicUsize::new(count);
    move |worker, prompt| {
        let more = left.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        match more {
            Ok(_) => first(worker, prompt),
            Err(_) => solve(worker, prompt),
        }
    }
}

#[test]
fn a_result_without_a_grade_is_graded_before_anything_else_starts() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    bench.stop_before_grade(1, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Cancelled), None));
    assert_eq!(places(shown.progress), (1, 0));
    let events = ["controls", "checked", "launch 1/6", "RamBytes"];
    assert_eq!(visit.events(), events);

    // Another `run` launches nothing and tells the same.
    let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
    assert_eq!(shown.halt, Some(Halt::Open));
    assert_eq!(places(shown.progress), (1, 0));

    // The permission still holds, so nobody has to be there for it.
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    let mut expected = vec!["controls".to_owned(), "checked".into(), "graded 1".into()];
    expected.extend((2..=6).flat_map(turn));
    assert_eq!(visit.events(), expected);
    assert_eq!(visit.model.calls, 5);
}

/// The sign-in asks a person, and it can be refused for good.
#[test]
fn a_grade_needs_no_sign_in() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    bench.stop_before_grade(1, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (1, 0));
    let refused = || {
        let mut visit = Visit::alone();
        visit.model.refuse = Some("Nobody can type a key here.".into());
        visit
    };
    let mut visit = refused();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(text(&shown), "Nobody can type a key here.");
    assert_eq!((places(shown.progress), visit.model.connected), ((1, 1), 1));
    assert_eq!(visit.events(), ["controls", "checked", "graded 1"]);

    // After the last place nothing is left to sign in for.
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    bench.stop_before_grade(6, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (6, 5));
    let mut visit = refused();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(visit.events(), ["controls", "checked", "graded 6"]);
    assert_eq!(visit.model.connected, 0);
}

#[test]
fn a_long_sign_in_makes_the_controls_old() {
    for long in [false, true] {
        let Some(bench) = Bench::new() else { return };
        let bench = std::rc::Rc::new(bench);
        let mut visit = Visit::saying(true);
        bench.stop_before_grade(1, &visit);
        bench.go(How::First, &mut visit).unwrap();
        let mut visit = Visit::alone();
        let inside = bench.clone();
        let typed = move |_: &mut Session| inside.late.update(|ms| ms + i64::from(long) * OLD_MS);
        visit.model.session = Box::new(typed);
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(0)));
        let mut expected = vec!["controls".to_owned(), "checked".into(), "graded 1".into()];
        if long {
            expected.extend(["controls".into(), "checked".into()]);
        }
        expected.extend((2..=6).flat_map(turn));
        assert_eq!(visit.events(), expected);
    }
}

#[test]
fn a_cancelled_attempt_counts_as_used() {
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let bench = Bench::with(after(1, move |worker, _| {
        // Only the files of an agent with an answer are kept.
        worker.write("src/lib.rs", SOLVED);
        stop.store(true, Ordering::Relaxed);
        worker.stay();
    }));
    let Some(bench) = bench else { return };
    let mut visit = Visit::saying(true);
    visit.cancel = cancel;
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!(visit.model.calls, 0);
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    // One place has no verdict, so the evaluation is not complete.
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(places(shown.progress), (6, 6));
    assert!(!visit.events().contains(&"launch 1/6".to_owned()));
}

fn text(shown: &Shown) -> &str {
    match &shown.halt {
        Some(Halt::Provider(text)) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_used_up_allowance_goes_on_only_in_a_new_window() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| if n == 3 { used_up() } else { accepted(n) });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert!(text(&shown).contains("allowance used up. Reset expected in"));
    // The attempt that it ended does not decide its place.
    assert_eq!(places(shown.progress), (3, 3));
    assert_eq!(visit.model.calls, 3);
    let log = bench.dir().join(SEEN);
    let mode = fs::metadata(&log).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let kept = "3 429, no known type 2 all fine\n3 retry after 45 s\n";
    assert_eq!(fs::read_to_string(&log).unwrap(), kept);

    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert!(text(&shown).contains("Reset expected in"));
    assert_eq!((visit.model.connected, visit.model.calls), (1, 0));

    let mut visit = Visit::alone();
    visit.model.window = 2;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert!(visit.events().contains(&"again 3/6".to_owned()));
}

#[test]
fn a_connection_that_is_not_ready_costs_no_attempt() {
    let Some(bench) = Bench::new() else { return };
    // Nobody types a key after Ctrl+C.
    let mut visit = Visit::saying(true);
    visit.cancel.store(true, Ordering::Relaxed);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(
        (shown.halt, visit.model.connected),
        (Some(Halt::Cancelled), 0)
    );

    let mut visit = Visit::alone();
    visit.model.refuse = Some("This key is not valid.".into());
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(text(&shown), "This key is not valid.");
    assert!(visit.log.is_empty());

    // A sign-in for something else, and one that ends too early.
    let sessions: [(Change, Halt); 3] = [
        (
            |session| session.route.account = Id::of(b"another"),
            Halt::Account,
        ),
        (|session| session.expires_boot_ms = 0, Halt::Ended),
        (
            |session| session.expires_boot_ms = boot_ms() + 60_000,
            Halt::Ended,
        ),
    ];
    for (change, halt) in sessions {
        let mut visit = Visit::alone();
        visit.model.session = Box::new(change);
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!(shown.halt, Some(halt));
        assert_eq!((places(shown.progress), visit.model.calls), ((0, 0), 0));
    }

    // It is asked before every launch.
    let mut visit = Visit::alone();
    visit.model.ready = 2;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(text(&shown), "The weekly limit is used up.");
    assert_eq!((places(shown.progress), visit.model.calls), ((2, 2), 2));
    assert_eq!(visit.events().last().unwrap(), "graded 2");
}

/// A run that ended after its first grade.
fn begun() -> Option<Bench> {
    let bench = Bench::new()?;
    let mut visit = Visit::saying(true);
    visit.model.ready = 1;
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (1, 1));
    Some(bench)
}

#[test]
fn an_approval_that_somebody_took_back_sends_nothing() {
    let Some(bench) = begun() else { return };
    let id = format!("plan_{}", &*bench.id);
    let (plan, _) = stages::launch(bench.state(), &id).unwrap();
    let broker = ledger(bench.state()).unwrap();
    let plan = Id::bind(("plan", plan.draft().digest()));
    broker.withdraw_subscription(plan).unwrap();
    drop(broker);
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Withdrawn));
    assert_eq!(places(shown.progress), (1, 1));
    assert!(visit.log.is_empty() && visit.model.calls == 0);

    // Between two runs of the agent as well.
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    let id = format!("plan_{}", &*bench.id);
    let (plan, _) = stages::launch(bench.state(), &id).unwrap();
    let plan = Id::bind(("plan", plan.draft().digest()));
    visit.model.before = Box::new(move |calls, broker| {
        if calls == 1 {
            broker.withdraw_subscription(plan).unwrap();
        }
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Withdrawn));
    assert_eq!((places(shown.progress), visit.model.calls), ((1, 1), 1));
}

#[test]
fn a_frozen_account_is_no_question_of_the_sign_in() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    // The second reply has the name of the first one.
    visit.model.reply = Box::new(|n| {
        let (_, text) = accepted(n);
        let provider_key = Id::of(b"always the same");
        (
            Simulated::Demand {
                provider_key,
                units: 1,
            },
            text,
        )
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    let text = text(&shown);
    assert!(text.contains("contradict the approval"), "{text}");
    assert_eq!((places(shown.progress), visit.model.calls), ((2, 2), 2));

    // Not even a new window helps.
    let mut visit = Visit::alone();
    visit.model.window = 2;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    let text = self::text(&shown);
    assert!(text.contains("contradict the approval"), "{text}");
    assert!(text.contains("Nothing more is sent on this account."));
    assert_eq!((places(shown.progress), visit.model.calls), ((2, 2), 0));
}

#[test]
fn the_ledger_serves_one_run_and_is_never_replaced() {
    let Some(bench) = Bench::new() else { return };
    let place = bench.state().join(LEDGER);
    DirBuilder::new().mode(0o700).create(&place).unwrap();
    let other = Broker::create(&place, coordinator()).unwrap();
    // Nobody says yes first and hears only then that it was for nothing.
    let mut visit = Visit::saying(true);
    let stop = bench.go(How::First, &mut visit).err();
    assert!(matches!(stop, Some(Stop::Busy)), "{stop:?}");
    assert!(visit.asked.is_empty() && missing(&bench.dir()));
    drop(other);

    visit.model.ready = 1;
    bench.go(How::First, &mut visit).unwrap();
    assert_eq!(visit.asked.len(), 1);
    let gone = place.with_file_name("elsewhere");
    fs::rename(&place, &gone).unwrap();
    let stop = bench.go(How::Again, &mut Visit::saying(true)).err();
    assert!(matches!(stop, Some(Stop::Ledger)), "{stop:?}");
    assert!(missing(&place));

    // The first run of another plan does not make a new one either. Then the
    // calls of the open run would be forgotten.
    let (run, aside) = (bench.dir(), bench.state().join(RUNS).join("run_other"));
    fs::rename(&run, &aside).unwrap();
    let mut visit = Visit::saying(true);
    let stop = bench.go(How::First, &mut visit).err();
    assert!(matches!(stop, Some(Stop::Ledger)), "{stop:?}");
    assert!(visit.asked.is_empty() && missing(&place) && missing(&run));
    fs::rename(&aside, &run).unwrap();

    fs::rename(&gone, &place).unwrap();
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!(shown.code, Some(0));
}

#[test]
fn two_first_runs_share_one_ledger() {
    let Some(bench) = Bench::new() else { return };
    let bench = std::rc::Rc::new(bench);
    let place = bench.state().join(LEDGER);
    let held = std::rc::Rc::new(RefCell::new(None));
    // While this one waits for its answer, another one gets its yes.
    let (inside, other) = (place.clone(), held.clone());
    let mut visit = Visit::doing(move || {
        DirBuilder::new().mode(0o700).create(&inside).unwrap();
        other.replace(Some(Broker::create(&inside, coordinator()).unwrap()));
        true
    });
    let stop = bench.go(How::First, &mut visit).err();
    assert!(matches!(stop, Some(Stop::Busy)), "{stop:?}");
    assert!(visit.model.connected == 0 && missing(&bench.dir()));
    assert!(missing(&place.with_file_name("new_broker")));

    // Nothing of that yes is left, because it did not lead to a run.
    held.take();
    let stop = bench.go(How::First, &mut Visit::alone()).err();
    assert!(matches!(stop, Some(Stop::Unattended)), "{stop:?}");
    let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
    assert_eq!(shown.code, Some(0));
}

#[test]
fn a_new_name_of_this_computer_asks_again() {
    let Some(bench) = begun() else { return };
    for (_, rename) in RENAMES {
        bench.visible.replace(names());
        rename(&mut bench.visible.borrow_mut());
        let mut visit = Visit::alone();
        let stop = bench.go(How::Again, &mut visit).err();
        assert!(matches!(stop, Some(Stop::Unattended)), "{stop:?}");
        assert_eq!((visit.model.connected, visit.log.len()), (0, 0));
    }

    let mut visit = Visit::saying(true);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.code, visit.asked.len()), (Some(0), 1));
    assert_eq!(visit.asked[0].matches("ben.example").count(), 1);
}

#[test]
fn a_new_name_during_a_run_stops_before_the_next_agent() {
    let Some(bench) = Bench::new() else { return };
    let bench = std::rc::Rc::new(bench);
    let inside = bench.clone();
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(move |n| {
        if n == 2 {
            inside.visible.borrow_mut().disks.push("bens-usb".into());
        }
        accepted(n)
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Names), 2));
    assert_eq!(places(shown.progress), (2, 2));

    let stop = bench.go(How::Again, &mut Visit::alone()).err();
    assert!(matches!(stop, Some(Stop::Unattended)), "{stop:?}");
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.code, visit.asked.len()), (Some(0), 1));
}

#[test]
fn an_agent_that_never_starts_uses_up_nothing() {
    let Some(bench) = Bench::new() else { return };
    let agents = bench.agents.clone();
    let broken = move |_| agents.break_next();
    bench.opened.replace(Some(Box::new(broken)));
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Sandbox("did not start")));
    assert_eq!((places(shown.progress), visit.model.calls), ((0, 0), 0));

    // A sandbox that took too long to start is tried again, but not forever.
    let slow = |late: fn(usize) -> bool| {
        let action = move |opens| OPENING_MS.set(if late(opens) { 10_000_000 } else { 0 });
        bench.opens.set(0);
        bench.opened.replace(Some(Box::new(action)));
    };
    slow(|_| true);
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    let halt = shown.halt.unwrap();
    assert!(matches!(halt, Halt::NotStarted(Some(_))), "{halt:?}");
    assert_eq!((places(shown.progress), visit.model.calls), ((0, 0), 0));
    let first = [
        "controls",
        "checked",
        "launch 1/6",
        "launch 1/6",
        "launch 1/6",
    ];
    assert_eq!(visit.events(), first);

    // The first opening only reads the terms. Twice in a row is fine, and
    // later again.
    slow(|opens| [2, 3, 5, 6].contains(&opens));
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
}

#[test]
fn what_an_interrupted_start_left_is_replaced() {
    let Some(bench) = Bench::new() else { return };
    let runs = bench.state().join(RUNS);
    let left = runs.join(format!("new_run_{}", &*bench.id));
    let ledger = bench.state().join(LEDGER);
    DirBuilder::new().mode(0o700).create(&ledger).unwrap();
    drop(Broker::create(&ledger, coordinator()).unwrap());
    DirBuilder::new().mode(0o700).create(&runs).unwrap();
    DirBuilder::new().mode(0o700).create(&left).unwrap();
    fs::write(left.join("half"), "").unwrap();
    let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
    assert_eq!(shown.code, Some(0));
    assert!(missing(&left) && missing(&bench.dir().join("half")));
}

#[test]
fn a_changed_tool_grades_and_launches_nothing() {
    let Some(bench) = Bench::new() else { return };
    let cargo = bench.desk.lab.case.root.with_file_name("rust/bin/cargo");
    let tool = fs::read(&cargo).unwrap();
    // The controls and the first grade pass. Then a tool is another one, after
    // the second trial and before its grade.
    bench.room(&[until(2), vec![LITTLE]].concat());
    let file = cargo.clone();
    let update = move || {
        CHANGED.set(true);
        fs::write(file, "another tool").unwrap();
    };
    bench.waited.replace(Some(Box::new(update)));
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    let Some(Halt::Tool(Some(name))) = &shown.halt else {
        panic!("{:?}", shown.halt)
    };
    assert!(name.ends_with("cargo"), "{name}");
    assert_eq!(places(shown.progress), (2, 1));
    assert_eq!(visit.model.calls, 2);

    let stop = bench.go(How::Again, &mut Visit::alone()).err();
    assert!(
        matches!(stop, Some(Stop::Suite(suite::Stop::Tool(_)))),
        "{stop:?}"
    );
    CHANGED.set(false);
    fs::write(&cargo, tool).unwrap();
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
}

#[test]
fn counts_that_nobody_can_read_are_unknown() {
    let Some(bench) = begun() else { return };
    let known = bench.go(How::First, &mut Visit::alone()).unwrap();
    assert_eq!(places(known.progress), (1, 1));
    fs::write(bench.dir().join("run.sqlite3"), "damaged").unwrap();
    for how in [How::First, How::Again] {
        let shown = bench.go(how, &mut Visit::alone()).unwrap();
        assert_eq!((shown.halt, shown.places), (Some(Halt::Storage), 6));
        assert_eq!(shown.progress, None);
    }

    // Nor does anybody begin with new grades if the old ones are gone.
    let Some(bench) = begun() else { return };
    let grades = bench.dir().join("grades.sqlite3");
    let old = fs::read(&grades).unwrap();
    for left in [None, Some("")] {
        match left {
            None => fs::remove_file(&grades).unwrap(),
            Some(text) => {
                fs::write(&grades, text).unwrap();
                fs::set_permissions(&grades, fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        for how in [How::First, How::Again] {
            let shown = bench.go(how, &mut Visit::alone()).unwrap();
            assert_eq!((shown.halt, shown.progress), (Some(Halt::Storage), None));
        }
        assert_eq!(fs::read(&grades).ok(), left.map(|_| vec![]));
    }

    // Another command holds them for too long.
    fs::write(&grades, old).unwrap();
    fs::set_permissions(&grades, fs::Permissions::from_mode(0o600)).unwrap();
    let held = crate::broker::storage::lock(&bench.dir()).unwrap();
    HASTE.set(Some(2));
    for how in [How::First, How::Again] {
        let shown = bench.go(how, &mut Visit::alone()).unwrap();
        assert_eq!((shown.halt, shown.progress), (Some(Halt::Busy), None));
    }
    drop(held);
    HASTE.set(None);
    let shown = bench.go(How::First, &mut Visit::alone()).unwrap();
    assert_eq!(places(shown.progress), (1, 1));
}

#[test]
fn a_short_lock_of_another_command_ends_nothing() {
    let mut left = 3;
    let opened = turns(|| {
        left -= 1;
        match left {
            0 => Ok(7),
            _ => Err(trial::Error::Busy),
        }
    });
    assert_eq!(opened.unwrap(), 7);
}

#[test]
fn a_launch_waits_for_room_and_a_long_wait_repeats_the_controls() {
    for (pace, long) in [(1000, false), (30 * 60 * 1000, true)] {
        let Some(bench) = Bench::new() else { return };
        // The second launch waits twice.
        bench.room(&[&[MUCH; 9][..], &[LITTLE, LITTLE, MUCH]].concat());
        bench.pace.set(pace);
        let mut visit = Visit::saying(true);
        let shown = bench.go(How::First, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(0)));
        assert_eq!(bench.waits.get(), 2);
        let mut expected = vec!["controls".to_owned(), "checked".into()];
        expected.extend(turn(1));
        expected.push("RamBytes".into());
        if long {
            expected.extend(["controls".into(), "checked".into()]);
        }
        expected.extend((2..=6).flat_map(turn));
        assert_eq!(visit.events(), expected);

        // A limit that stops a control says nothing about an edit. The same
        // limit on an edit is a result.
        let verifier = bench.verifier.borrow();
        let first = verifier.stricts.iter().position(|strict| !strict);
        let controls = first.unwrap();
        assert!(controls > 0);
        let strict = verifier.stricts.iter().filter(|strict| **strict).count();
        assert_eq!(strict, controls * (1 + usize::from(long)));
    }
}

#[test]
fn a_provider_that_lets_an_agent_wait_for_long_makes_the_controls_old() {
    let Some(bench) = Bench::new() else { return };
    let bench = std::rc::Rc::new(bench);
    let inside = bench.clone();
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(move |n| {
        if n == 2 {
            inside.late.set(OLD_MS);
        }
        accepted(n)
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    let mut expected = vec!["controls".to_owned(), "checked".into()];
    expected.extend(turn(1));
    let [launch, graded] = turn(2);
    expected.extend([launch, "controls".into(), "checked".into(), graded]);
    expected.extend((3..=6).flat_map(turn));
    assert_eq!(visit.events(), expected);
}

#[test]
fn the_screen_names_everything_that_a_yes_allows() {
    let Some(bench) = Bench::new() else { return };
    for (_, rename) in RENAMES {
        rename(&mut bench.visible.borrow_mut());
    }
    let mut visit = Visit::saying(false);
    let stop = bench.go(How::First, &mut visit).err();
    assert!(matches!(stop, Some(Stop::Declined)), "{stop:?}");
    let id = &*bench.id;
    let program = bench.desk.program();
    let source = bench.desk.lab.case.root.display();
    let expected = format!(
        "Plan       plan_{id}
Project    {source}, as the suite has it
Agent      OpenCode at {}, fixed by checksum
Model      example/Model-1.5, effort high
Provider   \"Example Provider\"
Account    personal
Address    https://models.example.com/v1
Sends      The text of each task, and whatever the agent reads or a command shows it.
           This can be any part of the project that its arm has. The provider
           handles it under its own rules.
Also seen  Names of this computer. An agent can read and send them:
             disk or folder  ann--laptop-root
             disk or folder  bens-usb
             disk label      ben
             kernel          6.12.0-ben
             NIS domain      ben.example
           It can also read the UUIDs of these file systems. They have no name in them,
           but they identify this computer across runs.
Runs       6, each for up to 15 min and 40 calls to the model
           and up to 6 more if a limit of the provider ends one
           Each can take 10 min more if it waits for the provider, so 25 min
Repeats    If a reply breaks off, the same request is sent again, at most twice in
           a row and 9 times in each run. Both the broken call and the new one can
           use up allowance or cost extra.
Lost       If the last answer of the provider to an agent never arrives, its place gets
           no other try and the next agent starts, but two in a row stop the command.
Grades     If other programs on this computer get in the way, a result is graded again
           after the last run. No result is graded more than 3 times, for any arm.
At most    600 calls in 5 h, plus the checks
           Waits that the provider asks for before a run come on top.
Costs      You declare this as a subscription. It can still cost extra, for example
           when the included usage is used up. This program cannot prevent that.
Connection A stand-in that costs nothing.
Sandbox    The agent has no network of its own and no access to your home folder.
           Its edits are built and tested without network as well.
Meanwhile  Do not update the system or its tools before the run is closed.
           Keep this computer awake, for example with systemd-inhibit, because a sleep
           can cost an agent its run.
           Ctrl+C stops it. What an agent at work did is then lost, but its run counts.
Keeps      Edits, answers and grades in private state, and this permission.",
        program.display()
    );
    assert_eq!(visit.asked, [expected]);

    let mut job = Job::read(&bench, bench.state(), &bench.id).unwrap();
    job.agent.effort = None;
    job.agent.max_retries = 0;
    job.visible = names();
    job.visible.disks.clear();
    let screen = screen::screen(&bench.id, &job, &[], None);
    for line in [
        "Model      example/Model-1.5, effort not set, the provider decides",
        "At most    300 calls in 2 h 30 min, plus the checks",
    ] {
        assert!(screen.lines().any(|shown| shown == line), "{screen}");
    }
    for word in [
        "disk or folder",
        "disk label",
        "NIS",
        "more if a limit",
        "Connection",
    ] {
        assert!(!screen.contains(word), "{word}");
    }

    let screen = screen::screen(&bench.id, &job, &[], Some(1));
    for line in [
        "Runs       only the first of 6, for up to 15 min and 40 calls to the model",
        "           Then this command stops. Your yes covers no other run.",
        "           no other try.",
        "At most    50 calls in 25 min, plus the checks",
    ] {
        assert!(screen.lines().any(|shown| shown == line), "{screen}");
    }
}
