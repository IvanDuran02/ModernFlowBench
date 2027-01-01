//! Between the broker and whoever answers a request. The broker calls a
//! provider once per operation, after its record and the last check.
use super::{Id, Refusal};
use std::time::Duration;

/// Sends requests to a model.
pub trait Provider {
    /// Connect once, send this input at most once and wait for the reply. The
    /// caller decides about another try, with a new record.
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome;
}

/// One request that the journals already know. Whatever happens to it counts.
pub struct Call<'a> {
    pub(super) operation: Id,
    pub(super) attempt: Id,
    /// Most units that it may use, for the synthetic issuer.
    pub(super) cap: i64,
    pub(super) left: &'a dyn Fn() -> Option<Left>,
    #[cfg(test)]
    pub(super) consumed: std::sync::Arc<std::sync::Mutex<u128>>,
}

#[cfg(test)]
impl<'a> Call<'a> {
    pub(crate) fn alone(operation: Id, attempt: Id, left: &'a dyn Fn() -> Option<Left>) -> Self {
        Self {
            operation,
            attempt,
            cap: 1,
            left,
            consumed: std::sync::Arc::default(),
        }
    }
}

impl Call<'_> {
    /// Never used for another request.
    #[must_use]
    pub fn operation(&self) -> Id {
        self.operation
    }

    /// The same for all requests of one attempt.
    #[must_use]
    pub fn attempt(&self) -> Id {
        self.attempt
    }

    /// Ask again several times a second, because the user can cancel at any
    /// time. With `None`, stop and report what is certain by then.
    #[must_use]
    pub fn left(&self) -> Option<Left> {
        (self.left)()
    }
}

/// How much more time a call has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Left {
    /// The time until the deadline of the attempt. The request may only leave
    /// within it. Afterwards an open connection attempt has to end. Nothing
    /// else makes it zero, so whatever arrives then came after the deadline.
    pub send: Duration,
    /// Somebody waits this long for the reply to a request that has left. It
    /// is longer, because a late reply still tells what the call has used.
    pub reply: Duration,
}

/// What is certain about a request when its provider returns.
pub enum Outcome {
    /// Accepted, and the complete reply is here.
    Accepted {
        /// Identifies this reply at the provider. Two operations never share one.
        provider_key: Id,
        /// How much of the allowance it used, if the provider says so. A whole
        /// number in the provider's own unit, never cut to a cap.
        units: Option<u64>,
        reply: String,
    },
    /// Accepted and answered, but paid outside the subscription, for example
    /// from a balance. Nobody gets the reply, and nothing more is sent on this
    /// account.
    Billed {
        provider_key: Id,
        usd_micros: u64,
        reply: String,
    },
    /// The provider has positively confirmed that it did no work.
    Refused(Refusal),
    /// No part of the request has left, for example without a connection. Give
    /// up connecting after some seconds. The caller tries again, and it counts
    /// how long there has been no connection only between two tries.
    Unsent,
    /// The same, but only because [`Left::send`] was over. Nobody knows whether
    /// the connection was missing or about to be there. A try that failed on its
    /// own before that belongs above.
    NoTime,
    /// The model was provably still writing when `Left::send` became zero: a
    /// part of its own output arrived shortly before that and again some time
    /// after it. The connection never broke. Only the complete reply is
    /// missing, so the model was too slow. What the call has used is as open
    /// as below. Report it when nobody waits any more, and never in doubt. A
    /// sign of life from a server in between proves nothing.
    Late,
    /// The request may have left, but its complete reply can no longer arrive.
    /// The connection broke or stayed dead, the reply ended too early, or the
    /// provider reported an error of its own. A throttle without proof belongs
    /// here as well. What the call has used stays open. If the user has agreed
    /// to it, the caller sends the same request again as a new operation. With
    /// a time, nobody uses this account window before.
    Broken { retry_at_boot_ms: Option<i64> },
    /// Everything else. With a time, nobody uses this account window before.
    Uncertain { retry_at_boot_ms: Option<i64> },
}

/// What the synthetic provider does with a request.
pub enum Simulated {
    /// Synthetic demand before the issuer applies the request cap.
    Demand { provider_key: Id, units: u64 },
    /// Apply the same capped demand, then drop the reply.
    Lost { units: u64 },
    /// A positive acknowledgement of zero work and no charge.
    Refused(Refusal),
    /// A throttle with no such evidence. Never safe to resend.
    Throttled { retry_at_boot_ms: i64 },
}

impl Simulated {
    pub(super) fn outcome(self, call: &Call<'_>, reply: String) -> Outcome {
        let used = |units: u64| {
            let units = units.min(call.cap as u64);
            #[cfg(test)]
            {
                *call.consumed.lock().unwrap() += u128::from(units);
            }
            units
        };
        match self {
            Self::Demand {
                provider_key,
                units,
            } => Outcome::Accepted {
                provider_key,
                units: Some(used(units)),
                reply,
            },
            Self::Lost { units } => {
                used(units);
                Outcome::Uncertain {
                    retry_at_boot_ms: None,
                }
            }
            Self::Refused(limit) => Outcome::Refused(limit),
            Self::Throttled { retry_at_boot_ms } => Outcome::Uncertain {
                retry_at_boot_ms: Some(retry_at_boot_ms),
            },
        }
    }
}

/// Without a network, a script decides what happens to an input. It also gives
/// the text that a worker gets if its request is accepted.
impl<F: FnMut(&str) -> (Simulated, String)> Provider for F {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        let (simulated, reply) = self(input);
        simulated.outcome(call, reply)
    }
}
