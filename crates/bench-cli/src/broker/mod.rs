//! M2.2 trusted controller API. No credentials, executable paths, network calls
//! or CLI authority. Only a synthetic provider exists. The text of a request or
//! reply passes through a provider and is never kept here.
//! The supervisor owns the broker, the account observations and the consent UI.
//! A worker may request only a scoped inference through its supervisor.
mod ledger;
mod provider;
pub(crate) mod storage;
mod subscription;

pub use ledger::{Dispute, DisputeReason, Entry, Status};
pub use provider::{Call, Left, Outcome, Provider, Simulated};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    path::Path,
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use storage::{Access, Store};
pub use subscription::{RETRY_DELAYS_MS, Refusal, Subscription};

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
    /// The reply broke off for good. The call may have used allowance. With a
    /// time, the provider wants no other request before.
    Broken(Option<i64>),
    /// The provider could not be reached, and no part of the request has left.
    Unreachable,
    Quarantined,
    Throttled(i64),
    /// The pause outlasts this attempt. The plan may continue afterwards.
    RetryTooLate(i64),
    NewWindowRequired,
    /// Rate limits stopped this plan for this window. Other plans may
    /// continue when the shared pause ends.
    RateLimit,
    /// The provider stopped this account window. A reset time, if known,
    /// is for display only.
    Allowance(Option<i64>),
}
impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                Self::Busy
            }
            _ => Self::Storage,
        }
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
pub struct Id(pub(crate) [u8; 32]);
impl Id {
    pub fn of(input: &[u8]) -> Self {
        Self(Sha256::digest(input).into())
    }
    pub(crate) fn bind(value: impl Serialize) -> Self {
        Self::of(&serde_json::to_vec(&value).expect("fixed broker record"))
    }
    pub(crate) fn hex(self) -> String {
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

/// The issuer promises to enforce the exact cap on each request through
/// settlement. The maxima below are the largest caps it can accept.
#[derive(Clone, Copy)]
pub enum Enforcement {
    IncludedOnly { max_enforceable_request_units: i64 },
    Metered { max_enforceable_request_micros: i64 },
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
    subscription: Option<subscription::Grant>,
    login: Id,
    id: Id,
    terms: Terms,
}
impl Lease {
    /// What was approved. It says nothing about whether the lease is active.
    pub fn scope(&self) -> Scope {
        self.terms.scope
    }
    pub fn window(&self) -> Id {
        self.terms.window
    }
    pub(crate) fn terms(&self) -> Terms {
        self.terms
    }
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
#[derive(Clone, Copy)]
pub struct Request {
    pub scope: Scope,
    pub request: Id,
    /// One call for declared subscriptions. For earlier leases, a positive
    /// request-specific hard limit in the route's native units.
    pub request_cap: i64,
}
impl Request {
    pub fn operation(&self) -> Id {
        Id::bind(("infer", self.scope.attempt, self.request))
    }
}

/// Calls that a provider has got from this broker. From then on they are its
/// business, even on sign-out.
#[derive(Default)]
struct Handoffs {
    calls: u64,
    in_flight: Vec<Id>,
    /// Leases still in use with their calls whose replies broke off. A restart
    /// forgets this, so it sends nothing again.
    broken: Vec<(Id, Id)>,
    #[cfg(test)]
    consumed: std::sync::Arc<Mutex<u128>>,
    #[cfg(test)]
    before_reply: Option<Box<dyn FnOnce() + Send>>,
}

struct State {
    store: Store,
    session: Option<Session>,
    login: Option<Id>,
    provider: Handoffs,
    #[cfg(test)]
    acquisitions: std::cell::Cell<usize>,
    #[cfg(test)]
    after_commit: Option<i64>,
    #[cfg(test)]
    time: Option<i64>,
}
impl State {
    fn lease_status(&self, lease: &Lease, cap: i64, allow_throttle: bool) -> Result<()> {
        if Some(lease.login) != self.login {
            return Err(Error::Revoked);
        }
        self.check(lease.terms, cap, lease.subscription.is_some())?;
        self.store.validate_lease(lease, self.now(), allow_throttle)
    }

    fn validate_active(&self, lease: &Lease, cap: i64) -> Result<()> {
        if Some(lease.login) != self.login {
            return Err(Error::Revoked);
        }
        self.check(lease.terms, cap, lease.subscription.is_some())?;
        self.store.validate_active(lease, self.now())
    }

    fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = self.time {
            return now;
        }
        boot_ms()
    }

    fn check(&self, t: Terms, bound: i64, declared: bool) -> Result<()> {
        let now = self.now();
        let session = self.session.ok_or(Error::Denied)?;
        if t.scope.route != session.route || t.window != session.window {
            return Err(Error::Denied);
        }
        if now >= t.deadline_boot_ms || now >= session.expires_boot_ms {
            return Err(Error::Expired);
        }
        if declared {
            if bound != 1 {
                return Err(Error::Unenforceable);
            }
            return session.subscription();
        }
        if bound <= 0
            || t.settle_by_boot_ms < t.deadline_boot_ms
            || session.guaranteed_through_ms < t.settle_by_boot_ms
        {
            return Err(Error::Unenforceable);
        }
        match (session.route.billing, session.proof) {
            (
                Billing::Subscription,
                Some(Enforcement::IncludedOnly {
                    max_enforceable_request_units,
                }),
            ) if bound <= max_enforceable_request_units => Ok(()),
            (
                Billing::Api,
                Some(Enforcement::Metered {
                    max_enforceable_request_micros,
                }),
            ) if bound <= max_enforceable_request_micros => Ok(()),
            _ => Err(Error::Unenforceable),
        }
    }
}

/// Linux suspend-aware clock. Never supplied by the worker.
pub fn boot_ms() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

/// The coordinator checks its own limits under the dispatch lock, then
/// monitors only the provider wait, outside the lock and both journals.
pub(crate) trait CallMonitor {
    fn allowed(&self) -> bool;
    /// The deadline of the attempt at this moment, because waiting for the
    /// provider moves it. Without a coordinator nobody waits, and the time of
    /// the plan counts.
    fn deadline(&self) -> Option<i64> {
        None
    }
    fn left(&self) -> Option<Left>;
    /// Decides right after the reply what its time means, before the record of it
    /// can take long.
    fn during_reply(&self, reply: impl FnOnce() -> Outcome) -> Outcome;
}

impl CallMonitor for () {
    fn allowed(&self) -> bool {
        true
    }
    fn left(&self) -> Option<Left> {
        Some(Left {
            send: Duration::MAX,
            reply: Duration::MAX,
        })
    }
    fn during_reply(&self, reply: impl FnOnce() -> Outcome) -> Outcome {
        reply()
    }
}

/// Share one broker across controllers. The private local directory is
/// provisioned by the trusted coordinator and never mounted into a job.
///
/// Only share it while the provider is a synthetic one. With a real connection
/// one attempt at a time may use it, until [#257] is solved.
///
/// [#257]: https://github.com/IvanDuran02/ModernFlowBench/issues/257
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
            provider: Handoffs::default(),
            #[cfg(test)]
            acquisitions: std::cell::Cell::new(0),
            #[cfg(test)]
            after_commit: None,
            #[cfg(test)]
            time: None,
        })))
    }
    fn state(&self) -> Result<MutexGuard<'_, State>> {
        let guard = self.0.lock().map_err(|_| Error::Storage)?;
        #[cfg(test)]
        guard.acquisitions.set(guard.acquisitions.get() + 1);
        Ok(guard)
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
        s.check(terms, 1, false)?;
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
        s.check(terms, 1, false)?;
        let now = s.now();
        s.store.reserve(terms, now, consent.login, None)
    }
    /// For the controller that exclusively holds the lease. Login changes
    /// revoke all leases even when no further inference request is made.
    pub(crate) fn validate_lease(&self, lease: &Lease) -> Result<()> {
        self.valid_lease(lease, 1, false).map(drop)
    }
    /// The same for a controller that has not used the lease yet. Each of its
    /// requests may use up to `cap`.
    pub(crate) fn validate_new_lease(&self, lease: &Lease, cap: i64, through: i64) -> Result<()> {
        if self.unused_deadline(lease, cap, false)? < through {
            return Err(Error::Expired);
        }
        Ok(())
    }
    /// A throttle during preparation blocks new requests, but does not
    /// shorten the time covered by an existing, unused approval.
    pub(crate) fn handoff_deadline(&self, lease: &Lease, cap: i64) -> Result<i64> {
        self.unused_deadline(lease, cap, true)
    }
    fn unused_deadline(&self, lease: &Lease, cap: i64, allow_throttle: bool) -> Result<i64> {
        // Existing trials require the older included-only contract.
        if lease.subscription.is_some() {
            return Err(Error::Denied);
        }
        let s = self.valid_lease(lease, cap, allow_throttle)?;
        s.store.unused(lease)?;
        let login = s.session.ok_or(Error::Denied)?.expires_boot_ms;
        Ok(lease.terms.deadline_boot_ms.min(login))
    }
    fn valid_lease(
        &self,
        lease: &Lease,
        cap: i64,
        allow_throttle: bool,
    ) -> Result<MutexGuard<'_, State>> {
        let s = self.state()?;
        s.lease_status(lease, cap, allow_throttle)?;
        Ok(s)
    }

    /// Check continued consent between calls. A temporary throttle on new
    /// requests does not revoke an existing approval.
    pub(crate) fn validate_active(&self, lease: &Lease, cap: i64) -> Result<()> {
        self.state()?.validate_active(lease, cap)
    }

    /// Fails if this broker has never issued the lease.
    pub fn revoke(&self, lease: &Lease) -> Result<()> {
        let mut s = self.state()?;
        s.store.revoke(Some(lease.id))?;
        s.provider.broken.retain(|(id, _)| *id != lease.id);
        Ok(())
    }
    /// One request to the synthetic provider, whose decision is already known.
    pub fn infer(&self, lease: &Lease, request: Request, response: Simulated) -> Result<Charge> {
        // Only a declared subscription has a contract for a refusal.
        if matches!(response, Simulated::Refused(_)) && !lease.declared() {
            return Err(Error::Denied);
        }
        let send = |call: &Call<'_>| response.outcome(call, String::new());
        self.infer_while(lease, request, &(), send)
    }
    /// The only send path. Commit the full intent before a provider observes a
    /// request. Never retry the send from a receipt or on resume. The monitor
    /// has the controller's own limits. They are checked after everything that
    /// can take time, right before the request is sent.
    pub(crate) fn infer_while(
        &self,
        lease: &Lease,
        request: Request,
        monitor: &impl CallMonitor,
        send: impl FnOnce(&Call<'_>) -> Outcome,
    ) -> Result<Charge> {
        let mut s = self.state()?;
        if Some(lease.login) != s.login {
            return Err(Error::Revoked);
        }
        if request.scope != lease.terms.scope {
            return Err(Error::Denied);
        }
        let declared = lease.subscription.is_some();
        s.check(lease.terms, request.request_cap, declared)?;
        let op = request.operation();
        let now = s.now();
        lease.in_time(now, monitor.deadline())?;
        let broken = s.provider.broken.iter().filter(|(id, _)| *id == lease.id);
        let broken = broken.count() as i64;
        s.store.dispatch(lease, request, now, broken)?;
        #[cfg(test)]
        if let Some(now) = s.after_commit.take() {
            s.time = Some(now);
        }
        let receipt = |provider_key, charge| Receipt {
            operation: op,
            route: request.scope.route,
            provider_key,
            charge,
        };
        let unsent = receipt(Id::bind(("unsent", op)), Charge::ProvenUnsent);
        let valid = s
            .check(lease.terms, request.request_cap, declared)
            .and_then(|()| lease.in_time(s.now(), monitor.deadline()));
        if let Err(error) =
            valid.and_then(|()| monitor.allowed().then_some(()).ok_or(Error::Expired))
        {
            s.store.record(unsent)?;
            return Err(error);
        }
        // Hand over under the same lock as the final consent check.
        s.provider.in_flight.push(op);
        s.provider.calls += 1;
        let left = || monitor.left();
        let call = Call {
            operation: op,
            attempt: request.scope.attempt,
            // Only the number of calls is bounded on the declared route.
            cap: [request.request_cap, i64::MAX][usize::from(declared)],
            left: &left,
            #[cfg(test)]
            consumed: s.provider.consumed.clone(),
        };
        #[cfg(test)]
        let before_reply = s.provider.before_reply.take();
        drop(s);
        let outcome = monitor.during_reply(|| {
            let outcome = send(&call);
            #[cfg(test)]
            if let Some(wait) = before_reply {
                wait();
            }
            outcome
        });

        // Settle against the original operation before checking whether
        // its caller still has permission to use the answer.
        let mut s = self.state()?;
        s.provider.in_flight.retain(|id| *id != op);
        let charge = match request.scope.route.billing {
            Billing::Api => Charge::Billed,
            Billing::Subscription => Charge::Included,
        };
        let whole = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let mut settle = |provider_key, charge| {
            // A charge of the wrong kind freezes this account as a dispute.
            s.store.record(receipt(provider_key, charge))?;
            s.validate_active(lease, request.request_cap)?;
            Ok(charge)
        };
        match outcome {
            // The ledger of a declared route counts calls, so it can hold a
            // call whose units nobody reported.
            Outcome::Accepted {
                provider_key,
                units,
                ..
            } if declared || units.is_some() => {
                settle(provider_key, charge(whole(units.unwrap_or(0))))
            }
            Outcome::Billed {
                provider_key,
                usd_micros,
                ..
            } => settle(provider_key, Charge::Billed(whole(usd_micros))),
            Outcome::Refused(limit) if declared => {
                let now = s.now();
                let current = s
                    .validate_active(lease, 1)
                    .and_then(|()| lease.in_time(now, monitor.deadline()))
                    .and_then(|()| monitor.allowed().then_some(()).ok_or(Error::Expired));
                let receipt = receipt(Id::bind(("refused", op)), charge(0));
                let error = s
                    .store
                    .refuse(receipt, limit, lease, now, current.is_ok())?;
                current?;
                Err(error)
            }
            Outcome::Unsent | Outcome::NoTime => {
                s.store.record(unsent)?;
                Err(Error::Unreachable)
            }
            Outcome::Broken { retry_at_boot_ms } if declared => {
                if let Some(until) = retry_at_boot_ms {
                    s.store.pause(lease.terms, until)?;
                }
                s.provider.broken.push((lease.id, op));
                Err(Error::Broken(retry_at_boot_ms))
            }
            Outcome::Broken {
                retry_at_boot_ms: Some(until),
            }
            | Outcome::Uncertain {
                retry_at_boot_ms: Some(until),
            } => {
                let until = s.store.pause(lease.terms, until)?;
                if declared {
                    return Err(Error::Uncertain);
                }
                Err(Error::Throttled(until))
            }
            // Without a contract for it, nobody knows what this cost.
            Outcome::Accepted { .. }
            | Outcome::Refused(_)
            | Outcome::Late
            | Outcome::Broken { .. }
            | Outcome::Uncertain { .. } => Err(Error::Uncertain),
        }
    }
    /// While a call is running only its own reply may settle it. Otherwise
    /// early evidence could free the cap before the provider finishes. A call
    /// whose reply broke off has to wait until its lease has been revoked.
    pub fn reconcile(&self, receipt: Receipt) -> Result<()> {
        let mut s = self.state()?;
        let mut broken = s.provider.broken.iter().map(|(_, op)| op);
        if s.provider.in_flight.contains(&receipt.operation)
            || broken.any(|op| *op == receipt.operation)
        {
            return Err(Error::Busy);
        }
        s.store.record(receipt)
    }
    pub fn entry(&self, operation: Id) -> Result<Entry> {
        self.state()?.store.entry(operation)
    }
    /// Read quarantined evidence in append order. The offset counts receipts.
    /// No provider identifiers, prompts or raw receipts are exposed.
    pub fn dispute(&self, operation: Id, offset: u32) -> Result<Option<Dispute>> {
        self.state()?.store.dispute(operation, offset)
    }
    /// Replay a stable, quiescent ledger in pages, using the previous last
    /// operation as a cursor. This has no provider or admission side effects.
    pub fn journal(&self, after: Option<Id>) -> Result<Vec<Entry>> {
        self.state()?.store.journal(after)
    }
    /// Every attempt of this plan that has a place here, named by its ID in
    /// hexadecimal digits, and whether one of its requests can have left.
    pub(crate) fn attempts(&self, plan: Id) -> Result<BTreeMap<String, bool>> {
        self.state()?.store.attempts(plan)
    }
    pub fn calls(&self) -> Result<u64> {
        Ok(self.state()?.provider.calls)
    }
}

#[cfg(test)]
pub(crate) mod tests;
