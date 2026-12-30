//! What `bench run` needs besides a locked plan. The plan pins the program and
//! the route by digest. This record names them, so that a person can read them
//! and `run` can find them. It allows nothing.
use super::{
    Error, Result, Stored, environment,
    frozen::{plan, plan_id, save_plan},
    load, lock, name, patient, publish,
};
use crate::preset::Preset;
use modernflowbench_core::suite::{Locked, Sha};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// Its toolchain also grades what the workers leave.
    pub environment_id: String,
    pub agent: Preset,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: String,
    id: String,
    environment_id: String,
    plan_digest: Sha,
    agent: Preset,
}

impl Stored for Binding {
    const FORMAT: &'static str = "launch-stage-1";
}

/// The plan and its launch record end with the same digits.
fn id(plan: &str) -> String {
    plan.replacen("plan_", "launch_", 1)
}

fn belongs(plan: &Locked, digest: &str, agent: &Preset) -> bool {
    *digest == *plan.draft().digest() && agent.faults().is_empty() && agent.belongs(plan)
}

/// Save both. The plan comes last, so no plan ID exists without this record.
pub fn save_launch(state: &Path, plan: &Locked, launch: &Launch) -> Result<String> {
    let digest = plan.draft().digest();
    if !belongs(plan, digest, &launch.agent) {
        return Err(Error::Conflict);
    }
    let binding = Binding {
        format: Binding::FORMAT.into(),
        id: id(&plan_id(plan)?),
        environment_id: launch.environment_id.clone(),
        plan_digest: digest.to_owned().try_into().expect("sha256"),
        agent: launch.agent.clone(),
    };
    let file = name(&binding.id, "launch_")?;
    // Each step waits on its own, because the first one works only once.
    patient(|| {
        let lock = lock(state)?;
        environment::find(&lock, &binding.environment_id)?;
        publish(&lock, &file, &binding)
    })?;
    patient(|| save_plan(state, plan))
}

/// The plan with the names behind its digests.
pub fn launch(state: &Path, plan_id: &str) -> Result<(Locked, Launch)> {
    let plan = plan(state, plan_id)?;
    let id = id(plan_id);
    let binding: Binding = load(&lock(state)?, &name(&id, "launch_")?)?;
    if binding.id != id || !belongs(&plan, &binding.plan_digest, &binding.agent) {
        return Err(Error::Damaged);
    }
    let launch = Launch {
        environment_id: binding.environment_id,
        agent: binding.agent,
    };
    Ok((plan, launch))
}
