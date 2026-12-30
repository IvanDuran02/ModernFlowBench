//! A trusted verifier reports its recipe, isolation, tools and limits. The
//! digest is also the driver identity used by the control transcript.
use super::*;
use crate::{inventory::digest, suite::verification};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    format: String,
    recipe: String,
    script_digest: Sha,
    toolchain_digest: Sha,
    isolation: String,
    memory_bytes: u64,
    tasks: u64,
    cpu_percent: u64,
    timeout_seconds: u64,
}

pub(super) fn verify(document: &Value, identity: &str) -> Result<()> {
    if verification::inline(document)? {
        verification::Verification::read(document, identity)?;
        return Ok(());
    }
    let pin: Pin = strict::typed(document, "verifier")?;
    if pin.format != "verifier-1"
        || !matches!(pin.recipe.as_str(), "parcel" | "rewards")
        || pin.isolation != "bubblewrap"
        || (
            pin.memory_bytes,
            pin.tasks,
            pin.cpu_percent,
            pin.timeout_seconds,
        ) != (256 << 20, 32, 100, 60)
        || digest(document) != identity
    {
        return Err(Refusal::Driver);
    }
    Ok(())
}
