//! Private, offline reports. The only input is a locked grade journal.
//! Do not serialize raw records, project names, check IDs or worker output.
mod compare;
mod render;

use crate::trial::{Result, grading::Grades};
use compare::Arm;
use modernflowbench_core::{
    Outcome,
    score::Observation,
    suite::{
        CellRecord, End, Grade, Refusal, Sha, Trial,
        activity::{Activity, Reading, Summary},
    },
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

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
    evaluation_exit_code: u8,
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
    attempts: Vec<Attempt>,
}

#[derive(Serialize)]
struct Attempt {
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
    fn cell(cell: &CellRecord) -> Self {
        let ms = cell.record()["usage"]["duration_ms"]["value"].as_u64();
        Self {
            ms,
            reason: if ms.is_some() {
                None
            } else {
                cell.pause_reason().or(Some("missing"))
            },
            paused_ms: cell.paused_ms(),
            pause_reason: cell.pause_reason(),
        }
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

fn details(trial: &Trial, grade: &Grade, activity: Option<Activity>) -> Result<Attempt> {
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
    let known = matches!(
        policy["format"].as_str(),
        Some("plan-policy-1" | "plan-policy-2")
    );
    let required = policy["config"]["fail_on_new_regression"].as_bool();
    match required.filter(|_| known) {
        Some(required) => Ok(gate(&view.cells, required, view.sealed).0),
        None => Err(crate::trial::Error::Version),
    }
}

fn regression_required(policy: &Value) -> Result<bool> {
    if policy["format"] != "plan-policy-1" {
        return Err(crate::trial::Error::Version);
    }
    Ok(policy["config"]["fail_on_new_regression"]
        .as_bool()
        .ok_or(Refusal::Mismatch)?)
}

#[test]
fn a_new_policy_cannot_silently_use_the_single_attempt_reducer() {
    let policy =
        serde_json::json!({"format":"plan-policy-2","config":{"fail_on_new_regression":false}});
    assert_eq!(
        regression_required(&policy),
        Err(crate::trial::Error::Version)
    );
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
        let view = store.snapshot(regrade)?;
        let plan = view.plan;
        let review = plan.draft().review();
        let baseline = text(&review["primary"]["baseline"])?;
        let primary = text(&review["primary"]["treatment"])?;
        let treatment = treatment.unwrap_or(&primary);
        if treatment == baseline || plan.start(treatment).is_none() {
            return Err(Refusal::Config("treatment").into());
        }
        let policy = &review["policy"];
        let required = regression_required(policy)?;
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
            let pending = !view.sealed && cell.selected().is_none();
            let mut attempts = Vec::new();
            for (trial, grade, activity) in store.attempts(cell)? {
                attempts.push(details(&trial, &grade, activity)?);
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
                attempts,
            });
        }
        let (places, others): (Vec<_>, _) = rows
            .into_iter()
            .partition(|p| p.arm == baseline || p.arm == treatment);
        let comparison = compare::reduce(&places, [&baseline, treatment])?;
        Ok(Self {
            format: "private-report-1",
            reducer: "paired-1",
            run_id: text(&view.cells[0].record()["run_id"])?,
            plan_digest: plan.draft().digest().to_owned(),
            sealed: view.sealed,
            regrade: regrade.cloned(),
            secondary: treatment != primary,
            basis: text(&view.cells[0].record()["usage"]["basis"])?,
            evaluation_exit_code,
            incomplete_reason,
            arms: comparison.arms,
            delta_ppm: comparison.score.delta_ppm,
            lower_ppm: comparison.score.lower_ppm,
            upper_ppm: comparison.score.upper_ppm,
            paired_tasks: comparison.paired_tasks,
            paired_rounds: comparison.paired_rounds,
            reported_rounds: comparison.reported_rounds,
            places,
            others,
        })
    }

    fn schedule(&self) -> Vec<&Place> {
        let mut all: Vec<_> = self.places.iter().chain(&self.others).collect();
        all.sort_unstable_by_key(|p| p.position);
        all
    }
}
