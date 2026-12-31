//! Private, descriptive evidence. The coordinator supplies observations and
//! passes the untrusted harness report separately. No grade depends on either.
mod commands;
mod measure;
#[cfg(test)]
mod tests;

use super::{Refusal, Result, Sha, hash, strict};
use commands::Report;
pub(super) use commands::Rules;
#[cfg(test)]
pub(super) use commands::original_digest;
pub use commands::{Command, Group, MAX_REPORT_BYTES, Status, rules_digest};
pub use measure::{Checks, FinalVersion, Repeats, Split, Summary};
use serde::{Deserialize, Serialize};
use serde_json::json;

const FORMAT: &str = "activity-1";
const LIMIT: usize = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    CoordinatorLost,
    NotApplicable,
    Unavailable,
    Limit,
    NotReported,
    InvalidReport,
    MissingEnd,
    MissingState,
    DifferentSources,
    AmbiguousOrder,
    AmbiguousCommand,
    ConcurrentChange,
    NeverChecked,
    Unfinished,
    UnknownOutcome,
    NoActiveTime,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Reading<T> {
    value: Option<T>,
    reason: Option<Reason>,
}

impl<T> Reading<T> {
    pub fn known(value: T) -> Self {
        Self {
            value: Some(value),
            reason: None,
        }
    }

    pub fn missing(reason: Reason) -> Self {
        Self {
            value: None,
            reason: Some(reason),
        }
    }

    pub fn get(&self) -> std::result::Result<&T, Reason> {
        self.value
            .as_ref()
            .ok_or(self.reason.unwrap_or(Reason::Unavailable))
    }

    fn valid(&self, check: impl FnOnce(&T) -> bool, reasons: &[Reason]) -> bool {
        match (&self.value, self.reason) {
            (Some(value), None) => check(value),
            (None, Some(reason)) => reasons.contains(&reason),
            _ => false,
        }
    }
}

/// Offsets start at the first write to the worker, after any pool wait.
/// Intervals use milliseconds and exclude their end.
/// Only supply a cutoff for a coordinator stop outside a model request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Observed {
    pub duration_ms: u64,
    pub pauses: Vec<[u64; 2]>,
    /// Waiting until a provider will allow a call. Work may continue meanwhile.
    pub provider_limit: Vec<[u64; 2]>,
    pub model: Vec<[u64; 2]>,
    pub between_calls: Vec<[u64; 2]>,
    pub cutoff_ms: Option<u64>,
    /// A state number at a known boundary, or why it could not be measured.
    pub file_states: Vec<(u64, Reading<u64>)>,
    pub cpu_ms: Reading<u64>,
    pub peak_memory_bytes: Reading<u64>,
}

impl Observed {
    fn valid(&self) -> bool {
        let duration = self.duration_ms;
        let counter = |n: &Reading<u64>| {
            n.valid(
                |n| *n <= strict::SAFE,
                &[Reason::Unavailable, Reason::Limit],
            )
        };
        let intervals = |spans: &[[u64; 2]]| {
            spans.len() <= LIMIT
                && spans.iter().all(|&[a, b]| a <= b && b <= duration)
                && spans.windows(2).all(|w| w[0][1] <= w[1][0])
        };
        duration <= strict::SAFE
            && counter(&self.cpu_ms)
            && counter(&self.peak_memory_bytes)
            && intervals(&self.pauses)
            && intervals(&self.provider_limit)
            && intervals(&self.model)
            && intervals(&self.between_calls)
            && self.between_calls.iter().all(|&[a, b]| {
                let i = self.model.partition_point(|span| span[1] <= a);
                self.model.get(i).is_none_or(|span| b <= span[0])
            })
            && self.cutoff_ms.is_none_or(|stop| {
                stop <= duration && self.model.last().is_none_or(|span| span[1] <= stop)
            })
            && self.file_states.len() <= LIMIT
            && self.file_states.windows(2).all(|w| w[0].0 < w[1].0)
            && self
                .file_states
                .iter()
                .all(|(at, state)| *at <= duration && counter(state))
    }
}

#[derive(Serialize, Deserialize)]
struct Document {
    format: String,
    attempt_digest: Sha,
    activity_rules_digest: String,
    observed: Reading<Observed>,
    reported: Reading<Report>,
}

pub struct Activity(Document);

impl Activity {
    /// The trusted attempt digest is Trial::attempt(). Malformed reports
    /// remove only reported evidence, even if their JSON cannot be decoded.
    pub fn record(
        attempt_digest: Sha,
        observed: Reading<Observed>,
        report: Option<&[u8]>,
    ) -> Result<Self> {
        Self::record_pinned(attempt_digest, observed, report, &rules_digest())
    }

    pub fn record_pinned(
        attempt_digest: Sha,
        observed: Reading<Observed>,
        report: Option<&[u8]>,
        pin: &str,
    ) -> Result<Self> {
        Self::build(
            attempt_digest,
            observed,
            report.ok_or(Reason::NotReported),
            pin,
            None,
        )
    }

    /// An untrusted activity-report-1 uses the same absolute boot clock as
    /// the coordinator. Neither absolute timestamps nor raw steps survive.
    pub fn from_harness(
        attempt_digest: Sha,
        observed: Reading<Observed>,
        report: std::result::Result<&[u8], Reason>,
        pin: &str,
        launch_ms: u64,
    ) -> Result<Self> {
        Self::build(attempt_digest, observed, report, pin, Some(launch_ms))
    }

    fn build(
        attempt_digest: Sha,
        observed: Reading<Observed>,
        report: std::result::Result<&[u8], Reason>,
        pin: &str,
        launch: Option<u64>,
    ) -> Result<Self> {
        let rules = Rules::pinned(pin)?;
        if !observed.valid(
            Observed::valid,
            &[
                Reason::CoordinatorLost,
                Reason::NotApplicable,
                Reason::Limit,
                Reason::Unavailable,
            ],
        ) {
            return Err(Refusal::Format("observed"));
        }
        let reported = match (observed.get(), report) {
            (Err(reason), _) => Reading::missing(reason),
            (
                Ok(_),
                Err(
                    reason @ (Reason::NotReported
                    | Reason::InvalidReport
                    | Reason::Limit
                    | Reason::Unavailable),
                ),
            ) => Reading::missing(reason),
            (Ok(_), Err(_)) => return Err(Refusal::Format("report reason")),
            (Ok(seen), Ok(bytes)) => match Report::read(bytes, seen, rules, launch) {
                Ok(report) => Reading::known(report),
                Err(reason) => Reading::missing(reason),
            },
        };
        Ok(Self(Document {
            format: FORMAT.into(),
            attempt_digest,
            activity_rules_digest: pin.into(),
            observed,
            reported,
        }))
    }

    /// Compact sorted UTF-8 JSON. The store pins the SHA-256 of these bytes.
    pub fn bytes(&self) -> Vec<u8> {
        json!(self.0).to_string().into_bytes()
    }

    /// Require the trusted document, attempt and plan's rules digests. Older
    /// attempts have no document and callers must not invent one for them.
    pub fn reopen(bytes: &[u8], digest: &str, attempt: &str, rules: &str) -> Result<Self> {
        if bytes.len() > strict::MAX_JSON || hash(bytes) != digest {
            return Err(Refusal::Mismatch);
        }
        // Once the digest matches, use the stored-document reader. Together
        // the observed lists and report can exceed a single import's budget.
        let doc: Document = strict::typed(&strict::parse(bytes)?, FORMAT)?;
        if doc.format != FORMAT
            || &*doc.attempt_digest != attempt
            || doc.activity_rules_digest != rules
        {
            return Err(Refusal::Mismatch);
        }
        let reader = Rules::pinned(rules)?;
        if !doc.observed.valid(
            Observed::valid,
            &[
                Reason::CoordinatorLost,
                Reason::NotApplicable,
                Reason::Limit,
                Reason::Unavailable,
            ],
        ) || !match doc.observed.get() {
            Err(reason) => doc.reported == Reading::missing(reason),
            Ok(seen) => doc.reported.valid(
                |r| r.valid(seen, reader),
                &[
                    Reason::Unavailable,
                    Reason::NotReported,
                    Reason::InvalidReport,
                    Reason::MissingEnd,
                    Reason::Limit,
                ],
            ),
        } {
            return Err(Refusal::Format(FORMAT));
        }
        let activity = Self(doc);
        if activity.bytes() != bytes {
            return Err(Refusal::Format(FORMAT));
        }
        Ok(activity)
    }

    pub fn observed(&self) -> &Reading<Observed> {
        &self.0.observed
    }

    pub fn missing_end_from_ms(&self) -> Option<u64> {
        self.0.reported.get().ok()?.missing_end_from_ms
    }

    pub fn commands(&self) -> std::result::Result<&[Command], Reason> {
        Ok(&self.0.reported.get()?.commands)
    }
}
