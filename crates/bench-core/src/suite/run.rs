//! What the workers of one run changed, and the records about it. Nothing here
//! starts a worker. A trusted coordinator reports what it saw, and stored
//! records are derived again from that report before anyone uses them.
use super::{
    File, Patch, Refusal, Result, Tree,
    case::leak,
    inventory::digest,
    links,
    plan::{GeneratedDirs, Locked, folders},
    records::{Namespace, Objects, Sha, Stamp, fetch, field},
    strict,
    tree::{collides, entry},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Requests for inference in one trial, so that its record always fits.
pub const MAX_OPERATIONS: usize = 10_000;

mod output;
mod provider;
pub use output::OutputRoots;
pub(super) use provider::spelled;
pub use provider::{
    CallOutcome, MAX_BROKEN_REPLIES, MAX_RESENDS, Measure, Missing, ObservedControls, ProviderCall,
    ProviderLimit, ProviderReport,
};

/// Directory entries excluded from an edit by the plan. Count each name
/// once, including a symbolic link's own length, never its destination.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Omitted {
    pub files: u64,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders: Option<output::Folders>,
}

impl Omitted {
    /// All files and directories inside output roots share one allowance.
    pub const MAX_ENTRIES: usize = 100_000;

    /// Include one non-directory entry. Sparse lengths need not fit in a
    /// JSON counter, even with a small sandbox memory limit.
    pub fn add(&mut self, bytes: u64) -> Result<()> {
        let total = self.bytes.saturating_add(bytes);
        if self.files >= Self::MAX_ENTRIES as u64 || total > strict::SAFE {
            return Err(Refusal::Limit("omitted"));
        }
        self.files += 1;
        self.bytes = total;
        Ok(())
    }
}

/// Whether this status shows that a worker ran and ended on its own. The shell
/// that starts it uses 126 and 127 if it cannot, and 128 and the number of a
/// signal can come from anyone who sent that signal.
#[must_use]
pub fn own_exit(code: u64) -> bool {
    matches!(code, 0..=125 | 128 | 193..=255)
}

/// What one trial may use. The same for every trial of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Everything together, including the files, which stay in memory.
    pub memory_bytes: u64,
    /// What a worker can add to the files of its arm in the project, and also
    /// in its home folder.
    pub project_bytes: u64,
    pub home_bytes: u64,
    /// Each folder for temporary files.
    pub scratch_bytes: u64,
    /// 100 is one processor.
    pub cpu_percent: u64,
    /// Processes and threads.
    pub tasks: u64,
    /// `None` if no worker may ask for any.
    pub inference: Option<Quota>,
}

/// Inference available to each worker in a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quota {
    /// At most [`MAX_OPERATIONS`].
    pub requests: u64,
    /// Subscription units for the whole trial.
    pub units: u64,
    /// The broker reserves this many units before each request.
    pub units_per_request: u64,
}

impl Quota {
    /// A declared plan reserves local calls, independently of reported quota.
    #[must_use]
    pub fn calls(count: u64) -> Self {
        Self {
            requests: count,
            units: count,
            units_per_request: 1,
        }
    }

    fn useful(&self) -> bool {
        (1..=MAX_OPERATIONS as u64).contains(&self.requests)
            && (1..=strict::SAFE).contains(&self.units)
            && (1..=self.units).contains(&self.units_per_request)
    }
}

/// What all trials of a run have in common.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    /// Names the run and its start.
    pub stamp: Stamp,
    /// The program that does the work.
    pub worker_digest: Sha,
    /// How the program is confined.
    pub sandbox_digest: Sha,
    pub limits: Limits,
}

/// Why a trial ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// The worker gave an answer in time and left files that can be graded.
    Collected,
    /// It gave an answer, but its files are not an edit.
    Unusable,
    /// It ended on its own without an answer.
    Exited,
    /// The kernel killed something in the sandbox for lack of memory, and no
    /// answer came. The limit or this computer can be the reason.
    OutOfMemory,
    /// It broke the protocol.
    Protocol,
    /// It asked for something that it may not have.
    Refused,
    Timeout,
    /// A request may have used allowance, and no receipt came back.
    Unsettled,
    /// The coordinator was lost or could not continue, or something else ended
    /// the sandbox.
    Interrupted,
    Cancelled,
    /// The worker never got its task, so this place in the schedule is free.
    NotStarted,
}

impl End {
    /// Phase of the frozen attempt record.
    fn phase(self) -> &'static str {
        match self {
            Self::Collected => "collected",
            Self::Unusable | Self::Exited | Self::Protocol | Self::Refused | Self::Timeout => {
                "failed"
            }
            Self::OutOfMemory | Self::Unsettled | Self::Interrupted => "uncertain",
            Self::Cancelled | Self::NotStarted => "cancelled",
        }
    }
}

/// How the coordinator knows that nothing of a trial still runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// The control group of the trial was emptied and is empty or gone.
    Emptied,
    /// The service manager does not know the trial.
    Absent,
    /// The computer has started again since.
    Restarted,
}

/// What a trusted coordinator saw of one trial after everything had stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Random, for this attempt only.
    pub attempt: Namespace,
    /// Zero-based place in the schedule.
    pub cell: usize,
    pub end: End,
    /// For people. Can contain names that the worker chose.
    pub detail: Option<String>,
    /// From the task to the end. `None` if nobody measured it.
    pub duration_ms: Option<u64>,
    /// Part of `duration_ms` spent asleep or unobserved. Zero means no pause.
    /// For `None`, see [`Report::pause_reason`].
    pub paused_ms: Option<u64>,
    /// Counts from a complete capture under locked-plan-2, including zeroes.
    /// Older plans and trials without a capture have no counts.
    pub omitted: Option<Omitted>,
    /// Inference requests that were written down before the broker could get
    /// them, in order. Its journal knows which of them were sent.
    pub operations: Vec<Sha>,
    pub answer: Option<String>,
    /// Status of the worker. `None` if it did not end on its own.
    pub exit_code: Option<u64>,
    /// How often the kernel killed something in the sandbox for lack of memory.
    pub oom_kills: Option<u64>,
    /// How often it refused the sandbox another process or thread. It decides
    /// nothing. `None` if nobody counted, and always without a subscription.
    pub refused_processes: Option<u64>,
    pub proof: Proof,
}

impl Report {
    /// Why there are no output counts, including on records made before
    /// plans could reserve generated directories.
    #[must_use]
    pub fn omitted_reason(&self) -> Option<&'static str> {
        match (&self.omitted, self.end) {
            (Some(_), _) => None,
            (None, End::Collected) => Some("legacy_plan"),
            (None, _) => Some("no_capture"),
        }
    }

    /// Why there is no pause measurement, including when reading `trial-1`.
    #[must_use]
    pub fn pause_reason(&self) -> Option<&'static str> {
        match (self.paused_ms, self.duration_ms, self.end) {
            (Some(_), _, _) => None,
            (None, Some(_), _) => Some("not_recorded"),
            (None, None, End::NotStarted) => Some("not_applicable"),
            (None, None, _) => Some("coordinator_lost"),
        }
    }
}

/// The run record and all of its trials refer to this setup.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupDocument {
    format: String,
    plan_digest: Sha,
    setup: Setup,
}

/// Only replay can write the original evidence without pause measurements.
#[derive(Serialize, Deserialize)]
#[serde(tag = "format")]
enum TrialFormat {
    #[serde(rename = "trial-1")]
    Legacy,
    #[serde(rename = "trial-2")]
    Current(Measurements),
    #[serde(rename = "trial-3")]
    Subscription {
        #[serde(flatten)]
        measurements: Measurements,
        refused_processes: Option<u64>,
        #[serde(flatten)]
        provider: Box<ProviderReport>,
    },
}

#[derive(Serialize, Deserialize)]
struct Measurements {
    paused_ms: Option<u64>,
    pause_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted: Option<Omitted>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted_reason: Option<String>,
}

impl Measurements {
    fn new(report: &Report, include_reason: bool) -> Self {
        Self {
            paused_ms: report.paused_ms,
            pause_reason: report.pause_reason().map(str::to_owned),
            omitted: report.omitted.clone(),
            omitted_reason: if include_reason {
                report.omitted_reason().map(str::to_owned)
            } else {
                None
            },
        }
    }
}

/// The report and what follows from it. `strict::typed` enforces the exact
/// fields of each revision, including required nulls.
#[derive(Serialize, Deserialize)]
struct TrialDocument {
    #[serde(flatten)]
    format: TrialFormat,
    setup_digest: String,
    attempt: Namespace,
    cell: usize,
    end: End,
    detail: Option<String>,
    duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operations: Option<Vec<Sha>>,
    answer_digest: Option<Sha>,
    edit_digest: Option<Sha>,
    exit_code: Option<u64>,
    oom_kills: Option<u64>,
    proof: Proof,
    protected: Vec<String>,
    managed: Vec<String>,
    marked: Option<String>,
}

/// `edit-1` or `edit-2`. Contents and link text are objects of their own.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditDocument {
    format: String,
    files: BTreeMap<String, Option<String>>,
}

/// What a worker changed, compared with the files that its arm started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    patch: Patch,
    /// Protected paths that it touched.
    protected: Vec<String>,
    /// Paths that belong to a component which some arm lacks.
    managed: Vec<String>,
    /// The complete project with this edit, without its managed paths.
    result: Tree,
}

impl Edit {
    #[must_use]
    pub fn patch(&self) -> &Patch {
        &self.patch
    }
    /// The edit must not be graded if there are any.
    #[must_use]
    pub fn protected(&self) -> &[String] {
        &self.protected
    }
    /// These are kept as evidence, but no arm is graded on them.
    #[must_use]
    pub fn managed(&self) -> &[String] {
        &self.managed
    }
}

enum Protection {
    Unmanaged,
    // Replay only. Earlier trials checked the entire patch.
    All,
}

impl Locked {
    /// Changes here are evidence only. This includes restoring a name that
    /// the current arm did not receive.
    #[must_use]
    pub fn is_managed(&self, path: &str) -> bool {
        self.draft().managed.iter().any(|rule| collides(rule, path))
    }

    /// Judge what is left of a trial. Fails if it cannot be an edit.
    pub fn judge(&self, cell: usize, left: &Tree) -> Result<Edit> {
        self.judge_files(cell, left.files(), Protection::Unmanaged)
    }

    fn judge_files(
        &self,
        cell: usize,
        left: &BTreeMap<String, File>,
        protection: Protection,
    ) -> Result<Edit> {
        let cell = self.schedule().get(cell).ok_or(Refusal::Format("cell"))?;
        let arm = Refusal::Format("arm");
        let start = &self.start(&cell.arm_id).ok_or(arm)?.source;
        let suite = &self.draft().suite;
        let mut entries = suite.entries.iter().map(|entry| &entry.case);
        let case = entries.find(|case| *case.task == *cell.task_id);
        let guarded = &case.ok_or(Refusal::Format("task"))?.protected;

        Tree::check_entries(left)?;
        let patch = Patch::from_files(start, left);
        // Capture must have removed all generated output. Enforce this
        // independently when recording and replaying a stored edit.
        if let Some(policy) = self.generated_dirs()
            && patch
                .paths()
                .flat_map(folders)
                .any(|dir| policy.matches(dir))
        {
            return Err(Refusal::Format("edit"));
        }
        let among = |patch: &Patch, rules: &[String]| {
            let touches = |path: &&str| rules.iter().any(|rule| collides(rule, path));
            patch.paths().filter(touches).map(str::to_owned).collect()
        };
        let managed: Vec<String> = among(&patch, &self.draft().managed);
        // A worker may have left a loop, a folder alias or an absolute
        // target. Keep only its text, up to the Linux symlink limit.
        for path in &managed {
            if let Some(text) = left.get(path).and_then(File::target)
                && text.len() > 4095
            {
                return Err(Refusal::Link(
                    path.clone(),
                    "Link text exceeds 4,095 bytes.",
                ));
            }
        }
        let kept = patch.without(&managed);
        // Grading restores managed files from the full project in every arm.
        let protected = match protection {
            Protection::Unmanaged => among(&kept, guarded),
            Protection::All => among(&patch, guarded),
        };
        const MISSING_TARGET: &str = "A source link is missing its target.";
        // Only a changed source link can introduce a step into managed
        // context. Check it before restoring context from the full project.
        // Applying the remaining edit below checks every complete chain.
        for (path, file) in kept.files() {
            let Some(text) = file.and_then(File::target) else {
                continue;
            };
            if !start.is_link(path) {
                return Err(Refusal::Link(
                    path.into(),
                    "New project links are not allowed.",
                ));
            }
            let dest = links::destination(path, text)
                .map_err(|reason| Refusal::Link(path.into(), reason))?;
            if self.is_managed(&dest) {
                return Err(Refusal::Link(path.into(), MISSING_TARGET));
            }
        }
        Ok(Edit {
            protected,
            result: Tree::checked(kept.apply_files(&suite.env.tree), MISSING_TARGET)?,
            managed,
            patch,
        })
    }

    /// Digest of the profile document of an arm.
    fn profile(&self, arm: &str) -> String {
        let profiles = self.draft().review()["profiles"].as_array();
        let mut profiles = profiles.into_iter().flatten();
        let profile = profiles.find(|profile| profile["arm_id"] == arm);
        profile.map(digest).unwrap_or_default()
    }
}

/// One execution of a locked plan.
pub struct Run {
    setup: Setup,
    plan_digest: String,
    /// Digest of the run setup document.
    digest: String,
    pub(super) record: String,
    objects: Objects,
}

/// Whether something like this can have happened to a worker with `limit`
/// milliseconds, including what it got back for waiting. Nobody may blame it
/// without evidence that it was at fault.
fn consistent(report: &Report, edited: bool, limit: u64, requests: u64) -> bool {
    let answered = report.answer.is_some();
    let asked = !report.operations.is_empty();
    let killed = report.oom_kills.is_some_and(|kills| kills > 0);
    // Not if nobody counted.
    let spared = report.oom_kills == Some(0);
    let own = report.exit_code.is_some_and(own_exit);
    let unclear = report.exit_code.is_some() && !own;
    // The coordinator that talked to the worker has also stopped it. Another
    // one only knows what the journal says.
    let talked = report.duration_ms.is_some();
    let nobody_counted = report.oom_kills.is_none() && report.refused_processes.is_none();
    let known = match talked {
        true => report.proof == Proof::Emptied,
        false => !answered && report.exit_code.is_none() && nobody_counted,
    };
    let in_time = report.duration_ms.is_some_and(|ms| ms < limit);
    let possible = match report.end {
        End::Collected | End::Unusable => answered && in_time,
        End::Exited => own && spared && !answered,
        End::OutOfMemory => killed && !answered,
        End::Timeout => talked && !in_time && spared && !unclear && !answered,
        End::Unsettled => talked && asked && !answered,
        End::Protocol | End::Refused | End::Cancelled => talked && !answered,
        End::Interrupted => true,
        End::NotStarted => !talked && !asked,
    };
    let numbers = [
        report.duration_ms,
        report.oom_kills,
        report.refused_processes,
    ];
    known
        && possible
        && edited == (report.end == End::Collected)
        && numbers.iter().flatten().all(|n| *n <= strict::SAFE)
        && report.exit_code.is_none_or(|code| code <= 255)
        && report.operations.len() as u64 <= requests
}

/// An original trial without a captured edit, before pauses were recorded.
#[cfg(any(test, feature = "fixture-tests"))]
pub fn legacy_trial(run: &Run, plan: &Locked, report: Report) -> Result<Trial> {
    run.derive(plan, report, None, TrialFormat::Legacy, Protection::All)
}

impl Run {
    pub fn new(plan: &Locked, setup: Setup) -> Result<Self> {
        plan.check_controls()?;
        Self::restore(plan, setup)
    }

    pub(super) fn restore(plan: &Locked, setup: Setup) -> Result<Self> {
        setup.stamp.check()?;
        let limits = &setup.limits;
        let sizes = [limits.memory_bytes, limits.project_bytes, limits.home_bytes];
        let others = [limits.scratch_bytes, limits.cpu_percent, limits.tasks];
        let useful = |limit: &u64| (1..=strict::SAFE).contains(limit);
        let quota = limits.inference.as_ref().is_none_or(Quota::useful);
        if !quota || !sizes.iter().chain(&others).all(useful) {
            return Err(Refusal::Config("limits"));
        }
        let mut objects = Objects::default();
        let plan_digest = plan.draft().digest();
        let format = if let Some(route) = plan.subscription() {
            if limits.inference != Some(Quota::calls(route.calls_per_attempt))
                || setup.worker_digest != route.harness_build_digest
            {
                return Err(Refusal::Config("subscription setup"));
            }
            "run-setup-3"
        } else {
            "run-setup-2"
        };
        let document = SetupDocument {
            format: format.into(),
            plan_digest: plan_digest.to_owned().try_into()?,
            setup,
        };
        let digest = objects.keep(&json!(document));
        let setup = document.setup;
        let run = json!({"kind":"run","run_id":setup.stamp.id("run"),
            "plan_id":plan.stamp().id("plan"),"plan_digest":plan_digest,
            "started_ms":setup.stamp.created_ms});
        Ok(Self {
            record: objects.record(&setup.stamp, run, &[plan_digest], &[&digest]),
            plan_digest: plan_digest.to_owned(),
            setup,
            digest,
            objects,
        })
    }
    /// Build a run again from its stored setup. `digest` is trusted.
    pub fn reopen(
        plan: &Locked,
        digest: &str,
        mut object: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        let document = fetch(digest, &mut object)?;
        let document: SetupDocument = strict::typed(&document, "setup")?;
        let run = Self::restore(plan, document.setup)?;
        if run.digest != digest {
            return Err(Refusal::Mismatch);
        }
        run.objects.stored(&mut object)?;
        Ok(run)
    }
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    #[must_use]
    pub fn setup(&self) -> &Setup {
        &self.setup
    }
    #[must_use]
    pub fn objects(&self) -> &Objects {
        &self.objects
    }

    pub(super) fn check_plan(&self, plan: &Locked) -> Result<()> {
        if plan.draft().digest() != self.plan_digest {
            return Err(Refusal::Mismatch);
        }
        Ok(())
    }

    /// Derive the records of one trial. `left` is the stopped project's
    /// source after applying the plan's output policy. Only [`End::Collected`]
    /// has a source tree. Include its output counts in [`Report::omitted`].
    pub fn record(&self, plan: &Locked, report: Report, left: Option<&Tree>) -> Result<Trial> {
        self.record_files(plan, report, left.map(Tree::files))
    }

    /// Record stopped entries. Managed link text is private evidence only.
    /// Only the checked result tree can go to a verifier.
    pub fn record_files(
        &self,
        plan: &Locked,
        report: Report,
        left: Option<&BTreeMap<String, File>>,
    ) -> Result<Trial> {
        self.record_current(plan, report, left, true, Protection::Unmanaged)
    }

    /// Record only coordinator evidence. This creates no launch permission.
    pub fn record_subscription(
        &self,
        plan: &Locked,
        report: Report,
        left: Option<&BTreeMap<String, File>>,
        provider: ProviderReport,
    ) -> Result<Trial> {
        let format = TrialFormat::Subscription {
            measurements: Measurements::new(&report, true),
            refused_processes: report.refused_processes,
            provider: Box::new(provider),
        };
        self.derive(plan, report, left, format, Protection::Unmanaged)
    }

    fn record_current(
        &self,
        plan: &Locked,
        report: Report,
        left: Option<&BTreeMap<String, File>>,
        include_reason: bool,
        protection: Protection,
    ) -> Result<Trial> {
        let format = TrialFormat::Current(Measurements::new(&report, include_reason));
        self.derive(plan, report, left, format, protection)
    }

    fn derive(
        &self,
        plan: &Locked,
        mut report: Report,
        left: Option<&BTreeMap<String, File>>,
        format: TrialFormat,
        protection: Protection,
    ) -> Result<Trial> {
        self.check_plan(plan)?;
        if !matches!(format, TrialFormat::Legacy) {
            match (report.duration_ms, report.paused_ms) {
                (Some(total), Some(paused)) if paused <= total => (),
                (None, None) => (),
                _ => return Err(Refusal::Format("report")),
            }
        }
        if !matches!(format, TrialFormat::Subscription { .. }) {
            // The other formats have no place for it.
            report.refused_processes = None;
        }
        let filtered = plan.generated_dirs().is_some();
        if filtered && matches!(format, TrialFormat::Legacy) {
            return Err(Refusal::Format("trial"));
        }
        if report.omitted.is_some() != (filtered && report.end == End::Collected)
            || report.omitted.as_ref().is_some_and(|n| {
                n.files > Omitted::MAX_ENTRIES as u64
                    || n.bytes > strict::SAFE
                    || (n.files == 0 && n.bytes != 0)
                    || !plan.generated_dirs().is_some_and(|p| n.consistent(p))
            })
        {
            return Err(Refusal::Format("report"));
        }
        let cell = plan.schedule().get(report.cell);
        let cell = cell.ok_or(Refusal::Format("cell"))?;
        let (requests, back) = match (plan.subscription(), &format) {
            (Some(route), TrialFormat::Subscription { provider, .. })
                if provider.valid(route, &report) =>
            {
                let back = plan.given_back_ms(provider.waited_ms());
                (route.operation_limit(), back)
            }
            (None, TrialFormat::Legacy | TrialFormat::Current(_)) => {
                let quota = self.setup.limits.inference;
                (quota.map_or(0, |q| q.requests), 0)
            }
            _ => return Err(Refusal::Format("subscription trial")),
        };
        let limit = 1000 * plan.timeout_seconds() + back;
        if !consistent(&report, left.is_some(), limit, requests) {
            return Err(Refusal::Format("report"));
        }
        let edit = left
            .map(|left| plan.judge_files(report.cell, left, protection))
            .transpose()?;
        let mut objects = Objects::default();
        let edit_digest = edit.as_ref().map(|edit| edit.keep(&mut objects));
        let answer = report.answer.as_ref();
        let answer_digest = answer.map(|text| objects.add(text.as_bytes().into()));

        // A worker that knows a marker has seen the files of the grader.
        let files = edit.iter().flat_map(|edit| edit.patch.files());
        let files = files.map(|(path, file)| (path, file.map_or(&[][..], File::bytes)));
        let visible = files.chain(answer.map(|text| ("answer", text.as_bytes())));
        let marked = leak(&plan.draft().suite.markers, visible);

        let sha = |digest: &Option<String>| digest.clone().map(Sha::try_from).transpose();
        let document = TrialDocument {
            format,
            setup_digest: self.digest.clone(),
            attempt: report.attempt.clone(),
            cell: report.cell,
            end: report.end,
            detail: report.detail.clone(),
            duration_ms: report.duration_ms,
            operations: plan
                .subscription()
                .is_none()
                .then(|| report.operations.clone()),
            answer_digest: sha(&answer_digest)?,
            edit_digest: sha(&edit_digest)?,
            exit_code: report.exit_code,
            oom_kills: report.oom_kills,
            proof: report.proof,
            protected: edit.iter().flat_map(|e| e.protected.clone()).collect(),
            managed: edit.iter().flat_map(|e| e.managed.clone()).collect(),
            marked: marked.clone(),
        };
        let evidence = objects.keep(&json!(document));
        let provider = match document.format {
            TrialFormat::Subscription { provider, .. } => Some(provider),
            _ => None,
        };

        let stamp = &self.setup.stamp;
        let id = |kind| format!("{kind}_{}", &*report.attempt);
        let none = |reason: &str| json!({"value":null,"reason":reason});
        let duration = match report.duration_ms {
            Some(ms) => json!({"value":ms,"reason":null}),
            None if report.end == End::NotStarted => none("not_applicable"),
            None => none("missing"),
        };
        // The worker cannot vouch for itself, and nothing else can tell yet.
        let unknown = none("unsupported");
        let mut attempt = json!({"kind":"attempt","run_id":stamp.id("run"),"cell":cell,
            "attempt_id":id("attempt"),"retry_of":null,"lease_id":id("lease"),
            "phase":report.end.phase(),"provenance":"unknown","observed_controls_digest":null,
            "observed":{"model_id":null,"model_release":null,"harness_id":null,
                "harness_version":null,"effort":null},
            "usage":{"input_tokens":unknown,"cached_input_tokens":unknown,"output_tokens":unknown,
                "reasoning_tokens":unknown,"cost_usd_micros":none("not_applicable"),
                "duration_ms":duration,"compute_ms":unknown,"peak_rss_bytes":unknown,
                "basis":"synthetic","price_version":null},
            "context":{"supplied_tokens":unknown,"loaded_tokens":unknown,
                "skills_available":unknown,"skills_activated":unknown,"memory_reads":unknown,
                "tool_calls":unknown,"child_count":unknown},
            "evidence_digest":evidence});
        if let Some(provider) = &provider {
            provider.apply(&mut attempt)?;
        }
        let inputs = std::iter::once(&evidence).chain(&answer_digest);
        let inputs: Vec<_> = inputs.map(String::as_str).collect();
        let attempt = objects.record(stamp, attempt, &[&self.record], &inputs);

        let capture = match (&edit, &edit_digest) {
            (Some(edit), Some(edit_digest)) => {
                let start = plan.start(&cell.arm_id).ok_or(Refusal::Format("arm"))?;
                let (suite, plan_digest) = (&plan.draft().suite, plan.draft().digest());
                // The evidence holds the proof that everything had stopped.
                let capture = json!({"kind":"capture","run_id":stamp.id("run"),
                    "attempt_id":id("attempt"),"lease_id":id("lease"),"plan_digest":plan_digest,
                    "suite_digest":suite.digest(),"snapshot_digest":suite.env.tree.digest(),
                    "profile_digest":plan.profile(&cell.arm_id),
                    "applied_tree_digest":start.source.digest(),"patch_digest":edit_digest,
                    "cleanup_digest":evidence,"stopped":true});
                let files = edit.patch.files().filter_map(|(_, file)| file);
                let inputs = [&**edit_digest, &evidence].into_iter();
                let mut inputs: Vec<_> = inputs.chain(files.map(File::digest)).collect();
                inputs[2..].sort_unstable();
                inputs.dedup();
                let parents = [&attempt, plan_digest, suite.digest()];
                Some(objects.record(stamp, capture, &parents, &inputs))
            }
            _ => None,
        };
        objects.readable()?;
        Ok(Trial {
            report,
            provider,
            edit,
            marked,
            attempt,
            capture,
            objects,
        })
    }

    /// Build the records of a trial again from stored objects. Neither the
    /// objects nor the conclusions in them are trusted, only both digests.
    pub fn trial(
        &self,
        plan: &Locked,
        attempt: &str,
        capture: Option<&str>,
        mut object: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Trial> {
        let object = &mut object;
        let evidence = fetch(attempt, object)?;
        let evidence = fetch(field(&evidence, "evidence_digest"), object)?;
        let seen: TrialDocument = strict::typed(&evidence, "trial")?;
        let mut blob = |id: &str| {
            let bytes = object(id).filter(|bytes| super::hash(bytes) == *id);
            bytes.ok_or_else(|| Refusal::Blob(id.into()))
        };
        let answer = seen.answer_digest.map(|id| blob(&id)).transpose()?;
        let answer = answer.map(String::from_utf8).transpose();
        let left = match &seen.edit_digest {
            Some(id) => {
                let document: Value = strict::parse(&blob(id)?)?;
                let edit: EditDocument = strict::typed(&document, "edit")?;
                let cell = plan.schedule().get(seen.cell);
                let start = cell.and_then(|cell| plan.start(&cell.arm_id));
                let start = &start.ok_or(Refusal::Format("cell"))?.source;
                Some(Patch::load(&edit.format, &edit.files, &mut blob)?.apply_files(start))
            }
            None => None,
        };
        let (paused_ms, omitted) = match &seen.format {
            TrialFormat::Legacy => (None, None),
            TrialFormat::Current(Measurements {
                paused_ms, omitted, ..
            })
            | TrialFormat::Subscription {
                measurements:
                    Measurements {
                        paused_ms, omitted, ..
                    },
                ..
            } => (*paused_ms, omitted.clone()),
        };
        let operations = match (&seen.format, seen.operations) {
            (TrialFormat::Subscription { provider, .. }, None) => {
                provider.calls.iter().map(|c| c.operation.clone()).collect()
            }
            (TrialFormat::Legacy | TrialFormat::Current(_), Some(operations)) => operations,
            _ => return Err(Refusal::Format("trial")),
        };
        let refused_processes = match seen.format {
            TrialFormat::Subscription {
                refused_processes, ..
            } => refused_processes,
            _ => None,
        };
        let report = Report {
            attempt: seen.attempt,
            cell: seen.cell,
            end: seen.end,
            detail: seen.detail,
            duration_ms: seen.duration_ms,
            paused_ms,
            omitted,
            operations,
            answer: answer.map_err(|_| Refusal::Format("answer"))?,
            exit_code: seen.exit_code,
            oom_kills: seen.oom_kills,
            refused_processes,
            proof: seen.proof,
        };
        let left = left.as_ref();
        let trial = match seen.format {
            TrialFormat::Legacy => self.derive(plan, report, left, seen.format, Protection::All)?,
            TrialFormat::Subscription { provider, .. } => {
                self.record_subscription(plan, report, left, *provider)?
            }
            TrialFormat::Current(Measurements { omitted_reason, .. }) => {
                // The first trial-2 records predate both output fields.
                // Only locked-plan-1 can have records from that period.
                let with_reason = plan.generated_dirs().is_some() || omitted_reason.is_some();
                // Only older records can list the same change twice. This
                // selects the rule to try, never the result. Recompute both
                // lists from the edit and check the exact digests below.
                let overlap = seen
                    .protected
                    .iter()
                    .any(|p| seen.managed.binary_search(p).is_ok());
                let protection = if !with_reason || overlap {
                    Protection::All
                } else {
                    Protection::Unmanaged
                };
                self.record_current(plan, report, left, with_reason, protection)?
            }
        };
        if trial.attempt != attempt || trial.capture.as_deref() != capture {
            return Err(Refusal::Mismatch);
        }
        trial.objects.stored(object)?;
        Ok(trial)
    }
}

impl Edit {
    fn keep(&self, objects: &mut Objects) -> String {
        let files = self.patch.files().map(|(path, file)| {
            let row = file.map(|file| {
                objects.add(file.shared());
                entry(file)
            });
            (path.to_owned(), row)
        });
        let files = files.collect();
        let format = self.patch.format().into();
        objects.keep(&json!(EditDocument { format, files }))
    }
}

/// The records of one trial. Every conclusion follows from its report.
pub struct Trial {
    report: Report,
    provider: Option<Box<ProviderReport>>,
    edit: Option<Edit>,
    marked: Option<String>,
    attempt: String,
    capture: Option<String>,
    objects: Objects,
}

impl Trial {
    #[must_use]
    pub fn provider(&self) -> Option<&ProviderReport> {
        self.provider.as_deref()
    }

    /// Names in the answers that cannot mean the model of the plan. There are
    /// none if the plan or the answers do not name it, which proves nothing.
    #[must_use]
    pub fn other_models(&self, plan: &Locked) -> BTreeSet<&str> {
        let asked = plan.subscription().and_then(|route| route.model.as_deref());
        let calls = self.provider().zip(asked).into_iter();
        calls
            .flat_map(|(provider, asked)| {
                let names = provider.work().filter_map(|call| call.model.value());
                names.filter(move |name| !provider::may_be(asked, name))
            })
            .map(String::as_str)
            .collect()
    }

    /// A call was paid by something other than the subscription. Nothing more
    /// can be sent for this account.
    #[must_use]
    pub fn paid_outside(&self) -> bool {
        let disputed = Measure::unknown(Missing::Disputed);
        let mut calls = self.provider().into_iter().flat_map(|p| &p.calls);
        calls.any(|call| call.quota_units == disputed)
    }

    fn last_call(&self) -> Option<CallOutcome> {
        let last = self.provider()?.calls.last();
        last.map(|call| call.outcome)
    }

    /// This attempt has no verdict because an answer of the provider did not
    /// arrive, whatever the reason was. A limit is not among them, because the
    /// provider has said so, and neither is a model that was provably too slow.
    #[must_use]
    pub fn unanswered(&self) -> bool {
        let limit = self.provider().and_then(|provider| provider.provider_limit);
        match self.report.end {
            End::Unsettled => true,
            // There was no connection for too long. Nobody knows that of an
            // attempt whose coordinator was lost.
            End::Interrupted => {
                let whole = self.report.duration_ms.is_some();
                whole && limit.is_none() && self.last_call() == Some(CallOutcome::Unsent)
            }
            _ => false,
        }
    }

    /// Whether the last answer of the provider to this attempt is missing, also
    /// if the attempt has a verdict. `None` if the attempt cannot tell, because
    /// its worker got no task or its coordinator was lost.
    ///
    /// A worker can be done while its last call is open. Then a slow model looks
    /// the same. So does a worker whose last request had no time left to go, next
    /// to one that had no connection. That only stops a run that can go on.
    #[must_use]
    pub fn cut_off(&self) -> Option<bool> {
        self.provider()?;
        self.report.duration_ms?;
        let last = self.last_call();
        match self.report.end {
            End::Cancelled => Some(false),
            // An open call only makes it a timeout if the model was too slow.
            End::Timeout => Some(last == Some(CallOutcome::Unsent)),
            _ => Some(self.unanswered() || last == Some(CallOutcome::Uncertain)),
        }
    }
    #[must_use]
    pub fn report(&self) -> &Report {
        &self.report
    }
    /// Only a collected trial has one.
    #[must_use]
    pub fn edit(&self) -> Option<&Edit> {
        self.edit.as_ref()
    }
    /// Where something that belongs to the grader appeared, if anywhere.
    #[must_use]
    pub fn marked(&self) -> Option<&str> {
        self.marked.as_deref()
    }
    /// The project to grade: the complete one with the edit of the worker.
    /// `None` if there is no edit, or if it touched something of the grader.
    #[must_use]
    pub fn result(&self) -> Option<&Tree> {
        let edit = self.edit.as_ref().filter(|edit| edit.protected.is_empty());
        edit.filter(|_| self.marked.is_none()).map(|e| &e.result)
    }
    /// Digest of the attempt record.
    #[must_use]
    pub fn attempt(&self) -> &str {
        &self.attempt
    }
    /// Digest of the capture record.
    #[must_use]
    pub fn capture(&self) -> Option<&str> {
        self.capture.as_deref()
    }
    #[must_use]
    pub fn objects(&self) -> &Objects {
        &self.objects
    }
}

#[cfg(test)]
mod tests;
