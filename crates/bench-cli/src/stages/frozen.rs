//! A store per frozen suite. Plans from the same suite share its blobs.
//! An ID becomes visible only after the store commits all referenced data.
use super::{Error, Result, load, lock, name, publish};
use crate::{
    broker::storage::DirectoryLock,
    suite::{self, Store},
};
use modernflowbench_core::suite::{Locked, Objects, Sha, Suite};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FORMAT: &str = "frozen-stage-1";

impl From<suite::Error> for Error {
    fn from(error: suite::Error) -> Self {
        match error {
            suite::Error::Busy => Self::Busy,
            suite::Error::Version => Self::SuiteVersion,
            _ => Self::SuiteStorage,
        }
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: String,
    id: String,
    suite_id: String,
    object_digest: Sha,
}

impl Binding {
    /// Read the IDs from an already checked suite or plan.
    fn for_object(objects: &Objects, sha: &str) -> Result<Self> {
        // Skip the rest of the object, including a potentially large schedule.
        #[derive(Deserialize)]
        struct Ids {
            suite_id: String,
            plan_id: Option<String>,
        }
        let bytes = objects.get(sha).ok_or(Error::Storage)?;
        let Ids { suite_id, plan_id } =
            serde_json::from_slice(bytes).map_err(|_| Error::Storage)?;
        Ok(Self {
            format: FORMAT.into(),
            id: plan_id.unwrap_or_else(|| suite_id.clone()),
            suite_id,
            object_digest: Sha::try_from(sha.to_owned()).map_err(|_| Error::Storage)?,
        })
    }

    fn for_suite(suite: &Suite) -> Result<Self> {
        Self::for_object(suite.objects(), suite.digest())
    }

    fn for_plan(plan: &Locked) -> Result<Self> {
        Self::for_object(&plan.objects(), plan.draft().digest())
    }

    fn get(lock: &DirectoryLock, id: &str, prefix: &str) -> Result<Self> {
        let binding: Self = load(lock, &name(id, prefix)?)?;
        if binding.format != FORMAT {
            return Err(Error::Version);
        }
        if binding.id != id || (prefix == "suite_" && binding.suite_id != id) {
            return Err(Error::Storage);
        }
        Ok(binding)
    }

    fn already_saved(&self, lock: &DirectoryLock, file: &str) -> Result<bool> {
        match load::<Self>(lock, file) {
            Err(Error::Unknown) => Ok(false),
            Ok(previous) if previous.format != FORMAT => Err(Error::Version),
            Ok(previous) if previous == *self => Ok(true),
            Ok(_) => Err(Error::Conflict),
            Err(other) => Err(other),
        }
    }

    fn open_store(&self, state: &Path) -> Result<Store> {
        let store = Store::open(&state.join(&self.id))?;
        if !store.has_suite(&self.object_digest)? {
            return Err(Error::SuiteStorage);
        }
        Ok(store)
    }

    fn check_parent(parent: &Self, plan: &Locked) -> Result<()> {
        if &*parent.object_digest != plan.draft().suite_digest() {
            return Err(Error::Storage);
        }
        Ok(())
    }
}

/// Register a frozen suite under its own ID, without rebinding an older one.
pub fn save_suite(state: &Path, suite: &Suite) -> Result<String> {
    let binding = Binding::for_suite(suite)?;
    let file = name(&binding.id, "suite_")?;
    let lock = lock(state)?;
    let saved = binding.already_saved(&lock, &file)?;
    let dir = state.join(&binding.id);
    if saved {
        Store::open(&dir)?.suite(&binding.object_digest)?;
    } else {
        let mut store = match Store::create(&dir) {
            Err(suite::Error::Exists) => Store::open(&dir)?,
            created => created?,
        };
        store.save_suite(suite)?;
        publish(&lock, &file, &binding)?;
    }
    Ok(binding.id)
}

/// Return a fully replayed suite, including every candidate and control.
pub fn suite(state: &Path, id: &str) -> Result<Suite> {
    let lock = lock(state)?;
    let binding = Binding::get(&lock, id, "suite_")?;
    let suite = Store::open(&state.join(id))?.suite(&binding.object_digest)?;
    if Binding::for_suite(&suite)? != binding {
        return Err(Error::Storage);
    }
    Ok(suite)
}

/// Only a plan for the exact registered suite can share that suite's store.
pub fn save_plan(state: &Path, plan: &Locked) -> Result<String> {
    let binding = Binding::for_plan(plan)?;
    let file = name(&binding.id, "plan_")?;
    let lock = lock(state)?;
    let parent = Binding::get(&lock, &binding.suite_id, "suite_")?;
    Binding::check_parent(&parent, plan)?;
    let saved = binding.already_saved(&lock, &file)?;
    let mut store = parent.open_store(state)?;
    if saved {
        store.plan(&binding.object_digest)?;
    } else {
        store.save_plan(plan)?;
        publish(&lock, &file, &binding)?;
    }
    Ok(binding.id)
}

/// Rebuild the plan from its stored objects. Launch permissions are separate.
pub fn plan(state: &Path, id: &str) -> Result<Locked> {
    let lock = lock(state)?;
    let binding = Binding::get(&lock, id, "plan_")?;
    let parent = Binding::get(&lock, &binding.suite_id, "suite_")?;
    let plan = parent.open_store(state)?.plan(&binding.object_digest)?;
    if Binding::for_plan(&plan)? != binding {
        return Err(Error::Storage);
    }
    Binding::check_parent(&parent, &plan)?;
    Ok(plan)
}
