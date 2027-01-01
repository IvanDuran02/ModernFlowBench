//! Try the example edits of saved cases, then freeze what that showed. Both
//! steps derive the same subject from the files of today, so a suite never
//! covers something that nobody tried.
use super::super::packages::{self, Held, carried};
use super::{Stop, examine, open, pin, recapture, stop};
use crate::{
    admission,
    permission::{self, Allowed, Ask, Operation, Refused, Subject},
    prepare::{Error, Installation, Offline, rust},
    stages::{self, Tried},
    suite::{self, Store},
    supervisor::{self, Limits},
    verifier::project::{Project, Slowest, Timed, claim, longest},
    workflow::prepare::{SANDBOX, limits, origin, room, shown, tools, work},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Driver, Environment, Namespace, Observation, Query, Refusal, Rejection, Sha, Stamp, Suite,
        Tree,
        authored::{Authored, Fault, HEALTH_CALLS, Regression, candidate},
        prepared::Preparation,
        verification::{Probe, Verification},
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Cases of one saved file, by their position in it.
pub struct Selection {
    pub set: Namespace,
    pub positions: BTreeSet<usize>,
}

/// One reviewed trial of these cases. Only [`review`] makes it.
pub struct Check {
    tried: Tried,
    toolchain: PathBuf,
    tree: Tree,
    parts: Preparation,
    pin: Verification,
    authored: Authored,
    /// The most builds, and the most seconds for all of them.
    pub most: (usize, u64),
}

pub struct Eligible {
    pub candidate_id: String,
    pub validation_id: String,
    pub task: String,
    pub regression: Regression,
}

#[derive(Debug)]
pub struct Rejected {
    pub candidate_id: String,
    pub task: String,
    pub reason: &'static str,
    /// The example edit without a result and why, if that is known. Only right
    /// after the examples ran.
    pub detail: Option<String>,
}

/// A correct example that needed more than a third of a time limit.
#[derive(Debug, PartialEq, Eq)]
pub struct Tight {
    pub candidate_id: String,
    pub task: String,
    /// What took so long: `build`, `tests` or `question`.
    pub kind: &'static str,
    pub took_ms: u64,
    pub limit_seconds: u64,
    /// Three times as long as it took, or the highest limit.
    pub better_seconds: u64,
}

/// Every selected case, with a visible reason if it is not eligible.
pub struct Shown {
    pub environment_id: String,
    pub eligible: Vec<Eligible>,
    pub rejected: Vec<Rejected>,
    /// Only a validation measures times, and it doesn't save them.
    pub tight: Option<Vec<Tight>>,
}

impl From<Refused<Stop>> for Stop {
    fn from(refused: Refused<Stop>) -> Self {
        match refused {
            Refused::Unattended => Self::Unattended,
            Refused::Declined => Self::Declined,
            Refused::Changed => Self::Changed,
            Refused::Storage(error) => Self::Stage(error),
            Refused::Subject(stop) => stop,
        }
    }
}

impl From<supervisor::Error> for Stop {
    fn from(error: supervisor::Error) -> Self {
        Self::Room(match error {
            supervisor::Error::Insufficient(lack) => Some(lack),
            _ => None,
        })
    }
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        let error = match packages::refused(error) {
            Ok(problem) => return Self::Archives(problem),
            Err(other) => other,
        };
        match error {
            Error::Tool(name) => Self::Tool(Some(name)),
            Error::Unsupported(text) => Self::Unsupported(text),
            // Registry packages need room before the first build.
            Error::Capacity(short) => short.into(),
            Error::Storage => Self::Work,
            _ => Self::Lost(vec![]),
        }
    }
}

type Place<'a> = &'a dyn Fn(Installation) -> Installation;

/// Read everything again and ask whether it may run. Nothing of the project
/// runs before the answer.
pub fn review(
    state: &Path,
    selection: &Selection,
    ask: Option<Ask>,
) -> Result<Allowed<Check>, Stop> {
    review_with(state, selection, ask, &|tools| tools)
}

fn review_with(
    state: &Path,
    selection: &Selection,
    ask: Option<Ask>,
    place: Place,
) -> Result<Allowed<Check>, Stop> {
    let mut held = Held::default();
    let derive = || derive(state, selection, place, &mut held);
    Ok(permission::obtain(state, Operation::Check, ask, derive)?)
}

fn derive(
    state: &Path,
    selection: &Selection,
    place: Place,
    held: &mut Held,
) -> Result<Subject<Check>, Stop> {
    let saved = stages::cases(state, &selection.set)?;
    let source = open(state, &saved.environment_id)?;
    let toolchain = source.toolchain.clone().ok_or(Stop::Ungradable)?;
    let authored = saved.authored.select(&selection.positions);
    let authored = authored.ok_or(Stop::Stage(stages::Error::Unknown))?;
    let pin = pin(&authored, &source.record).map_err(|why| stop(vec![Fault::file(why)]))?;
    let project = recapture(&source)?;
    // Another tool also leads to another private copy of the packages. So it
    // is named first.
    let (_, installed) = rust::library(&toolchain, "any")?;
    place(installed).verify(&source.record.tools)?;
    let examined = examine(state, held, &source, &project, &authored, &pin);
    let parts = examined.map_err(|stop| match stop {
        // The whole file was fine when it was saved.
        Stop::Faults(faults) if faults[0].why == Refusal::Config("probe marker") => Stop::Together,
        other => other,
    })?;
    let subject = subject(&pin, &authored);
    let check = Check {
        tried: Tried {
            environment_id: saved.environment_id,
            set: selection.set.clone(),
            positions: selection.positions.clone(),
            subject: subject.clone(),
        },
        most: most(&pin, &authored),
        toolchain,
        tree: project.tree,
        parts,
        pin,
        authored,
    };
    let first = origin(&source.inventory.root, &project.selection);
    Ok(Subject {
        digest: subject,
        screen: screen(first, &check),
        value: check,
    })
}

/// The verifier names the prepared record with its source and tools.
fn subject(pin: &Verification, authored: &Authored) -> Sha {
    let subject = digest(&json!(["check-1", pin.digest(), authored.digest()]));
    subject.try_into().expect("sha256")
}

/// The check that a person allowed before this suite was frozen, with the
/// project from the suite. Without that permission nothing may run again.
pub(in crate::workflow) fn again(
    state: &Path,
    suite: &Suite,
    tried: &Tried,
) -> Result<Allowed<Check>, Stop> {
    let derive = || {
        let authored = stages::cases(state, &tried.set)?.authored;
        let authored = authored.select(&tried.positions).ok_or(Stop::Stale)?;
        let parts = suite.preparation().ok_or(Stop::Ungradable)?.clone();
        let (tree, frozen) = suite.verifier_inputs().ok_or(Stop::Ungradable)?;
        // Another version of this program can grade in another way.
        let pin = pin(&authored, &parts.record).map_err(|_| Stop::Stale)?;
        let subject = subject(&pin, &authored);
        if json!(pin) != *frozen || subject != tried.subject {
            return Err(Stop::Stale);
        }
        let toolchain = stages::environment(state, &tried.environment_id)?.toolchain;
        let check = Check {
            tried: tried.clone(),
            most: (0, 0),
            toolchain: toolchain.ok_or(Stop::Ungradable)?,
            tree: tree.clone(),
            parts,
            pin,
            authored,
        };
        Ok(Subject {
            digest: subject,
            screen: String::new(),
            value: check,
        })
    };
    Ok(permission::obtain(state, Operation::Check, None, derive)?)
}

/// An upper bound. An edit that does not build ends early, and the last look
/// at the project is only needed after such an edit.
fn most(pin: &Verification, authored: &Authored) -> (usize, u64) {
    let cases = authored.outlines();
    let cases = cases.map(|case| (case.most_calls, case.questions));
    bound(pin, HEALTH_CALLS, cases)
}

/// Builds and seconds for so many calls without questions, and then for each
/// case so many with its questions.
fn bound(
    pin: &Verification,
    first: usize,
    cases: impl Iterator<Item = (usize, usize)>,
) -> (usize, u64) {
    // The client of the service gives up seven seconds after it. A build that
    // Cargo refuses for its lock file fits into what start and end leave over.
    let build = |questions| longest(pin, questions) + 7;
    let tests = usize::from(pin.regression.is_some());
    // The project tests are looked up once and then run after the questions.
    let start = first + tests;
    let start = (start, start as u64 * build(0));
    cases.fold(start, |(builds, seconds), (calls, questions)| {
        let once = build(questions) + tests as u64 * build(0);
        (builds + calls * (1 + tests), seconds + calls as u64 * once)
    })
}

/// Rounded up, because it is the most that something can take.
#[must_use]
pub fn time(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match (seconds, minutes / 60, minutes % 60) {
        (0..=90, ..) => format!("{seconds} s"),
        (_, 0, _) => format!("{minutes} min"),
        (_, hours, 0) => format!("{hours} h"),
        (_, hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// A limit that somebody agrees to is never rounded.
pub(in crate::workflow) fn exact(seconds: u64) -> String {
    match seconds % 60 {
        0 => time(seconds),
        _ => format!("{seconds} s"),
    }
}

/// No file can push the command off the screen with a long list.
pub(in crate::workflow) const LISTED: usize = 12;

fn screen(project: String, check: &Check) -> String {
    const INDENT: &str = "           ";
    let Check { parts, pin, .. } = check;
    let record = &parts.record;
    let mut lines = vec![project];
    let list = |lines: &mut Vec<String>, head: &str, names: &[&str]| {
        for (n, name) in names.iter().take(LISTED).enumerate() {
            let head = if n == 0 { head } else { INDENT };
            lines.push(format!("{head}{}", shown(name)));
        }
        if names.len() > LISTED {
            lines.push(format!("{INDENT}and {} more", names.len() - LISTED));
        }
    };
    let tasks: Vec<_> = check.authored.tasks().map(|(_, task)| task).collect();
    list(&mut lines, "Cases      ", &tasks);
    lines.push(tools(Some(&check.toolchain), record));
    let packages = carried(&parts.packages);
    lines.extend(packages.map(|text| format!("Packages   {text}")));
    let argv: Vec<_> = record.recipe.argv.iter().map(|arg| shown(arg)).collect();
    lines.push(format!("Runs       {}", argv.join(" ")));
    lines.push(format!(
        "{INDENT}in {}, for the unchanged project and each example edit",
        shown(&format!("/work/{}", record.recipe.root))
    ));
    let questions = check.authored.outlines().map(|case| case.questions).max();
    let way = match &pin.probe {
        Probe::Executable => "the program".into(),
        Probe::RustFunction(name) => format!("the function {}", shown(name)),
        Probe::RustSource(text) => format!("{} bytes of code from rust_source", text.len()),
    };
    lines.push(format!(
        "Checks     {way}, with up to {} questions per build",
        questions.unwrap_or_default()
    ));
    if let Some(tests) = &pin.regression {
        let target = shown(&format!("tests/{}.rs", tests.target));
        lines.push(format!("{INDENT}then these original tests in {target}:"));
        let names: Vec<_> = tests.names.iter().map(String::as_str).collect();
        list(&mut lines, INDENT, &names);
    }
    lines.push(limits(&pin.limits));
    let (builds, seconds) = check.most;
    lines.push(format!(
        "{INDENT}{} s per question",
        pin.question_timeout_seconds
    ));
    lines.push(format!(
        "At most    {builds} builds in {}. Usually much less.",
        time(seconds)
    ));
    lines.push(SANDBOX.into());
    lines.push(
        "Keeps      A copy of the project, the cases and all answers in private state, and this permission."
            .into(),
    );
    lines.join("\n")
}

/// The longest times of each project with the questions that it got.
type Times = BTreeMap<String, Slowest>;
type Measured = (Suite, Times);
/// The highest time limit that a file with cases can have.
pub(super) const MOST_SECONDS: u64 = 3600;
/// Tries the cases with one driver.
type Attempt<'a> = &'a dyn Fn(&mut dyn Timed) -> Result<Measured, Stop>;

/// Two cases can have the same project, for example if one of them goes on where
/// the other one ends. The slow question of one says nothing about the other.
fn asked(project: &str, queries: &[Query<'_>]) -> String {
    digest(&json!([project, queries]))
}

/// Notes how long each example takes, beside everything that is saved.
struct Watch<'a> {
    driver: &'a mut dyn Timed,
    times: Times,
}

impl Driver for Watch<'_> {
    fn identity(&self) -> String {
        self.driver.identity()
    }
    fn verifier(&self) -> Option<Value> {
        self.driver.verifier()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let seen = self.driver.observe(tree, queries, seed);
        let times = self.times.entry(asked(tree.digest(), queries)).or_default();
        *times = times.max(self.driver.slowest());
        seen
    }
}

/// Build the project and every example edit. The result is saved only if the
/// verifier answered for each case and at least one is eligible.
pub fn validate(state: &Path, check: Allowed<Check>) -> Result<Shown, Stop> {
    validate_with(state, check, |check, store, attempt| {
        attempt(&mut start(check, store, free(state)?, &|tools| tools)?)
    })
}

/// Run something else with the same driver and the same limits.
pub(in crate::workflow) fn drive<T, E: From<Stop>>(
    state: &Path,
    check: &Check,
    attempt: impl FnOnce(&mut dyn Driver) -> Result<T, E>,
) -> Result<T, E> {
    let store = folder(state)?;
    attempt(&mut start(check, &store, free(state)?, &|tools| tools)?)
}

pub(in crate::workflow) fn free(state: &Path) -> Result<Limits, Stop> {
    let folder = File::open(state).map_err(|_| Stop::Work)?;
    admission::free(&folder).map_err(|_| Stop::Unmeasured)
}

fn folder(state: &Path) -> Result<Store, Stop> {
    work(state).map_err(|error| match error {
        suite::Error::Busy => Stop::Busy,
        _ => Stop::Work,
    })
}

fn start<'a>(
    check: &'a Check,
    store: &'a Store,
    free: Limits,
    place: Place,
) -> Result<Project<'a>, Stop> {
    let Check {
        toolchain,
        tree,
        parts,
        pin,
        ..
    } = check;
    let project = verifier(toolchain, tree, parts, pin, store, free, place)?;
    // Otherwise a busy computer could turn a right answer into a missing one.
    Ok(project.strict())
}

/// What the verifier needs from its start to the end of a build, with the
/// registry packages.
pub(in crate::workflow) fn demand(tree: &Tree, parts: &Preparation, pin: &Verification) -> Limits {
    Offline::beside(&parts.record, &parts.packages, claim(pin, tree))
}

fn verifier<'a>(
    toolchain: &Path,
    tree: &'a Tree,
    parts: &'a Preparation,
    pin: &Verification,
    store: &'a Store,
    free: Limits,
    place: Place,
) -> Result<Project<'a>, Stop> {
    // The verifier would only report a lost answer.
    let claim = demand(tree, parts, pin);
    room(free).admit(claim)?;
    let (_, installed) = rust::library(toolchain, "any")?;
    Ok(Project::open(
        store,
        tree,
        (&parts.record, &parts.packages),
        place(installed),
        pin.clone(),
        &pin.digest(),
        room(free),
    )?)
}

/// What grades the edits of an agent, from a locked plan.
pub(in crate::workflow) struct Grading {
    pub toolchain: PathBuf,
    pub tree: Tree,
    pub parts: Preparation,
    pub pin: Verification,
}

/// A driver for the controls and for the edits of an agent. A limit that stops
/// a check says nothing about a control, but in a grade it is a missing answer.
pub(in crate::workflow) trait Judge: Driver {
    fn strictly(&mut self, on: bool);
}

impl Judge for Project<'_> {
    fn strictly(&mut self, on: bool) {
        self.strict = on;
    }
}

/// The same verifier as for the examples, for as long as `work` takes.
pub(in crate::workflow) fn grade<T>(
    state: &Path,
    grading: &Grading,
    work: impl FnOnce(&mut dyn Judge) -> T,
) -> Result<T, Stop> {
    let Grading {
        toolchain,
        tree,
        parts,
        pin,
    } = grading;
    let store = folder(state)?;
    let place: Place = &|tools| tools;
    let mut project = verifier(toolchain, tree, parts, pin, &store, free(state)?, place)?;
    Ok(work(&mut project))
}

fn validate_with(
    state: &Path,
    check: Allowed<Check>,
    run: impl FnOnce(&Check, &Store, Attempt) -> Result<Measured, Stop>,
) -> Result<Shown, Stop> {
    let check = check.value;
    let store = folder(state)?;
    let random = stages::random().map_err(stages::Error::from)?;
    let namespace = Namespace::try_from(random).expect("32 hexadecimal digits");
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let stamp = Stamp {
        namespace: namespace.clone(),
        created_ms: now.map_or(0, |now| now.as_millis() as u64),
    };
    let attempt = |driver: &mut dyn Timed| check.attempt(&stamp, driver);
    let (suite, times) = run(&check, &store, &attempt)?;
    stages::patient(|| stages::save_validation(state, &namespace, &check.tried, &suite))?;
    Ok(Shown {
        tight: Some(check.tight(&suite, &times)),
        ..check.shown(&suite)
    })
}

impl Check {
    /// The most builds and seconds to look at the project and the reference
    /// edit of these tasks in every arm, twice each if they differ.
    pub(in crate::workflow) fn in_arms(&self, tasks: &[&str], arms: usize) -> (usize, u64) {
        let cases = self.authored.outlines();
        let cases = cases.filter(|case| tasks.contains(&case.task));
        bound(&self.pin, 0, cases.map(|case| (4 * arms, case.questions)))
    }

    fn attempt(&self, stamp: &Stamp, driver: &mut dyn Timed) -> Result<Measured, Stop> {
        let mut driver = Watch {
            driver,
            times: Times::new(),
        };
        let (tree, parts) = (self.tree.clone(), self.parts.clone());
        // This verifier does not use the seed.
        let tried = Environment::prepared(stamp.clone(), tree, parts, &mut driver)
            .and_then(|environment| self.authored.import(environment, &self.tried.set))
            .and_then(|cases| cases.validate(&mut driver, 0));
        if driver.identity() != self.pin.digest() {
            return Err(Stop::Tool(None));
        }
        let why = |why| match why {
            Refusal::Unhealthy => Stop::Unhealthy,
            Refusal::NoEligibleCase(rows) => Stop::NoneEligible(self.rejected(&rows)),
            Refusal::Limit(_) => Stop::Large,
            other => Stop::Faults(vec![Fault::file(other)]),
        };
        let tried = tried.map_err(why)?;
        // A busy computer must not decide which cases a suite has.
        let mut lost = self.rejected(tried.rejected());
        lost.retain(|row| row.reason == "unverified");
        if !lost.is_empty() {
            return Err(Stop::Lost(lost));
        }
        Ok((tried.freeze().map_err(why)?, driver.times))
    }

    /// Other programs can slow a correct solution down without using enough of
    /// the processors to be noticed. Only a generous limit helps then.
    fn tight(&self, suite: &Suite, times: &Times) -> Vec<Tight> {
        let cases = self.cases();
        let rows = suite.solutions().flat_map(|(id, queries, trees)| {
            let task = cases[id].0;
            let trees = trees.iter().map(|tree| asked(tree, &queries));
            let times = trees.filter_map(|tree| times.get(&tree));
            let took = times.fold(Slowest::default(), |most, next| most.max(*next));
            let whole = self.pin.limits.timeout_seconds;
            let rows = [
                ("build", took.build, whole),
                ("tests", took.tests, whole),
                ("question", took.question, self.pin.question_timeout_seconds),
            ];
            let tight = rows
                .into_iter()
                .filter(|(_, took, limit)| 3 * took > 1000 * limit);
            tight.map(move |(kind, took_ms, limit_seconds)| Tight {
                candidate_id: id.into(),
                task: task.into(),
                kind,
                took_ms,
                limit_seconds,
                better_seconds: (3 * took_ms).div_ceil(1000).min(MOST_SECONDS),
            })
        });
        rows.collect()
    }

    /// Task and regression checks by candidate ID.
    fn cases(&self) -> BTreeMap<String, (&str, Regression)> {
        let named = |position| candidate(&self.tried.set, position);
        let cases = self.authored.outlines();
        cases
            .map(|case| (named(case.position), (case.task, case.regression)))
            .collect()
    }

    fn rejected(&self, rows: &[Rejection]) -> Vec<Rejected> {
        let cases = self.cases();
        let row = |row: &Rejection| Rejected {
            candidate_id: row.candidate_id.clone(),
            task: cases[&row.candidate_id].0.into(),
            reason: row.reason,
            detail: row.detail.clone(),
        };
        rows.iter().map(row).collect()
    }

    fn shown(&self, suite: &Suite) -> Shown {
        let cases = self.cases();
        let row = |[id, validation]: [&str; 2]| Eligible {
            candidate_id: id.into(),
            validation_id: validation.into(),
            task: cases[id].0.into(),
            regression: cases[id].1,
        };
        Shown {
            environment_id: self.tried.environment_id.clone(),
            eligible: suite.eligible().map(row).collect(),
            rejected: self.rejected(suite.rejected()),
            tight: None,
        }
    }
}

/// Freeze exactly the eligible cases of one validation. Nothing runs. The
/// evidence is replayed, and the project, tools, cases and this version have
/// to be the ones that it came from.
pub fn freeze(
    state: &Path,
    validation: &Namespace,
    chosen: &BTreeSet<String>,
) -> Result<(String, Shown), Stop> {
    freeze_with(state, validation, chosen, &|tools| tools)
}

fn freeze_with(
    state: &Path,
    validation: &Namespace,
    chosen: &BTreeSet<String>,
    place: Place,
) -> Result<(String, Shown), Stop> {
    let (tried, suite) = stages::validation(state, validation)?;
    let eligible: BTreeSet<_> = suite.eligible().map(|[_, id]| id.to_owned()).collect();
    if *chosen != eligible {
        return Err(Stop::Part(eligible));
    }
    let selection = Selection {
        set: tried.set.clone(),
        positions: tried.positions.clone(),
    };
    // The suite has the packages, so nothing depends on the private copy now.
    let parts = suite.preparation().ok_or(Stop::Ungradable)?;
    let mut held = Held::only(&parts.packages);
    let now = derive(state, &selection, place, &mut held)?.value;
    if now.tried != tried {
        return Err(Stop::Stale);
    }
    let rejected = suite.rejected().iter().map(|row| &*row.candidate_id);
    let ids = suite.eligible().map(|[id, _]| id).chain(rejected);
    let cases = now.cases();
    if ids.collect::<BTreeSet<_>>() != cases.keys().map(String::as_str).collect()
        || suite.verifier_inputs() != Some((&now.tree, &json!(now.pin)))
    {
        return Err(Stop::Stage(stages::Error::Damaged));
    }
    let id = stages::patient(|| stages::save_suite(state, &suite))?;
    Ok((id, now.shown(&suite)))
}

#[cfg(test)]
pub(in crate::workflow) mod tests;
