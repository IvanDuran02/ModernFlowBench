//! M2.2 trusted controller API, limited to a synthetic provider. No credentials,
//! executable paths, arbitrary messages, network calls or CLI authority.
//! The supervisor owns the broker, the account observations and the consent UI.
//! A worker may request only a scoped inference through its supervisor.
mod ledger;
mod storage;

pub use ledger::{Entry, Status};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::Path,
    sync::{Mutex, MutexGuard},
};
use storage::{Access, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Storage,
    Version,
    Busy,
    Denied,
    Expired,
    Revoked,
    Unenforceable,
    Exhausted,
    Duplicate,
    Uncertain,
    Quarantined,
    Throttled(i64),
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Opaque reference to non-secret metadata. Never derive one from an access token.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
pub struct Id([u8; 32]);
impl Id {
    pub fn of(input: &[u8]) -> Self {
        Self(Sha256::digest(input).into())
    }
    fn bind(value: impl Serialize) -> Self {
        Self::of(&serde_json::to_vec(&value).expect("fixed broker record"))
    }
    fn hex(self) -> String {
        use std::fmt::Write;
        self.0.iter().fold(String::with_capacity(64), |mut s, b| {
            write!(&mut s, "{b:02x}").unwrap();
            s
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
pub enum Billing {
    Api,
    Subscription,
}
impl Billing {
    fn mode(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Subscription => "subscription",
        }
    }
    fn unit(self) -> &'static str {
        match self {
            Self::Api => "usd_micros",
            Self::Subscription => "allowance",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Route {
    pub provider: Id,
    pub account: Id,
    pub destination: Id,
    pub harness_build: Id,
    pub model_controls: Id,
    pub billing: Billing,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Purpose {
    Authoring,
    Pilot,
    Evaluation,
}

/// All fields are pinned by the trusted planner, outside the checkout.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Scope {
    pub principal: Id,
    pub plan: Id,
    pub attempt: Id,
    pub data: Id,
    pub purpose: Purpose,
    pub route: Route,
}

/// Limits are integer USD millionths for API routes, quota units otherwise.
/// Account windows come from the simulated issuer, never from a worker.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Terms {
    pub scope: Scope,
    pub window: Id,
    pub plan_limit: i64,
    pub account_limit: i64,
    pub allowance: i64,
    pub max_calls: i64,
    pub deadline_boot_ms: i64,
    /// Last possible settlement under the simulated issuer contract.
    pub settle_by_boot_ms: i64,
}

/// Separate decisions, with no grant for installing tools or publishing.
pub struct Consent {
    terms: Terms,
    login: Id,
}

/// Synthetic issuer assertion covering settlement, not an observed balance.
#[derive(Clone, Copy)]
pub enum Enforcement {
    IncludedOnly,
    Metered { per_request_micros: i64 },
}
#[derive(Clone, Copy)]
pub struct Session {
    pub route: Route,
    pub window: Id,
    pub expires_boot_ms: i64,
    pub proof: Option<Enforcement>,
    pub guaranteed_through_ms: i64,
}

pub struct Lease {
    login: Id,
    id: Id,
    terms: Terms,
}

/// Trusted synthetic provider outcomes. Only the trusted simulator can
/// supply evidence. The worker channel has no receipt or auth operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Charge {
    Billed(i64),
    Included(i64),
    ProvenUnsent,
}
#[derive(Clone, Copy)]
pub struct Receipt {
    pub operation: Id,
    pub route: Route,
    pub provider_key: Id,
    pub charge: Charge,
}
pub enum Simulated {
    Reply { provider_key: Id, charge: Charge },
    Lost,
    Throttled { retry_at_boot_ms: i64 },
}
#[derive(Clone, Copy)]
pub struct Request {
    pub scope: Scope,
    pub request: Id,
    pub worst_case: i64,
}
impl Request {
    pub fn operation(&self) -> Id {
        Id::bind(("infer", self.scope.attempt, self.request))
    }
}

struct State {
    store: Store,
    session: Option<Session>,
    login: Option<Id>,
    calls: u64,
    #[cfg(test)]
    time: Option<i64>,
}
impl State {
    fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = self.time {
            return now;
        }
        boot_ms()
    }

    fn check(&self, t: Terms, bound: i64) -> Result<()> {
        let now = self.now();
        let session = self.session.ok_or(Error::Denied)?;
        if t.scope.route != session.route || t.window != session.window {
            return Err(Error::Denied);
        }
        if now >= t.deadline_boot_ms || now >= session.expires_boot_ms {
            return Err(Error::Expired);
        }
        if bound <= 0
            || t.settle_by_boot_ms < t.deadline_boot_ms
            || session.guaranteed_through_ms < t.settle_by_boot_ms
        {
            return Err(Error::Unenforceable);
        }
        match (session.route.billing, session.proof) {
            (Billing::Subscription, Some(Enforcement::IncludedOnly)) => Ok(()),
            (Billing::Api, Some(Enforcement::Metered { per_request_micros }))
                if bound <= per_request_micros =>
            {
                Ok(())
            }
            _ => Err(Error::Unenforceable),
        }
    }
}

/// Linux suspend-aware clock. Never supplied by the worker.
pub fn boot_ms() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

/// Share one broker across controllers. The private local directory is
/// provisioned by the trusted coordinator and never mounted into a job.
pub struct Broker(Mutex<State>);
impl Broker {
    pub fn create(dir: &Path, runner: Id) -> Result<Self> {
        Self::start(dir, runner, Access::New)
    }
    pub fn resume(dir: &Path, runner: Id) -> Result<Self> {
        Self::start(dir, runner, Access::Resume)
    }
    pub fn migrate_empty_v1(dir: &Path, runner: Id) -> Result<Self> {
        Self::start(dir, runner, Access::Migrate)
    }
    fn start(dir: &Path, runner: Id, access: Access) -> Result<Self> {
        Ok(Self(Mutex::new(State {
            store: Store::start(dir, runner, access)?,
            session: None,
            login: None,
            calls: 0,
            #[cfg(test)]
            time: None,
        })))
    }
    fn state(&self) -> Result<MutexGuard<'_, State>> {
        self.0.lock().map_err(|_| Error::Storage)
    }

    /// Only the trusted synthetic account owner may establish this binding.
    pub fn sign_in(&self, session: Session) -> Result<()> {
        let mut s = self.state()?;
        if s.session.is_some() {
            return Err(Error::Denied);
        }
        let mut nonce = [0; 32];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        s.login = Some(Id(nonce));
        s.session = Some(session);
        Ok(())
    }
    pub fn refresh(&self, next: Session) -> Result<()> {
        let mut s = self.state()?;
        let old = s.session.ok_or(Error::Denied)?;
        if old.route != next.route || old.window != next.window {
            s.login = None;
            s.session = None;
            s.store.revoke(None)?;
            return Err(Error::Denied);
        }
        s.session = Some(next);
        Ok(())
    }
    pub fn sign_out(&self) -> Result<()> {
        let mut s = self.state()?;
        s.login = None;
        s.session = None;
        s.store.revoke(None)
    }
    pub fn approve(&self, terms: Terms, disclose: bool, consume: bool) -> Result<Consent> {
        if !disclose || !consume {
            return Err(Error::Denied);
        }
        let s = self.state()?;
        s.check(terms, 1)?;
        Ok(Consent {
            terms,
            login: s.login.ok_or(Error::Denied)?,
        })
    }
    pub fn reserve(&self, terms: Terms, consent: Consent) -> Result<Lease> {
        let mut s = self.state()?;
        if terms != consent.terms || Some(consent.login) != s.login {
            return Err(Error::Denied);
        }
        s.check(terms, 1)?;
        let now = s.now();
        s.store.reserve(terms, now, consent.login)
    }
    pub fn revoke(&self, lease: &Lease) -> Result<()> {
        self.state()?.store.revoke(Some(lease.id))
    }
    /// The only send path. Commit the full intent before the fake service
    /// observes a request. Never retry the send from a receipt or on resume.
    pub fn infer(&self, lease: &Lease, request: Request, response: Simulated) -> Result<Charge> {
        let mut s = self.state()?;
        if Some(lease.login) != s.login {
            return Err(Error::Revoked);
        }
        if request.scope != lease.terms.scope {
            return Err(Error::Denied);
        }
        s.check(lease.terms, request.worst_case)?;
        let op = request.operation();
        let now = s.now();
        s.store.dispatch(lease, request, now)?;
        if let Err(error) = s.check(lease.terms, request.worst_case) {
            s.store.record(Receipt {
                operation: op,
                route: request.scope.route,
                provider_key: Id::bind(("unsent", op)),
                charge: Charge::ProvenUnsent,
            })?;
            return Err(error);
        }
        // The synchronous fake has no network, retries or hidden calls.
        s.calls += 1;
        let (provider_key, charge) = match response {
            Simulated::Lost => return Err(Error::Uncertain),
            // A completed transport cannot attest that it was never sent.
            Simulated::Reply {
                charge: Charge::ProvenUnsent | Charge::Included(..0) | Charge::Billed(..0),
                ..
            } => return Err(Error::Uncertain),
            Simulated::Reply {
                provider_key,
                charge,
            } => (provider_key, charge),
            Simulated::Throttled { retry_at_boot_ms } => {
                s.store.pause(lease.terms, retry_at_boot_ms)?;
                return Err(Error::Throttled(retry_at_boot_ms));
            }
        };
        s.store.record(Receipt {
            operation: op,
            route: request.scope.route,
            provider_key,
            charge,
        })?;
        Ok(charge)
    }
    pub fn reconcile(&self, receipt: Receipt) -> Result<()> {
        self.state()?.store.record(receipt)
    }
    pub fn entry(&self, operation: Id) -> Result<Entry> {
        self.state()?.store.entry(operation)
    }
    /// Replay a stable, quiescent ledger in pages, using the previous last
    /// operation as a cursor. This has no provider or admission side effects.
    pub fn journal(&self, after: Option<Id>) -> Result<Vec<Entry>> {
        self.state()?.store.journal(after)
    }
    pub fn calls(&self) -> Result<u64> {
        Ok(self.state()?.calls)
    }
}

#[cfg(test)]
mod tests;
