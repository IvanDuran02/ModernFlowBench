//! Single-worker offline controller for the pinned inventory benchmark.
mod ids;
use ids::Namespace;
mod records;
mod store;

use modernflowbench_core::{
    inventory::{ARMS, Candidate, digest},
    score::{self, Observation, Task},
};
use records::{Design, Trial};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use store::Journal;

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
    execute(Journal::reopen(db)?, namespace, |_| {
        Err("worker forbidden on replay".into())
    })
}

fn execute(
    mut log: Journal<'_>,
    namespace: &str,
    mut worker: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Demo> {
    let namespace = Namespace::checked(namespace)?;
    let frozen = Candidate::load()
        .and_then(Candidate::validate)
        .map_err(|_| "calibration failed")?
        .freeze();
    let pack = frozen.pack();
    let design = Design::lock(&mut log, &frozen, &namespace)?;
    let mut ms = 0;
    let mut cells = Vec::new();
    let mut observations = Vec::new();
    for cell in frozen.schedule() {
        let key = cell.key();
        let arm = key["arm_id"].as_str().unwrap();
        let rep = key["repetition"].as_u64().unwrap() as usize;
        let duration = pack["demo"]["duration_ms"][arm][rep - 1].as_u64().unwrap();
        require(duration <= 1000)?;
        let attempt = namespace.attempt(arm, rep)?;
        let lease = attempt.lease();
        let returned = log.dispatch(&lease, &cell.request(), &mut worker)?;
        let trial = Trial {
            key,
            case: cell.case().into(),
            duration,
            attempt,
            lease,
            pack,
            design: &design,
        };
        let collected = cell
            .collect(&returned)
            .map_err(|_| "unexpected worker snapshot")?;
        let grade = collected.grade().map_err(|_| "verification failed")?;
        require(grade.evidence() == pack["expected"][&trial.case])?;
        let patch = collected.patch().map_err(|_| "invalid delta")?;
        ms += duration;
        cells.push(trial.record(&mut log, &patch, &grade, ms)?);
        observations.push((
            trial.key,
            Observation {
                outcome: grade.outcome,
                matched: true,
                cost: Some(0),
                elapsed_ms: Some(duration),
            },
        ));
    }
    let report = analyze(&design, &namespace, &cells, observations)?;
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
    let parents: Vec<_> = std::iter::once(&design.plan).chain(&cells).collect();
    log.record("report", &report, &parents, &[], ms)?;
    log.finish()?;
    Ok(Demo { report, cells })
}

fn analyze(
    design: &Design,
    namespace: &Namespace<'_>,
    cells: &[Value],
    observations: Vec<(Value, Observation)>,
) -> Result<Value> {
    let mut matrix = BTreeMap::new();
    for (key, observation) in observations {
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
    Ok(
        json!({"schema_version":"1.0","kind":"report","evaluation_exit_code":0,
        "report_id":namespace.report(),"run_id":design.run["run_id"],"plan_digest":design.run["plan_digest"],
        "cell_set_digest":digest(&json!(sorted)),"reducer":"paired-1","baseline":ARMS[0],"treatment":ARMS[1],
        "arms":arms,"delta_ppm":comparison.delta_ppm,"lower_ppm":comparison.lower_ppm,"upper_ppm":comparison.upper_ppm,
        "classification":"descriptive","reason_codes":["synthetic","one_family"]}),
    )
}

#[cfg(test)]
mod tests;
