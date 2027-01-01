//! Independent grading of stopped trials. Only a successful recheck lends a
//! driver to the scorer. Replay has no live driver at all.
//!
//! A frozen suite alone cannot vouch for a new driver.
//!
//! ```compile_fail,E0451
//! use modernflowbench_core::suite::*;
//! fn unchecked(plan: &Locked, run: &Run, checked: Suite, driver: &mut dyn Driver, trial: &Trial)
//!     -> Result<Option<Grade>>
//! {
//!     let controls = Controls { run: run.digest().into(), checked, verifier: None };
//!     Grader::resume(plan, run, controls, driver)?.grade(trial)
//! }
//! ```
//! ```
//! use modernflowbench_core::suite::*;
//! fn checked(plan: &Locked, run: &Run, stamp: Stamp, driver: &mut dyn Driver, trial: &Trial)
//!     -> Result<Option<Grade>>
//! {
//!     Grader::check(plan, run, stamp, driver)?.grade(trial)
//! }
//! ```
mod verifier;

use super::{
    CellRecord, Driver, End, Locked, Objects, Observation, Outside, Refusal, Result, Run, Sha,
    Stamp, Suite, Trial,
    case::Case,
    driver::{Call, Replay, Session},
    records::{fetch, field},
    strict,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Evidence of a pinned verifier that gave a reason at least once.
const EXPLAINED: &str = "isolated-grade-evidence-2";

/// Evidence for one grade. The rechecked suite holds the control calls.
/// A missing transcript means the driver could not supply trustworthy bytes.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    format: String,
    attempt_digest: Sha,
    recheck_digest: Sha,
    original_digest: Option<Sha>,
    calls: Option<Vec<Call>>,
}

impl Locked {
    /// Private inputs for offline grading. The restored project includes
    /// files no individual arm necessarily saw. Never send these to a worker.
    #[must_use]
    pub fn verifier_inputs(&self) -> Option<(&super::Tree, &Value)> {
        self.draft().suite.verifier_inputs()
    }

    /// The prepared environment of the suite. See [`Suite::preparation`].
    #[must_use]
    pub fn preparation(&self) -> Option<&super::prepared::Preparation> {
        self.draft().suite.preparation()
    }

    /// Require a decidable suite before a new dispatch. Older runs can
    /// still reopen to record the end of an outstanding lease.
    pub fn check_controls(&self) -> Result<()> {
        let suite = &self.draft().suite;
        suite.check_controls(suite)
    }
}

/// The evidence of one recheck without its driver. It can lend the same
/// driver to the scorer again, for the same run only.
pub struct Controls {
    run: String,
    checked: Suite,
    verifier: Option<Value>,
}

/// A driver that agreed with the frozen suite on every control.
pub struct Grader<'a> {
    plan: &'a Locked,
    run: &'a Run,
    controls: Controls,
    driver: &'a mut dyn Driver,
}

impl<'a> Grader<'a> {
    /// Use a fresh stamp for the control evidence. This does not change the
    /// plan or authorize another dispatch.
    pub fn check(
        plan: &'a Locked,
        run: &'a Run,
        stamp: Stamp,
        driver: &'a mut dyn Driver,
    ) -> Result<Self> {
        belongs(plan, run)?;
        let suite = &plan.draft().suite;
        let checked = suite.recheck(stamp, driver)?;
        suite.check_controls(&checked)?;
        let verifier = driver.verifier();
        if let Some(pin) = &verifier {
            verifier::verify(pin, &checked.env.identity)?;
        }
        let run_digest = run.digest().to_owned();
        Ok(Self {
            plan,
            run,
            controls: Controls {
                run: run_digest,
                checked,
                verifier,
            },
            driver,
        })
    }

    /// Continue with an earlier recheck, for example after a launch. Repeat
    /// the recheck once it is no longer recent.
    pub fn resume(
        plan: &'a Locked,
        run: &'a Run,
        controls: Controls,
        driver: &'a mut dyn Driver,
    ) -> Result<Self> {
        belongs(plan, run)?;
        if controls.run != run.digest() {
            return Err(Refusal::Mismatch);
        }
        if *driver.identity() != *controls.checked.env.identity
            || driver.verifier() != controls.verifier
        {
            return Err(Refusal::Driver);
        }
        Ok(Self {
            plan,
            run,
            controls,
            driver,
        })
    }

    /// Give the driver back and keep the evidence.
    #[must_use]
    pub fn release(self) -> Controls {
        self.controls
    }

    #[must_use]
    pub fn identity(&self) -> &str {
        &self.controls.checked.env.identity
    }

    /// Whether the driver is still the one that agreed with the controls. If a
    /// tool has changed since, nobody knows what a new grade has seen.
    pub fn unchanged(&self) -> Result<()> {
        if *self.driver.identity() != *self.identity() {
            return Err(Refusal::Driver);
        }
        Ok(())
    }

    /// Identity of the complete control transcript, including its stamp.
    #[must_use]
    pub fn recheck_digest(&self) -> &str {
        self.controls.checked.digest()
    }

    /// A place that never started has no grade.
    pub fn grade(&mut self, trial: &Trial) -> Result<Option<Grade>> {
        bind(self.plan, self.run, trial)?;
        if trial.report().end == End::NotStarted {
            return Ok(None);
        }
        derive(
            self.plan,
            self.run,
            trial,
            &self.controls.checked,
            self.controls.verifier.as_ref(),
            Some(self.driver),
            None,
        )
        .map(Some)
    }

    /// Append an exploratory version derived directly from the original.
    pub fn regrade(&mut self, trial: &Trial, original: &Grade) -> Result<Grade> {
        bind(self.plan, self.run, trial)?;
        if original.original.is_some() || original.attempt != trial.attempt() {
            return Err(Refusal::Mismatch);
        }
        derive(
            self.plan,
            self.run,
            trial,
            &self.controls.checked,
            self.controls.verifier.as_ref(),
            Some(self.driver),
            Some(original.digest()),
        )
    }
}

fn belongs(plan: &Locked, run: &Run) -> Result<()> {
    Run::reopen(plan, run.digest(), |id| {
        Some(run.objects().get(id)?.to_vec())
    })?;
    Ok(())
}

// Even an authentic Trial can belong to another run of this plan.
fn bind(plan: &Locked, run: &Run, trial: &Trial) -> Result<()> {
    run.trial(plan, trial.attempt(), trial.capture(), |id| {
        Some(trial.objects().get(id)?.to_vec())
    })?;
    Ok(())
}

/// A frozen grade and the private objects it adds. Its attempt and any
/// original grade stay in their own stores.
pub struct Grade {
    recheck: String,
    cell: CellRecord,
    digest: String,
    attempt: String,
    original: Option<String>,
    changed_manifests: Vec<String>,
    explanation: Option<String>,
    outside: Option<Outside>,
    refused: Option<u64>,
    record: Value,
    objects: Objects,
}

impl Grade {
    #[must_use]
    pub fn recheck_digest(&self) -> &str {
        &self.recheck
    }

    /// The corresponding cell and its manifest, derived on every replay.
    #[must_use]
    pub fn cell(&self) -> &CellRecord {
        &self.cell
    }

    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    #[must_use]
    pub fn record(&self) -> &Value {
        &self.record
    }
    #[must_use]
    pub fn objects(&self) -> &Objects {
        &self.objects
    }
    /// Mixed build and test configuration retained from the worker's edit,
    /// including manifests reached through a changed link or destination.
    #[must_use]
    pub fn changed_manifests(&self) -> &[String] {
        &self.changed_manifests
    }
    /// Why there are no answers, if the verifier knows more than the reason in
    /// the outcome. Private like all evidence, and derived on every replay.
    #[must_use]
    pub fn explanation(&self) -> Option<&str> {
        self.explanation.as_deref()
    }
    /// Other programs on the computer can be the reason that this grade is
    /// invalid. The same trial can get another one later. Known before the grade
    /// is saved, and derived on every replay.
    #[must_use]
    pub fn outside(&self) -> Option<Outside> {
        self.outside
    }
    /// How many processes and threads the verifier allows, if the edit needed
    /// more. Something is missing because of that, and it counts like anything
    /// else that is missing. Derived on every replay.
    #[must_use]
    pub fn refused(&self) -> Option<u64> {
        self.refused
    }

    #[must_use]
    pub fn original(&self) -> Option<&str> {
        self.original.as_deref()
    }

    fn evidence(
        record: &Value,
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<(Evidence, Option<Value>)> {
        let id = record["adjudication_digest"]
            .as_str()
            .unwrap_or_else(|| field(&record["checks"][0], "evidence_digest"));
        let evidence: Evidence = strict::typed(&fetch(id, object)?, "grade evidence")?;
        let pin = match evidence.format.as_str() {
            "grade-evidence-1" => None,
            "isolated-grade-evidence-1" | EXPLAINED => {
                Some(fetch(field(record, "verifier_digest"), object)?)
            }
            _ => return Err(Refusal::Format("grade evidence")),
        };
        Ok((evidence, pin))
    }

    /// Finish another original when this run's verifier is no longer
    /// installed. Only its recorded controls are replayed. No new check
    /// result can be claimed for the other trial.
    pub fn unavailable(&self, plan: &Locked, run: &Run, trial: &Trial) -> Result<Self> {
        bind(plan, run, trial)?;
        if self.original.is_some() || !self.cell.belongs_to(run) || self.attempt == trial.attempt()
        {
            return Err(Refusal::Mismatch);
        }
        let mut object = |id: &str| Some(self.objects.get(id)?.to_vec());
        let (evidence, pin) = Self::evidence(&self.record, &mut object)?;
        let suite = &plan.draft().suite;
        let checked = suite.replay_recheck(&evidence.recheck_digest, &mut object)?;
        suite.check_controls(&checked)?;
        derive(plan, run, trial, &checked, pin.as_ref(), None, None)
    }

    /// Reconstruct every conclusion, including those of the original grade.
    /// Only the digests and the independently reopened trial are trusted.
    pub fn reopen(
        plan: &Locked,
        run: &Run,
        trial: &Trial,
        digest: &str,
        mut object: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        bind(plan, run, trial)?;
        Self::read(plan, run, trial, digest, &mut object, true)
    }

    fn read(
        plan: &Locked,
        run: &Run,
        trial: &Trial,
        digest: &str,
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
        allow_parent: bool,
    ) -> Result<Self> {
        let record = fetch(digest, object)?;
        let (evidence, pin) = Self::evidence(&record, object)?;
        if let Some(parent) = &evidence.original_digest {
            if !allow_parent {
                return Err(Refusal::Mismatch);
            }
            Self::read(plan, run, trial, parent, object, false)?;
        }
        let suite = &plan.draft().suite;
        let checked = suite.replay_recheck(&evidence.recheck_digest, object)?;
        suite.check_controls(&checked)?;
        if evidence.calls.as_ref().is_some_and(|calls| calls.len() > 4) {
            return Err(Refusal::Format("grade evidence"));
        }
        let mut replay = evidence
            .calls
            .as_deref()
            .map(|calls| {
                let explained = evidence.format == EXPLAINED;
                Replay::load(&checked.env.identity, calls, explained, object)
            })
            .transpose()?;
        let driver = replay.as_mut().map(|r| r as &mut dyn Driver);
        let grade = derive(
            plan,
            run,
            trial,
            &checked,
            pin.as_ref(),
            driver,
            evidence.original_digest.as_deref(),
        )?;
        if grade.digest() != digest {
            return Err(Refusal::Mismatch);
        }
        grade.objects.stored(object)?;
        Ok(grade)
    }
}

struct Decision {
    reason: &'static str,
    explanation: Option<String>,
    outside: Option<Outside>,
    refused: Option<u64>,
    build: Option<bool>,
    regression: &'static str,
    completion: Option<i64>,
    checks: Vec<Value>,
}

impl Decision {
    fn adjudicate(reason: &'static str) -> Self {
        Self {
            reason,
            explanation: None,
            outside: None,
            refused: None,
            build: None,
            regression: "unknown",
            completion: None,
            checks: vec![],
        }
    }

    fn outcome(&self) -> Value {
        let (status, pass) = match self.reason {
            "verified" => ("pass", Some(true)),
            "uncertain" | "grader" | "infra" => ("invalid", None),
            _ => ("fail", Some(false)),
        };
        json!({"status":status,"reason":self.reason,"strict_pass":pass,
            "regression":self.regression,"drift":"unknown"})
    }
}

fn score(case: &Case, seen: &Observation) -> Result<Decision> {
    let Some(failed) = case.failed(seen) else {
        return Ok(if *seen == Observation::Broken {
            Decision {
                build: Some(false),
                ..Decision::adjudicate("build_break")
            }
        } else {
            Decision::adjudicate("grader")
        });
    };
    let regression = !case.preserved(&failed);
    let reason = if regression {
        "regression"
    } else if !case.complete(&failed) {
        "requirement"
    } else {
        "verified"
    };
    let checks = case
        .queries()
        .iter()
        .map(|q| {
            let result = if failed.contains(q.check_id) {
                "fail"
            } else {
                "pass"
            };
            json!({"check_id":q.check_id,"result":result,"assurance":"synthetic"})
        })
        .collect();
    Ok(Decision {
        reason,
        explanation: None,
        outside: None,
        refused: None,
        build: Some(true),
        checks,
        completion: Some(case.completion(&failed)?),
        regression: if regression { "major" } else { "none" },
    })
}

fn observe(
    suite: &Suite,
    entry: &super::freeze::Entry,
    tree: &super::Tree,
    driver: &mut dyn Driver,
    pinned: bool,
) -> Result<(Decision, Vec<Call>, Objects, bool)> {
    let session = Session::new(driver, &suite.env.identity, vec![], Objects::default())?;
    let mut session = session.explaining(pinned);
    let case = &entry.case;
    let queries = case.queries();
    // Trial::result applies the unmanaged delta to the complete project.
    // Missing output and a broken build both need a contemporaneous
    // control whose answers reproduce the rechecked suite.
    let mut healthy = true;
    let mut disturbed = None;
    let mut run = || -> Result<_> {
        let seen = session.observe(&suite.env.tree, tree, &queries, suite.seed)?;
        let missing = matches!(&seen.what, Observation::Answers(rows) if rows.iter().any(|(_, answer)| answer.is_none()));
        if missing {
            // An incomplete baseline cannot demonstrate collection on
            // every input. The reference must answer all of them.
            let reference;
            let (tree, expected) = if entry.missing {
                reference = case.reference().apply(&suite.env.tree)?;
                (&reference, &entry.reference)
            } else {
                (&suite.env.tree, &entry.noop)
            };
            let control = session.call(tree, &queries, suite.seed)?;
            healthy &= control.digest == *expected;
            disturbed = disturbed.take().or(control.outside.map(|_| control));
        }
        if seen.what == Observation::Broken {
            // The control was the last call. Its stored document can have a
            // reason, and that never decides.
            healthy &= session.last == entry.noop;
        }
        Ok(seen)
    };
    let (first, second) = (run()?, run()?);
    let (calls, explained, short) = (session.calls, session.explained, session.short);
    // A repeated answer can still contradict the same request during
    // calibration. This includes an edit that changed nothing.
    let changed = entry
        .calibrated
        .get(tree.digest())
        .is_some_and(|expected| *expected != first.digest);
    // Only these reasons go away by themselves, so they come first.
    let both = [&first, &second];
    let lost = both
        .into_iter()
        .chain(&disturbed)
        .find(|seen| seen.outside.is_some())
        .or(both.into_iter().find(|seen| seen.what == Observation::Lost));
    let mut decision = if !healthy || lost.is_some() {
        Decision::adjudicate("grader")
    } else if first.digest != second.digest || changed {
        // Two complete but different results are not evidence that the
        // verifier failed. Retrying could select a lucky pass.
        Decision::adjudicate("uncertain")
    } else {
        score(case, &first.what)?
    };
    // A refusal counts like any other missing answer, but the grade never
    // hides it, whatever became of the call.
    let refused = |edit| {
        let mut short = short.iter();
        short.find(|one| (one.tree == tree.digest()) == edit)
    };
    let used_up = refused(true).and_then(|one| one.reason.clone());
    // A missing package cannot explain why a control failed.
    decision.explanation = match decision.reason {
        _ if !pinned => None,
        "build_break" => used_up.or_else(|| both.iter().find_map(|seen| seen.reason.clone())),
        "grader" => lost
            .and_then(|seen| seen.reason.clone())
            .or_else(|| refused(false).map(|one| format!("The control, a project without this edit, used up all {} processes and threads that the verifier allows. This says nothing about the edit.", one.processes)))
            .or(used_up),
        _ => used_up,
    };
    decision.outside = lost.and_then(|seen| seen.outside).filter(|_| pinned);
    if pinned {
        decision.refused = refused(true).map(|one| one.processes);
    }
    Ok((decision, calls, session.objects, explained))
}

// Follow the original names. A change anywhere along a chain can redirect
// a test target without touching the manifest link itself.
fn changed_manifests(plan: &Locked, trial: &Trial) -> Vec<String> {
    let changed: BTreeSet<_> = trial
        .edit()
        .into_iter()
        .flat_map(|e| e.patch().paths())
        .filter(|p| !plan.is_managed(p))
        .collect();
    let links = &plan.draft().suite.env.tree.links;
    let manifest = |p: &str| p.rsplit('/').next() == Some("Cargo.toml");
    let mut names: BTreeSet<_> = changed.iter().copied().filter(|p| manifest(p)).collect();
    for path in links.keys().filter(|p| manifest(p)) {
        let mut at = path;
        while let Some(dest) = links.get(at) {
            if changed.contains(dest.as_str()) {
                names.insert(path.as_str());
                break;
            }
            at = dest;
        }
    }
    names.into_iter().map(str::to_owned).collect()
}

fn derive(
    plan: &Locked,
    run: &Run,
    trial: &Trial,
    checked: &Suite,
    pin: Option<&Value>,
    driver: Option<&mut dyn Driver>,
    original: Option<&str>,
) -> Result<Grade> {
    // Rechecks may use a different verifier for exploratory regrades.
    // Every original must use the one approved with the plan.
    let frozen = &plan.draft().suite.env;
    let general = match pin {
        Some(pin) if super::verification::inline(pin)? => Some(pin),
        _ => None,
    };
    if general != checked.env.verifier.as_ref()
        || (original.is_none() && frozen.verifier.is_some() && frozen.verifier.as_ref() != general)
    {
        return Err(Refusal::Driver);
    }
    let report = trial.report();
    let mut calls = Some(vec![]);
    let mut explained = false;
    let mut objects = Objects::default();
    let decision = match report.end {
        End::NotStarted => return Err(Refusal::Mismatch),
        End::Interrupted if trial.provider().is_some_and(|p| p.provider_limit.is_some()) => {
            Decision::adjudicate("infra")
        }
        End::Timeout
            if trial
                .provider()
                .is_some_and(|p| plan.excuses(p.waited_ms())) =>
        {
            Decision::adjudicate("infra")
        }
        End::Timeout => Decision::adjudicate("task_timeout"),
        End::Exited | End::Protocol | End::Unusable | End::Refused => {
            Decision::adjudicate("abandoned")
        }
        End::Cancelled | End::Interrupted | End::OutOfMemory | End::Unsettled => {
            Decision::adjudicate("uncertain")
        }
        End::Collected if trial.result().is_none() => Decision::adjudicate("uncertain"),
        End::Collected => {
            let task = &plan.schedule()[report.cell].task_id;
            let entry = checked
                .entries
                .iter()
                .find(|e| *e.case.task == **task)
                .ok_or(Refusal::Mismatch)?;
            let tree = trial.result().ok_or(Refusal::Mismatch)?;
            let observed = driver.map(|d| observe(checked, entry, tree, d, pin.is_some()));
            match observed {
                Some(Ok((decision, transcript, seen, reasons))) => {
                    calls = Some(transcript);
                    explained = reasons;
                    objects = seen;
                    decision
                }
                // No evidence from a different driver may be kept.
                Some(Err(Refusal::Driver | Refusal::Limit("answers"))) | None => {
                    calls = None;
                    Decision::adjudicate("grader")
                }
                Some(Err(error)) => return Err(error),
            }
        }
    };
    let mut blobs = Vec::new();
    let format = if let Some(pin) = pin {
        verifier::verify(pin, &checked.env.identity)?;
        blobs.push(objects.keep(pin));
        if explained {
            EXPLAINED
        } else {
            "isolated-grade-evidence-1"
        }
    } else {
        "grade-evidence-1"
    };
    let evidence = objects.keep(&json!({"format":format,"attempt_digest":trial.attempt(),
        "recheck_digest":checked.digest(),"original_digest":original,"calls":calls}));
    let mut outcome = decision.outcome();
    if !trial.other_models(plan).is_empty() {
        outcome["drift"] = json!("mismatch");
    }
    let (explanation, outside) = (decision.explanation, decision.outside);
    let refused = decision.refused;
    let mut checks = decision.checks;
    for check in &mut checks {
        check["evidence_digest"] = json!(evidence);
        if pin.is_some() {
            check["assurance"] =
                if general.is_some() && check["check_id"] == super::verification::PROJECT_TESTS {
                    json!("co_resident")
                } else {
                    json!("external")
                };
        }
    }
    let record = json!({"schema_version":"1.0","kind":"grade","grade_id":format!("grade_{}", &evidence[..32]),
        "run_id":run.setup().stamp.id("run"),"attempt_id":format!("attempt_{}", &*report.attempt),
        "capture_digest":trial.capture(),"verifier_digest":checked.env.identity,
        "build":decision.build,"checks":checks,"adjudication_digest":checks.is_empty().then_some(&evidence),
        "outcome":outcome,"completion_ppm":decision.completion});
    let mut parents = vec![trial.capture().unwrap_or(trial.attempt()), checked.digest()];
    parents.extend(original);
    blobs.insert(0, evidence);
    let blobs: Vec<_> = blobs.iter().map(String::as_str).collect();
    let digest = objects.record(&checked.env.stamp, record.clone(), &parents, &blobs);
    objects.readable()?;
    Ok(Grade {
        recheck: checked.digest().into(),
        cell: CellRecord::graded(
            &checked.env.stamp,
            run,
            trial,
            original.is_some(),
            &record,
            &digest,
        )?,
        digest,
        record,
        objects: objects.with(checked.objects()),
        attempt: trial.attempt().into(),
        original: original.map(str::to_owned),
        changed_manifests: changed_manifests(plan, trial),
        explanation,
        outside,
        refused,
    })
}

#[cfg(test)]
mod tests;
