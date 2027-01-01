//! From a saved environment and a file of cases to candidates. Nothing of the
//! project runs here, so nothing is asked. [`check`] tries them.
pub mod answer;
pub mod check;
use super::packages::{Again, Held, Problem};
use crate::{
    preflight::{self, Snapshot},
    prepare::{self, Error},
    stages,
    supervisor::Lack,
    verifier::project,
};
use check::Rejected;
use modernflowbench_core::suite::{
    MAX_JSON, Refusal,
    authored::{Authored, Fault, candidate},
    prepared::{Preparation, Record},
    verification::{Probe, Verification},
};
use rustix::fs::{CWD, Mode, OFlags, openat};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

pub struct Selection {
    pub environment: String,
    pub cases: PathBuf,
}

/// Why nothing was saved. [`Stop::Faults`] can quote the private file.
#[derive(Debug)]
pub enum Stop {
    Stage(stages::Error),
    /// The project can't be read again as it was discovered.
    Source(&'static str),
    Unreadable,
    /// The file lies in the project, where a worker could find the answers.
    Inside,
    /// Nothing can grade this environment yet.
    Ungradable,
    /// The registry packages of the project, and what makes them available.
    Packages(Problem, Box<Again>),
    /// The verifier cannot unpack the registry packages.
    Archives(Problem),
    /// The preparation does not fit, and what to do about it. Not private.
    Environment(&'static str),
    Faults(Vec<Fault>),
    /// A case of the file that the others need was left out.
    Together,
    /// The verifier cannot use these settings, and why. Not private.
    Unsupported(&'static str),
    Unattended,
    Declined,
    Changed,
    Busy,
    /// The folder for build copies is unusable. It never holds results.
    Work,
    Unmeasured,
    /// What is missing, if that is known.
    Room(Option<Lack>),
    /// A tool is missing or not the prepared one.
    Tool(Option<String>),
    /// The unchanged project did not build twice.
    Unhealthy,
    /// No usable answer from the verifier, for these cases if it is known.
    Lost(Vec<Rejected>),
    NoneEligible(Vec<Rejected>),
    /// The answers of the project need too much space.
    Large,
    /// Other validations than these, which belong together.
    Part(BTreeSet<String>),
    /// Something is no longer what was tried.
    Stale,
}

impl From<stages::Error> for Stop {
    fn from(error: stages::Error) -> Self {
        Self::Stage(error)
    }
}

/// A saved case that nobody has tried.
pub struct Candidate {
    pub id: String,
    pub task: String,
}

/// Without a usable environment, the faults of the cases don't matter yet.
fn stop(faults: Vec<Fault>) -> Stop {
    match faults.first().map(|fault| &fault.why) {
        Some(Refusal::Prepared(text)) => Stop::Environment(text),
        _ => Stop::Faults(faults),
    }
}

/// A prepared project that this version can grade.
struct Source {
    record: Record,
    toolchain: Option<PathBuf>,
    inventory: preflight::Inventory,
}

fn open(state: &Path, environment: &str) -> Result<Source, Stop> {
    let environment = stages::environment(state, environment)?;
    let source = stages::inventory(state, &environment.inventory_id)?;
    let record = environment.prepared;
    if record.recipe.services_digest.is_some() {
        return Err(Stop::Ungradable);
    }
    Ok(Source {
        record,
        toolchain: environment.toolchain,
        inventory: preflight::Inventory {
            root: source.root,
            id: environment.inventory_id,
            manifest_digest: source.manifest_digest.to_string(),
        },
    })
}

/// Read the project again. It has to be the one that was discovered.
fn recapture(source: &Source) -> Result<Snapshot, Stop> {
    let project = source.inventory.recapture();
    project.map_err(|problem| Stop::Source(problem.0))
}

/// Compare the cases with the project and its registry packages.
fn examine(
    state: &Path,
    held: &mut Held,
    source: &Source,
    project: &Snapshot,
    authored: &Authored,
    pin: &Verification,
) -> Result<Preparation, Stop> {
    let archives = held.archives(state, &source.record, &project.tree);
    let (id, Record { recipe, limits, .. }) = (&source.inventory.id, &source.record);
    let again = || Again::new(id, recipe, source.toolchain.clone(), limits.clone());
    let archives = archives.map_err(|problem| Stop::Packages(problem, Box::new(again())))?;
    let parts = prepare::preparation(source.record.clone(), None, archives, project);
    let parts = parts.map_err(|_| Stop::Ungradable)?;
    let found = authored.examine(project.tree.clone(), parts.clone(), pin);
    found.map_err(stop)?;
    Ok(parts)
}

/// Check the file against the prepared project and save it.
pub fn build(state: &Path, selection: &Selection) -> Result<Vec<Candidate>, Stop> {
    let source = open(state, &selection.environment)?;
    let bytes = read(&selection.cases, &source.inventory.root)?;
    let authored = Authored::read(&bytes).map_err(Stop::Faults)?;
    let pin = pin(&authored, &source.record).map_err(|why| {
        let mut faults = vec![Fault::file(why)];
        faults.extend_from_slice(authored.faults());
        stop(faults)
    })?;
    let project = recapture(&source)?;
    examine(
        state,
        &mut Held::default(),
        &source,
        &project,
        &authored,
        &pin,
    )?;
    let save = || stages::save_cases(state, &selection.environment, &authored);
    let set = stages::patient(save)?;
    let saved = |(position, task): (usize, &str)| Candidate {
        id: candidate(&set, position),
        task: task.into(),
    };
    Ok(authored.tasks().map(saved).collect())
}

/// A file that a person wrote, from outside of the project.
pub(super) fn read(path: &Path, project: &Path) -> Result<Vec<u8>, Stop> {
    // Never wait for a pipe. Nothing else than a file has a stable content.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = openat(CWD, path, flags, Mode::empty()).map_err(|_| Stop::Unreadable)?;
    let file = File::from(file);
    let place = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let (Ok(place), Ok(true)) = (place, file.metadata().map(|meta| meta.is_file())) else {
        return Err(Stop::Unreadable);
    };
    if place.starts_with(project.canonicalize().as_deref().unwrap_or(project)) {
        return Err(Stop::Inside);
    }
    let mut bytes = Vec::new();
    let limit = MAX_JSON as u64 + 1;
    let read = file.take(limit).read_to_end(&mut bytes);
    read.map_err(|_| Stop::Unreadable)?;
    Ok(bytes)
}

/// A new marker for one case. Whoever writes the file has to paste it: if a
/// command filled it in, nobody could recognize a copy of the original file.
#[must_use]
pub fn marker() -> Option<String> {
    Some(format!("mfb-canary-{}", stages::random().ok()?))
}

/// No edit of the cases file helps with this build.
const RECIPE: &str = "This version cannot grade the build of this environment. Another version may have prepared it. Run bench prepare for the project again and use the new ID.";

/// The verifier that this file asks for. A person approves it before it runs.
fn pin(authored: &Authored, record: &Record) -> Result<Verification, Refusal> {
    let own = authored.verifier();
    let review = project::review(
        record,
        own.probe.clone(),
        own.project_tests.clone(),
        own.limits(&record.limits)?,
        own.question_timeout_seconds,
    );
    if matches!(review, Err(Error::Unsupported(_))) {
        return Err(Refusal::Prepared(RECIPE));
    }
    // Only a library can be linked to a probe, and only a program has input.
    let library = record.recipe.argv.iter().any(|arg| arg == "--lib");
    match (&own.probe, library) {
        (Probe::Executable, true) => return Err(Refusal::Config("library probe")),
        (Probe::RustFunction(_) | Probe::RustSource(_), false) => {
            return Err(Refusal::Config("program probe"));
        }
        _ => {}
    }
    review.map_err(|error| match error {
        Error::Invalid(why) => why,
        _ => Refusal::Config("verifier"),
    })
}
