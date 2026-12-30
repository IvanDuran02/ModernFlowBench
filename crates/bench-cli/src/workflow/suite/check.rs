//! Try the example edits of saved cases, then freeze what that showed. Both
//! steps derive the same subject from the files of today, so a suite never
//! covers something that nobody tried.
use super::{Stop, examine, open, pin, stop};
use crate::{
    admission,
    permission::{self, Allowed, Ask, Operation, Refused, Subject},
    prepare::{Error, Installation, rust},
    stages::{self, Tried},
    suite::{self, Store},
    supervisor::Limits,
    verifier::project::{Project, claim, longest},
    workflow::prepare::{SANDBOX, limits, origin, room, shown, tools, work},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Driver, Environment, Namespace, Refusal, Rejection, Sha, Stamp, Suite, Tree,
        authored::{Authored, Fault, HEALTH_CALLS, Regression, candidate},
        prepared::Preparation,
        verification::{Probe, Verification},
    },
};
use serde_json::json;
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
}

/// Every selected case, with a visible reason if it is not eligible.
pub struct Shown {
    pub environment_id: String,
    pub eligible: Vec<Eligible>,
    pub rejected: Vec<Rejected>,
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

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        match error {
            Error::Tool(name) => Self::Tool(Some(name)),
            Error::Unsupported(text) => Self::Unsupported(text),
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
    let derive = || derive(state, selection, place);
    Ok(permission::obtain(state, Operation::Check, ask, derive)?)
}

fn derive(state: &Path, selection: &Selection, place: Place) -> Result<Subject<Check>, Stop> {
    let saved = stages::cases(state, &selection.set)?;
    let source = open(state, &saved.environment_id)?;
    let toolchain = source.toolchain.clone().ok_or(Stop::Ungradable)?;
    let authored = saved.authored.select(&selection.positions);
    let authored = authored.ok_or(Stop::Stage(stages::Error::Unknown))?;
    let pin = pin(&authored, &source.record).map_err(|why| stop(vec![Fault::file(why)]))?;
    let examined = examine(&source, &authored, &pin);
    let (project, parts) = examined.map_err(|stop| match stop {
        // The whole file was fine when it was saved.
        Stop::Faults(faults) if faults[0].why == Refusal::Config("probe marker") => Stop::Together,
        other => other,
    })?;
    let (_, installed) = rust::library(&toolchain, "any")?;
    place(installed).verify(&parts.record.tools)?;
    // The verifier names the prepared record with its source and tools.
    let subject = digest(&json!(["check-1", pin.digest(), authored.digest()]));
    let subject = Sha::try_from(subject).expect("sha256");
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

/// An upper bound. An edit that does not build ends early, and the last look
/// at the project is only needed after such an edit.
fn most(pin: &Verification, authored: &Authored) -> (usize, u64) {
    // The client of the service gives up seven seconds after it.
    let build = |questions| longest(pin, questions) + 7;
    let tests = usize::from(pin.regression.is_some());
    // The project tests are looked up once and then run after the questions.
    let start = HEALTH_CALLS + tests;
    let start = (start, start as u64 * build(0));
    authored.outlines().fold(start, |(builds, seconds), case| {
        let calls = case.most_calls;
        let once = build(case.questions) + tests as u64 * build(0);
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

/// No file can push the command off the screen with a long list.
const LISTED: usize = 12;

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

/// Tries the cases with one driver.
type Attempt<'a> = &'a dyn Fn(&mut dyn Driver) -> Result<Suite, Stop>;

/// Build the project and every example edit. The result is saved only if the
/// verifier answered for each case and at least one is eligible.
pub fn validate(state: &Path, check: Allowed<Check>) -> Result<Shown, Stop> {
    validate_with(state, check, |check, store, attempt| {
        let folder = File::open(state).map_err(|_| Stop::Work)?;
        let free = admission::free(&folder).map_err(|_| Stop::Unmeasured)?;
        attempt(&mut start(check, store, free, &|tools| tools)?)
    })
}

fn start<'a>(
    check: &'a Check,
    store: &'a Store,
    free: Limits,
    place: Place,
) -> Result<Project<'a>, Stop> {
    // The verifier would only report a lost answer.
    let claim = claim(&check.pin, &check.tree);
    room(free).admit(claim).map_err(|_| Stop::Room)?;
    let (_, installed) = rust::library(&check.toolchain, "any")?;
    let project = Project::open(
        store,
        &check.tree,
        &check.parts.record,
        place(installed),
        check.pin.clone(),
        &check.pin.digest(),
        room(free),
    )?;
    // Otherwise a busy computer could turn a right answer into a missing one.
    Ok(project.strict())
}

fn validate_with(
    state: &Path,
    check: Allowed<Check>,
    run: impl FnOnce(&Check, &Store, Attempt) -> Result<Suite, Stop>,
) -> Result<Shown, Stop> {
    let check = check.value;
    let store = work(state).map_err(|error| match error {
        suite::Error::Busy => Stop::Busy,
        _ => Stop::Work,
    })?;
    let random = stages::random().map_err(stages::Error::from)?;
    let namespace = Namespace::try_from(random).expect("32 hexadecimal digits");
    let suite = run(&check, &store, &|driver| check.attempt(&namespace, driver))?;
    stages::patient(|| stages::save_validation(state, &namespace, &check.tried, &suite))?;
    Ok(check.shown(&suite))
}

impl Check {
    fn attempt(&self, namespace: &Namespace, driver: &mut dyn Driver) -> Result<Suite, Stop> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let stamp = Stamp {
            namespace: namespace.clone(),
            created_ms: now.map_or(0, |now| now.as_millis() as u64),
        };
        // This verifier does not use the seed.
        let tried = Environment::prepared(stamp, self.tree.clone(), self.parts.clone(), driver)
            .and_then(|environment| self.authored.import(environment, &self.tried.set))
            .and_then(|cases| cases.validate(driver, 0));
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
        tried.freeze().map_err(why)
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
    let now = derive(state, &selection, place)?.value;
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
mod tests;
