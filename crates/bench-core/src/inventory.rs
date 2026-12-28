//! Trusted, data-only M1 fixture. The candidate has no scheduling authority.
//!
//! ```compile_fail,E0599
//! use modernflowbench_core::inventory::Candidate;
//! Candidate::load().unwrap().schedule();
//! ```
//! ```
//! use modernflowbench_core::inventory::Candidate;
//! let frozen = Candidate::load().unwrap().validate().unwrap().freeze();
//! assert_eq!(frozen.schedule().len(), 4);
//! ```
//! ```compile_fail,E0599
//! use modernflowbench_core::inventory::Candidate;
//! let frozen = Candidate::load().unwrap().validate().unwrap().freeze();
//! frozen.schedule().remove(0).grade();
//! ```

use crate::Outcome;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const PACK: &[u8] = include_bytes!("../../../plan/m0/fixtures/inventory-v1/fixture.json");
// Pins the exact UTF-8, duplicate-key and schema-checked input from M0 CI.
const SHA: &str = "76fd7418f45e21c58c95f8fccc4faebee95d78e2acf396a63350bfcf1046d726";
pub const CHECKS: [&str; 5] = ["rare", "common", "absent", "case", "default"];
pub const ARMS: [&str; 2] = ["baseline", "current"];

pub fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Fixture,
    Control,
    Capture,
    Evidence,
}

pub struct Candidate(Value);
pub struct Validated(Candidate, Vec<Value>, Vec<Value>);
pub struct Frozen {
    pack: Value,
    controls: Vec<Value>,
    calibration: Vec<Value>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Source {
    #[serde(rename = "items.json")]
    items: String,
    #[serde(rename = "policy.json")]
    policy: String,
}

/// The worker protocol contains only the task, a fresh two-file snapshot and
/// one scripted replacement. A replacement can never name a different file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    prompt: String,
    source: Source,
    replacement: Option<String>,
}

fn source(pack: &Value) -> Source {
    Source {
        items: pack["source"]["items.json"].to_string(),
        policy: pack["source"]["policy.json"].to_string(),
    }
}

fn job(pack: &Value, case: &str) -> Job {
    let replacement = pack["cases"][case]["replacement"].as_str().map(|key| {
        let policy = &pack["policies"][key];
        policy
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| policy.to_string())
    });
    Job {
        prompt: pack["prompt"].as_str().unwrap().into(),
        source: source(pack),
        replacement,
    }
}

fn edit(mut job: Job) -> Source {
    if let Some(policy) = job.replacement {
        job.source.policy = policy;
    }
    job.source
}

pub fn worker(input: &[u8]) -> Result<Vec<u8>, Error> {
    let request = serde_json::from_slice(input).map_err(|_| Error::Capture)?;
    serde_json::to_vec(&edit(request)).map_err(|_| Error::Capture)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    rarity: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Filter {
    Off,
    Scan,
    Index,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Miss {
    All,
    Empty,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Order {
    Source,
    Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    filter: Filter,
    miss: Miss,
    default_order: Order,
}

impl Policy {
    fn query<'a>(&self, items: &'a [Item], query: Option<&str>) -> Vec<&'a str> {
        let all = || items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>();
        let Some(key) = query else {
            let mut ids = all();
            if matches!(self.default_order, Order::Id) {
                ids.sort_unstable();
            }
            return ids;
        };
        let ids = match self.filter {
            Filter::Off => return all(),
            Filter::Scan => items
                .iter()
                .filter(|i| i.rarity == key)
                .map(|i| i.id.as_str())
                .collect(),
            Filter::Index => {
                let mut index = BTreeMap::<_, Vec<_>>::new();
                for item in items {
                    index
                        .entry(item.rarity.as_str())
                        .or_default()
                        .push(item.id.as_str());
                }
                index.remove(key).unwrap_or_default()
            }
        };
        if ids.is_empty() && matches!(self.miss, Miss::All) {
            all()
        } else {
            ids
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Grade {
    pub outcome: Outcome,
    pub reason: &'static str,
    pub failed: Option<Vec<&'static str>>,
    pub completion: Option<u8>,
    pub regression: Option<bool>,
}

impl Grade {
    fn unavailable(outcome: Outcome, reason: &'static str) -> Self {
        Self {
            outcome,
            reason,
            failed: None,
            completion: None,
            regression: None,
        }
    }

    pub fn evidence(&self) -> Value {
        let status = match self.outcome {
            Outcome::Pass => "pass",
            Outcome::Fail => "fail",
            Outcome::Invalid => "invalid",
            Outcome::Unrun => "unrun",
        };
        json!({"failed_checks":self.failed,"completion":self.completion,"regression":self.regression,
               "status":status,"strict_pass":self.outcome.strict_pass()})
    }
}

fn failed_checks<'a>(
    expected: &[&'a str],
    reports: &[(&str, Option<bool>)],
) -> Result<Vec<&'a str>, Error> {
    let results: BTreeMap<_, _> = reports.iter().copied().collect();
    if reports.len() != expected.len() || results.len() != reports.len() {
        return Err(Error::Evidence);
    }
    let mut failed = Vec::new();
    for id in expected {
        match results.get(id) {
            Some(Some(true)) => (),
            Some(Some(false)) => failed.push(*id),
            _ => return Err(Error::Evidence),
        }
    }
    Ok(failed)
}

// The verifier reads a fresh base plus a single captured delta. It never
// consumes a candidate's check output, filesystem, or claimed verdict.
fn verify(
    base: Source,
    checks: &Value,
    delta: Option<&str>,
    driver_lost: bool,
) -> Result<Grade, Error> {
    let items: Vec<Item> = serde_json::from_str(&base.items).map_err(|_| Error::Fixture)?;
    let original: Policy = serde_json::from_str(&base.policy).map_err(|_| Error::Fixture)?;
    if json!(original.query(&items, None)) != checks["default"]["ids"] {
        return Err(Error::Control);
    }
    let Ok(policy) = serde_json::from_str::<Policy>(delta.unwrap_or(&base.policy)) else {
        return Ok(Grade::unavailable(Outcome::Fail, "build_break"));
    };
    let run = |policy: &Policy| {
        if driver_lost {
            return None;
        }
        Some(CHECKS.map(|id| {
            let check = &checks[id];
            let ids = policy.query(&items, check["query"].as_str());
            (id, Some(json!(ids) == check["ids"]))
        }))
    };
    let Some(reports) = run(&policy) else {
        if run(&original).is_some() {
            return Err(Error::Control);
        }
        return Ok(Grade::unavailable(Outcome::Invalid, "grader"));
    };
    let failed = failed_checks(&CHECKS, &reports)?;
    let regression = failed.contains(&"default");
    let complete = failed.iter().all(|&id| id == "default");
    Ok(Grade {
        outcome: if failed.is_empty() {
            Outcome::Pass
        } else {
            Outcome::Fail
        },
        reason: if regression {
            "regression"
        } else if complete {
            "verified"
        } else {
            "requirement"
        },
        failed: Some(failed),
        completion: Some(u8::from(complete)),
        regression: Some(regression),
    })
}

fn simulate(pack: &Value, case: &str) -> Result<Grade, Error> {
    let request = job(pack, case);
    let base = request.source.clone();
    let result = edit(request);
    let event = &pack["cases"][case]["event"];
    match event.as_str() {
        Some("live_child") => Ok(Grade::unavailable(Outcome::Invalid, "uncertain")),
        Some("deadline") => Ok(Grade::unavailable(Outcome::Fail, "task_timeout")),
        Some("finish" | "driver_lost" | "stdout_pass" | "display_text") => {
            let delta = (result.policy != base.policy).then_some(result.policy.as_str());
            verify(
                source(pack),
                &pack["oracle"]["checks"],
                delta,
                event == "driver_lost",
            )
        }
        _ => Err(Error::Fixture),
    }
}

impl Candidate {
    pub fn load() -> Result<Self, Error> {
        if format!("{:x}", Sha256::digest(PACK)) != SHA {
            return Err(Error::Fixture);
        }
        serde_json::from_slice(PACK)
            .map(Self)
            .map_err(|_| Error::Fixture)
    }

    pub fn validate(self) -> Result<Validated, Error> {
        self.calibrate(simulate)
    }

    fn calibrate(
        self,
        driver: impl Fn(&Value, &str) -> Result<Grade, Error>,
    ) -> Result<Validated, Error> {
        let mut controls = Vec::new();
        let mut calibration = Vec::new();
        for case in ["noop", "reference", "partial", "alternative", "regression"] {
            let evidence = driver(&self.0, case)?.evidence();
            let repeat = driver(&self.0, case)?.evidence();
            let expected = &self.0["expected"][case];
            if evidence != repeat || &evidence != expected {
                return Err(Error::Control);
            }
            controls.push(json!({"control_id":case,"observed":evidence["status"],
                "expected":expected["status"],"evidence_digest":digest(&evidence)}));
            calibration.push(evidence);
        }
        Ok(Validated(self, controls, calibration))
    }
}

impl Validated {
    pub fn freeze(self) -> Frozen {
        let Validated(Candidate(pack), controls, calibration) = self;
        Frozen {
            pack,
            controls,
            calibration,
        }
    }
}

pub struct Scheduled<'a> {
    fixture: &'a Frozen,
    arm: &'static str,
    repetition: usize,
}
pub struct Collected<'a> {
    cell: Scheduled<'a>,
    policy: Option<String>,
}

impl Frozen {
    pub fn pack(&self) -> &Value {
        &self.pack
    }
    pub fn calibration(&self) -> &[Value] {
        &self.calibration
    }
    pub fn controls(&self) -> &[Value] {
        &self.controls
    }
    pub fn schedule(&self) -> Vec<Scheduled<'_>> {
        [(0, 1), (1, 1), (1, 2), (0, 2)]
            .map(|(arm, repetition)| Scheduled {
                fixture: self,
                arm: ARMS[arm],
                repetition,
            })
            .into()
    }
}

impl<'a> Scheduled<'a> {
    pub fn key(&self) -> Value {
        json!({"task_id":self.fixture.pack["task_id"],"arm_id":self.arm,"repetition":self.repetition})
    }
    pub fn case(&self) -> &str {
        self.fixture.pack["demo"][self.arm][self.repetition - 1]
            .as_str()
            .unwrap()
    }
    pub fn request(&self) -> Vec<u8> {
        serde_json::to_vec(&job(&self.fixture.pack, self.case())).unwrap()
    }

    /// M1 has only deterministic, stopped workers. Bind the returned snapshot
    /// to this scheduled edit before accepting any bytes into the verifier.
    pub fn collect(self, stopped_output: &[u8]) -> Result<Collected<'a>, Error> {
        let result: Source = serde_json::from_slice(stopped_output).map_err(|_| Error::Capture)?;
        let request = job(&self.fixture.pack, self.case());
        let changed = request.source.policy != result.policy;
        if result != edit(request) {
            return Err(Error::Capture);
        }
        Ok(Collected {
            cell: self,
            policy: changed.then_some(result.policy),
        })
    }
}

impl Collected<'_> {
    pub fn patch(&self) -> Result<Value, Error> {
        match &self.policy {
            Some(s) => Ok(
                json!({"policy.json":serde_json::from_str::<Value>(s).map_err(|_|Error::Capture)?}),
            ),
            None => Ok(json!({})),
        }
    }
    pub fn grade(&self) -> Result<Grade, Error> {
        let pack = &self.cell.fixture.pack;
        verify(
            source(pack),
            &pack["oracle"]["checks"],
            self.policy.as_deref(),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_controls() {
        let pack = Candidate::load().unwrap().0;
        for (case, expected) in pack["expected"].as_object().unwrap() {
            let grade = simulate(&pack, case).unwrap();
            assert_eq!(&grade.evidence(), expected, "{case}");
        }
        assert_eq!(simulate(&pack, "detached").unwrap().reason, "uncertain");
        assert_eq!(simulate(&pack, "timeout").unwrap().reason, "task_timeout");
        assert_eq!(simulate(&pack, "missing-report").unwrap().reason, "grader");
        assert_eq!(simulate(&pack, "malformed").unwrap().reason, "build_break");
        assert_eq!(job(&pack, "malformed").replacement.as_deref(), Some("{"));
    }

    #[test]
    fn false_oracle() {
        assert!(matches!(
            Candidate::load()
                .unwrap()
                .calibrate(|p, _| simulate(p, "reference")),
            Err(Error::Control)
        ));
    }

    #[test]
    fn empty_success() {
        let suffix = "x".repeat(50);
        let (a, b) = (format!("a{suffix}"), format!("b{suffix}"));
        let ids = [a.as_str(), b.as_str()];
        let pass = (ids[0], Some(true));
        for reports in [
            vec![],
            vec![pass],
            vec![pass, pass],
            vec![pass, (ids[1], None)],
            vec![pass, (&suffix, Some(true))],
        ] {
            assert_eq!(failed_checks(&ids, &reports), Err(Error::Evidence));
        }
        assert_eq!(
            failed_checks(&ids, &[pass, (ids[1], Some(false))]),
            Ok(vec![ids[1]])
        );
    }

    #[test]
    fn worker_scope() {
        let frozen = Candidate::load().unwrap().validate().unwrap().freeze();
        for cell in frozen.schedule() {
            let request = cell.request();
            let data: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(data.as_object().unwrap().len(), 3);
            assert_eq!(data["source"].as_object().unwrap().len(), 2);
            assert!(data.get("oracle").is_none() && data.get("expected").is_none());
            let returned = worker(&request).unwrap();
            let expected = &frozen.pack["expected"][cell.case()];
            assert_eq!(
                &cell.collect(&returned).unwrap().grade().unwrap().evidence(),
                expected
            );
        }
        let cell = frozen.schedule().remove(0);
        assert!(
            cell.collect(
                frozen.pack["sentinels"]["stdout_pass"]
                    .as_str()
                    .unwrap()
                    .as_bytes()
            )
            .is_err()
        );
    }
}
