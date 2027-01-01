//! Preflight tasks in the selected arms, drop incompatible ones from all arms,
//! then lock the complete matrix.
use super::{
    Refusal, Result,
    case::leak,
    driver::{Call, Driver, Observation, Replay, Session},
    freeze::{Entry, Suite, agree},
    inventory::digest,
    profile::{Components, Profile, Start},
    records::{Id, Objects, Sha, Stamp, fetch, field},
    strict::{self, SAFE},
    tree::{Tree, covers},
};
use crate::score::Reducer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CELLS: u64 = 50_000;
/// Longest lease the shared pool can grant, including sandbox shutdown.
pub const MAX_LEASE_SECONDS: u64 = 86_400;
/// How much longer than its worker a sandbox may live without a coordinator.
pub const TRIAL_GRACE_SECONDS: u64 = 60;
/// How much time an attempt gets back at most if it has to wait for its
/// provider. Every new subscription plan has this number, and nobody can set it.
pub const PROVIDER_WAIT_SECONDS: u64 = 600;
/// The longest time for the work of an attempt in such a plan.
pub const MAX_TIMEOUT_SECONDS: u64 =
    MAX_LEASE_SECONDS - TRIAL_GRACE_SECONDS - PROVIDER_WAIT_SECONDS;

/// Private route pins. Only explicit subscription plans carry these.
/// A plan declaration gives no authority to send a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub billing: Billing,
    pub provider_digest: Sha,
    pub account_digest: Sha,
    pub destination_digest: Sha,
    pub harness_build_digest: Sha,
    pub settings_digest: Sha,
    pub repository: Repository,
    pub calls_per_attempt: u64,
    /// A fresh attempt only after a limit witnessed by the coordinator.
    pub max_retries: u64,
    /// What every request asks for, in the provider's own spelling. Plans of
    /// earlier versions only have the short name in [`Request::expected`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Waiting for the provider moves the deadline of an attempt this far. In
    /// plans of earlier versions a wait uses up the time of the attempt, and
    /// each timeout after one is excused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_wait_seconds: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repository {
    None,
}

const SUBSCRIPTION: &str = "subscription-1";

/// Effective settings. The defaults come from the frozen v1.0 configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub config_version: String,
    pub profiles: Vec<Profile>,
    pub repetitions: u64,
    pub timeout_seconds: u64,
    pub max_workers: u64,
    pub max_spend_usd_micros: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription: Option<Subscription>,
    pub fail_on_new_regression: bool,
}

impl Config {
    /// What waiting for the provider can add to the time of an attempt.
    fn wait_seconds(&self) -> u64 {
        let route = self.subscription.as_ref();
        route.and_then(|r| r.provider_wait_seconds).unwrap_or(0)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: "1.0".into(),
            profiles: vec![Profile::Bare, Profile::Ordinary, Profile::Current],
            repetitions: 1,
            timeout_seconds: 900,
            max_workers: 1,
            max_spend_usd_micros: Some(0),
            subscription: None,
            fail_on_new_regression: false,
        }
    }
}

/// The requested agent. An unknown part stays `None` and is never guessed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub model_id: Option<Id>,
    pub model_release: Option<Id>,
    pub harness_id: Option<Id>,
    pub harness_version: Option<Id>,
    pub effort: Option<Id>,
}

impl Identity {
    /// Reasons why two arms cannot be called matched: unknown components of
    /// the setup and unknown parts of the agent.
    fn unknown(&self, mut components: Vec<String>) -> Vec<String> {
        let parts = [
            ("model_id", &self.model_id),
            ("model_release", &self.model_release),
            ("harness_id", &self.harness_id),
            ("harness_version", &self.harness_version),
            ("effort", &self.effort),
        ];
        let missing = parts.iter().filter(|(_, part)| part.is_none());
        components.extend(missing.map(|(name, _)| format!("expected.{name}")));
        components
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub stamp: Stamp,
    pub config: Config,
    /// Decides the order of the schedule and nothing else.
    pub seed: u64,
    pub expected: Identity,
    /// Accept a current arm without the material parts that are blocked. The
    /// arm gets another name, so it is never reported as the full setup.
    pub portable: bool,
}

impl Request {
    fn check(&self) -> Result<BTreeSet<Profile>> {
        let config = &self.config;
        let profiles: BTreeSet<_> = config.profiles.iter().copied().collect();
        let require = |ok: bool, field| ok.then_some(()).ok_or(Refusal::Config(field));
        self.stamp.check()?;
        if let Some(route) = &config.subscription {
            require(config.config_version == SUBSCRIPTION, "config_version")?;
            require(
                config.max_spend_usd_micros.is_none(),
                "max_spend_usd_micros",
            )?;
            require(
                (1..=super::MAX_OPERATIONS as u64).contains(&route.calls_per_attempt),
                "calls_per_attempt",
            )?;
            require(route.max_retries <= 1, "max_retries")?;
            require(
                route.model.as_deref().is_none_or(super::run::spelled),
                "model name",
            )?;
            require(
                matches!(
                    route.provider_wait_seconds,
                    None | Some(PROVIDER_WAIT_SECONDS)
                ),
                "provider_wait_seconds",
            )?;
            require(
                self.expected.model_id.is_some() && self.expected.harness_id.is_some(),
                "expected",
            )?;
        } else {
            require(config.config_version == "1.0", "config_version")?;
            if config.max_spend_usd_micros != Some(0) {
                return Err(Refusal::Unenforceable);
            }
        }
        require(
            profiles.len() == config.profiles.len()
                && profiles.len() >= 2
                && profiles.contains(&Profile::Ordinary),
            "profiles",
        )?;
        require((1..=100).contains(&config.repetitions), "repetitions")?;
        require(
            (1..=86_400).contains(&config.timeout_seconds),
            "timeout_seconds",
        )?;
        require((1..=64).contains(&config.max_workers), "max_workers")?;
        require(self.seed <= SAFE, "seed")?;
        Ok(profiles)
    }
}

/// One scheduled trial. The matrix holds every combination exactly once.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Cell {
    pub task_id: String,
    pub arm_id: String,
    pub repetition: u64,
}

/// `order-1`. Each repetition visits every task once and keeps its arms next
/// to each other. Arm order is reversed between neighboring tasks and rounds,
/// so slow drift does not favor one arm.
pub(super) fn order(seed: u64, tasks: &[&str], arms: &[&str], repetitions: u64) -> Vec<Cell> {
    let key = |parts: Value| digest(&json!(["order-1", seed, parts]));
    let mut lanes = arms.to_vec();
    lanes.sort_by_key(|arm| key(json!(["arm", arm])));
    let mut tasks = tasks.to_vec();
    tasks.sort_by_key(|task| key(json!(["task", task])));
    let mut cells = Vec::new();
    for (round, repetition) in (1..=repetitions).enumerate() {
        let mut visits: Vec<_> = tasks.iter().enumerate().collect();
        visits.sort_by_key(|(_, task)| key(json!(["round", repetition, task])));
        for (rank, task) in visits {
            let mut lanes = lanes.clone();
            let turns = (rank / 2 + round / 2) % lanes.len();
            lanes.rotate_left(turns);
            if (rank + round) % 2 == 1 {
                lanes.reverse();
            }
            cells.extend(lanes.into_iter().map(|arm| Cell {
                task_id: (*task).into(),
                arm_id: arm.into(),
                repetition,
            }));
        }
    }
    cells
}

/// A task that no arm will run, and the first arm that could not run it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Exclusion {
    pub task_id: String,
    /// `None` when the reason does not depend on one arm.
    pub arm_id: Option<String>,
    pub reason: &'static str,
}

struct Arm {
    id: &'static str,
    profile: Profile,
    start: Start,
}

/// The selected arms in canonical order, each different from the baseline.
fn select(
    components: &Components,
    tree: &Tree,
    profiles: &BTreeSet<Profile>,
    portable: bool,
) -> Result<Vec<Arm>> {
    let blocked = components.blocked();
    let partial = profiles.contains(&Profile::Current) && !blocked.is_empty();
    match (partial, portable) {
        (true, false) => return Err(Refusal::Incomplete(blocked)),
        (false, true) => return Err(Refusal::Config("portable")),
        _ => (),
    }
    let baseline = components.start(tree, Profile::Ordinary)?;
    let mut arms = Vec::new();
    for profile in profiles.iter().copied() {
        let start = components.start(tree, profile)?;
        let id = match profile {
            Profile::Bare => "bare",
            Profile::Ordinary => "ordinary",
            Profile::Current if partial => "portable_current",
            Profile::Current => "current",
        };
        if profile != Profile::Ordinary && start == baseline {
            return Err(Refusal::NoDifference(id));
        }
        arms.push(Arm { id, profile, start });
    }
    Ok(arms)
}

/// The first arm that cannot give a fair result for this task, and why.
fn unfit<'a>(
    entry: &Entry,
    base: &Tree,
    arms: &'a [Arm],
    session: &mut Session<'_>,
    seed: u64,
) -> Result<Option<(&'a str, &'static str)>> {
    let queries = entry.case.queries();
    for arm in arms {
        // Excluding a task needs proof as well: the same result twice.
        let mut differs = |tree: &Tree, expected: &str| {
            let seen = session.observe(base, tree, &queries, seed)?;
            if seen.digest == expected {
                return Ok(None);
            }
            let lost = seen.what == Observation::Lost;
            if lost || session.observe(base, tree, &queries, seed)?.digest != seen.digest {
                return Err(Refusal::Unverified(entry.case.task.to_string(), arm.id));
            }
            Ok(Some(seen.what))
        };
        let edited = entry.case.reference().apply(&arm.start.source)?;
        let reason = match differs(&arm.start.source, &entry.noop)? {
            Some(Observation::Broken) => "build_break",
            Some(_) => "baseline_changed",
            None if differs(&edited, &entry.reference)?.is_some() => "reference_rejected",
            None => continue,
        };
        return Ok(Some((arm.id, reason)));
    }
    Ok(None)
}

/// Tasks and weights before and after exclusion, per stratum.
fn coverage(entries: &[Entry], lost: &BTreeSet<&str>) -> Value {
    let mut strata = BTreeMap::<&str, [u64; 4]>::new();
    for case in entries.iter().map(|entry| &entry.case) {
        let kept = u64::from(!lost.contains(&*case.task));
        let row = strata.entry(&case.info.stratum).or_default();
        let add = [1, kept, case.info.weight, kept * case.info.weight];
        row.iter_mut().zip(add).for_each(|(sum, n)| *sum += n);
    }
    let rows = strata
        .into_iter()
        .map(|(stratum, [tasks, kept, weight, kept_weight])| {
            json!({"stratum":stratum,"tasks":tasks,"kept_tasks":kept,"weight":weight,
            "kept_weight":kept_weight})
        });
    rows.collect()
}

/// A directory name is reserved for output at any depth, except where
/// project files or case authors already use that particular directory.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedDirs {
    names: BTreeSet<String>,
    source_dirs: BTreeSet<String>,
}

impl GeneratedDirs {
    fn for_suite(suite: &Suite, detailed: bool) -> Self {
        let names = [
            ".cache",
            ".dart_tool",
            ".mypy_cache",
            ".pytest_cache",
            ".venv",
            "__pycache__",
            "build",
            "dist",
            "node_modules",
            "target",
            "venv",
        ];
        let mut policy = Self {
            names: names.map(String::from).into(),
            source_dirs: BTreeSet::new(),
        };
        if detailed {
            policy.names.extend(
                [
                    ".git",
                    ".gradle",
                    ".hypothesis",
                    ".next",
                    ".nox",
                    ".nuxt",
                    ".parcel-cache",
                    ".ruff_cache",
                    ".svelte-kit",
                    ".tox",
                    ".turbo",
                ]
                .map(String::from),
            );
        }
        // Use the complete project, even for files that no arm will see.
        // Reserve each matching directory on the path. Other caches,
        // including tests/__pycache__ under a protected tests/, are output.
        let project = suite.env.tree.files().keys().map(String::as_str);
        let edits = suite.entries.iter().flat_map(|e| e.case.edited());
        let protected = suite.entries.iter().flat_map(|e| &e.case.protected);
        let rules = protected.map(|path| path.trim_end_matches('/'));
        for path in project.chain(edits).chain(rules) {
            for dir in folders(path).chain([path]) {
                if policy.named(dir) {
                    policy.source_dirs.insert(dir.to_owned());
                }
            }
        }
        policy
    }

    // Both generations of locked-plan-2 have an exact list. Use .git to
    // select which one to rebuild, then check the entire plan digest.
    pub(super) fn detailed(&self) -> bool {
        self.names.contains(".git")
    }

    pub(super) fn named(&self, dir: &str) -> bool {
        let name = dir.rsplit('/').next().unwrap_or_default();
        self.names.contains(name)
    }

    /// Test a project-relative directory, without a trailing slash.
    #[must_use]
    pub fn matches(&self, dir: &str) -> bool {
        self.named(dir) && !self.source_dirs.contains(dir)
    }
}

/// All directories above a file, from the project root down.
pub(super) fn folders(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(end, _)| &path[..end])
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Format {
    #[serde(rename = "locked-plan-1")]
    Legacy,
    #[serde(rename = "locked-plan-2")]
    Current,
    #[serde(rename = "locked-plan-3")]
    Subscription,
}

/// What a plan adds to its suite, and everything the driver saw during preflight.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: Format,
    #[serde(skip_serializing_if = "Option::is_none")]
    generated_dirs: Option<GeneratedDirs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activity_rules_digest: Option<String>,
    suite_digest: String,
    components: Value,
    request: Request,
    calls: Vec<Call>,
}

impl Suite {
    /// Apply the profiles and keep the tasks that work in every arm. A person reviews
    /// the draft and confirms its digest before anything can be scheduled.
    pub fn propose(
        &self,
        components: &[u8],
        request: Request,
        driver: &mut dyn Driver,
    ) -> Result<Draft> {
        let format = match &request.config.subscription {
            // Only plans of earlier versions can be without it.
            Some(route) if route.provider_wait_seconds.is_none() => {
                return Err(Refusal::Config("provider_wait_seconds"));
            }
            Some(_) => Format::Subscription,
            None => Format::Current,
        };
        self.propose_as(
            components,
            request,
            driver,
            format,
            true,
            Some(&super::activity::rules_digest()),
        )
    }

    /// What each arm would start with. This refuses everything that a proposal
    /// can refuse without a driver, so that nobody waits for builds first.
    pub fn starts(&self, components: &[u8], request: &Request) -> Result<Vec<Start>> {
        let (_, arms) = self.arms(components, request)?;
        Ok(arms.into_iter().map(|arm| arm.start).collect())
    }

    fn arms(&self, components: &[u8], request: &Request) -> Result<(Components, Vec<Arm>)> {
        let profiles = request.check()?;
        let components = Components::decode(components, &self.env.tree)?;
        // The worker gets the name of the model along with its task.
        let route = request.config.subscription.as_ref();
        let asked = route.and_then(|route| route.model.as_deref());
        let models = [request.expected.model_id.as_deref(), asked];
        let models = models.into_iter().flatten();
        let models = models.map(|name| ("expected.model_id", name.as_bytes()));
        if let Some(path) = leak(&self.markers, components.home().chain(models)) {
            return Err(Refusal::Leak(path));
        }
        let arms = select(&components, &self.env.tree, &profiles, request.portable)?;
        if (self.entries.len() * arms.len()) as u64 * request.config.repetitions > MAX_CELLS {
            return Err(Refusal::Limit("cells"));
        }
        Ok((components, arms))
    }

    fn propose_as(
        &self,
        components: &[u8],
        request: Request,
        driver: &mut dyn Driver,
        format: Format,
        detailed: bool,
        pin: Option<&str>,
    ) -> Result<Draft> {
        let identity = &self.env.identity;
        let mut session = Session::new(driver, identity, vec![], Objects::default())?;
        let route = request.config.subscription.as_ref();
        if matches!(format, Format::Subscription) != route.is_some()
            || route.is_some() && (!detailed || pin.is_none())
        {
            return Err(Refusal::Format("plan"));
        }
        let (components, arms) = self.arms(components, &request)?;
        let (config, repetitions) = (&request.config, request.config.repetitions);
        let profiles = config.profiles.iter().copied().collect();
        let managed = components.managed(&profiles);
        let lacking = |path: &str| managed.iter().any(|rule| covers(rule, path));
        let mut excluded = Vec::new();
        for entry in &self.entries {
            let found = if entry.case.edited().any(lacking) {
                Some((None, "managed_path"))
            } else {
                let found = unfit(entry, &self.env.tree, &arms, &mut session, self.seed)?;
                found.map(|(arm, reason)| (Some(arm.to_owned()), reason))
            };
            excluded.extend(found.map(|(arm_id, reason)| Exclusion {
                task_id: entry.case.task.to_string(),
                arm_id,
                reason,
            }));
        }
        let lost: BTreeSet<_> = excluded.iter().map(|e| &*e.task_id).collect();
        if lost.len() == self.entries.len() {
            return Err(Refusal::NoContrast(excluded));
        }
        let cases = self.entries.iter().map(|entry| &entry.case);
        let kept: Vec<_> = cases.filter(|case| !lost.contains(&*case.task)).collect();
        let names: Vec<_> = kept.iter().map(|case| &*case.task).collect();
        let lanes: Vec<_> = arms.iter().map(|arm| arm.id).collect();
        let schedule = order(request.seed, &names, &lanes, repetitions);
        let tasks = kept.iter().map(|case| {
            json!({"task_id":case.task,"family_id":case.info.family_id,
                "stratum":case.info.stratum,"episode_id":null,"step_index":null,
                "weight":case.info.weight,"category":case.info.category,"origin":"authored"})
        });

        let Session {
            calls, mut objects, ..
        } = session;
        let activity_rules_digest = pin
            .map(|id| super::activity::Rules::pinned(id).map(|rules| objects.keep(&json!(rules))))
            .transpose()?;
        let index = Index {
            activity_rules_digest,
            format,
            generated_dirs: match format {
                Format::Legacy => None,
                Format::Current | Format::Subscription => {
                    Some(GeneratedDirs::for_suite(self, detailed))
                }
            },
            suite_digest: self.digest().into(),
            components: components.document.clone(),
            request: request.clone(),
            calls,
        };
        let policy_format = if route.is_some() {
            "plan-policy-2"
        } else {
            "plan-policy-1"
        };
        let max_retries = route.map_or(0, |r| r.max_retries);
        let [resource, isolation] = self.env.place();
        let mut policy = json!({"format":policy_format,"approvals":[],"config":config,
            "portable":request.portable,"order":"order-1","seed":request.seed,
            "timeout":"equal_deadline","holdout":null,"max_retries":max_retries,"resource":resource,
            "matched_blockers":request.expected.unknown(components.unknown()),
            "index_digest":objects.keep(&json!(index))});
        if let Some(route) = route {
            let attempts = schedule.len() as u64 * (1 + max_retries);
            policy["max_attempts"] = json!(attempts);
            policy["max_calls"] = json!(attempts * route.calls_per_attempt);
        }
        let preflight = json!({"format":"preflight-1","driver_digest":self.env.identity,
            "seed":self.seed,"excluded":excluded,"coverage":coverage(&self.entries, &lost)});
        let workflow = objects.keep(&json!({"format":"workflow-1","workflow":"solo"}));
        let [policy_digest, preflight_digest] = [&policy, &preflight].map(|d| objects.keep(d));
        let mut inputs = vec![
            policy_digest.clone(),
            field(&policy, "index_digest").into(),
            preflight_digest.clone(),
            workflow.clone(),
        ];
        inputs.extend(index.activity_rules_digest.iter().cloned());
        let mut records = Vec::new();
        let mut profiles = Vec::new();
        for arm in &arms {
            let document = components.describe(arm.id, arm.profile, &arm.start);
            let digest = objects.keep(&document);
            let (profile, treatment) = match arm.id {
                "portable_current" => ("ablation", "other"),
                standard => (standard, "none"),
            };
            records.push(
                json!({"arm_id":arm.id,"profile":profile,"treatment":treatment,
                "expected":request.expected,"profile_digest":digest,"workflow_digest":workflow,
                "isolation":isolation}),
            );
            profiles.push(document);
            inputs.push(digest);
        }
        // Current is the question. Bare answers it only when current is absent.
        let treatment = lanes.iter().rfind(|arm| **arm != "ordinary");
        let (protocol, reducer) = if route.is_some() {
            (SUBSCRIPTION, Reducer::Subscription.id())
        } else {
            ("1.0", Reducer::Paired.id())
        };
        let plan = json!({"kind":"plan","schema_version":protocol,"plan_id":request.stamp.id("plan"),
            "suite_id":self.env.stamp.id("suite"),"protocol":protocol,"reducer":reducer,
            "design":"tasks","purpose":"pilot",
            "primary":{"baseline":"ordinary","treatment":treatment},
            "arms":records,"tasks":tasks.collect::<Vec<_>>(),"repetitions":repetitions,
            "schedule":schedule,"budget":"deadline","cell_limit":1000 * config.timeout_seconds,
            "global_usd_micros":config.max_spend_usd_micros,"timeout_seconds":config.timeout_seconds,
            "max_workers":config.max_workers,"max_retries":max_retries,
            "fail_on_new_regression":config.fail_on_new_regression,
            "policy_digest":policy_digest,"preflight_digest":preflight_digest});
        let inputs: Vec<_> = inputs.iter().map(String::as_str).collect();
        let [primary, tasks] = ["primary", "tasks"].map(|field| plan[field].clone());
        let digest = objects.record(&request.stamp, plan, &[self.digest()], &inputs);
        objects.readable()?;
        Ok(Draft {
            review: json!({"plan_digest":digest,"suite_digest":self.digest(),
                "stamp":request.stamp,"expected":request.expected,"primary":primary,
                "tasks":tasks,"cells":schedule.len(),"policy":policy,"preflight":preflight,
                "generated_dirs":index.generated_dirs,
                "activity_rules_digest":index.activity_rules_digest,
                "profiles":profiles,"rejected":self.rejected()}),
            starts: arms.into_iter().map(|arm| (arm.id, arm.start)).collect(),
            suite: self.clone(),
            managed,
            index,
            excluded,
            schedule,
            objects,
            digest,
        })
    }
}

/// A complete proposal. It cannot be scheduled before it is confirmed.
pub struct Draft {
    pub(super) suite: Suite,
    /// Files and folders of the project that some arm lacks.
    pub(super) managed: Vec<String>,
    index: Index,
    starts: BTreeMap<&'static str, Start>,
    excluded: Vec<Exclusion>,
    schedule: Vec<Cell>,
    review: Value,
    pub(super) objects: Objects,
    digest: String,
}

impl Draft {
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    #[must_use]
    pub fn suite_digest(&self) -> &str {
        self.suite.digest()
    }
    /// What a person has to see before confirming the digest: the comparison,
    /// the requested agent, settings, open questions, lost coverage and the
    /// treatment of every component.
    #[must_use]
    pub fn review(&self) -> &Value {
        &self.review
    }
    #[must_use]
    pub fn excluded(&self) -> &[Exclusion] {
        &self.excluded
    }
    /// Which place a run would begin with. The whole schedule needs a
    /// confirmed digest.
    #[must_use]
    pub fn first(&self) -> Option<&Cell> {
        self.schedule.first()
    }
    /// What each arm starts with. A worker that cannot use one of them must
    /// not get this plan.
    pub fn starts(&self) -> impl Iterator<Item = &Start> {
        self.starts.values()
    }
    /// `confirmed` is the digest that a person approved.
    pub fn lock(self, confirmed: &str) -> Result<Locked> {
        let config = &self.index.request.config;
        let longest = MAX_LEASE_SECONDS - TRIAL_GRACE_SECONDS - config.wait_seconds();
        if config.timeout_seconds > longest {
            return Err(Refusal::Config("timeout_seconds"));
        }
        if config.max_workers != 1 {
            return Err(Refusal::Config("max_workers"));
        }
        self.confirm(confirmed)
    }

    // Replay still verifies the original contract and digest, even for
    // settings that the current runner cannot promise for a new plan.
    fn confirm(self, confirmed: &str) -> Result<Locked> {
        if confirmed == self.digest {
            Ok(Locked { draft: self })
        } else {
            Err(Refusal::Mismatch)
        }
    }
}

/// A confirmed plan with every record behind it. Only this can be scheduled.
pub struct Locked {
    draft: Draft,
}

impl Locked {
    #[must_use]
    pub fn draft(&self) -> &Draft {
        &self.draft
    }
    /// Every task × arm × repetition exactly once, in dispatch order.
    #[must_use]
    pub fn schedule(&self) -> &[Cell] {
        &self.draft.schedule
    }
    #[must_use]
    pub fn start(&self, arm: &str) -> Option<&Start> {
        self.draft.starts.get(arm)
    }
    /// Shared by all arms. Legacy plans capture the whole tree.
    #[must_use]
    pub fn generated_dirs(&self) -> Option<&GeneratedDirs> {
        self.draft.index.generated_dirs.as_ref()
    }
    /// Absent on plans locked before recording became available.
    #[must_use]
    pub fn activity_rules_digest(&self) -> Option<&str> {
        self.draft.index.activity_rules_digest.as_deref()
    }
    pub(super) fn stamp(&self) -> &Stamp {
        &self.draft.index.request.stamp
    }
    #[must_use]
    pub fn subscription(&self) -> Option<&Subscription> {
        self.draft.index.request.config.subscription.as_ref()
    }
    #[must_use]
    pub fn reducer(&self) -> Reducer {
        if self.subscription().is_some() {
            Reducer::Subscription
        } else {
            Reducer::Paired
        }
    }
    #[must_use]
    pub fn expected(&self) -> &Identity {
        &self.draft.index.request.expected
    }
    /// Every trial gets the same time.
    #[must_use]
    pub fn timeout_seconds(&self) -> u64 {
        self.draft.index.request.config.timeout_seconds
    }
    /// How long a trial can take at most, with the time that it gets back for
    /// waiting. Sandbox and approval have to last that long.
    #[must_use]
    pub fn longest_seconds(&self) -> u64 {
        self.timeout_seconds() + self.draft.index.request.config.wait_seconds()
    }
    /// How much of this waiting time a trial gets back.
    #[must_use]
    pub fn given_back_ms(&self, waited_ms: u64) -> u64 {
        waited_ms.min(1000 * self.draft.index.request.config.wait_seconds())
    }
    /// Whether running out of time after such a wait says nothing about the
    /// worker, because it did not have its full time for the work.
    #[must_use]
    pub fn excuses(&self, waited_ms: u64) -> bool {
        waited_ms > self.given_back_ms(waited_ms)
    }
    #[must_use]
    pub fn prompt(&self, task: &str) -> Option<&str> {
        let mut entries = self.draft.suite.entries.iter();
        let entry = entries.find(|entry| *entry.case.task == *task)?;
        Some(&entry.case.prompt)
    }
    /// Whether this contains a grader marker, so that no worker may see it.
    #[must_use]
    pub fn leaks(&self, bytes: &[u8]) -> bool {
        let one = [("", bytes)].into_iter();
        leak(&self.draft.suite.markers, one).is_some()
    }
    /// Every record behind the plan and its suite, and everything `reopen` needs.
    #[must_use]
    pub fn objects(&self) -> Objects {
        self.draft.suite.objects().clone().with(&self.draft.objects)
    }

    /// Build a plan again from stored objects. `confirmed` is trusted. The
    /// objects are not, and neither is any conclusion recorded in them.
    pub fn reopen(
        confirmed: &str,
        mut object: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        let plan = fetch(confirmed, &mut object)?;
        let policy = fetch(field(&plan, "policy_digest"), &mut object)?;
        let index = fetch(field(&policy, "index_digest"), &mut object)?;
        let index: Index = strict::typed(&index, "plan")?;
        if matches!(index.format, Format::Legacy) == index.generated_dirs.is_some() {
            return Err(Refusal::Format("plan"));
        }
        if index.activity_rules_digest.is_some()
            && !index
                .generated_dirs
                .as_ref()
                .is_some_and(GeneratedDirs::detailed)
        {
            return Err(Refusal::Mismatch);
        }
        let suite = Suite::reopen(&index.suite_digest, &mut object)?;
        let mut replay = Replay::load(&suite.env.identity, &index.calls, false, &mut object)?;
        let stamp = index.request.stamp.clone();
        let draft = index.propose(&suite, stamp, &mut replay)?;
        let plan = if matches!(index.format, Format::Subscription) {
            draft.lock(confirmed)?
        } else {
            draft.confirm(confirmed)?
        };
        plan.draft.objects.stored(&mut object)?;
        Ok(plan)
    }

    /// Repeat every control and every preflight with another driver. Returns
    /// a draft with the new evidence, which needs its own confirmation. `stamp`
    /// names its records. A different decision about any case or task is
    /// refused.
    pub fn recheck(&self, stamp: Stamp, driver: &mut dyn Driver) -> Result<Draft> {
        if stamp.namespace == self.draft.index.request.stamp.namespace {
            return Err(Refusal::Config("namespace"));
        }
        let suite = self.draft.suite.recheck(stamp.clone(), driver)?;
        let again = self.draft.index.propose(&suite, stamp, driver);
        let excluded = match &again {
            Ok(draft) => &draft.excluded,
            Err(Refusal::NoContrast(excluded)) => excluded,
            Err(_) => return again,
        };
        let decisions = |excluded: &[Exclusion]| {
            let why = |e: &Exclusion| (e.arm_id.clone(), e.reason);
            let rows = excluded.iter();
            rows.map(|e| (e.task_id.clone(), why(e))).collect()
        };
        agree(&decisions(&self.draft.excluded), &decisions(excluded))?;
        again
    }
}

impl Index {
    fn propose(&self, suite: &Suite, stamp: Stamp, driver: &mut dyn Driver) -> Result<Draft> {
        let components = self.components.to_string();
        let request = Request {
            stamp,
            ..self.request.clone()
        };
        let detailed = self
            .generated_dirs
            .as_ref()
            .is_some_and(GeneratedDirs::detailed);
        suite.propose_as(
            components.as_bytes(),
            request,
            driver,
            self.format,
            detailed,
            self.activity_rules_digest.as_deref(),
        )
    }
}

/// The portable example as written before output capture. Its digest also
/// pins the exact policy, manifest inputs and preflight of that build.
#[cfg(any(test, feature = "fixture-tests"))]
#[must_use]
pub fn legacy_plan() -> Locked {
    old_example(
        Format::Legacy,
        false,
        "a8bb9f98f5605a093584ee8a5623777d11422849b4209225dea26611b9c5347f",
    )
}

/// Reopen the first locked-plan-2 example, which counted only total files and bytes.
#[cfg(any(test, feature = "fixture-tests"))]
#[must_use]
pub fn totals_plan() -> Locked {
    old_example(
        Format::Current,
        false,
        "dfc9d25e9d5095289e3b1d1ea0a5fdc00124732e19fc06a36a87530a83cf64ef",
    )
}

#[cfg(any(test, feature = "fixture-tests"))]
pub(super) fn unpinned() -> Locked {
    old_example(
        Format::Current,
        true,
        "b81357d0fcb0e2c95e47e7a11987a15e4275233623b3b0d7c06c185715b25185",
    )
}

#[cfg(any(test, feature = "fixture-tests"))]
fn old_example(format: Format, detailed: bool, digest: &str) -> Locked {
    use super::fixture::{Fixture, Parcel, request};
    let fixture = Fixture::load();
    let mut request = request();
    request.config.repetitions = 3;
    let suite = fixture.suite(&mut Parcel).unwrap();
    let components = fixture.0["components"].to_string();
    let draft = suite
        .propose_as(
            components.as_bytes(),
            request,
            &mut Parcel,
            format,
            detailed,
            None,
        )
        .unwrap();
    let objects = draft.lock(digest).unwrap().objects();
    Locked::reopen(digest, |id| Some(objects.get(id)?.to_vec())).unwrap()
}

/// The subscription example with the first activity rules.
#[cfg(test)]
pub(super) fn first_subscription() -> Locked {
    use super::{activity::original_digest, fixture::subscription_request};
    without_provider_wait(subscription_request(), &original_digest())
}

/// What earlier versions have locked for this request. They did not know that
/// waiting for the provider can move the deadline of an attempt.
#[cfg(any(test, feature = "fixture-tests"))]
pub(super) fn without_provider_wait(mut request: Request, rules: &str) -> Locked {
    use super::fixture::{Fixture, Parcel};
    let route = request.config.subscription.as_mut().unwrap();
    route.provider_wait_seconds = None;
    let fixture = Fixture::load();
    let components = fixture.0["components"].to_string();
    let suite = fixture.suite(&mut Parcel).unwrap();
    let draft = suite.propose_as(
        components.as_bytes(),
        request,
        &mut Parcel,
        Format::Subscription,
        true,
        Some(rules),
    );
    let digest = draft.as_ref().unwrap().digest().to_owned();
    let objects = draft.unwrap().lock(&digest).unwrap().objects();
    Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec())).unwrap()
}

#[cfg(test)]
#[test]
fn a_new_rule_set_does_not_reinterpret_an_old_plan_or_attempt() {
    use super::{
        activity::{self, Activity, Group, Reading},
        fixture::{Fixture, Parcel, request},
        hash,
    };
    let fixture = Fixture::load();
    let suite = fixture.suite(&mut Parcel).unwrap();
    let components = fixture.0["components"].to_string();
    let propose = |format, detailed, pin| {
        let mut settings = request();
        settings.config.repetitions = 3;
        suite
            .propose_as(
                components.as_bytes(),
                settings,
                &mut Parcel,
                format,
                detailed,
                pin,
            )
            .unwrap()
    };
    let old = unpinned();
    assert_eq!(old.activity_rules_digest(), None);
    assert!(old.draft().review()["activity_rules_digest"].is_null());
    let first = activity::original_digest();
    let second = activity::rules_digest();
    let mut cases: Value = serde_json::from_str(include_str!("activity/examples.json")).unwrap();
    let case = &mut cases[23];
    case["report"]["commands"][0]["steps"] = json!(["pwd"]);
    let attempt = "a".repeat(64);
    for (pin, other, group) in [
        (&first, &second, Group::Unknown),
        (&second, &first, Group::OtherTools),
    ] {
        let draft = propose(Format::Current, true, Some(pin));
        let id = draft.digest().to_owned();
        assert_eq!(draft.review()["activity_rules_digest"], *pin);
        let blobs = draft.lock(&id).unwrap().objects();
        assert_eq!(hash(blobs.get(pin).unwrap()), *pin);
        let plan = Locked::reopen(&id, |key| Some(blobs.get(key)?.to_vec())).unwrap();
        assert_eq!(plan.activity_rules_digest(), Some(pin.as_str()));
        assert!(
            Locked::reopen(&id, |key| if key == pin {
                None
            } else {
                Some(blobs.get(key)?.to_vec())
            })
            .is_err()
        );
        let observed: Reading<_> = serde_json::from_value(case["observed"].clone()).unwrap();
        let activity = Activity::record_pinned(
            attempt.clone().try_into().unwrap(),
            observed,
            Some(case["report"].to_string().as_bytes()),
            plan.activity_rules_digest().unwrap(),
        )
        .unwrap();
        let bytes = activity.bytes();
        let read = |rules| Activity::reopen(&bytes, &hash(&bytes), &attempt, rules);
        assert_eq!(read(pin).unwrap().commands().unwrap()[0].group, group);
        assert!(read(other).is_err());
    }
    for format in [Format::Current, Format::Legacy] {
        let draft = propose(format, false, Some(&first));
        let id = draft.digest().to_owned();
        let blobs = draft.lock(&id).unwrap().objects();
        assert!(matches!(
            Locked::reopen(&id, |key| Some(blobs.get(key)?.to_vec())),
            Err(Refusal::Mismatch)
        ));
    }
}

#[cfg(test)]
mod subscriptions {
    use super::*;
    use crate::suite::fixture::{Fixture, Parcel, request, subscription_request};

    #[test]
    fn subscription_requires_a_declaration_and_bounded_controls() {
        let fixture = Fixture::load();
        let propose = |req| fixture.propose(req, &mut Parcel);
        let mut old = request();
        old.config.max_spend_usd_micros = None;
        assert!(propose(old).is_err());
        let reject = |change: fn(&mut Request)| {
            let mut r = subscription_request();
            change(&mut r);
            assert!(propose(r).is_err());
        };
        reject(|r| r.config.config_version = "1.0".into());
        reject(|r| r.config.max_spend_usd_micros = Some(0));
        reject(|r| r.config.max_spend_usd_micros = Some(1));
        reject(|r| r.config.subscription = None);
        reject(|r| r.config.subscription.as_mut().unwrap().calls_per_attempt = 0);
        reject(|r| r.config.subscription.as_mut().unwrap().calls_per_attempt = 10_001);
        reject(|r| r.config.subscription.as_mut().unwrap().max_retries = 2);
        reject(|r| r.expected.model_id = None);
        reject(|r| r.expected.harness_id = None);
        let mut r = subscription_request();
        r.config.subscription.as_mut().unwrap().max_retries = 0;
        let draft = propose(r).unwrap();
        assert_eq!(
            draft.review()["policy"]["max_attempts"],
            draft.schedule.len()
        );
    }

    #[test]
    fn subscription_plan_pins_scope_without_giving_approval() {
        let fixture = Fixture::load();
        let request = subscription_request();
        let propose = |req| fixture.propose(req, &mut Parcel).unwrap();
        let draft = propose(request.clone());
        let digest = draft.digest().to_owned();
        let first = draft.first().cloned();
        let policy = &draft.review()["policy"];
        assert_eq!(policy["format"], "plan-policy-2");
        assert_eq!(policy["approvals"], json!([]));
        assert_eq!(policy["max_attempts"], 2 * draft.schedule.len());
        assert_eq!(policy["max_calls"], 6 * draft.schedule.len());
        assert_eq!(policy["config"]["max_spend_usd_micros"], Value::Null);
        let locked = draft.lock(&digest).unwrap();
        assert_eq!(locked.schedule().first(), first.as_ref());
        let objects = locked.objects();
        let record = fetch(&digest, &mut |id| Some(objects.get(id)?.to_vec())).unwrap();
        assert_eq!(record["schema_version"], SUBSCRIPTION);
        assert_eq!(record["protocol"], SUBSCRIPTION);
        assert_eq!(record["reducer"], "paired-subscription-1");
        assert_eq!(locked.reducer().id(), record["reducer"]);
        assert_eq!(record.get("global_usd_micros"), Some(&Value::Null));
        assert_eq!(record["max_retries"], 1);
        let restored = Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec())).unwrap();
        assert_eq!(
            restored.subscription(),
            request.config.subscription.as_ref()
        );
        assert_eq!(restored.expected(), &request.expected);
        assert_eq!(
            restored.activity_rules_digest(),
            Some(super::super::activity::rules_digest().as_str())
        );
        assert!(restored.generated_dirs().unwrap().detailed());
        assert!(restored.objects() == objects);
        for field in [
            "account_digest",
            "provider_digest",
            "destination_digest",
            "harness_build_digest",
            "settings_digest",
        ] {
            let mut changed = json!(request);
            changed["config"]["subscription"][field] = json!("e".repeat(64));
            let different = propose(strict::typed(&changed, "request").unwrap());
            assert_ne!(different.digest(), digest);
            assert!(different.lock(&digest).is_err());
        }
    }

    #[test]
    fn the_exact_name_of_a_model_is_part_of_the_plan() {
        let fixture = Fixture::load();
        let propose = |name: &str| {
            let mut request = subscription_request();
            let route = request.config.subscription.as_mut().unwrap();
            route.model = Some(name.into());
            fixture.propose(request, &mut Parcel)
        };
        let digests: BTreeSet<_> = ["vendor/Model-5", "vendor-model-5"]
            .map(|name| propose(name).unwrap().digest().to_owned())
            .into();
        assert_eq!(digests.len(), 2);
        assert!(propose(&"m".repeat(128)).is_ok());
        for name in ["", "two words", "modèle", &"m".repeat(129)] {
            let refused = propose(name).err();
            assert_eq!(refused, Some(Refusal::Config("model name")), "{name}");
        }
    }

    /// Not every model has levels, and nobody may invent one.
    #[test]
    fn subscription_effort_can_be_left_to_the_provider() {
        let fixture = Fixture::load();
        let mut request = subscription_request();
        let blocked = |request: &Request| {
            let draft = fixture.propose(request.clone(), &mut Parcel).unwrap();
            let blockers = draft.review()["policy"]["matched_blockers"].to_string();
            let digest = draft.digest().to_owned();
            let objects = draft.lock(&digest).unwrap().objects();
            let again = Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec())).unwrap();
            assert_eq!(again.expected().effort, request.expected.effort);
            blockers.contains("expected.effort")
        };
        assert!(!blocked(&request));
        request.expected.effort = None;
        assert!(blocked(&request));
        let mut changed = json!(request);
        assert!(strict::typed::<Request>(&changed, "request").is_ok());
        for effort in [json!(""), json!("High"), json!(3)] {
            changed["expected"]["effort"] = effort;
            assert!(strict::typed::<Request>(&changed, "request").is_err());
        }
    }

    #[test]
    fn subscription_cannot_be_replayed_with_old_or_missing_pins() {
        let fixture = Fixture::load();
        let suite = fixture.suite(&mut Parcel).unwrap();
        let components = fixture.0["components"].to_string();
        let propose = |format, detailed, pin| {
            suite.propose_as(
                components.as_bytes(),
                subscription_request(),
                &mut Parcel,
                format,
                detailed,
                pin,
            )
        };
        let pin = super::super::activity::rules_digest();
        assert!(propose(Format::Current, true, Some(&pin)).is_err());
        assert!(propose(Format::Subscription, false, Some(&pin)).is_err());
        assert!(propose(Format::Subscription, true, None).is_err());
        let mut invalid = subscription_request();
        invalid.config.max_workers = 2;
        let draft = fixture.propose(invalid, &mut Parcel).unwrap();
        let id = draft.digest();
        let objects = draft.suite.objects().clone().with(&draft.objects);
        assert!(Locked::reopen(id, |id| Some(objects.get(id)?.to_vec())).is_err());
    }
}
