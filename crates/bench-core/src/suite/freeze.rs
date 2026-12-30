//! Pin a project, import its cases, prove their oracles and freeze the result.
use super::{
    Refusal, Result,
    case::{Case, leak},
    context::classify,
    driver::{Call, Driver, Observation, Replay, Session},
    hash,
    records::{Id, Objects, Sha, Stamp, fetch, field},
    strict::{self, SAFE},
    tree::{File, Tree},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Largest prompt, oracle or solution file accepted by an import.
pub const MAX_BLOB: usize = 4 << 20;
const MAX_BLOBS: usize = 64 << 20;
const MAX_CASES: usize = 1_000;
const MAX_STACK: usize = 1_000;

/// A pinned project that builds repeatably with one driver.
#[derive(Clone)]
pub struct Environment {
    pub(super) stamp: Stamp,
    pub(super) tree: Tree,
    stack: BTreeSet<Id>,
    recipe: BTreeMap<Id, String>,
    pub(super) identity: Sha,
    pub(super) verifier: Option<Value>,
    calls: Vec<Call>,
    objects: Objects,
    parents: [String; 2],
}

impl Environment {
    /// Only synthetic projects can be pinned until `prepare` exists.
    pub fn synthetic(
        stamp: Stamp,
        tree: Tree,
        stack: BTreeSet<Id>,
        recipe: BTreeMap<Id, String>,
        driver: &mut dyn Driver,
    ) -> Result<Self> {
        stamp.check()?;
        if stack.len() > MAX_STACK {
            return Err(Refusal::Limit("stack"));
        }
        // Both verifier-1 recipes materialize regular files only. This also
        // runs when a frozen suite or plan is rechecked with a new driver.
        if let Some(path) = tree.links.keys().next()
            && driver
                .verifier()
                .is_some_and(|pin| pin["format"] == "verifier-1")
        {
            return Err(Refusal::Link(
                path.clone(),
                "The built-in Parcel and Rewards verifiers cannot build symbolic links. Select a project with regular files only.",
            ));
        }
        let identity = Sha::try_from(driver.identity())?;
        let verifier = driver.verifier().filter(|v| v["format"] == "verifier-2");
        if let Some(pin) = &verifier {
            let pin = super::verification::Verification::read(pin, &identity)?;
            if *pin.snapshot_digest != *tree.digest() {
                return Err(Refusal::Mismatch);
            }
        }
        let mut session = Session::new(driver, &identity, vec![], Objects::default())?;
        let runs = [session.call(&tree, &[], 0)?, session.call(&tree, &[], 0)?];
        if runs
            .iter()
            .any(|run| run.what != Observation::Answers(vec![]))
        {
            return Err(Refusal::Unhealthy);
        }
        let Session {
            calls, mut objects, ..
        } = session;
        for file in tree.files().values() {
            objects.add(file.shared());
        }
        let snapshot = objects.keep(&tree.snapshot());
        let exclusions = objects.keep(&json!([]));
        let paths = tree.files().keys();
        let context = paths.filter(|path| classify(path).is_some());
        let context: BTreeSet<_> = context.map(|path| hash(path.as_bytes())).collect();
        let context = objects.keep(&json!(context));
        let inventory = objects.record(
            &stamp,
            json!({"kind":"inventory","inventory_id":stamp.id("inventory"),
                "snapshot_digest":snapshot,"vcs":"plain","source":"fixture","stack":stack,
                "exclusions_digest":exclusions,"history":"none","context_index_digest":context}),
            &[],
            &[&snapshot, &exclusions, &context],
        );
        let plan = objects.keep(&json!(recipe));
        let health = objects.keep(&json!({"format":"health-1","driver_digest":identity,
            "tree_digest":tree.digest(),"runs":[runs[0].digest,runs[1].digest]}));
        let environment = objects.record(
            &stamp,
            json!({"kind":"environment","environment_id":stamp.id("environment"),
                "inventory_id":stamp.id("inventory"),"recipe_digest":plan,"image_digest":null,
                "resource":"synthetic","isolation":"synthetic","health_digest":health}),
            &[&inventory],
            &[&plan, &health],
        );
        Ok(Self {
            calls,
            stamp,
            tree,
            stack,
            recipe,
            identity,
            verifier,
            objects,
            parents: [inventory, environment],
        })
    }

    /// Read a JSON array of frozen v1.0 candidate records. `blob` supplies the
    /// bytes behind each digest. They are verified here before use.
    pub fn import(
        mut self,
        manifest: &[u8],
        mut blob: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Cases> {
        let Value::Array(candidates) = strict::import(manifest)? else {
            return Err(Refusal::Format("cases"));
        };
        if !(1..=MAX_CASES).contains(&candidates.len()) {
            return Err(Refusal::Limit("cases"));
        }
        let mut total = 0;
        let mut load = |id: &Sha| {
            let bytes = blob(id).ok_or_else(|| Refusal::Blob(id.to_string()))?;
            if bytes.len() > MAX_BLOB {
                return Err(Refusal::Limit("blob"));
            }
            if hash(&bytes) != **id {
                return Err(Refusal::Blob(id.to_string()));
            }
            total += bytes.len();
            if total > MAX_BLOBS {
                return Err(Refusal::Limit("blobs"));
            }
            self.objects.add(bytes.as_slice().into());
            Ok(bytes)
        };
        let ids = ["inventory", "environment"].map(|kind| self.stamp.id(kind));
        let cases = candidates.into_iter();
        let cases = cases.map(|record| Case::decode(record, &ids, &self.tree, &mut load));
        let mut cases = cases.collect::<Result<Vec<_>>>()?;
        cases.sort_by(|a, b| a.task.cmp(&b.task));

        let mut seen = BTreeSet::new();
        for case in &cases {
            let names = [&*case.id, &*case.task, &case.canary];
            for name in names.into_iter().enumerate() {
                if !seen.insert(name) {
                    return Err(Refusal::Case(case.id.to_string(), "duplicate"));
                }
            }
        }
        if cases.iter().map(|case| case.info.weight).sum::<u64>() > SAFE {
            return Err(Refusal::Limit("weight"));
        }
        let markers = cases.iter().map(|case| case.canary.clone()).collect();
        if let Some(pin) = &self.verifier {
            super::verification::Verification::read(pin, &self.identity)?.bind(&markers, &cases)?;
        }
        let prompts = cases.iter().map(|case| ("prompt", case.prompt.as_bytes()));
        let files = self.tree.files().iter();
        let visible = files.map(|(path, file)| (path.as_str(), file.bytes()));
        if let Some(place) = leak(&markers, visible.chain(prompts)) {
            return Err(Refusal::Leak(place));
        }
        for case in &mut cases {
            let blobs = ["prompt_digest", "oracle_digest", "reference_digest"];
            let blobs = blobs.map(|name| field(&case.record, name));
            let parents = [&*self.parents[0], &*self.parents[1]];
            let record = case.record.clone();
            case.digest = self.objects.record(&self.stamp, record, &parents, &blobs);
        }
        Ok(Cases {
            env: self,
            markers,
            cases,
        })
    }
}

/// Imported cases. Nothing has shown yet that their oracles work.
pub struct Cases {
    env: Environment,
    markers: BTreeSet<String>,
    cases: Vec<Case>,
}

/// A case that stayed out of the suite, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rejection {
    pub candidate_id: String,
    pub validation_id: String,
    pub reason: &'static str,
    /// The solution without answers and why, right after its controls ran. It
    /// is not part of any record, so a reopened suite does not have it.
    #[serde(skip)]
    pub detail: Option<String>,
}

/// An eligible case and what its controls showed on the unmodified project.
#[derive(Clone)]
pub(super) struct Entry {
    pub(super) case: Case,
    validation_id: String,
    pub(super) calibrated: BTreeMap<String, String>,
    pub(super) missing: bool,
    pub(super) noop: String,
    pub(super) reference: String,
}

impl Cases {
    /// Run every scripted control twice. The seed is part of the evidence.
    pub fn validate(self, driver: &mut dyn Driver, seed: u64) -> Result<Validated> {
        let mut env = self.env;
        if seed > SAFE {
            return Err(Refusal::Limit("seed"));
        }
        let mut session = Session::new(driver, &env.identity, env.calls, env.objects)?;
        let candidates = self.cases.iter().map(|case| case.record.clone()).collect();
        let mut entries = Vec::new();
        let mut rejected = Vec::new();
        let mut validations = Vec::new();
        let mut controls = BTreeSet::new();
        for (n, case) in (1..).zip(self.cases) {
            let proof = case.prove(&env.tree, &mut session, seed)?;
            for row in &proof.rows {
                controls.insert((
                    case.id.to_string(),
                    (
                        field(row, "control_id").to_owned(),
                        field(row, "observed").to_owned(),
                    ),
                ));
            }
            let (quality, disposition) = match proof.reason {
                None => (json!("B"), "eligible"),
                // Without evidence there is nothing to rate.
                Some("unverified") => (Value::Null, "quarantine"),
                Some(_) => (json!("C"), "quarantine"),
            };
            let validation_id = env.stamp.id(&format!("validation{n}"));
            let evidence = proof.rows.iter().map(|row| field(row, "evidence_digest"));
            let evidence: Vec<_> = evidence.collect();
            validations.push(session.objects.record(
                &env.stamp,
                json!({"kind":"validation","validation_id":validation_id,"candidate_id":case.id,
                    "controls":proof.rows,"quality":quality,"disposition":disposition,
                    "independent_review":false}),
                &[&case.digest],
                &evidence,
            ));
            match proof.reason {
                Some(reason) => rejected.push(Rejection {
                    candidate_id: case.id.into(),
                    validation_id,
                    reason,
                    detail: proof.detail,
                }),
                None => entries.push(Entry {
                    case,
                    validation_id,
                    calibrated: proof.calibrated,
                    missing: proof.missing,
                    noop: proof.noop,
                    reference: proof.reference,
                }),
            }
        }
        (env.calls, env.objects) = (session.calls, session.objects);
        Ok(Validated {
            env,
            markers: self.markers,
            seed,
            candidates,
            validations,
            controls,
            entries,
            rejected,
        })
    }
}

// Case, scripted edit and observed verdict, including quarantined cases.
type Controls = BTreeSet<(String, (String, String))>;

/// Every case has a recorded result. Some may have been rejected.
pub struct Validated {
    env: Environment,
    markers: BTreeSet<String>,
    seed: u64,
    candidates: Vec<Value>,
    /// Digests of all validation records.
    validations: Vec<String>,
    entries: Vec<Entry>,
    controls: Controls,
    rejected: Vec<Rejection>,
}

/// `frozen-suite-1` or `frozen-suite-2`. The inputs of a suite and everything its driver saw.
/// Conclusions are left out because they have to be derived again.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: String,
    stamp: Stamp,
    stack: BTreeSet<Id>,
    recipe: BTreeMap<Id, String>,
    files: BTreeMap<String, Stored>,
    driver_digest: Sha,
    #[serde(skip_serializing_if = "Option::is_none")]
    verifier: Option<Value>,
    candidates: Vec<Value>,
    seed: u64,
    calls: Vec<Call>,
}
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Stored {
    Regular { exec: bool, digest: Sha },
    Link { link: Sha },
}

fn suite_format(current: bool) -> &'static str {
    if current {
        "frozen-suite-2"
    } else {
        "frozen-suite-1"
    }
}

impl Validated {
    #[must_use]
    pub fn rejected(&self) -> &[Rejection] {
        &self.rejected
    }
    /// Keep the eligible cases, and a visible reason for each of the others.
    pub fn freeze(self) -> Result<Suite> {
        let mut env = self.env;
        if self.entries.is_empty() {
            return Err(Refusal::NoEligibleCase(self.rejected));
        }
        let stored = |(path, file): (&String, &File)| {
            let digest = Sha::try_from(file.digest().to_owned()).expect("file digest");
            let row = if file.target().is_some() {
                Stored::Link { link: digest }
            } else {
                Stored::Regular {
                    exec: file.exec(),
                    digest,
                }
            };
            (path.clone(), row)
        };
        let index = env.objects.keep(&json!(Index {
            format: suite_format(env.tree.has_links() || env.verifier.is_some()).into(),
            verifier: env.verifier.clone(),
            stamp: env.stamp.clone(),
            stack: env.stack.clone(),
            recipe: env.recipe.clone(),
            files: env.tree.files().iter().map(stored).collect(),
            driver_digest: env.identity.clone(),
            candidates: self.candidates,
            seed: self.seed,
            calls: std::mem::take(&mut env.calls),
        }));
        let rejections = env
            .objects
            .keep(&json!({"format":"rejections-1","index_digest":index,
            "rejected":self.rejected}));
        let entries: Vec<_> = self
            .entries
            .iter()
            .map(|entry| {
                json!({"task_id":entry.case.task,"candidate_id":entry.case.id,
                    "validation_id":entry.validation_id})
            })
            .collect();
        let parents: Vec<_> = self.validations.iter().map(String::as_str).collect();
        let digest = env.objects.record(
            &env.stamp,
            json!({"kind":"suite","suite_id":env.stamp.id("suite"),"entries":entries,
                "rejections_digest":rejections}),
            &parents,
            &[&rejections, &index],
        );
        env.objects.readable()?;
        Ok(Suite {
            env,
            markers: self.markers,
            seed: self.seed,
            entries: self.entries,
            rejected: self.rejected,
            controls: self.controls,
            digest,
        })
    }
}

/// A frozen, nonempty set of eligible cases. Several plans can share it.
#[derive(Clone)]
pub struct Suite {
    pub(super) env: Environment,
    /// Canaries of every imported case, including rejected ones.
    pub(super) markers: BTreeSet<String>,
    /// Used again by each preflight, so that answers stay comparable.
    pub(super) seed: u64,
    pub(super) entries: Vec<Entry>,
    controls: Controls,
    rejected: Vec<Rejection>,
    digest: String,
}

impl Suite {
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    #[must_use]
    pub fn rejected(&self) -> &[Rejection] {
        &self.rejected
    }
    pub fn tasks(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| &*entry.case.task)
    }
    /// Every record behind the suite and everything `reopen` needs.
    #[must_use]
    pub fn objects(&self) -> &Objects {
        &self.env.objects
    }

    /// Build a suite again from stored objects. `digest` is trusted. The
    /// objects are not, and neither is any conclusion recorded in them.
    pub fn reopen(digest: &str, mut object: impl FnMut(&str) -> Option<Vec<u8>>) -> Result<Self> {
        let index = Index::find(digest, &mut object)?;
        let mut replay = Replay::load(&index.driver_digest, &index.calls, false, &mut object)?;
        replay.verifier = index.verifier.clone();
        let suite = index.build(&mut object, &mut replay)?;
        if suite.digest != digest {
            return Err(Refusal::Mismatch);
        }
        suite.objects().stored(&mut object)?;
        Ok(suite)
    }

    pub(super) fn check_controls(&self, other: &Self) -> Result<()> {
        if let Some((case, _)) = other
            .controls
            .iter()
            .find(|(_, (_, status))| status == "invalid")
        {
            return Err(Refusal::Unverified(case.clone(), "controls"));
        }
        agree(&self.controls, &other.controls)
    }

    /// Repeat a recheck from its recorded inputs, always against this suite.
    pub(super) fn replay_recheck(
        &self,
        id: &str,
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        let index = Index::find(id, object)?;
        let mut replay = Replay::load(&index.driver_digest, &index.calls, false, object)?;
        replay.verifier = index.verifier;
        let checked = self.recheck(index.stamp, &mut replay)?;
        if checked.digest() != id {
            return Err(Refusal::Mismatch);
        }
        checked.objects().stored(object)?;
        Ok(checked)
    }

    /// Repeat every control with another driver, such as the final verifier.
    /// Returns a suite with the new evidence, whose records are named by
    /// `stamp`. A different decision about any case is refused.
    pub fn recheck(&self, stamp: Stamp, driver: &mut dyn Driver) -> Result<Self> {
        if stamp.namespace == self.env.stamp.namespace {
            return Err(Refusal::Config("namespace"));
        }
        let mut object = |id: &str| self.objects().get(id).map(<[u8]>::to_vec);
        let mut index = Index::find(&self.digest, &mut object)?;
        // The new environment gets its own records, and each case names them.
        for candidate in &mut index.candidates {
            for kind in ["inventory", "environment"] {
                candidate[format!("{kind}_id")] = json!(stamp.id(kind));
            }
        }
        index.stamp = stamp;
        let again = index.build(&mut object, driver);
        let rejected = match &again {
            Ok(suite) => &suite.rejected,
            Err(Refusal::NoEligibleCase(rejected)) => rejected,
            Err(_) => return again,
        };
        let decisions = |rejected: &[Rejection]| {
            let rows = rejected.iter();
            rows.map(|r| (r.candidate_id.clone(), r.reason)).collect()
        };
        // A driver without a usable result decided nothing. Two of them do not
        // agree either.
        if let Some(row) = rejected.iter().find(|r| r.reason == "unverified") {
            let id = row.candidate_id.clone();
            return Err(Refusal::Unverified(id, "controls"));
        }
        agree(&decisions(&self.rejected), &decisions(rejected))?;
        again
    }
}

/// Compare the reasons that two drivers gave for leaving something out.
pub(super) fn agree<T: Ord>(
    old: &BTreeSet<(String, T)>,
    new: &BTreeSet<(String, T)>,
) -> Result<()> {
    let changed: BTreeSet<_> = old.symmetric_difference(new).map(|d| d.0.clone()).collect();
    if changed.is_empty() {
        Ok(())
    } else {
        Err(Refusal::Disagreement(changed))
    }
}

impl Index {
    fn find(digest: &str, object: &mut impl FnMut(&str) -> Option<Vec<u8>>) -> Result<Self> {
        let suite = fetch(digest, object)?;
        let rejections = fetch(field(&suite, "rejections_digest"), object)?;
        let index = fetch(field(&rejections, "index_digest"), object)?;
        let index: Self = strict::typed(&index, "suite")?;
        let current = index.verifier.is_some()
            || index
                .files
                .values()
                .any(|row| matches!(row, Stored::Link { .. }));
        if index.format != suite_format(current) {
            return Err(Refusal::Format("suite"));
        }
        Ok(index)
    }

    fn build(
        &self,
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
        driver: &mut dyn Driver,
    ) -> Result<Suite> {
        let mut files = BTreeMap::new();
        for (path, stored) in &self.files {
            let id = match stored {
                Stored::Regular { digest, .. } => digest,
                Stored::Link { link } => link,
            };
            let bytes = object(id).filter(|bytes| hash(bytes) == **id);
            let bytes = bytes.ok_or_else(|| Refusal::Blob(id.to_string()))?;
            let file = match stored {
                Stored::Regular { exec, .. } => File::new(*exec, &bytes),
                Stored::Link { .. } => {
                    File::link(std::str::from_utf8(&bytes).map_err(|_| Refusal::Format("link"))?)
                }
            };
            files.insert(path.clone(), file);
        }
        let (stack, recipe) = (self.stack.clone(), self.recipe.clone());
        Environment::synthetic(self.stamp.clone(), Tree::new(files)?, stack, recipe, driver)?
            .import(json!(self.candidates).to_string().as_bytes(), object)?
            .validate(driver, self.seed)?
            .freeze()
    }
}
