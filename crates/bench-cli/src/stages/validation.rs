//! What a validation showed. The evidence already lies in the store of the
//! later suite, but no command finds a suite there before it is frozen.
use super::{Error, Result, Stored, environment, load, lock, name, publish};
use crate::suite::{self, Store};
use modernflowbench_core::suite::{Namespace, Sha, Suite};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The cases that were tried, and everything that they were tried with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tried {
    pub environment_id: String,
    /// The saved file and the positions of the cases in it.
    pub set: Namespace,
    pub positions: BTreeSet<usize>,
    /// Names the source, tools, verifier and cases, like the permission.
    pub subject: Sha,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: String,
    id: String,
    environment_id: String,
    cases_id: String,
    positions: BTreeSet<usize>,
    subject: Sha,
    object_digest: Sha,
}

impl Stored for Binding {
    const FORMAT: &'static str = "validation-stage-1";
}

fn id(validation: &Namespace) -> String {
    format!("validation_{}", &**validation)
}

fn folder(state: &Path, validation: &Namespace) -> PathBuf {
    state.join(format!("suite_{}", &**validation))
}

fn belongs(suite: &Suite, validation: &Namespace) -> bool {
    let own = |[_, id]: [&str; 2]| id.ends_with(&**validation);
    suite.eligible().all(own)
}

/// The namespace of the suite also names its validation.
pub fn save_validation(
    state: &Path,
    validation: &Namespace,
    tried: &Tried,
    suite: &Suite,
) -> Result<()> {
    let binding = Binding {
        format: Binding::FORMAT.into(),
        id: id(validation),
        environment_id: tried.environment_id.clone(),
        cases_id: format!("cases_{}", &*tried.set),
        positions: tried.positions.clone(),
        subject: tried.subject.clone(),
        object_digest: suite.digest().to_owned().try_into().expect("sha256"),
    };
    if !belongs(suite, validation) {
        return Err(Error::Conflict);
    }
    let file = name(&binding.id, "validation_")?;
    let lock = lock(state)?;
    environment::find(&lock, &tried.environment_id)?;
    let mut store = match Store::create(&folder(state, validation)) {
        Err(suite::Error::Exists) => return Err(Error::Conflict),
        created => created?,
    };
    store.save_suite(suite)?;
    publish(&lock, &file, &binding)
}

/// Every control is replayed from the stored evidence. The caller still has to
/// compare `subject` with the project, tools and cases of today.
pub fn validation(state: &Path, validation: &Namespace) -> Result<(Tried, Suite)> {
    let file = name(&id(validation), "validation_")?;
    let lock = lock(state)?;
    let binding: Binding = load(&lock, &file)?;
    let set = binding.cases_id.strip_prefix("cases_").unwrap_or_default();
    let set = Namespace::try_from(set.to_owned()).map_err(|_| Error::Damaged)?;
    if binding.id != id(validation) || binding.positions.is_empty() {
        return Err(Error::Damaged);
    }
    let suite = Store::open(&folder(state, validation))?.suite(&binding.object_digest)?;
    if !belongs(&suite, validation) {
        return Err(Error::Damaged);
    }
    let tried = Tried {
        environment_id: binding.environment_id,
        set,
        positions: binding.positions,
        subject: binding.subject,
    };
    Ok((tried, suite))
}
