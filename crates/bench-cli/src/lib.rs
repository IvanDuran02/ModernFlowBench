//! Single-worker offline controller for the pinned inventory benchmark.
#[macro_use]
mod names;

pub mod adapters;
pub mod admission;
pub mod broker;
mod ids;
pub mod output;
pub mod permission;
pub mod preflight;
pub mod prepare;
pub mod preset;
pub mod remote;
pub mod report;
pub mod supervisor;
use ids::Namespace;
mod records;
pub mod render;
#[cfg(test)]
#[path = "verifier/fixture.rs"]
mod rewards;
pub mod stages;
mod store;
pub mod suite;
pub mod trial;
pub mod verifier;
pub mod workflow;

use modernflowbench_core::{
    Outcome,
    inventory::{ARMS, Candidate, digest},
    score::{self, Observation, Task},
};
use records::Design;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use store::Journal;
pub use store::{WorkerFailure, migrate_legacy};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn require(condition: bool) -> Result<()> {
    condition
        .then_some(())
        .ok_or_else(|| "demo contract mismatch".into())
}

pub struct Demo {
    pub report: Value,
    pub cells: Vec<Value>,
}

pub fn run(
    db: &mut Connection,
    namespace: &str,
    worker: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Demo> {
    execute(Journal::create(db)?, namespace, worker)
}

pub fn replay(db: &mut Connection, namespace: &str) -> Result<Demo> {
    // A concurrent edit must not mix two versions during verification.
    require(db.is_autocommit())?;
    db.execute_batch("BEGIN")?;
    let result = Journal::reopen(db).and_then(|journal| {
        execute(journal, namespace, |_| {
            Err("worker forbidden on replay".into())
        })
    });
    db.execute_batch("ROLLBACK")?;
    result
}

fn execute(
    log: Journal<'_>,
    namespace: &str,
    worker: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Demo> {
    let namespace = Namespace::checked(namespace)?;
    let frozen = Candidate::load()
        .and_then(Candidate::validate)
        .map_err(|_| "calibration failed")?
        .freeze();
    execute_fixture(log, &namespace, worker, &frozen, true)
}

fn execute_fixture(
    mut log: Journal<'_>,
    namespace: &Namespace<'_>,
    mut worker: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    frozen: &modernflowbench_core::inventory::Frozen,
    check_demo: bool,
) -> Result<Demo> {
    let mut interrupted = false;
    let pack = frozen.pack();
    let design = Design::lock(&mut log, frozen, namespace)?;
    let mut ms = 0;
    let mut cells = Vec::new();
    for cell in frozen.schedule() {
        let key = cell.key();
        let arm = key["arm_id"].as_str().unwrap();
        let rep = key["repetition"].as_u64().unwrap() as usize;
        let duration = pack["demo"]["duration_ms"][arm][rep - 1].as_u64().unwrap();
        require(duration <= 1000)?;
        let attempt = namespace.attempt(arm, rep)?;
        let lease = attempt.lease();
        let verified = if interrupted {
            cell.cancelled()
        } else {
            let request = cell.request();
            let returned =
                log.dispatch(&lease, &request, &mut worker, |bytes| cell.accepts(bytes))?;
            match returned {
                Some(bytes) => {
                    let verified = cell
                        .collect(&bytes)
                        .and_then(|c| c.verify())
                        .map_err(|_| "verification failed")?;
                    require(verified.grade().evidence() == pack["expected"][verified.case()])?;
                    ms += duration;
                    verified
                }
                None => {
                    interrupted = true;
                    cell.interrupted()
                }
            }
        };
        cells.push(design.record(&mut log, verified, namespace, pack, ms)?);
    }
    let report = analyze(&design, namespace, &cells)?;
    if check_demo && !interrupted {
        let expected = &pack["demo"]["expected"];
        for (i, field) in ["baseline_successes", "current_successes"]
            .iter()
            .enumerate()
        {
            let arm = &report["arms"][i];
            require(
                arm["passed"] == expected[*field]
                    && arm["scheduled"] == expected["scheduled_per_arm"]
                    && arm["total_usd_micros"] == expected["cost_usd_micros"],
            )?;
        }
        require(
            report["delta_ppm"] == expected["delta_pp"].as_i64().unwrap() * 10_000
                && expected["winner"].is_null(),
        )?;
    }
    let parents: Vec<_> = std::iter::once(&design.plan).chain(&cells).collect();
    log.record("report", &report, &parents, &[], ms)?;
    if log.has_revision()? {
        log.revision(&design, namespace, cells.clone())?;
    }
    log.finish()?;
    Ok(Demo { report, cells })
}

fn analyze(design: &Design, namespace: &Namespace<'_>, cells: &[Value]) -> Result<Value> {
    // Hash and reduce the same selected records. A second parallel list of
    // measurements could disagree with the lineage in the report.
    let mut matrix = BTreeMap::new();
    let mut incomplete = false;
    let mut unmatched = false;
    for row in cells {
        require(row["run_id"] == design.run["run_id"])?;
        let key = &row["cell"];
        let verdict = &row["outcome"];
        let outcome = match verdict["status"].as_str() {
            Some("pass") => Outcome::Pass,
            Some("fail") => Outcome::Fail,
            Some("invalid") => Outcome::Invalid,
            Some("unrun") => Outcome::Unrun,
            _ => return Err("invalid status".into()),
        };
        require(json!(outcome.strict_pass()) == verdict["strict_pass"])?;
        let matched = verdict["drift"] == "matched";
        incomplete |= outcome.strict_pass().is_none();
        unmatched |= !matched && outcome.strict_pass().is_some();
        let observation = Observation {
            outcome,
            matched,
            cost: row["usage"]["cost_usd_micros"]["value"].as_u64(),
            elapsed_ms: row["usage"]["duration_ms"]["value"].as_u64(),
        };
        require(key["task_id"] == design.plan["tasks"][0]["task_id"])?;
        let arm = key["arm_id"].as_str().ok_or("missing arm")?.to_owned();
        let rep = key["repetition"].as_u64().ok_or("missing repetition")?;
        require(matrix.insert((arm, rep), observation).is_none())?;
    }
    let mut repetitions = Vec::new();
    for rep in 1..=2 {
        let [a, b] = ARMS.map(|arm| matrix.remove(&(arm.to_owned(), rep)));
        repetitions.push([a.ok_or("missing baseline")?, b.ok_or("missing treatment")?]);
    }
    require(matrix.is_empty())?;
    let comparison = score::compare(&[Task {
        weight: 1,
        repetitions,
    }])
    .map_err(|_| "invalid score")?;
    let arms = ARMS
        .iter()
        .zip(comparison.arms)
        .map(|(id, summary)| {
            let mut row = json!(summary);
            row["arm_id"] = json!(id);
            row
        })
        .collect::<Vec<_>>();
    let mut sorted: Vec<_> = cells.iter().collect();
    sorted.sort_by_key(|row| {
        let key = &row["cell"];
        (
            key["task_id"].as_str(),
            key["arm_id"].as_str(),
            key["repetition"].as_u64(),
        )
    });
    let mut reasons = vec!["synthetic", "one_family"];
    if incomplete {
        reasons.push("missing_grade");
    }
    if unmatched {
        reasons.push("drift");
    }
    let classification = if unmatched {
        "unmatched"
    } else if incomplete {
        "incomplete"
    } else {
        "descriptive"
    };
    Ok(
        json!({"schema_version":"1.0","kind":"report","evaluation_exit_code":if incomplete {3}else{0},
        "report_id":namespace.report(),"run_id":design.run["run_id"],"plan_digest":design.run["plan_digest"],
        "cell_set_digest":digest(&json!(sorted)),"reducer":"paired-1","baseline":ARMS[0],"treatment":ARMS[1],
        "arms":arms,"delta_ppm":comparison.delta_ppm,"lower_ppm":comparison.lower_ppm,"upper_ppm":comparison.upper_ppm,
        "classification":classification,"reason_codes":reasons}),
    )
}

#[cfg(test)]
mod tests;
