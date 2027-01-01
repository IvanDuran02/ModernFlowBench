//! From a locked plan to a grade for every place. One approval covers the
//! provider, the calls and everything that can leave this computer. After it
//! the runner and the grade journal take turns: each finished attempt is
//! graded before the next launch.
pub mod answer;
#[cfg(test)]
mod lab;
mod screen;
#[cfg(test)]
mod tests;

use super::{
    prepare::room,
    suite::{
        self,
        check::{self, Grading, Judge},
    },
};
use crate::{
    broker::{self, Broker, Id, Route, Subscription, boot_ms},
    permission::{self, Ask, Operation, Refused, Subject, line},
    prepare::{self, Copies, Installation, Offline, rust},
    preset::{Account, Preset},
    stages,
    supervisor::{Error as Short, Lack, Limits, Pool},
    trial::{
        self, Receipt, Runner, Turn, Visible, Wait,
        grading::{Barred, Grades, Progress},
        harness::Installed,
        plan_id,
    },
    verifier::load,
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Controls, End, Locked, Namespace, ProviderLimit, Refusal, Stamp, verification::Verification,
    },
};
use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const RUNS: &str = "runs";
const LEDGER: &str = "broker";
const SEEN: &str = "provider.log";
/// Nothing here knows whether the calls of such a plan were already made.
const GONE: &str = "You have already allowed this plan, but it has no run here. If its run was
moved away or deleted, all of its calls are sent again.";
/// Waiting this long since the last recheck makes the controls old.
const OLD_MS: i64 = 60 * 60 * 1000;
/// Launches in a row that did not get to the task.
const TRIES: usize = 3;
/// How long the repeated grades of one round wait for other programs.
const PATIENCE_MS: i64 = 10 * 60 * 1000;

/// Whoever answers the requests of an agent, and what a run needs around that.
/// The coordinator alone talks to it.
///
/// Its errors are finished sentences for a person.
pub trait Provider: broker::Provider {
    /// What the approval has to say about this connection in particular, or
    /// `None` if it does not lead there.
    fn notes(&self, to: &Account) -> Option<Vec<String>>;
    /// Whether [`Self::connect`] asks the person for a key. Until then, whatever
    /// they type is visible, so they have to know it early.
    fn asks(&self) -> bool;
    /// Sign in to the ledger, once after the approval. It can ask the person
    /// for a key, which it keeps to itself. Ctrl+C only sets the flag of
    /// [`Hands`] by then, so a question has to look at it.
    fn connect(&mut self, broker: &Broker, route: Route, to: &Account) -> Result<(), String>;
    /// Why this connection sends nothing more, if it has found a reason. A new
    /// command has a new connection, which does not know it.
    fn stopped(&self) -> Option<String>;
    /// Whether another attempt can start. Asked before every launch, so that
    /// no attempt is lost to a limit that is already known, or to a missing
    /// connection. Without this, each place would be used up as interrupted.
    fn ready(&mut self, broker: &Broker) -> Result<(), String>;
    /// How much of the allowance is used, in lines for a person. They come from
    /// the last look, or from a new one if it has to be `now`. No number, and
    /// none that is missing, changes anything.
    fn used(&mut self, now: bool) -> Vec<String>;
    /// What the server sent since the last question, in short words of this
    /// program. Asked after every attempt, for whoever has to find out later
    /// why one ended.
    fn seen(&mut self) -> Vec<String>;
}

/// Why nothing was started. It is known before a run exists, or before
/// anything of an open one goes on.
#[derive(Debug)]
pub enum Stop {
    Suite(suite::Stop),
    /// There is no plan with this ID, or no run of it.
    Unknown,
    /// The program of the agent, and what it needs.
    Program(&'static str),
    /// The agent is no longer the one of the plan.
    Agent,
    /// Another version of this program made the plan.
    Version,
    /// No connection leads to the provider of the plan.
    Unreachable,
    /// Nobody can tell which names of this computer an agent sees.
    Names,
    /// The ledger of the provider calls is missing or damaged.
    Ledger,
    /// The ledger misses attempts of this run, so it is an older copy.
    OldLedger,
    /// The ledger has calls of this plan that its run misses. The run is an
    /// older copy, or it is gone.
    OldRun,
    Busy,
    Unattended,
    Declined,
    Changed,
    /// The new run could not get what it needs.
    Early(Halt),
}

/// Why a run is still open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Halt {
    /// It was open before this command.
    Open,
    /// The next place is behind the last one that this command may use.
    Enough,
    Busy,
    Cancelled,
    /// The provider does not go on for now.
    Provider(String),
    /// Answers came from another model than the one of the plan.
    Model {
        asked: String,
        named: BTreeSet<String>,
        /// The same as [`Halt::Paid`].
        paid: bool,
    },
    /// A call was paid by something other than the subscription.
    Paid,
    /// Two attempts in a row ended because an answer did not arrive.
    Lost,
    /// The connection sends nothing more. Only this command knows why.
    Stuck(String),
    /// Somebody took the approval back.
    Withdrawn,
    /// The sign-in does not last until the end of another attempt.
    Ended,
    /// The sign-in belongs to something else than this plan.
    Account,
    /// An agent would see other names of this computer than the approved ones.
    Names,
    Agent,
    Tool(Option<String>),
    /// The verifier no longer agrees with the examples of the suite.
    Controls,
    /// No agent got its task in several launches.
    NotStarted(Option<String>),
    Sandbox(&'static str),
    /// Too little of this is free, if it is known.
    Room(Option<Lack>),
    /// Too little disk space for an agent. So many bytes are missing next to
    /// the tools and packages, or 0 if that is unknown. `None` for private
    /// state.
    Space(Option<u64>),
    /// Why an agent cannot get the tools and packages of the project.
    Supply(&'static str),
    /// The verifier did not start.
    Verifier,
    Unmeasured,
    Storage,
}

/// What a person sees while it goes on. No verdict is among it, because
/// someone could stop because of one.
pub enum Event {
    /// The question for the key comes only after some checks.
    Key,
    Controls,
    /// Seconds that the recheck took.
    Checked(u64),
    Launch {
        place: usize,
        of: usize,
        again: bool,
    },
    Graded(usize),
    /// Too little of this is free.
    Room(Pool),
    /// Some places get another grade, because other programs got in the way.
    /// Nobody learns which ones, or how many.
    Repeats,
    /// Other programs keep the processors busy. The wait ends after this many
    /// seconds at the latest.
    Crowded(u64),
    /// A model call has to wait, or only its bill is missing.
    Wait(Wait),
    /// A call was paid by something other than the subscription.
    Paid,
    /// This limit of the provider ended an agent.
    Limit(ProviderLimit),
    /// The last answer to this agent did not arrive. Without `last` the next one
    /// starts.
    Lost {
        last: bool,
    },
    /// An agent has ended, and its grade comes next. The calls are those that
    /// the provider worked on, or may have. `None` is not known.
    Ended {
        seconds: Option<u64>,
        calls: Option<usize>,
    },
    /// How much of the allowance is used.
    Used(Vec<String>),
}

pub struct Shown {
    pub run_id: String,
    pub places: usize,
    /// `None` if the files of the run could not be read.
    pub progress: Option<Progress>,
    /// The code of the evaluation, once the run is closed.
    pub code: Option<u8>,
    pub halt: Option<Halt>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    First,
    Again,
}

/// The person, the provider and the way to stop.
pub struct Hands<'a> {
    /// `None` without somebody who can answer.
    pub ask: Option<Ask<'a>>,
    pub provider: &'a mut dyn Provider,
    pub cancel: &'a AtomicBool,
    pub tell: &'a mut dyn FnMut(Event),
    /// The last place of the plan, counted from 1, that this command may use.
    /// Repeated after any end, the same command still uses none behind it.
    pub stop_after: Option<usize>,
}

impl From<suite::Stop> for Stop {
    fn from(stop: suite::Stop) -> Self {
        match stop {
            suite::Stop::Busy => Self::Busy,
            other => Self::Suite(other),
        }
    }
}

impl From<stages::Error> for Stop {
    fn from(error: stages::Error) -> Self {
        match error {
            stages::Error::Unknown => Self::Unknown,
            stages::Error::Busy => Self::Busy,
            other => Self::Suite(other.into()),
        }
    }
}

impl From<Refused<Stop>> for Stop {
    fn from(refused: Refused<Stop>) -> Self {
        match refused {
            Refused::Unattended => Self::Unattended,
            Refused::Declined => Self::Declined,
            Refused::Changed => Self::Changed,
            Refused::Storage(error) => error.into(),
            Refused::Subject(stop) => stop,
        }
    }
}

impl From<trial::Error> for Halt {
    fn from(error: trial::Error) -> Self {
        use trial::Error as E;
        match error {
            E::Provider { message, .. } => Self::Provider(message),
            E::Busy => Self::Busy,
            E::Cancelled => Self::Cancelled,
            E::Space => Self::Space(None),
            E::Sandbox(needs) => Self::Sandbox(needs),
            E::Tools(error) => error.into(),
            E::Version | E::Refused(Refusal::Config("installed settings")) => Self::Agent,
            E::Refused(Refusal::Driver) => Self::Tool(None),
            E::Refused(Refusal::Disagreement(_) | Refusal::Unverified(..)) => Self::Controls,
            _ => Self::Storage,
        }
    }
}

impl From<prepare::Error> for Halt {
    fn from(error: prepare::Error) -> Self {
        use prepare::Error as E;
        match error {
            E::Tool(name) => Self::Tool(Some(name)),
            E::Capacity(Short::Insufficient(lack)) => Self::Room(Some(lack)),
            E::Capacity(_) => Self::Unmeasured,
            E::Space(bytes) => Self::Space(Some(bytes)),
            E::Copies(why) => Self::Supply(why),
            E::Storage => Self::Supply("the folder for them cannot be read or written"),
            E::Sandbox | E::Unsupported(_) | E::Archive(_) | E::Limit("packages") => {
                Self::Supply("the packages cannot be unpacked")
            }
            _ => Self::Tool(None),
        }
    }
}

/// This computer. Tests replace the parts that need a sandbox.
trait Machine {
    fn install(&self, agent: &Preset) -> trial::Result<Installed> {
        agent.install()
    }
    fn visible(&self) -> trial::Result<Visible> {
        trial::visible()
    }
    fn tools(&self, toolchain: &Path) -> prepare::Result<Installation> {
        rust::library(toolchain, "any").map(|(_, tools)| tools)
    }
    fn create(&self, dir: &Path, job: &Job, stamp: Stamp) -> trial::Result<()> {
        let (agent, tools) = self.worker(job)?;
        let limits = job.agent.limits();
        Runner::create_installed(dir, &job.plan, stamp, agent, tools, limits).map(drop)
    }
    fn open<'p>(&self, dir: &Path, job: &'p Job) -> trial::Result<Runner<'p>> {
        let (agent, tools) = self.worker(job)?;
        Runner::open_installed(dir, &job.plan, agent, tools)
    }
    fn worker(&self, job: &Job) -> trial::Result<(Installed, Installation)> {
        let tools = self.tools(&job.grading.toolchain);
        Ok((
            self.install(&job.agent)?,
            tools.map_err(trial::Error::Tools)?,
        ))
    }
    fn judge(
        &self,
        state: &Path,
        grading: &Grading,
        work: &mut dyn FnMut(&mut dyn Judge) -> Option<Halt>,
    ) -> Result<Option<Halt>, suite::Stop> {
        check::grade(state, grading, work)
    }
    /// What is free now, with the disk of this folder.
    fn free(&self, folder: &Path) -> Result<Limits, suite::Stop> {
        check::free(folder)
    }
    /// Whether other programs keep the processors busy.
    fn crowded(&self) -> Option<bool> {
        load::crowded()
    }
    /// Milliseconds since the start of this computer.
    fn now(&self) -> i64 {
        boot_ms()
    }
    fn wait(&self) {
        sleep(Duration::from_millis(500));
    }
}

struct Host;
impl Machine for Host {}

/// Everything that a run needs, read from what `plan` has saved.
struct Job {
    plan: Locked,
    agent: Preset,
    /// Where the project of the suite came from.
    project: PathBuf,
    grading: Grading,
    visible: Visible,
}

impl Job {
    fn read(machine: &dyn Machine, state: &Path, id: &Namespace) -> Result<Self, Stop> {
        let (plan, launch) = stages::launch(state, &format!("plan_{}", &**id))?;
        let environment = stages::environment(state, &launch.environment_id)?;
        let project = stages::inventory(state, &environment.inventory_id)?.root;
        let toolchain = environment.toolchain.ok_or(suite::Stop::Ungradable)?;
        let (tree, pin) = plan.verifier_inputs().ok_or(suite::Stop::Ungradable)?;
        let pin = Verification::read(pin, &digest(pin)).map_err(|_| Stop::Version)?;
        if launch.agent.context_tokens.is_none() {
            return Err(Stop::Version);
        }
        let parts = plan.preparation().ok_or(suite::Stop::Ungradable)?;
        let grading = Grading {
            toolchain,
            tree: tree.clone(),
            parts: parts.clone(),
            pin,
        };
        let program = machine.install(&launch.agent);
        let program = program.map_err(|error| match error {
            trial::Error::Sandbox(needs) => Stop::Program(needs),
            _ => Stop::Agent,
        })?;
        let same = plan.subscription().is_some_and(|route| {
            route.harness_build_digest == *program.build_digest()
                && route.settings_digest == *program.settings_digest()
        });
        if !same {
            return Err(Stop::Agent);
        }
        let tools = machine.tools(&grading.toolchain);
        let tools = tools.map_err(suite::Stop::from)?;
        tools
            .verify(&grading.parts.record.tools)
            .map_err(suite::Stop::from)?;
        let job = Self {
            agent: launch.agent,
            project,
            grading,
            visible: machine.visible().map_err(|_| Stop::Names)?,
            plan,
        };
        // Later all of these wait instead.
        let own = (state.to_owned(), vec![job.trial()?, job.grade()]);
        let packages = job.packages().map(|(folder, claim)| (folder, vec![claim]));
        for (folder, claims) in [Some(own), packages].into_iter().flatten() {
            let free = room(machine.free(&folder)?);
            for claim in claims {
                free.admit(claim).map_err(suite::Stop::from)?;
            }
        }
        Ok(job)
    }

    fn trial(&self) -> Result<Limits, Stop> {
        let agent = trial::demand(&self.agent.limits()).map_err(|_| suite::Stop::Room(None))?;
        let parts = &self.grading.parts;
        Ok(Offline::beside(&parts.record, &parts.packages, agent))
    }

    fn grade(&self) -> Limits {
        let grading = &self.grading;
        check::demand(&grading.tree, &grading.parts, &grading.pin)
    }

    /// The agents get their packages from a folder that can be on another disk
    /// than private state.
    fn packages(&self) -> Option<(PathBuf, Limits)> {
        let parts = &self.grading.parts;
        let claim = Offline::demand(&parts.record, &parts.packages)?;
        Some((Copies::default().base, claim))
    }

    /// The text covers every name of this computer that the sandbox cannot
    /// hide. The plan covers the program, its settings, the files and the
    /// limits.
    fn subject(self, id: &Namespace, notes: &[String], last: Option<usize>) -> Subject<Self> {
        let screen = screen::screen(id, &self, notes, last);
        let digest = digest(&json!(["run-1", self.plan.draft().digest(), screen]));
        Subject {
            digest: digest.try_into().expect("sha256"),
            screen,
            value: self,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How often a test looks at a journal that another command holds.
    static HASTE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Two commands of this user can need the same journal for a moment.
fn turns<T>(mut open: impl FnMut() -> trial::Result<T>) -> trial::Result<T> {
    let patience = 1500;
    #[cfg(test)]
    let patience = HASTE.get().unwrap_or(patience);
    for _ in 0..patience {
        match open() {
            Err(trial::Error::Busy) => sleep(Duration::from_millis(20)),
            other => return other,
        }
    }
    open()
}

fn fresh() -> trial::Result<Namespace> {
    Ok(stages::random()?.try_into().map_err(Refusal::from)?)
}

fn stamp(namespace: Namespace) -> Stamp {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    Stamp {
        namespace,
        created_ms: now.map_or(0, |now| now.as_millis() as u64),
    }
}

/// Make a private folder and everything in it at once. An interrupted try
/// leaves a folder that never held anything of value.
fn whole<T>(
    parent: &Path,
    name: &str,
    make: impl FnOnce(&Path) -> Result<T, Stop>,
) -> Result<T, Stop> {
    let storage = |_: io::Error| Stop::from(stages::Error::Storage);
    match DirBuilder::new().mode(0o700).create(parent) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(storage(error)),
        // Even if an earlier command has made it, this may still be missing.
        _ => sync(parent.parent().unwrap_or(parent))?,
    }
    let new = parent.join(format!("new_{name}"));
    match fs::remove_dir_all(&new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(storage(error)),
        _ => (),
    }
    let made = make(&new)?;
    let place = parent.join(name);
    renameat_with(CWD, &new, CWD, &place, RenameFlags::NOREPLACE)
        .map_err(|error| storage(error.into()))?;
    sync(parent)?;
    Ok(made)
}

/// From now on a loss of power can't take a name out of this folder.
fn sync(folder: &Path) -> Result<(), Stop> {
    let done = File::open(folder).and_then(|folder| folder.sync_all());
    done.map_err(|_| stages::Error::Storage.into())
}

fn missing(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

/// Only the one who runs this command answers for its calls.
fn principal() -> Id {
    Id::bind(("local-user-1", rustix::process::geteuid().as_raw()))
}

fn coordinator() -> Id {
    Id::of(b"local-coordinator-1")
}

/// A lost ledger never starts again from nothing below an open run.
fn ledger(state: &Path) -> Result<Broker, Stop> {
    Broker::resume(&state.join(LEDGER), coordinator()).map_err(|error| match error {
        broker::Error::Busy => Stop::Busy,
        _ => Stop::Ledger,
    })
}

/// The ledger and the run both keep the attempts of a plan. An older copy of
/// one of them misses the last ones, and going on would repeat calls or forget
/// them.
///
/// An attempt gets its place in the ledger before the run keeps its launch, and
/// only then its first call goes into the ledger. So the two also agree if a
/// command ends in between. Whoever calls this holds the ledger.
fn agree(ledger: &Broker, dir: &Path, plan: &Locked) -> Result<(), Stop> {
    let places = ledger.attempts(plan_id(plan)).map_err(|_| Stop::Ledger)?;
    let started = match missing(dir) {
        true => BTreeSet::new(),
        false => turns(|| Grades::started(dir, plan)).map_err(|error| match error {
            trial::Error::Busy => Stop::Busy,
            _ => stages::Error::Storage.into(),
        })?,
    };
    if started.iter().any(|attempt| !places.contains_key(attempt)) {
        return Err(Stop::OldLedger);
    }
    // A place without a call proves nothing, because its agent may never have
    // started.
    let mut called = places.iter().filter(|(_, called)| **called);
    if called.any(|(attempt, _)| !started.contains(attempt)) {
        return Err(Stop::OldRun);
    }
    Ok(())
}

/// The very first run makes the ledger, before the folder of the runs. Without
/// a ledger, that folder says that one was lost, and with it which calls were
/// made for the same account.
fn unused(state: &Path) -> bool {
    missing(&state.join(LEDGER)) && missing(&state.join(RUNS))
}

/// Why nothing more starts for this plan, whoever tries it.
fn over(plan: &Locked, barred: &Barred) -> Option<Halt> {
    if barred.models.is_empty() {
        return barred.paid.then_some(Halt::Paid);
    }
    let asked = plan.subscription().and_then(|route| route.model.clone());
    Some(Halt::Model {
        asked: asked.unwrap_or_default(),
        named: barred.models.clone(),
        paid: barred.paid,
    })
}

/// Whether the place that is due is behind the last one of this command.
fn enough(due: Option<usize>, last: Option<usize>) -> Option<Halt> {
    let behind = due.zip(last).is_some_and(|(due, last)| due > last);
    behind.then_some(Halt::Enough)
}

/// What is known about a run without going on with it, and why this command
/// starts nothing more for an open one.
fn status(run_id: String, dir: &Path, plan: &Locked, last: Option<usize>) -> (Shown, Option<Halt>) {
    let read = || {
        let Some(grades) = Grades::open_existing(dir, plan)? else {
            // This journal is older than the first launch.
            return match Grades::started(dir, plan)?.is_empty() {
                true => Ok(Default::default()),
                false => Err(trial::Error::Storage),
            };
        };
        let progress = grades.progress()?;
        let pending = progress.graded < progress.launched;
        let left = pending || !grades.disturbed()?.is_empty();
        if grades.sealed()? {
            let code = crate::report::finished(&grades)?;
            return Ok((progress, Some(code), None, false));
        }
        // Until then `resume` still has something to do. The last place can
        // be used and still have a second attempt.
        let due = grades.due()?;
        let done = !left && due.is_some();
        Ok(match over(plan, &grades.barred()?) {
            Some(halt) => (progress, None, Some(halt), done),
            // Results are graded again only after the last place of the plan.
            None => (progress, None, enough(due, last), !pending),
        })
    };
    let places = plan.schedule().len();
    let mut over = None;
    let (progress, code, halt) = match turns(read) {
        Ok((progress, code, found, done)) => {
            over = found;
            let halt = over.clone().filter(|_| done).unwrap_or(Halt::Open);
            (Some(progress), code, code.is_none().then_some(halt))
        }
        // Nobody may take an unknown count for zero.
        Err(trial::Error::Busy) => (None, None, Some(Halt::Busy)),
        Err(_) => (None, None, Some(Halt::Storage)),
    };
    let shown = Shown {
        run_id,
        places,
        progress,
        code,
        halt,
    };
    (shown, over)
}

/// Run a locked plan or go on with its open run. There is one run per plan, so
/// a second `First` launches nothing and tells how far the first one is.
pub fn run(state: &Path, plan: &Namespace, how: How, hands: Hands<'_>) -> Result<Shown, Stop> {
    run_with(&Host, state, plan, how, hands)
}

fn run_with(
    machine: &dyn Machine,
    state: &Path,
    id: &Namespace,
    how: How,
    hands: Hands<'_>,
) -> Result<Shown, Stop> {
    let Hands {
        ask,
        provider,
        cancel,
        tell,
        stop_after,
    } = hands;
    let run_id = format!("run_{}", &**id);
    let dir = state.join(RUNS).join(&run_id);
    if how == How::Again && missing(&dir) {
        return Err(Stop::Unknown);
    }
    let (plan, _) = stages::launch(state, &format!("plan_{}", &**id))?;
    // Whoever allows the last place as well allows the whole plan.
    let last = stop_after.filter(|last| *last < plan.schedule().len());
    let mut over = None;
    if !missing(&dir) {
        let shown;
        (shown, over) = status(run_id.clone(), &dir, &plan, last);
        if how == How::First || shown.halt != Some(Halt::Open) {
            return Ok(shown);
        }
    }
    // The lock of the ledger keeps every other run away until this command
    // ends. Nobody answers a question first and learns that afterwards.
    let take = || {
        let ledger = ledger(state)?;
        agree(&ledger, &dir, &plan)?;
        Ok::<_, Stop>(ledger)
    };
    let held = match unused(state) {
        true => None,
        false => Some(take()?),
    };
    let derive = || {
        let job = Job::read(machine, state, id)?;
        let notes = provider.notes(&job.agent.subscription);
        Ok(job.subject(id, &notes.ok_or(Stop::Unreachable)?, last))
    };
    // Then nothing more is sent. What has ended still gets its grade, and
    // nobody is asked for that.
    let job = match over {
        Some(_) => Job::read(machine, state, id)?,
        None => {
            // Every look at the agent and its tools takes a while. If the run
            // goes on with a yes from earlier, there is no question in between.
            let mut warn = || {
                if provider.asks() {
                    tell(Event::Key);
                }
            };
            warn();
            let mut ask = ask.map(|ask| {
                |screen: &str| {
                    let yes = ask(screen);
                    if yes {
                        warn();
                    }
                    yes
                }
            });
            let ask = ask.as_mut().map(|ask| ask as Ask<'_>);
            // A yes allows the calls of one run. If that is gone, an old yes
            // would send them again.
            match how {
                How::First => permission::renew(state, Operation::Run, GONE, ask, derive),
                How::Again => permission::obtain(state, Operation::Run, ask, derive),
            }?
            .value
        }
    };
    let broker = match held {
        Some(broker) => broker,
        None => {
            // Another first run can have got its yes in the meantime.
            let turn = stages::patient(|| stages::lock(state))?;
            if unused(state) {
                whole(state, LEDGER, |new| {
                    let made = DirBuilder::new().mode(0o700).create(new);
                    made.map_err(|_| Stop::Ledger)?;
                    let made = Broker::create(new, coordinator());
                    made.map(drop).map_err(|_| Stop::Ledger)
                })?;
            }
            drop(turn);
            take()?
        }
    };
    if how == How::First {
        whole(&state.join(RUNS), &run_id, |new| {
            // Everything that reads the journal expects the name of its folder.
            let made = machine.create(new, &job, stamp(id.clone()));
            made.map_err(|error| match Halt::from(error) {
                Halt::Agent => Stop::Agent,
                Halt::Sandbox(needs) => Stop::Program(needs),
                Halt::Tool(name) => suite::Stop::Tool(name).into(),
                Halt::Unmeasured => suite::Stop::Unmeasured.into(),
                halt @ (Halt::Room(_) | Halt::Space(_) | Halt::Supply(_)) => Stop::Early(halt),
                _ => stages::Error::Storage.into(),
            })
        })?;
    }
    // The command that made the folder of the run can have ended before its name
    // was safe. Without this name, the next one would repeat every call.
    sync(&state.join(RUNS))?;
    let mut course = Course {
        machine,
        state,
        dir: &dir,
        job: &job,
        broker: &broker,
        provider,
        cancel,
        tell,
        last,
        controls: None,
        idle_ms: 0,
        failed: 0,
        barred: Barred::default(),
    };
    let halt = course.all().err();
    course.show_used(true);
    let (mut shown, _) = status(run_id, &dir, &job.plan, last);
    if shown.code.is_none() {
        shown.halt = halt.or(shown.halt);
    }
    Ok(shown)
}

/// One command that goes on with a run.
struct Course<'a> {
    machine: &'a dyn Machine,
    state: &'a Path,
    dir: &'a Path,
    job: &'a Job,
    broker: &'a Broker,
    provider: &'a mut dyn Provider,
    cancel: &'a AtomicBool,
    tell: &'a mut dyn FnMut(Event),
    /// The last place that this command may use, if it is not that of the plan.
    last: Option<usize>,
    controls: Option<Controls>,
    /// Waited since the last recheck.
    idle_ms: i64,
    failed: usize,
    barred: Barred,
}

impl<'a> Course<'a> {
    fn calm(&self) -> Result<(), Halt> {
        match self.cancel.load(Ordering::Relaxed) {
            true => Err(Halt::Cancelled),
            false => Ok(()),
        }
    }

    /// Grade what has ended, sign in, and then go on until nothing is left.
    fn all(&mut self) -> Result<(), Halt> {
        // This settles an attempt that a crash left open.
        let runner = self.runner()?;
        let terms = runner.subscription(principal())?;
        let turn = runner.turn()?;
        let left = turn.is_some() && self.enough(turn.as_ref()).is_none();
        drop(runner);
        let grades = turns(|| Grades::open(self.dir, &self.job.plan))?;
        self.barred = grades.barred()?;
        let pending = grades.pending()?.is_some();
        drop(grades);
        if left && self.stop().is_none() {
            // A grade needs no key, and the sign-in can fail for good.
            if pending {
                self.judged(|course, judge| {
                    while course.grade(judge, None)? {}
                    Ok(())
                })?;
            }
            // Nobody types a key and then waits, or after Ctrl+C.
            self.roomy(&[
                self.job.trial().map_err(|_| Halt::Unmeasured)?,
                self.job.grade(),
            ])?;
            self.sign_in(terms)?;
        }
        self.judged(Self::go)
    }

    /// `true` if this had to wait.
    fn unpacked(&mut self) -> Result<bool, Halt> {
        match self.job.packages() {
            Some((folder, claim)) => self.room(&folder, claim),
            None => Ok(false),
        }
    }

    /// Wait until there is room for each of these and for the packages of an
    /// agent. While one of them waits, another one can run short.
    fn roomy(&mut self, claims: &[Limits]) -> Result<(), Halt> {
        loop {
            let mut waited = false;
            for claim in claims {
                waited |= self.room(self.state, *claim)?;
            }
            waited |= self.unpacked()?;
            if !waited {
                return Ok(());
            }
        }
    }

    /// Open the journal of the agents. This also unpacks their packages.
    fn runner(&mut self) -> Result<Runner<'a>, Halt> {
        self.unpacked()?;
        self.open()
    }

    /// The same without a wait, right after a look at all space.
    fn open(&self) -> Result<Runner<'a>, Halt> {
        let (machine, dir, job) = (self.machine, self.dir, self.job);
        Ok(turns(|| machine.open(dir, job))?)
    }

    /// Open the verifier for this. It holds a folder that other commands need,
    /// so nobody is asked for anything in the meantime. It unpacks the registry
    /// packages, so the room has to be there before.
    fn judged(
        &mut self,
        work: impl Fn(&mut Self, &mut dyn Judge) -> Result<(), Halt>,
    ) -> Result<(), Halt> {
        let (machine, state, job) = (self.machine, self.state, self.job);
        self.room(state, job.grade())?;
        let judged = machine.judge(state, &job.grading, &mut |judge| work(self, judge).err());
        let halt = judged.unwrap_or_else(|stop| {
            Some(match stop {
                suite::Stop::Tool(name) => Halt::Tool(name),
                suite::Stop::Busy => Halt::Busy,
                // Something else was faster.
                suite::Stop::Room(lack) => Halt::Room(lack),
                suite::Stop::Unmeasured => Halt::Unmeasured,
                suite::Stop::Lost(_) => Halt::Verifier,
                _ => Halt::Storage,
            })
        });
        halt.map_or(Ok(()), Err)
    }

    fn sign_in(&mut self, terms: Subscription) -> Result<(), Halt> {
        let began = self.machine.now();
        let to = &self.job.agent.subscription;
        let signed = self.provider.connect(self.broker, terms.route, to);
        signed.map_err(|text| self.refused(text))?;
        self.show_used(false);
        let asked_ms = self.machine.now() - began;
        self.idle_ms += asked_ms;
        self.approve(terms)
    }

    /// Ctrl+C also ends a question for a key and a look at the allowance.
    fn refused(&self, text: String) -> Halt {
        self.calm().err().unwrap_or(Halt::Provider(text))
    }

    /// The approval belongs to exactly these terms. The ledger refuses it after
    /// somebody took it back.
    fn approve(&self, terms: Subscription) -> Result<(), Halt> {
        let approved = self.broker.approve_subscription(terms, true, true, true);
        approved.map_err(|error| match error {
            broker::Error::Revoked => Halt::Withdrawn,
            broker::Error::Expired => Halt::Ended,
            broker::Error::Denied | broker::Error::Unenforceable => Halt::Account,
            _ => Halt::Storage,
        })
    }

    /// Grade, launch, and so on, until every place has a grade.
    fn go(&mut self, judge: &mut dyn Judge) -> Result<(), Halt> {
        let end = loop {
            while self.grade(judge, None)? {}
            match self.launch() {
                Ok(true) => (),
                Ok(false) => break None,
                // No command launches anything more for this plan.
                Err(halt) if over(&self.job.plan, &self.barred).as_ref() == Some(&halt) => {
                    break Some(halt);
                }
                Err(halt) => return Err(halt),
            }
        };
        self.repeat(judge)?;
        if let Some(halt) = end {
            return Err(halt);
        }
        turns(|| Grades::open(self.dir, &self.job.plan))?.close(None)?;
        Ok(())
    }

    /// Grade once more where other programs got in the way. Only the reason and
    /// the number of grades decide, never what a grade says. And nobody can
    /// stop a launch because of it, since there is none left.
    fn repeat(&mut self, judge: &mut dyn Judge) -> Result<(), Halt> {
        let mut told = false;
        loop {
            let grades = turns(|| Grades::open(self.dir, &self.job.plan))?;
            let rows = grades.disturbed()?;
            drop(grades);
            let Some(round) = rows.iter().map(|row| row.1).min() else {
                return Ok(());
            };
            if !told {
                (self.tell)(Event::Repeats);
                told = true;
            }
            // The same look at the controls would make it the same grade.
            self.controls = None;
            let mut left_ms = PATIENCE_MS;
            let mut waited = false;
            for (receipt, _) in rows.iter().filter(|row| row.1 == round) {
                self.room(self.state, self.job.grade())?;
                self.quiet(&mut left_ms, &mut waited)?;
                self.grade(judge, Some(receipt))?;
            }
        }
    }

    /// Wait until other programs leave the processors alone, but no longer than
    /// this. An answer in time counts on a busy computer as well. Even a look
    /// takes a second, so the time that is left does not show who was told.
    fn quiet(&mut self, left_ms: &mut i64, told: &mut bool) -> Result<(), Halt> {
        let began = self.machine.now();
        loop {
            self.calm()?;
            let waited = self.machine.now() - began;
            if waited >= *left_ms {
                break;
            }
            let crowded = self.machine.crowded();
            self.calm()?;
            if !crowded.ok_or(Halt::Unmeasured)? {
                break;
            }
            if !*told {
                let left = *left_ms - waited;
                (self.tell)(Event::Crowded((left as u64).div_ceil(1000)));
                *told = true;
            }
            self.machine.wait();
        }
        let waited = self.machine.now() - began;
        self.idle_ms += waited;
        *left_ms -= waited;
        Ok(())
    }

    /// Wait until the provider takes calls again, if the ledger knows of a pause.
    /// Only a call can begin another one, and no other command can make one now.
    fn paused(&mut self) -> Result<(), Halt> {
        let until = self.broker.pause(plan_id(&self.job.plan));
        let began = self.machine.now();
        let Some(until) = until
            .map_err(|_| Halt::Storage)?
            .filter(|until| *until > began)
        else {
            return Ok(());
        };
        // After the last place there is nothing to wait for.
        let grades = turns(|| Grades::open(self.dir, &self.job.plan))?;
        if grades.due()?.is_none() {
            return Ok(());
        }
        drop(grades);
        (self.tell)(Event::Wait(Wait::Pause(until)));
        while self.machine.now() < until {
            self.calm()?;
            self.machine.wait();
        }
        self.idle_ms += self.machine.now() - began;
        Ok(())
    }

    /// Wait until this much is free, with the disk of this folder. A place is
    /// only taken after that. `true` if this had to wait.
    fn room(&mut self, folder: &Path, claim: Limits) -> Result<bool, Halt> {
        let began = self.machine.now();
        let mut told = false;
        loop {
            self.calm()?;
            let free = self.machine.free(folder);
            match room(free.map_err(|_| Halt::Unmeasured)?).admit(claim) {
                Ok(()) => break,
                Err(Short::Insufficient(lack)) if !told => {
                    (self.tell)(Event::Room(lack.pool));
                    told = true;
                }
                Err(Short::Insufficient(..)) => (),
                Err(_) => return Err(Halt::Unmeasured),
            }
            self.machine.wait();
        }
        self.idle_ms += self.machine.now() - began;
        Ok(told)
    }

    /// Grade the next place that has ended, or this one again. `false` if there
    /// is none. The full recheck comes before the first launch and after a long
    /// wait. In between, the tools are compared right before and after each
    /// grade.
    fn grade(&mut self, judge: &mut dyn Judge, again: Option<&Receipt>) -> Result<bool, Halt> {
        self.room(self.state, self.job.grade())?;
        if self.idle_ms >= OLD_MS {
            self.controls = None;
        }
        let grades = turns(|| Grades::open(self.dir, &self.job.plan))?;
        let pending = match again {
            Some(_) => None,
            None => grades.pending()?,
        };
        let mut checked = match self.controls.take() {
            Some(controls) => {
                let checked = grades.again(controls, judge);
                checked.map_err(|error| self.tool(error))?
            }
            None => {
                (self.tell)(Event::Controls);
                let began = self.machine.now();
                judge.strictly(true);
                let stamp = stamp(fresh()?);
                let controls = grades.check(stamp, &mut *judge).map(|c| c.release());
                judge.strictly(false);
                let controls = controls.map_err(|error| self.tool(error))?;
                self.idle_ms = 0;
                (self.tell)(Event::Checked(
                    ((self.machine.now() - began) as u64).div_ceil(1000),
                ));
                let checked = grades.again(controls, judge);
                checked.map_err(|error| self.tool(error))?
            }
        };
        let graded = match (again, &pending) {
            (Some(receipt), _) => checked.repeat(receipt).map(drop),
            (None, Some(receipt)) => checked.grade(receipt).map(drop),
            (None, None) => Ok(()),
        };
        graded.map_err(|error| self.tool(error))?;
        self.controls = Some(checked.release());
        if pending.is_some() {
            (self.tell)(Event::Graded(grades.progress()?.graded));
        }
        Ok(pending.is_some())
    }

    /// Say which tool changed. The verifier itself only knows that one did.
    fn tool(&self, error: trial::Error) -> Halt {
        let halt = Halt::from(error);
        if halt != Halt::Tool(None) {
            return halt;
        }
        let tools = self.machine.tools(&self.job.grading.toolchain);
        let now = tools.and_then(|tools| tools.verify(&self.job.grading.parts.record.tools));
        Halt::Tool(match now {
            Err(prepare::Error::Tool(name)) => Some(name),
            _ => None,
        })
    }

    /// Keep what the server sent next to the journals. Nothing reads it.
    fn note(&mut self, place: usize) -> Result<(), Halt> {
        let lines = self.provider.seen();
        if lines.is_empty() {
            return Ok(());
        }
        let lines = lines.iter().map(|text| line(text, 200));
        let text: String = lines.map(|text| format!("{place} {text}\n")).collect();
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(self.dir.join(SEEN));
        let kept = file.and_then(|mut file| file.write_all(text.as_bytes()));
        kept.map_err(|_| Halt::Storage)
    }

    fn show_used(&mut self, now: bool) {
        let lines = self.provider.used(now);
        if !lines.is_empty() {
            (self.tell)(Event::Used(lines));
        }
    }

    /// Why the last attempt was the last one of this command. It depends only
    /// on how attempts end, never on a grade or an arm.
    fn stop(&self) -> Option<Halt> {
        over(&self.job.plan, &self.barred)
            .or_else(|| self.provider.stopped().map(Halt::Stuck))
            .or_else(|| self.barred.lost_too_many().then_some(Halt::Lost))
    }

    /// Why this command does not use the next place, if there is one.
    fn enough(&self, next: Option<&Turn>) -> Option<Halt> {
        enough(next.map(Turn::position), self.last)
    }

    /// Give the next task to an agent. `false` if every place was used.
    fn launch(&mut self) -> Result<bool, Halt> {
        if let Some(halt) = self.stop() {
            // This holds for every arm. After the last place nothing is left
            // to stop.
            let runner = self.runner()?;
            return match runner.turn()? {
                Some(_) => Err(halt),
                None => Ok(false),
            };
        }
        // Nobody waits or looks at anything for a place that is not used.
        if self.last.is_some() {
            let turn = self.runner()?.turn()?;
            self.enough(turn.as_ref()).map_or(Ok(()), Err)?;
        }
        // This can take so long that the looks below would be old.
        self.paused()?;
        let claim = self.job.trial().map_err(|_| Halt::Unmeasured)?;
        self.roomy(&[claim])?;
        if self.idle_ms >= OLD_MS {
            // The controls first. A launch is too good for a verifier that
            // may no longer work.
            return Ok(true);
        }
        // From here on only the connection is asked. Nothing waits for space or
        // for the provider any more, or the looks above would be old.
        let mut runner = self.open()?;
        let Some(turn) = runner.turn()? else {
            return Ok(false);
        };
        // This agent would send a name that nobody has agreed to.
        if !matches!(self.machine.visible(), Ok(now) if now == self.job.visible) {
            return Err(Halt::Names);
        }
        let ready = self.provider.ready(self.broker);
        ready.map_err(|text| self.refused(text))?;
        self.show_used(false);
        let place = turn.position();
        (self.tell)(Event::Launch {
            place,
            of: self.job.plan.schedule().len(),
            again: turn.repeats(),
        });
        let began = self.machine.now();
        let (provider, tell) = (&mut *self.provider, &mut *self.tell);
        let trial = runner.run_subscription(
            turn,
            self.broker,
            principal(),
            provider,
            self.cancel,
            |wait| tell(Event::Wait(wait)),
        );
        self.note(place)?;
        let trial = match trial {
            // The ledger knows which part of the approval is missing.
            Err(trial::Error::Scope) => {
                self.approve(runner.subscription(principal())?)?;
                return Err(Halt::Ended);
            }
            trial => trial?,
        };
        self.barred.add(&trial, &self.job.plan);
        if trial.paid_outside() {
            // The last place says it nowhere else.
            (self.tell)(Event::Paid);
        }
        if let Some(limit) = trial.provider().and_then(|seen| seen.provider_limit) {
            // The same here.
            (self.tell)(Event::Limit(limit));
        }
        let all = self.job.plan.schedule().len();
        // Only behind the last place of the plan nobody says why it stops.
        let silent = place == all || self.stop().is_none();
        if silent && self.calm().is_ok() && trial.cut_off() == Some(true) {
            let last = place == self.last.unwrap_or(all);
            (self.tell)(Event::Lost { last });
        }
        let report = trial.report();
        let worked = report.duration_ms.unwrap_or_default() as i64;
        self.idle_ms += (self.machine.now() - began - worked).max(0);
        match report.end {
            End::NotStarted => {
                self.failed += 1;
                if self.failed == TRIES {
                    return Err(Halt::NotStarted(report.detail.clone()));
                }
            }
            _ => self.failed = 0,
        }
        if report.end != End::NotStarted && self.calm().is_ok() {
            (self.tell)(Event::Ended {
                seconds: report.duration_ms.map(|ms| ms / 1000),
                calls: trial.provider().map(|seen| seen.work().count()),
            });
        }
        Ok(true)
    }
}
