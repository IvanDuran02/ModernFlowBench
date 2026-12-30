//! `authored-cases-1`: the one file in which a person writes tasks, checks and
//! example edits. Every ID, digest and frozen record is derived from it.
use super::{
    Refusal, Result,
    case::{Check, Files, Requirement, Task, leak, literal},
    driver::{Driver, Observation, Query},
    freeze::{Cases, Environment},
    hash,
    inventory::digest,
    prepared::{Limits, Preparation},
    records::{Id, Namespace, Stamp},
    strict,
    tree::{Content, Tree},
    verification::{PROJECT_TESTS, Probe, RustTests, Verification},
};
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const FORMAT: &str = "authored-cases-1";

/// One verifier grades every case of the file. Fields that are left out keep
/// the limits of the preparation or mean that no project tests run.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verifier {
    pub probe: Probe,
    pub question_timeout_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_tests: Option<RustTests>,
}

impl Verifier {
    /// Half of the memory can hold new files, as for `bench prepare`.
    pub fn limits(&self, prepared: &Limits) -> Result<Limits> {
        let mut limits = prepared.clone();
        if let Some(mib) = self.memory_mib {
            let bytes = mib.checked_mul(1 << 20);
            limits.memory_bytes = bytes.ok_or(Refusal::Config("verifier limits"))?;
            limits.scratch_bytes = limits.memory_bytes / 2;
        }
        if let Some(seconds) = self.timeout_seconds {
            limits.timeout_seconds = seconds;
        }
        Ok(limits)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    task_id: Id,
    task: Task,
    /// Optional only to say what a file without one needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    canary: Option<String>,
    prompt: String,
    requirements: Vec<Requirement>,
    regression_checks: Vec<Id>,
    protected: Vec<String>,
    checks: Vec<Check>,
    partial: Files,
    reference: Files,
    alternative: Files,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    regression: Option<Files>,
}

/// What has to change before the file can be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// Position in the file from 1, or `None` for the file as a whole.
    pub case: Option<usize>,
    /// The `task_id` as written, or empty.
    pub task: String,
    pub why: Refusal,
    /// Where the shape is wrong. Private, because it can quote the file.
    pub detail: String,
}

impl Fault {
    #[must_use]
    pub fn file(why: Refusal) -> Self {
        Self {
            case: None,
            task: String::new(),
            why,
            detail: String::new(),
        }
    }
    fn shape(detail: String) -> Self {
        Self {
            detail,
            ..Self::file(Refusal::Format("cases"))
        }
    }
    fn case(position: usize, case: &Case, reason: &'static str) -> Self {
        let id = candidate(&unsaved(), position);
        Self::file(Refusal::Case(id, reason)).of(position, &case.task_id)
    }
    fn of(mut self, case: usize, task: &str) -> Self {
        self.case = Some(case);
        self.task = task.into();
        self
    }
}

/// The candidate for this position in the file. All candidates of one file
/// share the name of its saved set.
#[must_use]
pub fn candidate(set: &Namespace, position: usize) -> String {
    format!("candidate{position}_{}", &**set)
}

/// How a case would notice that something else broke.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Regression {
    /// Answers are compared outside of the project.
    External,
    /// Only tests of the project, which run together with the edited code.
    CoResident,
    None,
}

/// What trying a case involves.
pub struct Outline<'a> {
    pub position: usize,
    pub task: &'a str,
    pub regression: Regression,
    /// Questions to one build, without the tests of the project.
    pub questions: usize,
    /// The most that [`Cases::validate`] calls the driver for this case. An
    /// edit that does not build needs a second look at the project.
    pub most_calls: usize,
}

/// The calls before the first case, for the unchanged project.
pub const HEALTH_CALLS: usize = 2;

/// A readable file. Only [`Self::examine`] tells whether its cases fit a project.
#[derive(Clone)]
pub struct Authored {
    document: Value,
    verifier: Verifier,
    cases: Vec<(usize, Case)>,
    /// Cases that could not be read, which `cases` lacks.
    faults: Vec<Fault>,
}

/// The set of a file that nobody has saved yet.
fn unsaved() -> Namespace {
    Namespace::try_from("0".repeat(32)).expect("namespace")
}

impl Authored {
    pub fn read(bytes: &[u8]) -> std::result::Result<Self, Vec<Fault>> {
        let document = strict::import(bytes).map_err(|why| {
            let mut fault = Fault::file(why);
            if fault.why == Refusal::Format("json") {
                // The strict reader does not say where it stopped.
                let plain = serde_json::from_slice::<IgnoredAny>(bytes).err();
                fault.detail = plain.map_or_else(
                    || "a key is repeated, a number is not a whole number up to 2^53, or lists and objects are nested too deeply".into(),
                    |error| error.to_string(),
                );
            }
            vec![fault]
        })?;
        let mut file = Self::parse(document)?;
        // An escaped marker would hide an exact copy of this file from `leak`.
        let literal = literal(bytes);
        let found = |(_, case): &(usize, Case)| {
            let marker = case.canary.as_deref();
            marker.is_none_or(|marker| literal.contains(marker.as_bytes()))
        };
        let (cases, hidden) = file.cases.into_iter().partition(found);
        file.cases = cases;
        for (n, case) in hidden {
            let mut fault = Fault::case(n, &case, "canary");
            fault.detail =
                "the marker is not mfb-canary- and 32 digits, or it is written with JSON escapes"
                    .into();
            file.faults.push(fault);
        }
        file.faults.sort_by_key(|fault| fault.case);
        Ok(file)
    }

    pub fn parse(document: Value) -> std::result::Result<Self, Vec<Fault>> {
        #[derive(Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            format: String,
            verifier: Value,
            cases: Vec<Value>,
        }
        let whole = |detail| vec![Fault::shape(detail)];
        let file: File = shape(&document).map_err(whole)?;
        if file.format != FORMAT {
            return Err(whole(format!("this version reads {FORMAT} only")));
        }
        let mut faults = Vec::new();
        // The tests have no order, but the type sorts them.
        let mut verifier = file.verifier;
        if let Some(Value::Array(names)) = verifier.pointer_mut("/project_tests/names") {
            names.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
        let verifier = shape(&verifier).map_err(|text| format!("verifier: {text}"));
        let mut cases = Vec::new();
        for (n, case) in (1..).zip(&file.cases) {
            match read_case(case) {
                Ok(case) => cases.push((n, case)),
                Err(detail) => {
                    let task = case["task_id"].as_str().unwrap_or_default();
                    faults.push(Fault::shape(detail).of(n, task));
                }
            }
        }
        match verifier {
            Ok(verifier) => Ok(Self {
                document,
                verifier,
                cases,
                faults,
            }),
            Err(detail) => {
                faults.insert(0, Fault::shape(detail));
                Err(faults)
            }
        }
    }

    #[must_use]
    pub fn verifier(&self) -> &Verifier {
        &self.verifier
    }
    /// The complete file. It contains prompts, answers and edits.
    #[must_use]
    pub fn document(&self) -> &Value {
        &self.document
    }
    /// Cases with another shape than documented, or with an escaped marker.
    #[must_use]
    pub fn faults(&self) -> &[Fault] {
        &self.faults
    }
    /// Keep only the cases at these positions. `document` stays the whole
    /// file. `None` if there is no such case.
    #[must_use]
    pub fn select(mut self, positions: &BTreeSet<usize>) -> Option<Self> {
        self.cases.retain(|(n, _)| positions.contains(n));
        (self.cases.len() == positions.len()).then_some(self)
    }
    /// Names the verifier settings and the content of the kept cases.
    #[must_use]
    pub fn digest(&self) -> String {
        let cases = self
            .cases
            .iter()
            .map(|(n, _)| &self.document["cases"][n - 1]);
        let cases: Vec<_> = cases.collect();
        digest(&json!([FORMAT, self.document["verifier"], cases]))
    }
    /// Every readable case in the order of the file.
    pub fn outlines(&self) -> impl Iterator<Item = Outline<'_>> {
        self.cases.iter().map(|(position, case)| {
            let tests = |id: &&Id| &***id == PROJECT_TESTS;
            let own = case.regression_checks.iter().filter(tests).count();
            let edits = 3 + usize::from(case.regression.is_some());
            Outline {
                position: *position,
                task: &case.task_id,
                regression: match case.regression_checks.len() {
                    0 => Regression::None,
                    all if all == own => Regression::CoResident,
                    _ => Regression::External,
                },
                questions: case.checks.len() - own,
                most_calls: 2 + 4 * edits,
            }
        })
    }
    /// Position and task of every readable case.
    pub fn tasks(&self) -> impl Iterator<Item = (usize, &str)> {
        self.cases.iter().map(|(n, case)| (*n, &*case.task_id))
    }

    /// Everything that can be wrong before something runs, with the first
    /// fault of every case. Each case has to be fine alone before it is
    /// compared with the others. Nothing is built, so a success only means
    /// that the cases can be tried.
    pub fn examine(
        &self,
        tree: Tree,
        preparation: Preparation,
        pin: &Verification,
    ) -> std::result::Result<(), Vec<Fault>> {
        let set = unsaved();
        let stamp = Stamp {
            namespace: set.clone(),
            created_ms: 0,
        };
        let mut faults = self.faults.clone();
        let environment =
            match Environment::prepared(stamp, tree, preparation, &mut Unbuilt(json!(pin))) {
                Ok(environment) => environment,
                Err(why) => {
                    faults.insert(0, Fault::file(why));
                    return Err(faults);
                }
            };
        let whole = import(&self.cases, environment.clone(), &set).err();
        if self.cases.is_empty() && !faults.is_empty() {
            // Nobody could read a case, which is no fault of its own.
        } else if let Some(why @ Refusal::Limit("cases")) = whole {
            faults.push(Fault::file(why));
        } else if whole.is_some() {
            // The first problem is not enough. Look at each case alone, then
            // at all that are fine.
            let markers = self
                .cases
                .iter()
                .filter_map(|(_, case)| case.canary.clone());
            let markers: BTreeSet<_> = markers.collect();
            let mut seen = BTreeSet::new();
            let mut fine = Vec::new();
            for (n, case) in &self.cases {
                let names = [Some(&*case.task_id), case.canary.as_deref()];
                let mut names = names.into_iter().enumerate();
                let new = names.by_ref().filter(|name| seen.insert(*name)).count() == 2;
                if leak(&markers, [("", case.prompt.as_bytes())].into_iter()).is_some() {
                    faults.push(Fault::case(*n, case, "leak"));
                    continue;
                }
                let alone = [(*n, case.clone())];
                match import(&alone, environment.clone(), &set).err() {
                    // The marker of a probe can belong to another case.
                    None | Some(Refusal::Config("probe marker")) if new => {
                        fine.push((*n, case.clone()));
                    }
                    None | Some(Refusal::Config("probe marker")) => {
                        faults.push(Fault::case(*n, case, "duplicate"));
                    }
                    Some(why) => faults.push(Fault::file(why).of(*n, &case.task_id)),
                }
            }
            if let Some(why) = import(&fine, environment, &set).err()
                // The marker can belong to a case that was left out.
                && (faults.is_empty() || !fine.is_empty() && why != Refusal::Config("probe marker"))
            {
                faults.push(Fault::file(why));
            }
        }
        faults.sort_by_key(|fault| fault.case);
        if faults.is_empty() {
            Ok(())
        } else {
            Err(faults)
        }
    }

    /// Import all cases into a new environment. `set` names the saved file.
    pub fn import(&self, environment: Environment, set: &Namespace) -> Result<Cases> {
        if !self.faults.is_empty() {
            return Err(Refusal::Format("cases"));
        }
        import(&self.cases, environment, set)
    }
}

/// Derive the frozen candidate records and their private files.
fn import(cases: &[(usize, Case)], environment: Environment, set: &Namespace) -> Result<Cases> {
    let [inventory, parent] = ["inventory", "environment"].map(|kind| environment.stamp.id(kind));
    let mut records = Vec::new();
    let mut blobs = BTreeMap::new();
    for (n, case) in cases {
        let id = candidate(set, *n);
        let Some(canary) = &case.canary else {
            return Err(Refusal::Case(id, "canary"));
        };
        let oracle = json!({"format":"authored-oracle-1","canary":canary,"task":case.task,
            "protected":case.protected,"checks":case.checks});
        let solutions = json!({"format":"authored-solutions-1","canary":canary,
            "partial":case.partial,"reference":case.reference,"alternative":case.alternative,
            "regression":case.regression});
        let files = [
            case.prompt.clone(),
            oracle.to_string(),
            solutions.to_string(),
        ];
        let [prompt, oracle, solutions] = files.map(|text| {
            let id = hash(text.as_bytes());
            blobs.insert(id.clone(), text.into_bytes());
            id
        });
        records.push(
            json!({"schema_version":"1.0","kind":"candidate","candidate_id":id,
            "task_id":case.task_id,"inventory_id":inventory,"environment_id":parent,
            "prompt_digest":prompt,"oracle_digest":oracle,"reference_digest":solutions,
            "cutoff":"synthetic","requirements":case.requirements,
            "regression_checks":case.regression_checks}),
        );
    }
    let manifest = Value::from(records).to_string();
    environment.import(manifest.as_bytes(), |id| blobs.get(id).cloned())
}

/// Stands in for the verifier while nothing may run. What it reports about the
/// project is made up, so nothing that depends on it leaves this module.
struct Unbuilt(Value);
impl Driver for Unbuilt {
    fn identity(&self) -> String {
        digest(&self.0)
    }
    fn verifier(&self) -> Option<Value> {
        Some(self.0.clone())
    }
    fn observe(&mut self, _: &Tree, _: &[Query<'_>], _: u64) -> Observation {
        Observation::Answers(vec![])
    }
}

/// Decode exactly the documented shape, or say what differs from it.
fn shape<T: Serialize + DeserializeOwned>(value: &Value) -> std::result::Result<T, String> {
    let typed = T::deserialize(value).map_err(|error| match error.to_string().as_str() {
        "Id" => {
            "an identifier has 1 to 64 characters from a-z, 0-9, _ and -, and starts with a letter"
                .into()
        }
        other => other.to_owned(),
    })?;
    match serde_json::to_value(&typed) {
        Ok(again) if again == *value => Ok(typed),
        _ => Err("an object is written as a list, a name as a number or twice, or a field that can be left out is null".into()),
    }
}

/// The part that is wrong comes first, because the decoder does not name it.
fn read_case(value: &Value) -> std::result::Result<Case, String> {
    fn rows<T: Serialize + DeserializeOwned>(case: &Value, list: &str) -> Option<String> {
        let rows = case[list].as_array().into_iter().flatten();
        let wrong = |(n, row)| Some(format!("{list}, number {n}: {}", shape::<T>(row).err()?));
        (1..).zip(rows).find_map(wrong)
    }
    let files = |edit: &str| {
        let rows = value[edit].as_object().into_iter().flatten();
        let mut rows = rows.filter(|(_, file)| !file.is_null());
        rows.find_map(|(path, file)| {
            let text = shape::<Content>(file).err()?;
            Some(format!("{edit}, file {path}: {text}"))
        })
    };
    shape(value).map_err(|text| {
        rows::<Requirement>(value, "requirements")
            .or_else(|| rows::<Check>(value, "checks"))
            .or_else(|| {
                let edits = ["partial", "reference", "alternative", "regression"];
                edits.into_iter().find_map(files)
            })
            .unwrap_or(text)
    })
}

#[cfg(test)]
mod tests;
