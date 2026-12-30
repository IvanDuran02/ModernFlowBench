//! From a saved inventory to an approved and repeated offline build.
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
    supervisor::{self, Capacity},
};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

/// Left for everything else on this computer while a build runs.
const RESERVE: supervisor::Limits = supervisor::Limits {
    cpu_millis: 0,
    ram_bytes: 1 << 30,
    processes: 256,
    scratch_bytes: 2 << 30,
    files: 10_000,
};
/// Build copies only. Its lock admits one executing command at a time.
const WORK: &str = "work";

#[derive(Clone)]
pub struct Selection {
    pub inventory: String,
    pub entry: Option<String>,
    pub target: Option<String>,
    pub toolchain: Option<PathBuf>,
    pub limits: Limits,
}

/// Why there is no environment. Paths in [`Stop::Open`] are private.
#[derive(Debug)]
pub enum Stop {
    Stage(stages::Error),
    Open(Vec<Decision>),
    Packages(usize),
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
}

impl Plan {
    /// A Python API. No verifier can grade one yet, so none can be frozen.
    #[must_use]
    pub fn is_api(&self) -> bool {
        self.proposal.service().is_some()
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
    let derive = || subject(state, selection, place);
    Ok(permission::obtain(state, Operation::Build, ask, derive)?)
}

fn subject(
    state: &Path,
    selection: &Selection,
    place: &dyn Fn(Installation) -> Installation,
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
    if !review.packages.is_empty() {
        return Err(Stop::Packages(review.packages.len()));
    }
    Ok(Subject {
        digest: review
            .proposal
            .review()
            .digest()
            .try_into()
            .expect("sha256"),
        screen: screen(&inventory.root, &review),
        value: Plan {
            inventory: inventory.id,
            toolchain: review.toolchain,
            proposal: review.proposal,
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

fn room(free: supervisor::Limits) -> Capacity {
    Capacity {
        available: free,
        emergency: RESERVE,
        committed: supervisor::Limits::default(),
        // The service checks its own limits before it starts the sandbox.
        enforced: true,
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
        proposal,
    } = plan.value;
    let dir = state.join(WORK);
    let store = match Store::create(&dir) {
        Err(suite::Error::Exists) => Store::open(&dir),
        made => made,
    };
    let store = store.map_err(|error| match error {
        suite::Error::Busy => Stop::Busy,
        _ => Stop::Work,
    })?;
    let prepared = run(proposal, &digest, &store)?;
    let environment = Environment {
        inventory_id: inventory,
        prepared: prepared.record().clone(),
        service: prepared.service().cloned(),
        toolchain,
        artifact: prepared.artifact().clone(),
    };
    Ok(stages::save_environment(state, &environment)?)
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

fn path(path: &Path) -> String {
    path.to_str().map_or_else(|| format!("{path:?}"), shown)
}

fn screen(root: &Path, review: &Review) -> String {
    let record = review.proposal.review();
    let recipe = &record.recipe;
    let limits = &record.limits;
    let from = match review.selection["revision"].as_str() {
        Some(revision) => format!("commit {}", shown(revision)),
        None => "the working tree, with uncommitted files".into(),
    };
    let mut lines = vec![format!("Project    {} from {from}", path(root))];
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
    let bytes: u64 = record.tools.values().map(|tool| tool.bytes).sum();
    let tools = match &review.toolchain {
        Some(root) => format!("{} and system files", path(root)),
        None => "system files".into(),
    };
    lines.push(format!(
        "Tools      {tools}, {} files with {} MiB fixed by checksum, the rest of /usr is not",
        record.tools.len(),
        bytes >> 20
    ));
    let missing = rust::unavailable(record);
    if !missing.is_empty() {
        let missing = missing.join(", ");
        lines.push(format!("           Not available to agents: {missing}"));
    }
    let folder = shown(&format!("/work/{}", recipe.root));
    let argv: Vec<_> = recipe.argv.iter().map(|arg| shown(arg)).collect();
    lines.push(format!("Runs       {}", argv.join(" ")));
    lines.push(format!(
        "           in {folder}, twice, for {}",
        shown(&recipe.artifact)
    ));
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
    lines.push(format!(
        "Limits     {} MiB memory, {} MiB of it for new files, {} processes, {}% of a core, {} s per build",
        limits.memory_bytes >> 20,
        limits.scratch_bytes >> 20,
        limits.tasks,
        limits.cpu_percent,
        limits.timeout_seconds
    ));
    lines.push(
        "Sandbox    No network, no access to your home folder. The source is read-only.".into(),
    );
    lines.push(
        "Keeps      The checksum of the result and this permission, no files of the build.".into(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests;
