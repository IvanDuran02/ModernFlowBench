//! Private, offline reports. The only input is a locked grade journal.
//! Do not serialize raw records, project names, check IDs or worker output.
mod compare;
mod limits;
mod render;
mod subscription;

use crate::{
    preset::Preset,
    trial::{Result, grading::Grades},
};
use compare::Arm;
use limits::{Limited, Reached};
use modernflowbench_core::{
    Outcome,
    score::{Observation, Reducer},
    suite::{
        CellRecord, End, Grade, Locked, Outside, Refusal, Sha, Trial,
        activity::{Activity, Reading, Summary},
    },
};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use subscription::{Agent, Provider, Tokens, Usage};

#[derive(Serialize)]
pub struct Report {
    format: &'static str,
    reducer: &'static str,
    run_id: String,
    plan_digest: String,
    sealed: bool,
    regrade: Option<Sha>,
    secondary: bool,
    basis: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<Agent>,
    /// In this comparison. One alone cannot show a difference between arms.
    #[serde(skip_serializing_if = "Option::is_none")]
    tasks: Option<usize>,
    evaluation_exit_code: u8,
    /// Signs that the system of this computer changed during the run, in order.
    /// Nobody looked for them in a run of an earlier version.
    system_changes: Option<Vec<Change>>,
    system_changes_reason: Option<&'static str>,
    #[serde(skip)]
    incomplete_reason: Option<&'static str>,
    arms: [Arm; 2],
    delta_ppm: Option<i64>,
    lower_ppm: i64,
    upper_ppm: i64,
    paired_tasks: usize,
    paired_rounds: usize,
    reported_rounds: usize,
    places: Vec<Place>,
    // The analytical JSON is a two-arm comparison. The gate, text, HTML
    // and JUnit always cover the entire dispatch schedule.
    #[serde(skip)]
    others: Vec<Place>,
    #[serde(skip)]
    other: Option<Usage>,
}

/// Where somebody noticed another state of the system than before. Its kernel
/// stays out of every report, because somebody can have chosen that name.
#[derive(Serialize)]
struct Change {
    position: usize,
    /// An agent at this place had already started, so it may have seen both
    /// states. Otherwise an attempt there came next, which can be the second.
    during_attempt: bool,
}

impl Change {
    fn all(store: &Grades<'_>) -> Result<Option<Vec<Self>>> {
        let signs = store.computers()?.map(|states| {
            // The first state is the one from the start.
            let later = states.into_iter().skip(1);
            later.map(|state| Self {
                position: state.cell + 1,
                during_attempt: state.attempt.is_some(),
            })
        });
        Ok(signs.map(Iterator::collect))
    }
}

#[derive(Serialize)]
struct Place {
    position: usize,
    task: usize,
    weight: u64,
    round: u64,
    arm: String,
    status: String,
    reason: String,
    regression: String,
    drift: String,
    elapsed: Time,
    cost_usd_micros: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens: Option<Tokens>,
    /// The run can still grade this place again.
    #[serde(skip_serializing_if = "Option::is_none")]
    provisional: Option<bool>,
    attempts: Vec<Attempt>,
}

/// What other programs on the computer did to the grades of an attempt. Nobody
/// sees it while the run is open.
#[derive(Serialize)]
struct Grading {
    /// The first one and its repeats.
    grades: usize,
    /// What they used up during the last one.
    disturbed_by: Option<&'static str>,
}

/// The same for an arm, in attempts.
#[derive(Serialize)]
struct Disturbed {
    graded_again: usize,
    without_verdict: usize,
}

impl Disturbed {
    /// `None` if nobody may know it.
    fn new<'a>(places: impl Iterator<Item = &'a Place>) -> Option<Self> {
        let attempts = places.flat_map(|place| &place.attempts);
        let grading: Vec<_> = attempts.filter_map(|a| a.grading.as_ref()).collect();
        let count = |what: fn(&Grading) -> bool| grading.iter().filter(|g| what(g)).count();
        (!grading.is_empty()).then(|| Self {
            graded_again: count(|g| g.grades > 1),
            without_verdict: count(|g| g.disturbed_by.is_some()),
        })
    }
}

#[derive(Serialize)]
struct Attempt {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Provider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grading: Option<Grading>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limits: Option<Reached>,
    end: End,
    operations: usize,
    build: Option<bool>,
    completion_ppm: Option<u64>,
    checks: Vec<Check>,
    cargo_manifests: Option<Vec<usize>>,
    cargo_manifests_reason: &'static str,
    activity: Option<ActivityView>,
    activity_reason: Option<&'static str>,
}

#[derive(Serialize)]
struct Check {
    result: String,
    assurance: String,
}

#[derive(Serialize)]
struct ActivityView {
    source: &'static str,
    first_check_paused_ms: Option<u64>,
    cpu_ms: Reading<u64>,
    peak_memory_bytes: Reading<u64>,
    #[serde(flatten)]
    summary: Summary,
}

impl From<Activity> for ActivityView {
    fn from(activity: Activity) -> Self {
        let summary = activity.summary();
        let observed = activity.observed().get();
        let first = summary.checks.get().and_then(|c| c.first_check_ms.get());
        let first_check_paused_ms = first.ok().and_then(|&end| {
            Some(
                observed
                    .ok()?
                    .pauses
                    .iter()
                    .map(|&[a, b]| b.min(end).saturating_sub(a))
                    .sum(),
            )
        });
        let source = if activity.missing_end_from_ms().is_some() {
            "partial"
        } else if summary.checks.get().is_ok() {
            "reported"
        } else {
            "observed"
        };
        Self {
            source,
            first_check_paused_ms,
            cpu_ms: observed
                .map(|o| o.cpu_ms.clone())
                .unwrap_or_else(Reading::missing),
            peak_memory_bytes: observed
                .map(|o| o.peak_memory_bytes.clone())
                .unwrap_or_else(Reading::missing),
            summary,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Time {
    ms: Option<u64>,
    reason: Option<&'static str>,
    paused_ms: Option<u64>,
    pause_reason: Option<&'static str>,
}

impl Time {
    fn new(ms: Option<u64>, paused_ms: Option<u64>, pause_reason: Option<&'static str>) -> Self {
        Self {
            ms,
            reason: match ms {
                Some(_) => None,
                None => pause_reason.or(Some("missing")),
            },
            paused_ms,
            pause_reason,
        }
    }

    fn cell(cell: &CellRecord) -> Self {
        let ms = cell.record()["usage"]["duration_ms"]["value"].as_u64();
        Self::new(ms, cell.paused_ms(), cell.pause_reason())
    }
}

fn text(value: &Value) -> Result<String> {
    Ok(value.as_str().ok_or(Refusal::Mismatch)?.to_owned())
}

impl Place {
    fn observation(&self) -> Observation {
        let outcome = match self.status.as_str() {
            "pass" => Outcome::Pass,
            "fail" => Outcome::Fail,
            "invalid" => Outcome::Invalid,
            "unrun" | "not_run_yet" => Outcome::Unrun,
            _ => unreachable!("verified outcome"),
        };
        Observation {
            outcome,
            matched: self.drift == "matched",
            cost: self.cost_usd_micros["value"].as_u64(),
            elapsed_ms: self.elapsed.ms,
        }
    }

    fn checks(&self) -> Option<&modernflowbench_core::suite::activity::Checks> {
        self.attempts
            .last()?
            .activity
            .as_ref()?
            .summary
            .checks
            .get()
            .ok()
    }
}

fn details(
    plan: &Locked,
    trial: &Trial,
    grade: &Grade,
    activity: Option<Activity>,
) -> Result<Attempt> {
    let record = grade.record();
    let checks = record["checks"]
        .as_array()
        .ok_or(Refusal::Mismatch)?
        .iter()
        .map(|c| {
            Ok(Check {
                result: text(&c["result"])?,
                assurance: text(&c["assurance"])?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Attempt {
        provider: Provider::new(plan, trial)?,
        grading: None,
        limits: plan
            .subscription()
            .map(|route| Reached::new(route.calls_per_attempt, trial, grade)),
        end: trial.report().end,
        operations: trial.report().operations.len(),
        build: record["build"].as_bool(),
        completion_ppm: record["completion_ppm"].as_u64(),
        checks,
        cargo_manifests: None,
        cargo_manifests_reason: "not_recorded",
        activity_reason: activity.is_none().then_some("not_recorded"),
        activity: activity.map(ActivityView::from),
    })
}

fn tasks_of(places: &[Place]) -> usize {
    places.iter().map(|p| p.task).collect::<BTreeSet<_>>().len()
}

// The original evaluation always covers every arm, even on a regrade.
fn gate(cells: &[CellRecord], required: bool, sealed: bool) -> (u8, Option<&'static str>) {
    let mut incomplete = (!sealed).then_some("the run is still open");
    for cell in cells {
        let outcome = &cell.record()["outcome"];
        if required && outcome["regression"] == "major" {
            return (1, None);
        }
        if outcome["strict_pass"].is_null() {
            incomplete.get_or_insert("a verdict is missing");
        } else if required && outcome["regression"] == "unknown" {
            incomplete.get_or_insert("required regression evidence is missing");
        }
    }
    (if incomplete.is_some() { 3 } else { 0 }, incomplete)
}

/// The code of the evaluation after a run was closed. Its verdicts count the
/// same way with and without repeats.
pub(crate) fn finished(store: &Grades<'_>) -> Result<u8> {
    let view = store.snapshot(None)?;
    let policy = &view.plan.draft().review()["policy"];
    let required = regression_required(policy, view.plan.reducer())?;
    Ok(gate(&view.cells, required, view.sealed).0)
}

/// Whether the plan forbids new regressions. Its policy has to be the one that
/// belongs to its reducer.
fn regression_required(policy: &Value, reducer: Reducer) -> Result<bool> {
    let format = match reducer {
        Reducer::Paired => "plan-policy-1",
        Reducer::Subscription => "plan-policy-2",
    };
    if policy["format"] != format {
        return Err(crate::trial::Error::Version);
    }
    Ok(policy["config"]["fail_on_new_regression"]
        .as_bool()
        .ok_or(Refusal::Mismatch)?)
}

#[test]
fn a_policy_cannot_silently_use_another_reducer() {
    let formats = ["plan-policy-1", "plan-policy-2", "plan-policy-3"];
    for (reducer, own) in [(Reducer::Paired, 0), (Reducer::Subscription, 1)] {
        for (n, format) in formats.iter().enumerate() {
            let policy =
                serde_json::json!({"format":format,"config":{"fail_on_new_regression":true}});
            let found = regression_required(&policy, reducer);
            let expected = (n == own).then_some(true);
            assert_eq!(found, expected.ok_or(crate::trial::Error::Version));
        }
    }
}

impl Report {
    #[must_use]
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    #[must_use]
    pub fn evaluation_exit_code(&self) -> u8 {
        self.evaluation_exit_code
    }

    /// Compare the primary arms, or one other planned arm with ordinary.
    /// Regrades are selected by the digest of their verifier.
    pub fn read(
        store: &Grades<'_>,
        regrade: Option<&Sha>,
        treatment: Option<&str>,
    ) -> Result<Self> {
        Self::derive(store, None, regrade, treatment)
    }

    /// The same for a run through a subscription. [`crate::stages::launch`]
    /// gives the agent that belongs to its plan.
    pub fn read_subscription(
        store: &Grades<'_>,
        agent: &Preset,
        regrade: Option<&Sha>,
        treatment: Option<&str>,
    ) -> Result<Self> {
        Self::derive(store, Some(agent), regrade, treatment)
    }

    fn derive(
        store: &Grades<'_>,
        agent: Option<&Preset>,
        regrade: Option<&Sha>,
        treatment: Option<&str>,
    ) -> Result<Self> {
        let view = store.snapshot(regrade)?;
        let plan = view.plan;
        if agent.is_some() != plan.subscription().is_some() {
            return Err(crate::trial::Error::Version);
        }
        if agent.is_none() && !view.ungraded.is_empty() {
            // The first format cannot mark them.
            return Err(Refusal::Config("not graded yet").into());
        }
        let review = plan.draft().review();
        let baseline = text(&review["primary"]["baseline"])?;
        let primary = text(&review["primary"]["treatment"])?;
        let treatment = treatment.unwrap_or(&primary);
        if treatment == baseline || plan.start(treatment).is_none() {
            return Err(Refusal::Config("treatment").into());
        }
        let required = regression_required(&review["policy"], plan.reducer())?;
        let (evaluation_exit_code, incomplete_reason) = if regrade.is_some() {
            gate(&store.cells(None)?, required, true)
        } else {
            gate(&view.cells, required, view.sealed)
        };
        let tasks: BTreeMap<_, _> = review["tasks"]
            .as_array()
            .ok_or(Refusal::Mismatch)?
            .iter()
            .enumerate()
            .map(|(i, t)| {
                Ok((
                    text(&t["task_id"])?,
                    (i + 1, t["weight"].as_u64().ok_or(Refusal::Mismatch)?),
                ))
            })
            .collect::<Result<_>>()?;
        let mut rows = Vec::new();
        for (index, (place, cell)) in plan.schedule().iter().zip(&view.cells).enumerate() {
            let (task, weight) = tasks[&place.task_id];
            let verdict = &cell.record()["outcome"];
            // Nobody has launched it.
            let pending = !view.sealed && cell.selected().is_none();
            let (mut attempts, mut provisional) = (Vec::new(), false);
            for found in view.attempts(cell)? {
                provisional |= found.provisional;
                let (grades, grade) = (found.grades, &found.grade);
                let mut attempt = details(plan, &found.trial, grade, found.activity)?;
                if agent.is_some() && view.sealed && regrade.is_none() {
                    attempt.grading = Some(Grading {
                        grades,
                        disturbed_by: grade.outside().map(|outside| match outside {
                            Outside::Processors(_) => "processors",
                            Outside::Memory => "memory",
                        }),
                    });
                }
                attempts.push(attempt);
            }
            rows.push(Place {
                position: index + 1,
                task,
                weight,
                round: place.repetition,
                arm: place.arm_id.clone(),
                status: if pending {
                    "not_run_yet".into()
                } else {
                    text(&verdict["status"])?
                },
                reason: if pending {
                    "pending".into()
                } else {
                    text(&verdict["reason"])?
                },
                regression: text(&verdict["regression"])?,
                drift: text(&verdict["drift"])?,
                elapsed: Time::cell(cell),
                cost_usd_micros: cell.record()["usage"]["cost_usd_micros"].clone(),
                tokens: agent.map(|_| Tokens::cell(cell)).transpose()?,
                provisional: agent.map(|_| provisional),
                attempts,
            });
        }
        let (places, others): (Vec<_>, _) = rows
            .into_iter()
            .partition(|p| p.arm == baseline || p.arm == treatment);
        let mut comparison = compare::reduce(&places, [&baseline, treatment])?;
        let usage = |rows: &[Place], arm: &str| {
            let rows = rows.iter().filter(|p| p.arm == arm);
            agent.map(|_| Usage::new(rows)).transpose()
        };
        for arm in &mut comparison.arms {
            arm.provider = usage(&places, &arm.name)?;
            let own = || places.iter().filter(|p| p.arm == arm.name);
            arm.grading = Disturbed::new(own());
            arm.limits = agent.map(|_| Limited::new(own()).unwrap_or_default());
        }
        let other = match others.first() {
            Some(place) => usage(&others, &place.arm)?,
            None => None,
        };
        let system_changes = Change::all(store)?;
        Ok(Self {
            format: match plan.reducer() {
                Reducer::Paired => "private-report-1",
                Reducer::Subscription => "private-report-2",
            },
            reducer: plan.reducer().id(),
            run_id: text(&view.cells[0].record()["run_id"])?,
            plan_digest: plan.draft().digest().to_owned(),
            sealed: view.sealed,
            regrade: regrade.cloned(),
            secondary: treatment != primary,
            basis: text(&view.cells[0].record()["usage"]["basis"])?,
            agent: agent.map(|agent| Agent::new(plan, agent)),
            tasks: agent.map(|_| tasks_of(&places)),
            evaluation_exit_code,
            system_changes_reason: system_changes.is_none().then_some("not_recorded"),
            system_changes,
            incomplete_reason,
            arms: comparison.arms,
            delta_ppm: comparison.score.delta_ppm,
            lower_ppm: comparison.score.lower_ppm,
            upper_ppm: comparison.score.upper_ppm,
            paired_tasks: comparison.paired_tasks,
            paired_rounds: comparison.paired_rounds,
            reported_rounds: comparison.reported_rounds,
            places,
            other,
            others,
        })
    }

    fn schedule(&self) -> Vec<&Place> {
        let mut all: Vec<_> = self.places.iter().chain(&self.others).collect();
        all.sort_unstable_by_key(|p| p.position);
        all
    }
}
