//! Offline adapter contracts. The trusted controller supplies selections,
//! observations and synthetic issuer evidence. No launcher or host execution.
pub mod selection;

mod wire;
pub use wire::{Output, Usage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Protocol,
    Unsupported,
    Unverified,
    Mismatch,
    Stopped,
    AlreadyIssued,
    Broker(crate::broker::Error),
}
type Result<T> = std::result::Result<T, Error>;

use crate::broker::{
    self, Billing, Broker, Charge, Consent, Id, Lease, Request, Route, Scope, Simulated, Terms,
    boot_ms,
};
use selection::{Declaration, Preset};
use serde::Serialize;
use std::collections::BTreeSet;

impl From<broker::Error> for Error {
    fn from(error: broker::Error) -> Self {
        Self::Broker(error)
    }
}

pub const CODEX_SHA256: &str = "046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b";

#[derive(Clone, Copy, Serialize, PartialEq, Eq, Debug)]
pub enum Adapter {
    GenericV1,
    Codex0180,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Support {
    Supported,
    Unsupported,
    Unknown,
}

#[derive(Clone, Copy, Serialize)]
pub enum Feature {
    StructuredUsage,
    ModelEvidence,
    Effort,
    Tier,
    Memory,
    Skills,
    HostTools,
    Parallel,
    T3Execution,
}

/// Based on private protocol v1 and the isolated Codex lab. This describes
/// configuration and synthetic evidence, never live provider support.
impl Adapter {
    pub fn capability(self, feature: Feature) -> Support {
        use Feature::*;
        match (self, feature) {
            (Self::Codex0180, StructuredUsage | ModelEvidence | Effort) => Support::Supported,
            (Self::GenericV1, ModelEvidence | StructuredUsage) => Support::Unknown,
            _ => Support::Unsupported,
        }
    }
}

/// Supplied by the trusted coordinator after checking its private installation.
/// Generic v1 has a fixed worker mount, argv and cwd. No host path is accepted.
#[derive(Clone, Serialize)]
pub struct Installation {
    pub adapter: Adapter,
    pub harness: String,
    pub version: String,
    pub binary: Id,
}

#[derive(Clone, Copy, Serialize)]
pub struct Connection {
    pub provider: Id,
    pub account: Id,
    pub destination: Id,
    pub billing: Billing,
}

#[derive(Clone, Copy, Serialize)]
pub enum Requirement {
    Descriptive,
    ExactRelease(Id),
}

/// Immutable comparison inputs plus run-local session history.
pub struct Plan {
    preset: Preset,
    install: Installation,
    requirement: Requirement,
    route: Route,
    threads: BTreeSet<String>,
    blocked: bool,
    awaiting_trace: bool,
}

impl Plan {
    pub fn negotiate(
        preset: Preset,
        install: Installation,
        connection: Connection,
        requirement: Requirement,
        required: &[Feature],
    ) -> Result<Self> {
        let d = preset.requested();
        if d.harness != install.harness
            || !selection::label(&install.version)
            || connection.provider != Id::of(d.provider.as_bytes())
        {
            return Err(Error::Mismatch);
        }
        if d.tier.is_some()
            || required.iter().any(|f| {
                matches!(f, Feature::ModelEvidence)
                    && matches!(requirement, Requirement::Descriptive)
            })
            || required
                .iter()
                .any(|f| install.adapter.capability(*f) != Support::Supported)
        {
            return Err(Error::Unsupported);
        }
        match install.adapter {
            Adapter::GenericV1
                if d.effort.is_some() || matches!(requirement, Requirement::ExactRelease(_)) =>
            {
                return Err(Error::Unsupported);
            }
            Adapter::Codex0180
                if install.harness != "codex"
                    || install.version != "0.180.0"
                    || install.binary.hex() != CODEX_SHA256
                    || d.effort.as_deref() != Some("medium") =>
            {
                return Err(Error::Unsupported);
            }
            _ => {}
        }
        let route = Route {
            provider: connection.provider,
            account: connection.account,
            destination: connection.destination,
            harness_build: Id::bind(("adapter-1", &install)),
            model_controls: Id::bind(("controls-1", &preset, requirement, required)),
            billing: connection.billing,
        };
        Ok(Self {
            preset,
            install,
            requirement,
            route,
            threads: BTreeSet::new(),
            blocked: false,
            awaiting_trace: false,
        })
    }

    pub fn route(&self) -> Route {
        self.route
    }
    pub fn selection(&self) -> &Preset {
        &self.preset
    }
    pub fn installation(&self) -> &Installation {
        &self.install
    }

    /// The caller supplies scope from the locked plan and consent separately.
    /// One mutable borrow permits one active synthetic session per plan.
    pub fn start<'a>(
        &'a mut self,
        broker: &'a Broker,
        terms: Terms,
        consent: Consent,
        evidence: &Observation,
    ) -> Result<Attempt<'a>> {
        if self.blocked || self.awaiting_trace {
            return Err(Error::Stopped);
        }
        let scope = terms.scope;
        if scope.principal != self.preset.owner.principal || scope.route != self.route {
            return Err(Error::Mismatch);
        }
        self.check(scope, evidence)?;
        let mut nonce = [0; 16];
        std::io::Read::read_exact(
            &mut std::fs::File::open("/dev/urandom").map_err(broker::Error::from)?,
            &mut nonce,
        )
        .map_err(broker::Error::from)?;
        let session = format!("{:032x}", u128::from_be_bytes(nonce));
        let d = self.preset.requested();
        let prompt = "Read the fixture";
        let launch = match self.install.adapter {
            Adapter::GenericV1 => Launch {
                executable: "/adapter",
                argv: vec!["--mfb-v1".into()],
                stdin: wire::input(&session, &d.model, prompt)?,
            },
            Adapter::Codex0180 => Launch {
                executable: "/codex",
                argv: vec![
                    "exec",
                    "--ephemeral",
                    "--skip-git-repo-check",
                    "--no-subagents",
                    "--no-read-memories",
                    "--web-search",
                    "disabled",
                    "--sandbox",
                    "read-only",
                    "--model",
                    &d.model,
                    "--effort",
                    "medium",
                    "--json",
                    "-",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                stdin: prompt.as_bytes().to_vec(),
            },
        };
        let lease = broker.reserve(terms, consent)?;
        Ok(Attempt {
            plan: self,
            broker,
            lease: Some(lease),
            terms,
            session,
            launch: Some(launch),
            calls: 0,
            release: evidence.release,
            expires: terms
                .deadline_boot_ms
                .min(boot_ms() + Launch::TIMEOUT_MS as i64),
        })
    }

    fn check(&self, scope: Scope, evidence: &Observation) -> Result<()> {
        if scope != evidence.scope || evidence.binary != self.install.binary {
            return Err(Error::Mismatch);
        }
        if evidence.fresh != Support::Supported
            || evidence.confined != Support::Supported
            || evidence.auth != Support::Supported
        {
            return Err(Error::Unverified);
        }
        if evidence
            .controls
            .as_ref()
            .is_some_and(|actual| actual != self.preset.requested())
        {
            return Err(Error::Mismatch);
        }
        if self.install.adapter == Adapter::Codex0180 {
            if evidence.controls.is_none() {
                return Err(Error::Unverified);
            }
            if let Requirement::ExactRelease(expected) = self.requirement {
                match evidence.release {
                    None => return Err(Error::Unverified),
                    Some(r) if r != expected => return Err(Error::Mismatch),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Trusted synthetic supervisor and issuer channel only. No decoder from
/// worker JSON, executable output, environment or launcher declarations.
pub struct Observation {
    pub scope: Scope,
    pub binary: Id,
    pub auth: Support,
    pub fresh: Support,
    pub confined: Support,
    pub controls: Option<Declaration>,
    pub release: Option<Id>,
}

/// A single-use description for a disposable worker, never a host command.
pub struct Launch {
    pub executable: &'static str,
    pub argv: Vec<String>,
    pub stdin: Vec<u8>,
}

impl Launch {
    pub const CWD: &'static str = "/work";
    pub const TIMEOUT_MS: u64 = 30_000;
    pub const MAX_OUTPUT: usize = wire::MAX_FRAME;
}

pub struct Attempt<'a> {
    plan: &'a mut Plan,
    broker: &'a Broker,
    lease: Option<Lease>,
    terms: Terms,
    session: String,
    launch: Option<Launch>,
    calls: u64,
    release: Option<Id>,
    expires: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Identity {
    Unknown,
    SyntheticRelease(Id),
}

impl Attempt<'_> {
    pub fn take_launch(&mut self, evidence: &Observation) -> Result<Launch> {
        if let Err(error) = self.check(evidence) {
            self.stop()?;
            return Err(error);
        }
        let launch = self.launch.take().ok_or(Error::AlreadyIssued)?;
        // A dropped attempt or an unparseable trace cannot establish which
        // thread was used. Keep the plan closed until a trace is accounted for.
        self.plan.awaiting_trace = self.plan.install.adapter == Adapter::Codex0180;
        Ok(launch)
    }

    fn check(&mut self, evidence: &Observation) -> Result<()> {
        // Remember drift even if a concurrent revocation or expiry takes
        // precedence as the reason this operation failed.
        let observation = self.plan.check(self.terms.scope, evidence).and_then(|()| {
            if evidence.release != self.release {
                Err(Error::Mismatch)
            } else {
                Ok(())
            }
        });
        if observation.is_err() {
            self.plan.blocked = true;
        }
        let lease = self.lease.as_ref().ok_or(Error::Stopped)?;
        if boot_ms() >= self.expires {
            return Err(Error::Broker(broker::Error::Expired));
        }
        self.broker.validate_lease(lease, 1)?;
        observation
    }

    #[cfg(test)]
    pub(crate) fn elapse_timeout(&mut self) {
        self.expires -= Launch::TIMEOUT_MS as i64;
    }

    pub fn infer(
        &mut self,
        evidence: &Observation,
        request: Id,
        request_cap: i64,
        response: Simulated,
    ) -> Result<Charge> {
        let result = self.check(evidence).and_then(|()| {
            let lease = self.lease.as_ref().ok_or(Error::Stopped)?;
            if self.launch.is_some() {
                return Err(Error::Stopped);
            }
            let req = Request {
                scope: self.terms.scope,
                request,
                request_cap,
            };
            Ok(self.broker.infer(lease, req, response)?)
        });
        if result.is_err() {
            self.stop()?;
        } else {
            self.calls += 1;
        }
        result
    }

    /// Only after a successful worker exit. Cancellation and malformed
    /// replies close the lease without undoing broker journal entries.
    pub fn finish(mut self, evidence: &Observation, frame: &[u8]) -> Result<(Output, Identity)> {
        let result = self.complete(evidence, frame);
        self.stop()?;
        result
    }

    fn complete(&mut self, evidence: &Observation, frame: &[u8]) -> Result<(Output, Identity)> {
        // Even revoked or failed attempts consume their observed thread.
        // Decode first but preserve the original failure for the caller.
        let decoded = match self.plan.install.adapter {
            Adapter::GenericV1 => wire::generic(&self.session, frame),
            Adapter::Codex0180 => wire::codex(frame),
        };
        let mut reused = false;
        if let Ok(Output {
            thread: Some(thread),
            ..
        }) = &decoded
        {
            self.plan.awaiting_trace = false;
            reused = !self.plan.threads.insert(thread.hex());
            self.plan.blocked |= reused;
        }
        self.check(evidence)?;
        if self.calls == 0 {
            return Err(Error::Protocol);
        }
        if reused {
            return Err(Error::Mismatch);
        }
        let output = decoded?;
        let identity = match self.plan.requirement {
            Requirement::ExactRelease(release) if !output.metadata_warning => {
                Identity::SyntheticRelease(release)
            }
            _ => Identity::Unknown,
        };
        Ok((output, identity))
    }

    pub fn stop(&mut self) -> Result<()> {
        if let Some(lease) = self.lease.as_ref() {
            self.broker.revoke(lease)?;
            self.lease = None;
        }
        Ok(())
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
