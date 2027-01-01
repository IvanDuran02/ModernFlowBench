//! A trusted caller declares the billing route and gives three approvals for
//! one plan. No account lookup, credential or provider guarantee is involved.
use super::*;
use modernflowbench_core::suite::{
    MAX_BROKEN_REPLIES, MAX_LEASE_SECONDS, MAX_OPERATIONS, PROVIDER_WAIT_SECONDS,
    TRIAL_GRACE_SECONDS,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior::Immediate, params};

/// Identical across attempts and account windows. The plan digest also
/// covers the schedule and any permitted infrastructure repeats.
#[derive(Clone, Copy, Serialize)]
pub struct Subscription {
    pub principal: Id,
    pub plan: Id,
    pub data: Id,
    pub purpose: Purpose,
    pub route: Route,
    /// Calls with an accepted reply.
    pub calls_per_attempt: i64,
    /// Calls on top of them whose replies may break off.
    pub broken_per_attempt: i64,
    /// Covers both for every attempt.
    pub plan_calls: i64,
    pub timeout_seconds: u64,
    /// Waiting for the provider moves the deadline of an attempt this far. An
    /// approval for a plan of an earlier version stays what it was without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_wait_seconds: Option<u64>,
}

/// A lease covers preparation and cleanup as well as the attempt. Only the
/// attempt's own time is relevant to the response to a rate limit.
#[derive(Clone, Copy)]
pub(super) struct Grant {
    pub binding: Id,
    timeout_ms: i64,
    /// What waiting for the provider can add to it.
    back_ms: i64,
    /// The end of the attempt as of now. The coordinator moves it.
    deadline: i64,
    /// No wait moves it beyond this.
    last: i64,
}

impl Grant {
    fn start(&mut self, began: i64) {
        self.deadline = began.saturating_add(self.timeout_ms);
        self.last = self.deadline.saturating_add(self.back_ms);
    }

    /// What this attempt or its plan makes of a pause that somebody has got.
    pub(super) fn pause(&self, now: i64, until: i64) -> Pause {
        if until < self.last {
            Pause::Fits
        } else if until.saturating_sub(now) < self.timeout_ms + self.back_ms {
            Pause::TooLate
        } else {
            Pause::Never
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pause {
    /// There is time left after it.
    Fits,
    /// Only a new attempt would have time for it.
    TooLate,
    /// No attempt of this plan has.
    Never,
}

impl Lease {
    pub(crate) fn declared(&self) -> bool {
        self.subscription.is_some()
    }

    /// Only the trusted runner sets this, at handoff before the first write.
    /// For direct broker calls the attempt starts when the lease is reserved.
    pub(crate) fn begin_attempt(&mut self, began: i64) {
        if let Some(grant) = &mut self.subscription {
            grant.start(began);
            grant.deadline = grant.deadline.min(self.terms.deadline_boot_ms);
            grant.last = grant.last.min(self.terms.deadline_boot_ms);
        }
    }

    /// The attempt had to wait for its provider and gets that time back.
    pub(crate) fn move_deadline(&mut self, to: i64) {
        if let Some(grant) = &mut self.subscription {
            grant.deadline = to.min(grant.last);
        }
    }

    pub(super) fn in_time(&self, now: i64) -> Result<()> {
        if self.subscription.is_some_and(|grant| now >= grant.deadline) {
            return Err(Error::Expired);
        }
        Ok(())
    }
}

/// The trusted provider has positively confirmed that it declined a call.
/// An ambiguous throttle must use `Simulated::Throttled` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Rate { retry_at_boot_ms: Option<i64> },
    Allowance { reset_boot_ms: Option<i64> },
}

/// Three waits per streak of refusals, even for missing or zero Retry-After values.
pub const RETRY_DELAYS_MS: [i64; 3] = [1_000, 2_000, 4_000];

impl Subscription {
    fn binding(&self) -> Id {
        Id::bind(("subscription-2", self))
    }

    fn back_seconds(&self) -> u64 {
        self.provider_wait_seconds.unwrap_or(0)
    }

    fn check(&self, state: &State) -> Result<Session> {
        if !state.store.subscriptions {
            return Err(Error::Version);
        }
        if self.route.billing != Billing::Subscription
            || !(1..=MAX_OPERATIONS as i64).contains(&self.calls_per_attempt)
            || !(0..=MAX_BROKEN_REPLIES as i64).contains(&self.broken_per_attempt)
            || self.plan_calls < self.calls_per_attempt + self.broken_per_attempt
            || self.back_seconds() > PROVIDER_WAIT_SECONDS
            || !(1..=MAX_LEASE_SECONDS - TRIAL_GRACE_SECONDS - self.back_seconds())
                .contains(&self.timeout_seconds)
        {
            return Err(Error::Unenforceable);
        }
        let session = state.session.ok_or(Error::Denied)?;
        if self.route != session.route {
            return Err(Error::Denied);
        }
        if state.now() >= session.expires_boot_ms {
            return Err(Error::Expired);
        }
        session.subscription()?;
        Ok(session)
    }
}

impl Session {
    pub(super) fn subscription(&self) -> Result<()> {
        if self.route.billing != Billing::Subscription
            || matches!(self.proof, Some(Enforcement::Metered { .. }))
        {
            return Err(Error::Unenforceable);
        }
        Ok(())
    }
}

impl Broker {
    /// Approval is durable across a restart. A session, lease or decoded
    /// plan alone conveys none of these permissions. `resend` allows sending
    /// the same request again after its reply broke off. Both calls can use up
    /// allowance or cost extra. Without it there is no run at all.
    pub fn approve_subscription(
        &self,
        plan: Subscription,
        disclose: bool,
        consume: bool,
        resend: bool,
    ) -> Result<()> {
        if !disclose || !consume || !resend {
            return Err(Error::Denied);
        }
        let mut s = self.state()?;
        plan.check(&s)?;
        let tx = s.store.db.transaction_with_behavior(Immediate)?;
        tx.execute(
            "INSERT INTO plan_binding VALUES (?,?) ON CONFLICT(plan_digest) DO NOTHING",
            (plan.plan.hex(), plan.binding().hex()),
        )?;
        tx.execute(
            "INSERT INTO subscription(plan_digest) VALUES (?) ON CONFLICT DO NOTHING",
            [plan.plan.hex()],
        )?;
        granted(&tx, plan.plan, plan.binding())?;
        Ok(tx.commit()?)
    }

    /// End all permissions, including every active lease of this plan.
    pub fn withdraw_subscription(&self, plan: Id) -> Result<()> {
        let mut s = self.state()?;
        if !s.store.subscriptions {
            return Err(Error::Version);
        }
        let tx = s.store.db.transaction_with_behavior(Immediate)?;
        if tx.execute(
            "UPDATE subscription SET revoked=1 WHERE plan_digest=? AND revoked=0",
            [plan.hex()],
        )? != 1
        {
            return Err(Error::Denied);
        }
        tx.execute(
            "UPDATE lease SET revoked=1 WHERE plan_digest=? AND revoked=0",
            [plan.hex()],
        )?;
        ledger::release(&tx)?;
        Ok(tx.commit()?)
    }

    /// Bind a fresh attempt to the current account window. The lease starts
    /// now and ends after the longest possible attempt. A wait only moves the
    /// deadline of the attempt inside of it.
    pub fn reserve_subscription(&self, plan: Subscription, attempt: Id) -> Result<Lease> {
        let mut s = self.state()?;
        let session = plan.check(&s)?;
        let login = s.login.ok_or(Error::Denied)?;
        let now = s.now();
        let mut grant = Grant {
            binding: plan.binding(),
            timeout_ms: plan.timeout_seconds as i64 * 1000,
            back_ms: plan.back_seconds() as i64 * 1000,
            deadline: 0,
            last: 0,
        };
        grant.start(now);
        let deadline = grant
            .last
            .checked_add(TRIAL_GRACE_SECONDS as i64 * 1000)
            .ok_or(Error::Expired)?;
        let t = Terms {
            scope: Scope {
                principal: plan.principal,
                plan: plan.plan,
                attempt,
                data: plan.data,
                purpose: plan.purpose,
                route: plan.route,
            },
            window: session.window,
            plan_limit: plan.plan_calls,
            // The provider may report no remaining quota at all. This pool
            // shares stops and disputes, without inventing a quota estimate.
            account_limit: i64::MAX,
            allowance: plan.calls_per_attempt + plan.broken_per_attempt,
            max_calls: plan.calls_per_attempt,
            deadline_boot_ms: deadline,
            settle_by_boot_ms: deadline,
        };
        s.store.reserve(t, now, login, Some(grant))
    }

    /// Until when the provider accepts no other attempt of this plan. This only
    /// looks, with the rule that [`Self::reserve_subscription`] waits by. That
    /// one also names whatever else is in the way. Only a call begins a pause.
    pub fn pause(&self, plan: Id) -> Result<Option<i64>> {
        let s = self.state()?;
        let Some(session) = s.session else {
            return Ok(None);
        };
        let (db, boot) = (&s.store.db, &s.store.boot);
        let pool = account(session.route, session.window);
        // A wait would not help a plan that is stopped.
        if stopped(db, &pool, plan, boot)?.is_some()
            || !db
                .prepare("SELECT 1 FROM pause WHERE account_pool=?")?
                .exists([&pool])?
        {
            return Ok(None);
        }
        match ledger::check_pool(db, &pool, "calls", i64::MAX, s.now(), boot) {
            Err(Error::Throttled(until)) => Ok(Some(until)),
            Err(error @ (Error::Storage | Error::Busy)) => Err(error),
            _ => Ok(None),
        }
    }

    /// Consent and login must cover handoff. The controller checks the
    /// window separately before launch and again at each dispatch.
    pub(crate) fn subscription_deadline(&self, lease: &Lease) -> Result<i64> {
        if lease.subscription.is_none() {
            return Err(Error::Denied);
        }
        let s = self.state()?;
        s.validate_active(lease, 1)?;
        s.store.unused(lease)?;
        let login = s.session.ok_or(Error::Denied)?.expires_boot_ms;
        if login < lease.terms.deadline_boot_ms {
            return Err(Error::Expired);
        }
        Ok(lease.terms.deadline_boot_ms)
    }

    /// Order the launch record against peer pauses and window stops. The
    /// caller writes only the launch row here and never calls back into us.
    pub(crate) fn record_launch<T>(&self, lease: &Lease, record: impl FnOnce() -> T) -> Result<T> {
        let _ready = self.valid_lease(lease, 1, false)?;
        Ok(record())
    }

    /// Check a peer's pause against the time of the live worker before
    /// preparing a reply. The final dispatch repeats this under the lock. The
    /// caller knows its deadline, which moves during a wait.
    pub(crate) fn subscription_ready(&self, lease: &Lease) -> Result<()> {
        let s = self.state()?;
        let status = s.lease_status(lease, 1, false);
        s.store.dispatch_status(lease, s.now(), status)
    }

    /// Trusted observation before launch or between calls. Accepted replies
    /// still settle and may be used. No more dispatch on this window.
    pub fn end_window(&self, route: Route, window: Id, reset_boot_ms: Option<i64>) -> Result<()> {
        let s = self.state()?;
        if !s.store.subscriptions {
            return Err(Error::Version);
        }
        let session = s.session.ok_or(Error::Denied)?;
        if session.route != route || session.window != window {
            return Err(Error::Denied);
        }
        session.subscription()?;
        stop(
            &s.store.db,
            &account(route, window),
            reset_boot_ms,
            &s.store.boot,
        )
    }

    /// The window in which this account can call now. They are counted, because
    /// no provider names them. One ends when the provider says that it is used
    /// up, or with a pause from before the last start of this computer, whose
    /// end nobody can tell. So ask the provider first whether its allowance is
    /// open. A call that something else has paid ends the account for good.
    pub fn open_window(&self, route: Route) -> Result<Id> {
        let s = self.state()?;
        if !s.store.subscriptions {
            return Err(Error::Version);
        }
        let (db, boot, now) = (&s.store.db, &s.store.boot, s.now());
        let mut stop = db.prepare(
            "SELECT max(CASE WHEN boot_id=?2 THEN reset_boot_ms END)
             FROM window_stop WHERE account_pool=?1 GROUP BY account_pool",
        )?;
        let mut pause = db.prepare("SELECT 1 FROM pause WHERE account_pool=? AND boot_id<>?")?;
        let mut frozen = db.prepare("SELECT 1 FROM frozen_pool WHERE pool_id=?")?;
        let mut number = 1_u32;
        loop {
            let window = Id::bind(("window-1", number));
            let pool = account(route, window);
            if frozen.exists([&pool])? {
                return Err(Error::Quarantined);
            }
            let stop: Option<Option<i64>> =
                stop.query_row((&pool, boot), |row| row.get(0)).optional()?;
            match stop {
                Some(Some(reset)) if now < reset => return Err(Error::Allowance(Some(reset))),
                None if !pause.exists((&pool, boot))? => return Ok(window),
                _ => number = number.checked_add(1).ok_or(Error::Storage)?,
            }
        }
    }
}

pub(super) fn account(route: Route, window: Id) -> String {
    Id::bind(("account", route.provider, route.account, window)).hex()
}

pub(super) fn granted(db: &Connection, plan: Id, binding: Id) -> Result<()> {
    let revoked = db
        .query_row(
            "SELECT revoked FROM subscription JOIN plan_binding USING(plan_digest)
        WHERE plan_digest=? AND binding=?",
            (plan.hex(), binding.hex()),
            |row| row.get::<_, bool>(0),
        )
        .optional()?;
    match revoked {
        Some(false) => Ok(()),
        Some(true) => Err(Error::Revoked),
        None => Err(Error::Denied),
    }
}

fn stop(db: &Connection, pool: &str, reset: Option<i64>, boot: &str) -> Result<()> {
    db.execute(
        "INSERT INTO window_stop VALUES (?,?,?) ON CONFLICT DO NOTHING",
        params![pool, reset, boot],
    )?;
    Ok(())
}

pub(super) fn stop_plan(db: &Connection, lease: &Lease) -> Result<Error> {
    db.execute(
        "INSERT INTO rate_stop VALUES (?,?) ON CONFLICT DO NOTHING",
        (
            account(lease.scope().route, lease.window()),
            lease.scope().plan.hex(),
        ),
    )?;
    Ok(Error::RateLimit)
}

/// A provider's exhaustion notice takes precedence over a local rate stop.
/// A reset time is comparable only on the boot where we observed it.
pub(super) fn stopped(db: &Connection, pool: &str, plan: Id, boot: &str) -> Result<Option<Error>> {
    let reset = db
        .query_row(
            "SELECT max(CASE WHEN boot_id=? THEN reset_boot_ms END)
         FROM window_stop WHERE account_pool=? GROUP BY account_pool",
            (boot, pool),
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?;
    if let Some(at) = reset {
        return Ok(Some(Error::Allowance(at)));
    }
    let limited = db
        .prepare("SELECT 1 FROM rate_stop WHERE account_pool=? AND plan_digest=?")?
        .exists((pool, plan.hex()))?;
    Ok(limited.then_some(Error::RateLimit))
}

/// Commit proof of refusal with its receipt and the decision it caused.
/// Never let an earlier reply shorten a peer's pause.
pub(super) fn refused(
    db: &Connection,
    operation: Id,
    refusal: Refusal,
    lease: &Lease,
    now: i64,
    boot: &str,
    active: bool,
) -> Result<Error> {
    let pool = account(lease.scope().route, lease.window());
    db.execute("INSERT INTO refusal VALUES (?)", [operation.hex()])?;
    match refusal {
        Refusal::Allowance { reset_boot_ms } => {
            stop(db, &pool, reset_boot_ms, boot)?;
            stopped(db, &pool, lease.scope().plan, boot)?.ok_or(Error::Storage)
        }
        Refusal::Rate { retry_at_boot_ms } => {
            // Dispatch is append-only and a declared lease has at most one
            // outstanding operation. Count across inputs since its last
            // accepted call, including a call with zero reported usage. A
            // reply that broke off is not settled and ends no streak.
            let streak: usize = db.query_row(
                "SELECT count(*) FROM refusal r JOIN dispatch d USING(operation)
                 WHERE d.lease_id=?1 AND d.rowid > coalesce((
                     SELECT max(a.rowid) FROM dispatch a JOIN counted_call k USING(operation)
                     JOIN settlement s USING(operation)
                     WHERE a.lease_id=?1),0)",
                [lease.id.hex()],
                |row| row.get(0),
            )?;
            let delay = RETRY_DELAYS_MS.get(streak - 1);
            // Even the final refusal can carry a retry time for peers.
            let earliest = now.saturating_add(delay.copied().unwrap_or(RETRY_DELAYS_MS[0]));
            let until =
                ledger::pause(db, &pool, earliest.max(retry_at_boot_ms.unwrap_or(0)), boot)?;
            if let Some(error) = stopped(db, &pool, lease.scope().plan, boot)? {
                return Ok(error);
            }
            // The pause is shared even when the original caller can no
            // longer use the answer. Only a live attempt can stop its plan.
            let grant = lease.subscription.ok_or(Error::Denied)?;
            match grant.pause(now, until) {
                _ if !active => Ok(Error::Throttled(until)),
                Pause::Never => stop_plan(db, lease),
                _ if delay.is_none() => stop_plan(db, lease),
                Pause::TooLate => Ok(Error::RetryTooLate(until)),
                Pause::Fits => Ok(Error::Throttled(until)),
            }
        }
    }
}
