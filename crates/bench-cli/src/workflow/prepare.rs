//! From a saved inventory to an approved and repeated offline build.
use super::packages::{self, Held, Origin, Problem};
use crate::{
    admission,
    permission::{self, Allowed, Ask, Operation, Refused, Subject},
    preflight,
    prepare::{
        self, Installation, Limits, Prepared, Proposal,
        discovery::{Choices, Decision, Review, propose_with},
        rust,
    },
    stages::{self, Environment},
    suite::{self, Store},
    supervisor,
};
use modernflowbench_core::suite::prepared::Record;
pub(super) use prepare::room;
use serde_json::Value;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

/// Build copies only. Its lock admits one executing command at a time.
const WORK: &str = "work";

#[derive(Clone)]
pub struct Selection {
    pub inventory: String,
    pub entry: Option<String>,
    pub target: Option<String>,
    pub toolchain: Option<PathBuf>,
    /// The folder with the archives of registry packages.
    pub packages: Option<PathBuf>,
    pub limits: Limits,
}

/// Why there is no environment. Paths in [`Stop::Open`] are private.
#[derive(Debug)]
pub enum Stop {
    Stage(stages::Error),
    Open(Vec<Decision>),
    Packages(Problem),
    Unattended,
    Declined,
    Changed,
    Busy,
    /// The folder for build copies is unusable. It never holds results.
    Work,
    Unmeasured,
    Build(prepare::Error),
}

impl From<stages::Error> for Stop {
    fn from(error: stages::Error) -> Self {
        Self::Stage(error)
    }
}
impl From<Problem> for Stop {
    fn from(problem: Problem) -> Self {
        Self::Packages(problem)
    }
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

/// One reviewed build. Only [`review`] makes it.
pub struct Plan {
    inventory: String,
    toolchain: Option<PathBuf>,
    proposal: Proposal,
    packages: Option<Origin>,
}

impl Plan {
    /// A Python API. No verifier can grade one yet, so none can be frozen.
    #[must_use]
    pub fn is_api(&self) -> bool {
        self.proposal.service().is_some()
    }

    /// Where the registry packages come from, for a person who was not asked
    /// again.
    #[must_use]
    pub fn packages(&self) -> Option<String> {
        self.packages.as_ref().map(Origin::told)
    }
}

/// Read the source again and ask whether it may be built. Nothing of the
/// project runs before the answer.
pub fn review(
    state: &Path,
    selection: &Selection,
    ask: Option<Ask>,
) -> Result<Allowed<Plan>, Stop> {
    review_with(state, selection, ask, &|tools| tools)
}

fn review_with(
    state: &Path,
    selection: &Selection,
    ask: Option<Ask>,
    place: &dyn Fn(Installation) -> Installation,
) -> Result<Allowed<Plan>, Stop> {
    let mut held = Held::default();
    let derive = || subject(state, selection, place, &mut held);
    Ok(permission::obtain(state, Operation::Build, ask, derive)?)
}

fn subject(
    state: &Path,
    selection: &Selection,
    place: &dyn Fn(Installation) -> Installation,
    held: &mut Held,
) -> Result<Subject<Plan>, Stop> {
    let source = stages::inventory(state, &selection.inventory)?;
    let inventory = preflight::Inventory {
        root: source.root,
        id: selection.inventory.clone(),
        manifest_digest: source.manifest_digest.to_string(),
    };
    let choices = Choices {
        entry: selection.entry.clone(),
        target: selection.target.clone(),
        toolchain: selection.toolchain.clone(),
        limits: Some(selection.limits.clone()),
        service: None,
    };
    let review = propose_with(&inventory, choices, place).map_err(Stop::Open)?;
    let packages = held.origin(state, &review.proposal, selection.packages.as_deref())?;
    // Cargo.lock names the checksum of every archive, so this digest covers
    // their contents wherever they come from.
    Ok(Subject {
        digest: review
            .proposal
            .review()
            .digest()
            .try_into()
            .expect("sha256"),
        screen: screen(&inventory.root, &review, packages.as_ref()),
        value: Plan {
            inventory: inventory.id,
            toolchain: review.toolchain,
            proposal: review.proposal,
            packages,
        },
    })
}

/// Build twice and save the result. The permission names the exact build.
pub fn build(state: &Path, plan: Allowed<Plan>) -> Result<String, Stop> {
    build_with(state, plan, |proposal, digest, store| {
        let folder = File::open(state).map_err(|_| Stop::Work)?;
        let free = admission::free(&folder).map_err(|_| Stop::Unmeasured)?;
        proposal
            .build(digest, store, room(free))
            .map_err(Stop::Build)
    })
}

/// Held while something of a project runs.
pub(super) fn work(state: &Path) -> suite::Result<Store> {
    let dir = state.join(WORK);
    match Store::create(&dir) {
        Err(suite::Error::Exists) => Store::open(&dir),
        made => made,
    }
}

fn build_with(
    state: &Path,
    plan: Allowed<Plan>,
    run: impl FnOnce(Proposal, &str, &Store) -> Result<Prepared, Stop>,
) -> Result<String, Stop> {
    let digest = plan.digest().clone();
    let Plan {
        inventory,
        toolchain,
        mut proposal,
        packages,
    } = plan.value;
    let store = work(state).map_err(|error| match error {
        suite::Error::Busy => Stop::Busy,
        _ => Stop::Work,
    })?;
    if let Some(origin) = packages {
        origin.supply(state, &mut proposal)?;
    }
    let prepared = run(proposal, &digest, &store).map_err(|stop| match stop {
        Stop::Build(error) => packages::refused(error).map_or_else(Stop::Build, Stop::Packages),
        other => other,
    })?;
    let environment = Environment {
        inventory_id: inventory,
        prepared: prepared.record().clone(),
        service: prepared.service().cloned(),
        toolchain,
        artifact: prepared.artifact().clone(),
    };
    Ok(stages::save_environment(state, &environment)?)
}

/// Exit code, reason and what to do after a build that gave nothing to save.
#[must_use]
pub fn failed(error: &prepare::Error) -> (u8, &'static str, &'static str) {
    use prepare::Error;
    match error {
        Error::Capacity(supervisor::Error::Insufficient(..)) => (
            3,
            "incomplete",
            "Not enough free memory, processes or disk space for a build right now. Nothing ran. Close something or try again later.",
        ),
        Error::Tool(_) => (
            2,
            "missing_dependency",
            "An installed tool is missing or changed during the build. Check it and try again.",
        ),
        Error::Build | Error::Signal(_) => (
            2,
            "config",
            "The project does not build offline within these limits. Try its build command with networking turned off. If that works, try a higher --memory-mib, because half of it holds new files. Otherwise fix the project and run bench discover again.",
        ),
        Error::Limit("tasks") => (
            2,
            "config",
            "The build started more processes and threads than allowed. No option changes this limit. Let its build scripts use fewer and run bench discover again.",
        ),
        Error::Limit(_) => (
            2,
            "config",
            "The build reached its limit. Try again with a higher --memory-mib.",
        ),
        Error::Sandbox => (
            2,
            "config",
            "The sandbox stopped without a result. The build may need more time or memory: try a higher --timeout-seconds or --memory-mib. If it stops at once, check Bubblewrap and the systemd user session.",
        ),
        Error::Service(_) => (
            2,
            "config",
            "The service did not start in the sandbox. Check its migrations, seed and health route, then run bench discover again.",
        ),
        Error::Artifact(_) => (
            2,
            "config",
            "The build finished without the expected file. Check --target and the project's build settings.",
        ),
        Error::Unstable => (
            2,
            "unsupported",
            "Two builds of the same source gave different files. Remove times, random values and absolute paths from the build.",
        ),
        Error::Storage => (
            4,
            "internal",
            "Cannot write the build copy. Check free space and permissions of private state.",
        ),
        _ => (
            2,
            "unsupported",
            "This project needs something that bench prepare does not support yet.",
        ),
    }
}

/// Names come from the project. Quote them, and escape whatever could move the
/// cursor, hide text or look like another line.
pub fn shown(text: &str) -> String {
    let simple = |b: u8| b.is_ascii_alphanumeric() || b"_-./=:+,@%".contains(&b);
    if !text.is_empty() && text.bytes().all(simple) {
        text.into()
    } else {
        format!("{text:?}")
    }
}

pub(super) fn path(path: &Path) -> String {
    path.to_str().map_or_else(|| format!("{path:?}"), shown)
}

/// The first line of each approval screen.
pub(super) fn origin(root: &Path, selection: &Value) -> String {
    let from = match selection["revision"].as_str() {
        Some(revision) => format!("commit {}", shown(revision)),
        None => "the working tree, with uncommitted files".into(),
    };
    format!("Project    {} from {from}", path(root))
}

pub(super) fn tools(toolchain: Option<&Path>, record: &Record) -> String {
    let bytes: u64 = record.tools.values().map(|tool| tool.bytes).sum();
    let place = match toolchain {
        Some(root) => format!("{} and system files", path(root)),
        None => "system files".into(),
    };
    format!(
        "Tools      {place}, {} files with {} MiB fixed by checksum, the rest of /usr is not",
        record.tools.len(),
        bytes >> 20
    )
}

pub(super) fn limits(limits: &Limits) -> String {
    format!(
        "Limits     {} MiB memory, {} MiB of it for new files, {} processes, {}% of a core, {} s per build",
        limits.memory_bytes >> 20,
        limits.scratch_bytes >> 20,
        limits.tasks,
        limits.cpu_percent,
        limits.timeout_seconds
    )
}

pub(super) const SANDBOX: &str =
    "Sandbox    No network, no access to your home folder. The source is read-only.";

fn screen(root: &Path, review: &Review, packages: Option<&Origin>) -> String {
    let record = review.proposal.review();
    let recipe = &record.recipe;
    let mut lines = vec![origin(root, &review.selection)];
    if review.excluded > 0 {
        lines.push(format!("Left out   {} files or folders", review.excluded));
    }
    // A project cannot push the command off the screen with a long list.
    const LISTED: usize = 12;
    let settings = &review.settings;
    for (i, name) in settings.iter().take(LISTED).enumerate() {
        let head = if i == 0 { "Also uses  " } else { "           " };
        lines.push(format!("{head}{}", shown(name)));
    }
    if settings.len() > LISTED {
        lines.push(format!("           and {} more", settings.len() - LISTED));
    }
    lines.push(tools(review.toolchain.as_deref(), record));
    let missing = rust::unavailable(record);
    if !missing.is_empty() {
        let missing = missing.join(", ");
        lines.push(format!("           Not supplied to agents: {missing}"));
    }
    const INDENT: &str = "           ";
    let entry = |lines: &mut Vec<String>, head: &str, text: Vec<String>| {
        for (n, text) in text.into_iter().enumerate() {
            let head = if n == 0 { head } else { INDENT };
            lines.push(format!("{head}{text}"));
        }
    };
    if let Some(origin) = packages {
        entry(&mut lines, "Packages   ", origin.entry());
    }
    let folder = shown(&format!("/work/{}", recipe.root));
    let argv: Vec<_> = recipe.argv.iter().map(|arg| shown(arg)).collect();
    lines.push(format!("Runs       {}", argv.join(" ")));
    lines.push(format!(
        "           in {folder}, twice, for {}",
        shown(&recipe.artifact)
    ));
    // A member of a workspace is built in its own folder with this file from above.
    let folder = Path::new(&recipe.root);
    for lock in record.lockfiles.keys() {
        if Path::new(lock).parent() != Some(folder) {
            lines.push(format!(
                "           with {}",
                shown(&format!("/work/{lock}"))
            ));
        }
    }
    if let Some(own) = &review.ignored {
        let own = shown(&format!("/work/{own}"));
        lines.push(format!("           Cargo does not use {own}"));
    }
    if let Some(document) = review.proposal.service() {
        let service = &document["service"];
        let text = |key: &str| shown(service[key].as_str().unwrap_or_default());
        let start = service["start"].as_array().into_iter().flatten();
        let start: Vec<_> = start.filter_map(|arg| arg.as_str()).map(shown).collect();
        lines.push(format!("Service    {}", start.join(" ")));
        lines.push(format!(
            "           with a new SQLite database from {} ({} files) and {}",
            text("migration"),
            document["migration_digests"]
                .as_object()
                .map_or(0, |files| files.len()),
            text("seed"),
        ));
        lines.push(format!(
            "           until GET {} answers {}, sandbox only",
            text("ready_path"),
            service["ready_status"]
        ));
    }
    lines.push(limits(&record.limits));
    if packages.is_some() {
        entry(&mut lines, INDENT, packages::tight(&record.limits));
    }
    lines.push(SANDBOX.into());
    lines.push(
        "Keeps      The checksum of the result and this permission, no files of the build.".into(),
    );
    lines.join("\n")
}

#[cfg(test)]
pub(super) mod tests;
