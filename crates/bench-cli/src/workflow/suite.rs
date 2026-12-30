//! From a saved environment and a file of cases to candidates. Nothing of the
//! project runs here, so nothing is asked.
use crate::{
    preflight,
    prepare::{self, Error},
    stages,
    verifier::project,
};
use modernflowbench_core::suite::{
    MAX_JSON, Refusal, Tree,
    authored::{Authored, Fault, candidate},
    prepared::Record,
    verification::{Probe, Verification},
};
use rustix::fs::{CWD, Mode, OFlags, openat};
use std::{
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
    /// The preparation does not fit, and what to do about it. Not private.
    Environment(&'static str),
    Faults(Vec<Fault>),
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

/// Check the file against the prepared project and save it.
pub fn build(state: &Path, selection: &Selection) -> Result<Vec<Candidate>, Stop> {
    let environment = stages::environment(state, &selection.environment)?;
    let source = stages::inventory(state, &environment.inventory_id)?;
    let record = &environment.prepared;
    if record.recipe.services_digest.is_some() || record.recipe.packages_digest.is_some() {
        return Err(Stop::Ungradable);
    }
    let bytes = read(&selection.cases, &source.root)?;
    let authored = Authored::read(&bytes).map_err(Stop::Faults)?;
    let pin = pin(&authored, record).map_err(|why| {
        let mut faults = vec![Fault::file(why)];
        faults.extend_from_slice(authored.faults());
        stop(faults)
    })?;
    let inventory = preflight::Inventory {
        root: source.root,
        id: environment.inventory_id.clone(),
        manifest_digest: source.manifest_digest.to_string(),
    };
    let project = inventory
        .recapture()
        .map_err(|problem| Stop::Source(problem.0))?;
    let parts = prepare::preparation(record.clone(), None, Tree::default(), &project);
    let parts = parts.map_err(|_| Stop::Ungradable)?;
    authored.examine(project.tree, parts, &pin).map_err(stop)?;
    let save = || stages::save_cases(state, &selection.environment, &authored);
    let set = stages::patient(save)?;
    let saved = |(position, task): (usize, &str)| Candidate {
        id: candidate(&set, position),
        task: task.into(),
    };
    Ok(authored.tasks().map(saved).collect())
}

fn read(path: &Path, project: &Path) -> Result<Vec<u8>, Stop> {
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

/// The verifier that this file asks for. A person approves it before it runs.
fn pin(authored: &Authored, record: &Record) -> Result<Verification, Refusal> {
    let own = authored.verifier();
    // Only a library can be linked to a probe, and only a program has input.
    let library = record.recipe.argv.iter().any(|arg| arg == "--lib");
    match (&own.probe, library) {
        (Probe::Executable, true) => return Err(Refusal::Config("library probe")),
        (Probe::RustFunction(_) | Probe::RustSource(_), false) => {
            return Err(Refusal::Config("program probe"));
        }
        _ => {}
    }
    let review = project::review(
        record,
        own.probe.clone(),
        own.project_tests.clone(),
        own.limits(&record.limits)?,
        own.question_timeout_seconds,
    );
    review.map_err(|error| match error {
        Error::Invalid(why) => why,
        _ => Refusal::Config("verifier"),
    })
}
