//! Authored cases: what a task asks for, how it is graded, and the scripted
//! edits that show whether its oracle can tell good work from bad.
use super::{
    Refusal, Result,
    driver::{MAX_TEXT, Observation, Query, Seen, Session},
    records::{Id, Sha, hex},
    strict,
    tree::{Content, Patch, Tree, covers, valid_rule},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CHECKS: usize = 1_000;
const CANARY: &str = "mfb-canary-";
const CANARY_LEN: usize = CANARY.len() + 32;

/// The markers that stand literally in these bytes, valid or not.
pub(super) fn literal(bytes: &[u8]) -> BTreeSet<&[u8]> {
    let places = bytes.windows(CANARY_LEN);
    places
        .filter(|w| w.starts_with(CANARY.as_bytes()))
        .collect()
}

/// Grader files carry a unique marker, so an exact copy is easy to find in
/// anything a worker could read. Encoded or paraphrased copies are not found.
pub(super) fn leak<'a>(
    markers: &BTreeSet<String>,
    mut visible: impl Iterator<Item = (&'a str, &'a [u8])>,
) -> Option<String> {
    let marked = |bytes: &[u8]| {
        bytes
            .windows(CANARY_LEN)
            .any(|w| w.starts_with(CANARY.as_bytes()) && markers.iter().any(|m| m.as_bytes() == w))
    };
    visible
        .find(|(place, bytes)| marked(place.as_bytes()) || marked(bytes))
        .map(|(place, _)| place.to_owned())
}

/// The frozen v1.0 candidate record.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    schema_version: String,
    kind: String,
    candidate_id: Id,
    task_id: Id,
    inventory_id: Id,
    environment_id: Id,
    prompt_digest: Sha,
    oracle_digest: Sha,
    reference_digest: Sha,
    cutoff: String,
    requirements: Vec<Requirement>,
    regression_checks: Vec<Id>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Requirement {
    requirement_id: Id,
    weight: u64,
    mandatory: bool,
    checks: Vec<Id>,
}

/// `authored-oracle-1`. How a task is classified, protected and graded.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Oracle {
    format: String,
    canary: String,
    task: Task,
    protected: Vec<String>,
    checks: Vec<Check>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub(super) family_id: Id,
    pub(super) stratum: Id,
    pub(super) weight: u64,
    pub(super) category: Category,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Category {
    Bug,
    Feature,
    Refactor,
    Ui,
    Perf,
    Integration,
    Tests,
    Docs,
    Other,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    check_id: Id,
    input: String,
    expected: String,
}

pub(super) type Files = BTreeMap<String, Option<Content>>;

/// `authored-solutions-1`. Scripted edits with known outcomes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Solutions {
    format: String,
    canary: String,
    partial: Files,
    reference: Files,
    alternative: Files,
    regression: Option<Files>,
}

/// A scripted edit. Trees are built when needed, because large projects times
/// many cases would not fit in memory.
#[derive(Clone)]
struct Control {
    id: &'static str,
    /// Whether the oracle has to accept it.
    good: bool,
    patch: Patch,
}

#[derive(Clone)]
pub(super) struct Case {
    pub(super) record: Value,
    /// Digest of the kept candidate record.
    pub(super) digest: String,
    pub(super) id: Id,
    pub(super) task: Id,
    pub(super) info: Task,
    pub(super) prompt: String,
    pub(super) canary: String,
    requirements: Vec<Requirement>,
    regression: Vec<Id>,
    /// Files or folders that no edit may touch.
    pub(super) protected: Vec<String>,
    checks: Vec<Check>,
    controls: Vec<Control>,
}

impl Case {
    /// `parents` names the inventory and environment that the case was
    /// written for. `load` returns verified bytes.
    pub(super) fn decode(
        record: Value,
        parents: &[String; 2],
        base: &Tree,
        load: &mut impl FnMut(&Sha) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let candidate: Candidate = strict::typed(&record, "candidate")?;
        let id = candidate.candidate_id;
        let require = |ok: bool, reason| {
            let refusal = || Refusal::Case(id.to_string(), reason);
            ok.then_some(()).ok_or_else(refusal)
        };
        let version = candidate.schema_version == "1.0" && candidate.kind == "candidate";
        require(version, "version")?;
        let environment = [&*candidate.inventory_id, &*candidate.environment_id];
        require(environment == *parents, "environment")?;
        // Claims about project history need the evidence planned for M4.
        require(candidate.cutoff == "synthetic", "cutoff")?;

        let prompt = String::from_utf8(load(&candidate.prompt_digest)?).unwrap_or_default();
        let readable = (1..=MAX_TEXT).contains(&prompt.len()) && !prompt.contains('\0');
        require(readable, "prompt")?;
        let files = [&candidate.oracle_digest, &candidate.reference_digest];
        let files = [load(files[0])?, load(files[1])?];
        let oracle: Oracle = strict::typed(&strict::import(&files[0])?, "oracle")?;
        let solutions: Solutions = strict::typed(&strict::import(&files[1])?, "solutions")?;
        let version = [&*oracle.format, &*solutions.format];
        require(
            version == ["authored-oracle-1", "authored-solutions-1"],
            "version",
        )?;
        let suffix = oracle.canary.strip_prefix(CANARY).unwrap_or_default();
        let canary = oracle.canary == solutions.canary && suffix.len() == 32 && hex(suffix);
        require(canary, "canary")?;
        // An escaped marker would hide an exact copy of the file from `leak`.
        let markers = BTreeSet::from([oracle.canary.clone()]);
        let marked = |file: &Vec<u8>| leak(&markers, [("", &**file)].into_iter()).is_some();
        require(files.iter().all(marked), "canary")?;

        // Each check belongs to one requirement or guards existing behavior.
        let requirements = candidate.requirements;
        let regression = candidate.regression_checks;
        let names: BTreeSet<_> = requirements.iter().map(|r| &r.requirement_id).collect();
        require(
            names.len() == requirements.len()
                && requirements.iter().any(|r| r.mandatory)
                && requirements
                    .iter()
                    .all(|r| r.weight > 0 && !r.checks.is_empty())
                && oracle.task.weight > 0,
            "requirements",
        )?;
        let assigned = requirements.iter().flat_map(|r| &r.checks);
        let mut assigned: Vec<_> = assigned.chain(&regression).collect();
        let mut defined: Vec<_> = oracle.checks.iter().map(|c| &c.check_id).collect();
        assigned.sort();
        defined.sort();
        let unique: BTreeSet<_> = defined.iter().collect();
        let short = |c: &Check| c.input.len() <= MAX_TEXT && c.expected.len() <= MAX_TEXT;
        require(
            assigned == defined
                && unique.len() == defined.len()
                && defined.len() <= MAX_CHECKS
                && oracle.checks.iter().all(short),
            "checks",
        )?;

        let protected = &oracle.protected;
        let possible = |rule: &String| valid_rule(rule) && !base.blocks(rule);
        require(protected.iter().all(possible), "protected")?;
        // Changing the destination would also change a protected input.
        let guarded = |name: &str| protected.iter().any(|rule| covers(rule, name));
        require(
            base.links
                .iter()
                .all(|(name, dest)| !guarded(name) || guarded(dest)),
            "protected_link",
        )?;
        let guarded = solutions.regression.is_some() != regression.is_empty();
        require(guarded, "regression_control")?;
        let mut controls = Vec::<Control>::new();
        for (id, good, files) in [
            ("noop", false, Some(Files::new())),
            ("partial", false, Some(solutions.partial)),
            ("reference", true, Some(solutions.reference)),
            ("alternative", true, Some(solutions.alternative)),
            ("regression", false, solutions.regression),
        ] {
            let Some(files) = files else { continue };
            let patch = Patch::decode(&files)?;
            // Two controls with the same result would prove only one thing.
            let edited = patch.apply(base)?;
            let minimal = Patch::between(base, &edited) == patch;
            let distinct = controls.iter().all(|c| c.patch != patch);
            require(minimal && distinct, "redundant_edit")?;
            // A new file above a protected path would leave no room for it.
            let untouched = |rule: &String| {
                !edited.blocks(rule) && !patch.paths().any(|path| covers(rule, path))
            };
            require(protected.iter().all(untouched), "protected_path")?;
            controls.push(Control { id, good, patch });
        }
        Ok(Self {
            digest: String::new(),
            task: candidate.task_id,
            canary: oracle.canary,
            info: oracle.task,
            checks: oracle.checks,
            record,
            id,
            prompt,
            requirements,
            regression,
            protected: oracle.protected,
            controls,
        })
    }

    // A local test report can veto success. It cannot establish any
    // requirement, even if the author assigns it to a mandatory check.
    pub(super) fn check_project_tests(&self, enabled: bool) -> Result<()> {
        use super::verification::PROJECT_TESTS;
        let named = self.checks.iter().find(|c| *c.check_id == *PROJECT_TESTS);
        if enabled != named.is_some()
            || named.is_some_and(|c| {
                !c.input.is_empty()
                    || c.expected != "ok"
                    || !self.regression.iter().any(|id| **id == *PROJECT_TESTS)
            })
        {
            return Err(Refusal::Case(self.id.to_string(), "project_tests"));
        }
        Ok(())
    }

    pub(super) fn queries(&self) -> Vec<Query<'_>> {
        let checks = self.checks.iter();
        let query = checks.map(|check| Query {
            check_id: &check.check_id,
            input: &check.input,
        });
        query.collect()
    }
    /// Every path that a scripted edit adds, changes or deletes.
    pub(super) fn edited(&self) -> impl Iterator<Item = &str> {
        self.controls.iter().flat_map(|c| c.patch.paths())
    }
    pub(super) fn reference(&self) -> &Patch {
        let mut controls = self.controls.iter();
        &controls
            .find(|c| c.id == "reference")
            .expect("control")
            .patch
    }

    /// Answers can be large. Keep only what decides about the edit.
    fn shown(&self, seen: &Seen) -> Shown<'_> {
        Shown {
            digest: seen.digest.clone(),
            lost: seen.what == Observation::Lost,
            missing: matches!(&seen.what, Observation::Answers(rows) if rows.iter().any(|(_, answer)| answer.is_none())),
            failed: self.failed(&seen.what),
        }
    }
    /// Checks with a wrong answer, or `None` without a complete set.
    pub(super) fn failed(&self, seen: &Observation) -> Option<BTreeSet<&str>> {
        let Observation::Answers(answers) = seen else {
            return None;
        };
        let checks = self.checks.iter().zip(answers);
        let wrong = checks.filter(|(check, (_, answer))| answer.as_ref() != Some(&check.expected));
        Some(wrong.map(|(check, _)| &*check.check_id).collect())
    }
    /// Every check of a requirement has to pass. Optional ones never decide.
    pub(super) fn complete(&self, failed: &BTreeSet<&str>) -> bool {
        let met = |r: &Requirement| !r.checks.iter().any(|c| failed.contains(&**c));
        self.requirements.iter().filter(|r| r.mandatory).all(met)
    }
    pub(super) fn preserved(&self, failed: &BTreeSet<&str>) -> bool {
        !self.regression.iter().any(|c| failed.contains(&**c))
    }
    /// Count even optional requirements, once each. At most 1,000 weights
    /// of at most 2^53 - 1, so the scaled numerator fits in i128.
    pub(super) fn completion(&self, failed: &BTreeSet<&str>) -> Result<i64> {
        let (mut met, mut total) = (0, 0);
        for requirement in &self.requirements {
            let weight = i128::from(requirement.weight);
            total += weight;
            if requirement.checks.iter().all(|id| !failed.contains(&**id)) {
                met += weight;
            }
        }
        crate::score::round(met * 1_000_000, total).map_err(|_| Refusal::Limit("weight"))
    }

    fn status(&self, runs: &Runs<'_>) -> &'static str {
        if runs[0].digest != runs[1].digest || runs[0].lost {
            return "invalid";
        }
        match &runs[0].failed {
            Some(failed) if self.complete(failed) && self.preserved(failed) => "pass",
            _ => "fail",
        }
    }

    /// The digest of the project after each edit that the oracle has to accept.
    pub(super) fn solutions(&self, base: &Tree) -> Vec<String> {
        let good = self.controls.iter().filter(|control| control.good);
        let trees = good.map(|control| control.patch.apply(base).expect("checked edit"));
        trees.map(|tree| tree.digest().to_owned()).collect()
    }

    /// Run each control twice and decide whether the oracle can be trusted.
    pub(super) fn prove(&self, base: &Tree, session: &mut Session<'_>, seed: u64) -> Result<Proof> {
        let queries = self.queries();
        let mut runs = BTreeMap::new();
        let mut calibrated = BTreeMap::new();
        let mut rows = Vec::new();
        let mut detail = None;
        for control in &self.controls {
            let tree = control.patch.apply(base)?;
            let mut run = || -> Result<_> {
                let seen = session.observe(base, &tree, &queries, seed)?;
                if let (None, Some(reason)) = (&detail, &seen.reason) {
                    detail = Some(format!("{}: {reason}", control.id));
                }
                Ok(self.shown(&seen))
            };
            let seen = [run()?, run()?];
            let tree_digest = tree.digest();
            calibrated.insert(tree_digest.to_owned(), seen[0].digest.clone());
            let evidence = session.objects.keep(&json!({"format":"control-evidence-1",
                "candidate_id":self.id,"control_id":control.id,"seed":seed,
                "driver_digest":session.identity,"tree_digest":tree_digest,
                "runs":[seen[0].digest,seen[1].digest]}));
            rows.push(
                json!({"control_id":control.id,"observed":self.status(&seen),
                "expected":if control.good { "pass" } else { "fail" },"evidence_digest":evidence}),
            );
            runs.insert(control.id, seen);
        }
        Ok(Proof {
            reason: self.rejection(&runs),
            detail,
            calibrated,
            missing: runs["noop"][0].missing,
            noop: runs["noop"][0].digest.clone(),
            reference: runs["reference"][0].digest.clone(),
            rows,
        })
    }

    fn rejection(&self, runs: &BTreeMap<&str, Runs<'_>>) -> Option<&'static str> {
        let mut all = runs.values().flatten();
        if all.any(|run| run.lost) {
            return Some("unverified");
        }
        if runs.values().any(|run| run[0].digest != run[1].digest) {
            return Some("unstable");
        }
        let failed = |id: &str| runs[id][0].failed.as_ref();
        let Some(noop) = failed("noop") else {
            return Some("unverified");
        };
        if !self.preserved(noop) {
            return Some("base_regression");
        }
        // A requirement that already holds gives credit for doing nothing.
        let open = |r: &Requirement| r.checks.iter().any(|c| noop.contains(&**c));
        if !self.requirements.iter().all(open) {
            return Some("already_met");
        }
        for (id, reason) in [
            ("reference", "reference_rejected"),
            ("alternative", "alternative_rejected"),
        ] {
            if failed(id).is_none_or(|failed| !failed.is_empty()) {
                return Some(reason);
            }
        }
        // An incomplete edit builds and changes something, but not enough.
        match failed("partial") {
            Some(failed) if self.complete(failed) => return Some("partial_accepted"),
            Some(_) if runs["partial"][0].digest != runs["noop"][0].digest => (),
            _ => return Some("partial_unchanged"),
        }
        // The harmful edit does everything right, optional parts included. It
        // fails only because of what it breaks.
        let guards: BTreeSet<_> = self.regression.iter().map(|id| &**id).collect();
        let caught = |failed: &BTreeSet<&str>| !failed.is_empty() && failed.is_subset(&guards);
        if !self.regression.is_empty() && !failed("regression").is_some_and(caught) {
            return Some("regression_missed");
        }
        None
    }
}

/// What one run of a control showed. The digest covers every answer.
struct Shown<'a> {
    digest: String,
    lost: bool,
    missing: bool,
    failed: Option<BTreeSet<&'a str>>,
}
/// Two runs of one control with the same seed.
type Runs<'a> = [Shown<'a>; 2];

pub(super) struct Proof {
    /// `controls` of the validation record.
    pub(super) rows: Vec<Value>,
    /// Why the case has to stay out. `None` makes it eligible.
    pub(super) reason: Option<&'static str>,
    pub(super) detail: Option<String>,
    pub(super) calibrated: BTreeMap<String, String>,
    pub(super) missing: bool,
    /// Digests of what the preflight has to see again.
    pub(super) noop: String,
    pub(super) reference: String,
}
