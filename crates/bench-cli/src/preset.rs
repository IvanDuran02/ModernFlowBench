//! `agent-preset-1`. Which program and model work in each trial, and through
//! which subscription. A person writes this file. It has no place for a key,
//! and nothing in it allows a request.
use crate::trial::{
    self,
    harness::{Installed, Window, model_id},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Billing, Id, Identity, Limits as Worker, Locked, MAX_OPERATIONS, PROVIDER_WAIT_SECONDS,
        Quota, Refusal, Repository, Sha, Subscription, import_json,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

const FORMAT: &str = "agent-preset-1";
/// 64 GiB, so that no size overflows.
const MOST_MIB: u64 = 64 << 10;

type Program = fn(&Path, &Identity, &str, Window) -> trial::Result<Installed>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Harness {
    Opencode,
}

/// Names that a person chose. The plan only pins their digests.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub provider: String,
    pub account: String,
    pub destination: String,
}

/// What one trial may use.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Everything together. Files stay in memory and count as well.
    pub memory_mib: u64,
    pub project_mib: u64,
    pub home_mib: u64,
    pub scratch_mib: u64,
    /// 100 is one processor.
    pub cpu_percent: u64,
    pub processes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    format: String,
    harness: Harness,
    pub program: String,
    /// The provider's own spelling.
    pub model: String,
    /// `null` if the model has no such setting. A missing field is an error.
    #[serde(deserialize_with = "Option::deserialize")]
    pub effort: Option<Id>,
    /// The most tokens that the model can hold. Only records of an earlier
    /// version do not have it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    /// The most tokens of one answer that the model can give.
    pub output_tokens: u32,
    pub subscription: Account,
    pub calls_per_attempt: u64,
    /// New attempts at one place after the provider's limit ended the first.
    pub max_retries: u64,
    pub limits: Limits,
}

/// A field that cannot be used, or `format` if the file cannot be read. The
/// detail can quote the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub reason: &'static str,
    pub detail: String,
}

/// A name for people, in one line.
fn named(text: &str) -> bool {
    (1..=64).contains(&text.chars().count())
        && text.trim() == text
        && !text.chars().any(char::is_control)
}

/// A web address without a place where a key or a password could be.
fn address(text: &str) -> bool {
    text.strip_prefix("https://").is_some_and(|rest| {
        !rest.is_empty()
            && !rest.starts_with(['/', ':'])
            && text.len() <= 2048
            && rest.bytes().all(|b| b.is_ascii_graphic())
            && !rest.contains(['@', '?', '#', '\\'])
    })
}

impl Preset {
    /// Every unusable field at once.
    pub fn read(bytes: &[u8]) -> Result<Self, Vec<Fault>> {
        let unreadable = |detail| {
            vec![Fault {
                reason: "format",
                detail,
            }]
        };
        let value = import_json(bytes).map_err(|_| {
            let found = serde_json::from_slice::<serde::de::IgnoredAny>(bytes);
            unreadable(found.map_or_else(|error| error.to_string(), |_| String::new()))
        })?;
        let preset: Self =
            Deserialize::deserialize(&value).map_err(|error| unreadable(error.to_string()))?;
        // A list of values without their names would also be read.
        if json!(preset) != value {
            return Err(unreadable(String::new()));
        }
        let mut faults = preset.faults();
        if preset.context_tokens.is_none() {
            faults.push("context_tokens");
        }
        if faults.is_empty() {
            return Ok(preset);
        }
        let fault = |reason| Fault {
            reason,
            detail: String::new(),
        };
        Err(faults.into_iter().map(fault).collect())
    }

    pub(crate) fn faults(&self) -> Vec<&'static str> {
        let Limits {
            memory_mib,
            project_mib,
            home_mib,
            scratch_mib,
            cpu_percent,
            processes,
        } = &self.limits;
        let sizes = [memory_mib, project_mib, home_mib, scratch_mib];
        let useful = sizes.iter().all(|mib| (1..=MOST_MIB).contains(*mib))
            && (1..=6400).contains(cpu_percent)
            && (1..=65_536).contains(processes);
        let program = Path::new(&self.program).is_absolute() && !self.program.contains('\0');
        let account = &self.subscription;
        [
            ("format", self.format == FORMAT),
            ("program", program),
            ("model", model_id(&self.model).is_ok()),
            ("output_tokens", self.output_tokens > 0),
            (
                "context_tokens",
                self.context_tokens.is_none_or(|context| {
                    let output = self.output_tokens;
                    Window { context, output }.fits()
                }),
            ),
            ("provider", named(&account.provider)),
            ("account", named(&account.account)),
            ("destination", address(&account.destination)),
            (
                "calls_per_attempt",
                (1..=MAX_OPERATIONS as u64).contains(&self.calls_per_attempt),
            ),
            ("max_retries", self.max_retries <= 1),
            ("limits", useful),
        ]
        .into_iter()
        .filter_map(|(field, fine)| (!fine).then_some(field))
        .collect()
    }

    /// The installed program, checked by content.
    pub fn install(&self) -> trial::Result<Installed> {
        self.open(Installed::opencode)
    }

    /// The program gets the provider's own name of the model. Nothing starts
    /// with the settings of an earlier version.
    pub(crate) fn open(&self, program: Program) -> trial::Result<Installed> {
        let window = Window {
            context: self
                .context_tokens
                .ok_or(Refusal::Config("installed settings"))?,
            output: self.output_tokens,
        };
        let path = Path::new(&self.program);
        program(path, &self.identity(), &self.model, window)
    }

    /// What nobody knows stays unknown. The program is pinned by its content.
    #[must_use]
    pub fn identity(&self) -> Identity {
        Identity {
            model_id: model_id(&self.model).ok(),
            model_release: None,
            harness_id: Id::try_from("opencode".to_owned()).ok(),
            harness_version: None,
            effort: self.effort.clone(),
        }
    }

    #[must_use]
    pub fn limits(&self) -> Worker {
        let limits = &self.limits;
        Worker {
            memory_bytes: limits.memory_mib << 20,
            project_bytes: limits.project_mib << 20,
            home_bytes: limits.home_mib << 20,
            scratch_bytes: limits.scratch_mib << 20,
            cpu_percent: limits.cpu_percent,
            tasks: limits.processes,
            inference: Some(Quota::calls(self.calls_per_attempt)),
        }
    }

    #[must_use]
    pub fn subscription(&self, build: &Sha, settings: &Sha) -> Subscription {
        let Account {
            provider,
            account,
            destination,
        } = &self.subscription;
        let pin = |parts| Sha::try_from(digest(&parts)).expect("sha256");
        Subscription {
            billing: Billing::Subscription,
            provider_digest: pin(json!(["provider-1", provider])),
            account_digest: pin(json!(["account-1", provider, account])),
            destination_digest: pin(json!(["destination-1", destination])),
            harness_build_digest: build.clone(),
            settings_digest: settings.clone(),
            repository: Repository::None,
            calls_per_attempt: self.calls_per_attempt,
            max_retries: self.max_retries,
            model: Some(self.model.clone()),
            provider_wait_seconds: Some(PROVIDER_WAIT_SECONDS),
        }
    }

    /// Whether the plan was made with this file. It pins the program and its
    /// settings itself, and only the installed program can prove those.
    #[must_use]
    pub fn belongs(&self, plan: &Locked) -> bool {
        plan.subscription().is_some_and(|route| {
            let mut own = self.subscription(&route.harness_build_digest, &route.settings_digest);
            // Plans of earlier versions do not have the exact name, or they
            // count a wait as time of the attempt.
            own.model = own.model.filter(|_| route.model.is_some());
            own.provider_wait_seconds = route.provider_wait_seconds;
            *route == own
        }) && *plan.expected() == self.identity()
    }
}

#[cfg(test)]
pub(crate) mod tests;
