//! Subscription authority and provider waits belong to the coordinator.
//! A worker sends exactly the same requests as on the legacy path.
use super::*;
use crate::broker::{Charge, Error as Limit, Subscription};
use modernflowbench_core::suite::{
    CallOutcome, MAX_BROKEN_REPLIES, MAX_RESENDS, Measure, ProviderCall, ProviderLimit,
};

fn pin(hex: &Sha) -> Id {
    Id(std::array::from_fn(|n| {
        u8::from_str_radix(&hex[2 * n..2 * n + 2], 16).expect("validated SHA-256")
    }))
}

pub(super) fn notice(reason: Limit, remaining: usize) -> String {
    let now = boot_ms();
    let message = match reason {
        Limit::Allowance(Some(at)) if at > now => format!(
            "Subscription allowance used up. Reset expected in {} seconds.",
            ((at - now) as u64).div_ceil(1000)
        ),
        Limit::Allowance(_) => "Subscription allowance used up.".into(),
        Limit::Throttled(_) => return "Provider paused before launch. Request a new turn to wait and resume.".into(),
        Limit::RateLimit => "Rate limits stopped this plan.".into(),
        Limit::NewWindowRequired => "This computer restarted during a provider pause. A new allowance window is required.".into(),
        Limit::Quarantined => return "The provider's receipts for this account contradict the approval, for example because a call was paid outside the subscription. Nothing more is sent on this account.".into(),
        Limit::RetryTooLate(_) => return "The provider pause reaches this attempt's deadline. Wait for it to finish before continuing.".into(),
        _ => return format!("{reason:?}"),
    };
    let resume = match reason {
        Limit::RateLimit => "Resume this plan on the same account in the next window.",
        _ => "Resume this plan on the same account after the reset.",
    };
    format!("{message} Remaining places: {remaining}. {resume}")
}

/// Replies of one attempt that broke off.
#[derive(Default)]
pub(super) struct Breaks {
    pub(super) all: u64,
    /// Since the last accepted reply.
    pub(super) in_a_row: u64,
    /// The last request that may have left got such a reply.
    last: bool,
}

/// How long a request waits after its first and its second broken reply in a
/// row. Most of these replies come from a provider with too much to do, so a few
/// longer pauses are better than more calls.
pub(super) const RESEND_MS: [i64; MAX_RESENDS as usize] = [5_000, 30_000];

fn sleep_until(until: i64) {
    #[cfg(test)]
    tests::waiting();
    let left = until.saturating_sub(boot_ms()).max(0);
    std::thread::sleep(sandbox::TICK.min(Duration::from_millis(left as u64)));
}

impl Runner<'_> {
    /// Exact terms to review and approve. No session or grant is created.
    pub fn subscription(&self, principal: Id) -> Result<Subscription> {
        let settings = self.plan.subscription().ok_or(Error::Scope)?;
        let digest = self.plan.draft().digest();
        let calls = settings.calls_per_attempt;
        let attempts = self.plan.schedule().len() as u64 * (1 + settings.max_retries);
        Ok(Subscription {
            principal,
            plan: Id::bind(("plan", digest)),
            data: self.data(),
            purpose: Purpose::Pilot,
            route: Route {
                provider: pin(&settings.provider_digest),
                account: pin(&settings.account_digest),
                billing: Billing::Subscription,
                destination: pin(&settings.destination_digest),
                harness_build: pin(&settings.harness_build_digest),
                model_controls: Id::bind((
                    "subscription-controls-1",
                    self.plan.expected(),
                    &settings.settings_digest,
                    settings.repository,
                )),
            },
            calls_per_attempt: calls as i64,
            broken_per_attempt: MAX_BROKEN_REPLIES as i64,
            plan_calls: (attempts * (calls + MAX_BROKEN_REPLIES)) as i64,
            timeout_seconds: self.plan.timeout_seconds(),
            provider_wait_seconds: settings.provider_wait_seconds,
        })
    }

    /// Use the existing approvals for this plan. Notify the caller at the
    /// start of each wait.
    pub fn run_subscription(
        &mut self,
        turn: Turn,
        broker: &Broker,
        principal: Id,
        provider: &mut dyn Provider,
        cancel: &AtomicBool,
        mut on_wait: impl FnMut(Wait),
    ) -> Result<Trial> {
        self.recover()?;
        if self
            .at(self.next(&self.database()?)?, turn.attempt.clone())
            .as_ref()
            != Some(&turn)
        {
            return Err(Error::Stale);
        }
        let plan = self.subscription(principal)?;
        let attempt = turn.scope(principal, plan.route).attempt;
        let mut announced = None;
        let lease = loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            match broker.reserve_subscription(plan, attempt) {
                Ok(lease) => break lease,
                Err(Limit::Throttled(until)) => {
                    if announced != Some(until) {
                        on_wait(Wait::Pause(until));
                        announced = Some(until);
                    }
                    sleep_until(until);
                }
                Err(reason) => return Err(self.provider_stop(reason, &turn)),
            }
        };
        let inference = Inference {
            broker,
            lease,
            request_cap: 1,
            provider,
        };
        self.run_with(turn, Some(inference), cancel, &mut on_wait)
    }

    pub(super) fn provider_stop(&self, reason: Limit, turn: &Turn) -> Error {
        match reason {
            Limit::Allowance(_)
            | Limit::RateLimit
            | Limit::NewWindowRequired
            | Limit::Quarantined => Error::Provider {
                reason,
                message: notice(reason, self.plan.schedule().len() - turn.cell),
            },
            Limit::Storage | Limit::Busy | Limit::Version => reason.into(),
            _ => Error::Scope,
        }
    }
}

/// The worker had too little time left for even one more call. The record has to
/// tell this from a slow model.
fn unconnected() -> (End, String) {
    let detail = "The time ran out before there was a connection to the provider.";
    (End::Timeout, detail.into())
}

/// Nobody knows whether the model would have been fast enough.
fn broke_off(too_often: bool) -> (End, String) {
    let reason = match too_often {
        true => "Replies kept breaking off.",
        false => "The last reply broke off, and there was no time to ask again.",
    };
    let detail = format!("{reason} Nobody knows what these calls have used.");
    (End::Unsettled, detail)
}

impl Talk<'_> {
    fn limited(&mut self, reason: Limit) -> (End, String) {
        // The broker can notice expiry before the next coordinator tick.
        // Preserve a timeout or cancellation already seen by the watch.
        if reason == Limit::Expired
            && let Err(end) = self.valid()
        {
            return end;
        }
        let limit = match reason {
            Limit::Allowance(_) => ProviderLimit::Allowance,
            Limit::RateLimit | Limit::RetryTooLate(_) => ProviderLimit::Rate,
            _ => return (End::Interrupted, format!("{reason:?}")),
        };
        self.timing.limit = Some(limit);
        (End::Interrupted, notice(reason, self.remaining))
    }

    /// The provider has just returned. Decide now what of this is not the time of
    /// the worker, before a slow disk can move it behind the deadline. Then
    /// nothing runs out until [`Self::go_on`].
    pub(super) fn returned(&self, outcome: &Outcome, began: Mark) {
        self.judge(outcome, began);
        #[cfg(test)]
        tests::returned();
    }

    fn judge(&self, outcome: &Outcome, began: Mark) {
        let known = self.offline.get();
        match outcome {
            // If only the end of the time stopped the first try, nobody can
            // tell this from a slow start of a good connection. Then the worker
            // was too slow.
            Outcome::NoTime if known.is_none() && self.watch.gives_back() => return,
            // A missing connection is not the worker's fault, so all of it
            // counts as waiting, from the start of that try.
            Outcome::Unsent | Outcome::NoTime => {
                self.watch.wait(began, i64::MAX, known.is_some());
                self.offline.set(known.or(Some(began.at)));
                return;
            }
            // Neither is a reply that breaks off, and all of that call is lost.
            Outcome::Broken { .. } => self.watch.wait(began, i64::MAX, false),
            // Only the pause that begins now.
            Outcome::Refused(_) => self.watch.wait(self.watch.mark(), i64::MAX, false),
            _ => (),
        }
        self.offline.set(None);
    }

    /// From now on the time of the worker runs again.
    pub(super) fn go_on(&self) -> Mark {
        let (now, waited) = self.watch.go_on();
        if let (Some((from, to)), Some(recorder)) = (waited, &self.recorder) {
            recorder.allowance_wait(from, to);
        }
        now
    }

    /// The wait moves the deadline, or in plans of earlier versions it is inside
    /// of it. Count the part that actually elapsed, including a wait interrupted
    /// by the user or by withdrawal of consent. It also ends as soon as the
    /// worker needs no reply any more.
    fn wait_for_provider(&mut self, to: &Inference<'_>, until: i64) -> Ended<()> {
        if !self.watch.fits(until) {
            return Err(self.limited(Limit::RetryTooLate(until)));
        }
        // Somebody else's pause does not end an outage. Its wait goes on, also
        // from the end of this pause until the next look.
        let outage = self.offline.get().is_some();
        let now = self.watch.mark();
        if !outage {
            self.watch.wait(now, until, false);
        }
        if now.at < until {
            (self.on_wait.get_mut())(Wait::Pause(until));
            self.pause(to, until, true)?;
        }
        if !outage {
            self.go_on();
        }
        Ok(())
    }

    /// Nothing is sent before `until`. Another attempt on this account can move
    /// that to a later time. Then all of it counts, as long as anybody hears of
    /// it before the deadline. Like any wait it ends as soon as the worker needs
    /// no reply any more.
    fn pause(&mut self, to: &Inference<'_>, mut until: i64, refused: bool) -> Ended<()> {
        while !self.is_over(Some(to.approval())) {
            // This pause would have left time for the worker. A late wakeup
            // cannot turn it into a terminal provider limit.
            self.check(Some(to))?;
            let before = self.watch.mark();
            let end = match to.broker.subscription_ready(&to.lease) {
                Err(Limit::Throttled(end)) => end,
                // After a broken reply there is a pause even if the broker knows
                // of none. Whoever sends the next request looks at the rest.
                _ if !refused => until,
                Ok(()) => break,
                // Another attempt may have used up the window.
                Err(reason) => return Err(self.limited(reason)),
            };
            if end > until {
                if !self.watch.fits(end) {
                    self.valid()?;
                    return Err(self.limited(Limit::RetryTooLate(end)));
                }
                until = end;
                if self.offline.get().is_none() {
                    self.watch.wait(before, until, false);
                }
                (self.on_wait.get_mut())(Wait::Pause(until));
            } else if boot_ms() >= until {
                break;
            } else {
                sleep_until(until);
            }
        }
        Ok(())
    }

    /// Nothing of the last try has left, so another one cannot repeat work. The
    /// time of the worker stands still until the try that gets through.
    fn reconnect(&mut self, to: &Inference<'_>) -> Ended<()> {
        let Some(since) = self.offline.get() else {
            // The provider gives up a moment before the deadline. The worker
            // can still finish until then.
            return self.rest(to, i64::MAX);
        };
        self.rest(to, boot_ms() + RECONNECT_MS)?;
        let over = self.heard.get_mut().unwrap().over();
        if !over && boot_ms() - since >= OFFLINE_MS {
            return Err(no_connection());
        }
        Ok(())
    }

    /// This time comes back. In a plan of an earlier version it does not, and a
    /// long pause could cost the worker its result.
    pub(super) fn resend_ms(&self) -> i64 {
        #[cfg(test)]
        let long = tests::RESEND_MS.get();
        #[cfg(not(test))]
        let long = RESEND_MS;
        let pauses = match self.watch.gives_back() {
            true => long,
            false => [1_000, 2_000],
        };
        pauses[(self.breaks.in_a_row as usize).clamp(1, pauses.len()) - 1]
    }

    /// The reply broke off, and the worker does not know about it. Prepare to
    /// send the same request again, which the user has approved.
    pub(super) fn resend(&mut self, to: &Inference<'_>, retry_at: Option<i64>) -> Ended<()> {
        self.breaks.all += 1;
        self.breaks.in_a_row += 1;
        let too_often = self.breaks.in_a_row > MAX_RESENDS || self.breaks.all >= MAX_BROKEN_REPLIES;
        let pause = self.resend_ms();
        let until = (boot_ms() + pause).max(retry_at.unwrap_or(0));
        if too_often || self.watch.over() || !self.watch.fits(until) {
            // The user may have ended this attempt in the meantime.
            self.valid()?;
            return Err(broke_off(too_often));
        }
        self.watch.wait(self.watch.mark(), until, false);
        if retry_at.is_some() {
            (self.on_wait.get_mut())(Wait::Pause(until));
        }
        self.pause(to, until, false)
    }

    /// The same without a connection, when no pause of the account matters.
    fn rest(&mut self, to: &Inference<'_>, until: i64) -> Ended<()> {
        while !self.is_over(Some(to.approval())) {
            self.check(Some(to))?;
            if boot_ms() >= until {
                break;
            }
            sleep_until(until);
        }
        Ok(())
    }

    /// Returns whether the worker still needs the next request.
    fn provider_ready(&mut self, to: &mut Inference<'_>) -> Ended<bool> {
        loop {
            self.check(Some(to))?;
            match to.broker.subscription_ready(&to.lease) {
                Ok(()) => return Ok(true),
                Err(Limit::Throttled(until)) => self.wait_for_provider(to, until)?,
                Err(reason) => return Err(self.limited(reason)),
            }
            if self.heard.get_mut().unwrap().over() {
                return Ok(false);
            }
        }
    }

    pub(super) fn subscribed(
        &mut self,
        to: &mut Inference<'_>,
        number: u64,
        input: &str,
    ) -> Ended<ControlFlow<String, String>> {
        let reply = self.ask(to, number, input);
        self.go_on();
        reply.map_err(|reason| match reason {
            (End::Timeout, _) if self.breaks.last => broke_off(false),
            (End::Timeout, _) if self.timing.unconnected => unconnected(),
            other => other,
        })
    }

    fn ask(
        &mut self,
        to: &mut Inference<'_>,
        number: u64,
        input: &str,
    ) -> Ended<ControlFlow<String, String>> {
        let storage = |error: Error| (End::Interrupted, format!("{error:?}"));
        let limit = self
            .plan
            .subscription()
            .expect("declared subscription")
            .operation_limit();
        loop {
            if self.operations >= limit {
                return Err((End::Interrupted, "Provider operation journal full".into()));
            }
            if !self.provider_ready(to)?
                && let Some(end) = self.over(Some(to.approval()))
            {
                return end.map(ControlFlow::Break);
            }
            // A new broker operation for every proven refusal and every reply
            // that broke off. Do not consume another worker request number on
            // the wire.
            self.operations += 1;
            let request = Request {
                scope: to.lease.scope(),
                request: Id::bind(("subscription-call-1", number, self.operations, input)),
                request_cap: 1,
            };
            let operation = request.operation();
            let Exchange {
                result,
                text,
                unknown,
                late,
                sent,
            } = self.dispatch(to, request, input)?;
            // A request that did not even get to the provider changes nothing.
            if sent {
                self.timing.unconnected = matches!(result, Err(Limit::Unreachable));
            }
            let mut units = Measure::unknown(Missing::Missing);
            let outcome = match to.broker.entry(operation) {
                Ok(entry) => match entry.status {
                    Status::Settled(Charge::Included(n)) => {
                        // Trial numbers must be exactly representable as JSON
                        // integers. The broker retains the full receipt.
                        units = match unknown {
                            Some(reason) => Measure::unknown(reason),
                            None if (0..1_i64 << 53).contains(&n) => Measure::known(n as u64),
                            None => Measure::unknown(Missing::Unsupported),
                        };
                        CallOutcome::Accepted
                    }
                    // The work is done, only the bill is wrong.
                    Status::Quarantined if unknown == Some(Missing::Disputed) => {
                        units = Measure::unknown(Missing::Disputed);
                        CallOutcome::Accepted
                    }
                    Status::Settled(Charge::ProvenUnsent) => CallOutcome::Unsent,
                    Status::Refused => CallOutcome::Refused,
                    _ if matches!(result, Err(Limit::Broken(_))) => CallOutcome::Broken,
                    _ => CallOutcome::Uncertain,
                },
                Err(Limit::Denied) if result.is_err() => CallOutcome::Unsent,
                _ => CallOutcome::Uncertain,
            };
            if matches!(outcome, CallOutcome::Unsent | CallOutcome::Refused) {
                units = Measure::known(0);
            }
            // Without a pause nobody waits after a refusal.
            if outcome == CallOutcome::Refused && !matches!(result, Err(Limit::Throttled(_))) {
                self.watch.wait(self.watch.mark(), 0, false);
            }
            let op = operation
                .hex()
                .try_into()
                .map_err(|_| (End::Interrupted, "bad operation".into()))?;
            let mut call = ProviderCall::unreported(op, outcome, units);
            call.summary = self.summary;
            // Whatever happens to this reply from here on, the work is done.
            if outcome == CallOutcome::Accepted
                && let Some(agent) = self.program
            {
                agent.usage(self.plan, &text).record(&mut call);
            }
            journal::provider::call(self.db, &call).map_err(storage)?;
            if outcome != CallOutcome::Unsent {
                self.breaks.last = outcome == CallOutcome::Broken;
            }
            // Whatever the reply says, the worker has never got it.
            let over = self.over(Some(to.approval()));
            if outcome == CallOutcome::Uncertain {
                // The open call belongs to the bill, not to the answer. An
                // answer that came after the end of the approval or after
                // Ctrl+C has ended the attempt as well. Any other message means
                // the same as after the reply, so this call decides.
                let answered = self.heard.get_mut().unwrap().halted;
                if let Some(end) = over
                    && (end.is_ok() || answered)
                {
                    self.timing.lost = !late;
                    return end.map(ControlFlow::Break);
                }
                // What the call has used stays open in each case. Only a proof
                // that the model was too slow can count against this attempt.
                self.timing.late = late;
                return Err(match (self.valid(), late) {
                    (Err(end @ (End::Cancelled, _)), _) => end,
                    (_, true) => (
                        End::Timeout,
                        "At the deadline the model was still answering. Nobody knows what the last request has used.".into(),
                    ),
                    _ => (
                        End::Unsettled,
                        "Provider outcome unknown. Reconcile this call before continuing.".into(),
                    ),
                });
            }
            if let Some(end) = over {
                return end.map(ControlFlow::Break);
            }
            if unknown == Some(Missing::Disputed) {
                return Err((End::Interrupted, notice(Limit::Quarantined, self.remaining)));
            }
            match result {
                Ok(_) if outcome == CallOutcome::Accepted => {
                    self.breaks.in_a_row = 0;
                    return if self.plan.leaks(text.as_bytes()) {
                        Err(marked("reply"))
                    } else {
                        Ok(ControlFlow::Continue(text))
                    };
                }
                Err(Limit::Exhausted) => return Err((End::Refused, "too many requests".into())),
                Err(Limit::Broken(retry_at)) => self.resend(to, retry_at)?,
                Err(Limit::Unreachable) if outcome == CallOutcome::Unsent => self.reconnect(to)?,
                Err(Limit::Throttled(until))
                    if matches!(outcome, CallOutcome::Refused | CallOutcome::Unsent) =>
                {
                    self.wait_for_provider(to, until)?;
                }
                Err(reason) => return Err(self.limited(reason)),
                Ok(_) => return Err((End::Interrupted, "Contradictory broker receipt".into())),
            }
            // It can also have finished during the wait.
            if let Some(end) = self.over(Some(to.approval())) {
                return end.map(ControlFlow::Break);
            }
        }
    }
}
