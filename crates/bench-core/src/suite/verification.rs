//! Private, versioned verifier settings. A pin describes a driver. It gives
//! nobody permission to run the build or the probe.
use super::{
    Refusal, Result, Sha,
    case::Case,
    case::leak,
    inventory::digest,
    prepared::{Limits, TASKS},
    strict,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const FORMAT: &str = "verifier-2";
/// Reserved only for the project test result of a verifier-2 case.
pub const PROJECT_TESTS: &str = "project_tests";

/// Whether a suite keeps this verifier in its own document. The built-in
/// `verifier-1` stays outside and only grades name it. This is the only place
/// that knows the versions, so that no other one can pass for "no verifier".
pub(super) fn inline(document: &Value) -> Result<bool> {
    match document["format"].as_str() {
        Some("verifier-1") => Ok(false),
        Some(FORMAT) => Ok(true),
        Some(name)
            if (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Err(Refusal::Verifier(name.into()))
        }
        _ => Err(Refusal::Format("verifier")),
    }
}

/// One external interface for all cases in this suite. A source probe
/// reads one input and prints values. Never put assertions or answers in it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Probe {
    RustFunction(String),
    RustSource(String),
    Executable,
}

/// Run this Cargo integration test target with exactly these test names.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RustTests {
    pub target: String,
    pub names: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verification {
    format: String,
    isolation: String,
    pub prepared_digest: Sha,
    pub snapshot_digest: Sha,
    pub script_digest: Sha,
    pub limits: Limits,
    pub question_timeout_seconds: u64,
    pub probe: Probe,
    pub regression: Option<RustTests>,
}

fn rust_path(name: &str) -> bool {
    name.len() <= 256
        && name.split("::").all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

impl Verification {
    pub fn new(
        prepared_digest: Sha,
        snapshot_digest: Sha,
        script_digest: Sha,
        limits: Limits,
        question_timeout_seconds: u64,
        probe: Probe,
        regression: Option<RustTests>,
    ) -> Result<Self> {
        let pin = Self {
            format: FORMAT.into(),
            isolation: "bubblewrap".into(),
            prepared_digest,
            snapshot_digest,
            script_digest,
            limits,
            question_timeout_seconds,
            probe,
            regression,
        };
        pin.check()?;
        Ok(pin)
    }

    fn check(&self) -> Result<()> {
        let limits = &self.limits;
        if self.format != FORMAT
            || self.isolation != "bubblewrap"
            || !(64 << 20..=64 << 30).contains(&limits.memory_bytes)
            || !limits.memory_bytes.is_multiple_of(4096)
            || !(1 << 20..=limits.memory_bytes).contains(&limits.scratch_bytes)
            || !limits.scratch_bytes.is_multiple_of(4096)
            || !(8..=TASKS).contains(&limits.tasks)
            || !(100..=6400).contains(&limits.cpu_percent)
            || !(1..=3600).contains(&limits.timeout_seconds)
            || !(1..=3600).contains(&self.question_timeout_seconds)
        {
            return Err(Refusal::Config("verifier limits"));
        }
        let valid = match &self.probe {
            Probe::RustFunction(path) => rust_path(path),
            Probe::RustSource(text) => (1..=65536).contains(&text.len()) && !text.contains('\0'),
            Probe::Executable => true,
        };
        if !valid {
            return Err(Refusal::Config("probe"));
        }
        if let Some(tests) = &self.regression
            && (tests.target.starts_with('-')
                || !(1..=128).contains(&tests.target.len())
                || !tests
                    .target
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
                || !(1..=1000).contains(&tests.names.len())
                || !tests.names.iter().all(|name| rust_path(name)))
        {
            return Err(Refusal::Config("project tests"));
        }
        Ok(())
    }

    pub fn read(value: &Value, identity: &str) -> Result<Self> {
        let pin: Self = strict::typed(value, "verifier")?;
        pin.check()?;
        if digest(value) != identity {
            return Err(Refusal::Driver);
        }
        Ok(pin)
    }

    #[must_use]
    pub fn digest(&self) -> String {
        digest(&json!(self))
    }

    pub(super) fn bind(&self, markers: &BTreeSet<String>, cases: &[Case]) -> Result<()> {
        for case in cases {
            case.check_project_tests(self.regression.is_some())?;
        }
        // Include the same literal marker as an oracle, so all existing
        // project, prompt, overlay, capture and answer checks cover the probe.
        if let Probe::RustSource(text) = &self.probe
            && leak(markers, [("probe", text.as_bytes())].into_iter()).is_none()
        {
            return Err(Refusal::Config("probe marker"));
        }
        Ok(())
    }
}
