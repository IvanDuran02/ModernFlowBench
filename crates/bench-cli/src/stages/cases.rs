//! The authored cases for one environment. They contain prompts, answers and
//! example edits. Nothing in here has shown that a case works.
use super::{Error, Result, Stored, environment, load, lock, name, publish, random};
use crate::broker::storage::DirectoryLock;
use modernflowbench_core::suite::{MAX_JSON, Namespace, authored::Authored};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// One saved file. All its candidates carry the name of the set.
pub struct Cases {
    pub environment_id: String,
    pub authored: Authored,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: String,
    id: String,
    environment_id: String,
    cases: Value,
}

impl Stored for Binding {
    const FORMAT: &'static str = "cases-stage-1";
    /// The largest file that can be imported, and the fields around it.
    const LIMIT: usize = MAX_JSON + 4096;
}

impl Binding {
    fn open(self, lock: &DirectoryLock, id: &str) -> Result<Cases> {
        if self.id != id {
            return Err(Error::Damaged);
        }
        environment::find(lock, &self.environment_id)?;
        match Authored::parse(self.cases) {
            Ok(authored) if authored.faults().is_empty() => Ok(Cases {
                environment_id: self.environment_id,
                authored,
            }),
            _ => Err(Error::Damaged),
        }
    }
}

fn id(set: &Namespace) -> String {
    format!("cases_{}", &**set)
}

/// Every import gets a set of its own, even with the same file.
pub fn save_cases(state: &Path, environment_id: &str, authored: &Authored) -> Result<Namespace> {
    let set = Namespace::try_from(random()?).expect("32 hexadecimal digits");
    save(state, &set, environment_id, authored)?;
    Ok(set)
}

pub(super) fn save(
    state: &Path,
    set: &Namespace,
    environment_id: &str,
    authored: &Authored,
) -> Result<()> {
    let binding = || Binding {
        format: Binding::FORMAT.into(),
        id: id(set),
        environment_id: environment_id.into(),
        cases: authored.document().clone(),
    };
    let file = name(&id(set), "cases_")?;
    let lock = lock(state)?;
    binding().open(&lock, &id(set))?;
    publish(&lock, &file, &binding())
}

/// Later commands still compare the project and import every case again.
pub fn cases(state: &Path, set: &Namespace) -> Result<Cases> {
    let file = name(&id(set), "cases_")?;
    let lock = lock(state)?;
    load::<Binding>(&lock, &file)?.open(&lock, &id(set))
}
