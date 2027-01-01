//! Private trial-3 observations from the coordinator. A refusal proves that
//! work was declined. A missing reply cannot give a call slot back.
use super::*;
use crate::suite::{Id, Subscription};
use std::collections::BTreeSet;

/// Replies of one attempt that may break off. Each can use up allowance, so
/// they come on top of the calls that a plan allows for its accepted replies.
pub const MAX_BROKEN_REPLIES: u64 = 10;
/// How often the same request is sent again without an accepted reply between.
pub const MAX_RESENDS: u64 = 2;

impl Subscription {
    /// Check this before journalling another operation. Three refusals can
    /// precede each accepted call or the final refusal. Leave space for
    /// operations that never reached the provider, even on a one-call plan.
    #[must_use]
    pub fn operation_limit(&self) -> u64 {
        4 * self.calls_per_attempt.min(MAX_OPERATIONS as u64) + 4096
    }
}

/// A name without the date at its end, and the digits of that date. Many
/// builds only have a month and a day.
fn undated(name: &str) -> (&str, Option<String>) {
    let found = [5, 9, 11].into_iter().find_map(|width| {
        let (base, end) = name.split_at_checked(name.len().checked_sub(width)?)?;
        let day = end.strip_prefix('-')?;
        let digits = day.replace('-', "");
        let (year, rest) = digits.split_at_checked(digits.len().checked_sub(4)?)?;
        let (month, date) = rest.split_at_checked(2)?;
        let last = match month {
            "02" => "29",
            "04" | "06" | "09" | "11" => "30",
            _ => "31",
        };
        let written = day == digits || day == format!("{year}-{month}-{date}");
        let real = digits.bytes().all(|b| b.is_ascii_digit())
            && (year.is_empty() || year.len() == 4 && year.starts_with("20"))
            && ("01"..="12").contains(&month)
            && ("01"..=last).contains(&date);
        (written && real).then_some((base, Some(digits)))
    });
    found.unwrap_or((name, None))
}

/// Whether the name in an answer can mean the model that was asked for. This
/// never proves it. Routes put their own words before a slash, and a date can
/// be the release behind an alias. A date without a year fits every year. Any
/// other difference is another model.
pub(super) fn may_be(asked: &str, named: &str) -> bool {
    let [asked, named] = [asked, named].map(|name| {
        let own = name.rsplit('/').next().unwrap_or_default();
        own.to_ascii_lowercase()
    });
    let ((asked, wanted), (named, given)) = (undated(&asked), undated(&named));
    asked == named
        && wanted
            .zip(given)
            .is_none_or(|(a, b)| a.ends_with(&b) || b.ends_with(&a))
}

/// The spelling of a model in requests and answers.
pub(in crate::suite) fn spelled(name: &str) -> bool {
    (1..=128).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_graphic())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    Missing,
    Unsupported,
    Partial,
    Redacted,
    Disputed,
    NotApplicable,
}

/// Exactly one of the value and reason is non-null.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Measure<T> {
    Known { value: T, reason: () },
    Unknown { value: (), reason: Missing },
}

impl<T> Measure<T> {
    pub fn known(value: T) -> Self {
        Self::Known { value, reason: () }
    }
    pub fn unknown(reason: Missing) -> Self {
        Self::Unknown { value: (), reason }
    }
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Known { value, .. } => Some(value),
            Self::Unknown { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Accepted,
    Refused,
    Unsent,
    /// The request may have left, and its reply can no longer arrive.
    Broken,
    /// Nobody knows whether the reply is still on its way.
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCall {
    pub operation: Sha,
    pub outcome: CallOutcome,
    pub model: Measure<String>,
    pub input_tokens: Measure<u64>,
    pub cached_input_tokens: Measure<u64>,
    pub output_tokens: Measure<u64>,
    pub reasoning_tokens: Measure<u64>,
    pub quota_units: Measure<u64>,
    /// Whether the harness asked for a summary of the conversation. Missing if
    /// the coordinator cannot tell, and in records of an earlier version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<bool>,
}

impl ProviderCall {
    /// A synthetic receipt without model or token reporting.
    #[must_use]
    pub fn unreported(operation: Sha, outcome: CallOutcome, quota_units: Measure<u64>) -> Self {
        let reason = match outcome {
            CallOutcome::Accepted => Missing::Unsupported,
            CallOutcome::Broken | CallOutcome::Uncertain => Missing::Missing,
            CallOutcome::Unsent | CallOutcome::Refused => Missing::NotApplicable,
        };
        let tokens = Measure::unknown(reason);
        Self {
            operation,
            outcome,
            model: Measure::unknown(reason),
            input_tokens: tokens,
            cached_input_tokens: tokens,
            output_tokens: tokens,
            reasoning_tokens: tokens,
            quota_units,
            summary: None,
        }
    }

    fn valid(&self) -> bool {
        let numbers = [
            self.input_tokens,
            self.cached_input_tokens,
            self.output_tokens,
            self.reasoning_tokens,
            self.quota_units,
        ];
        let within = |part: Measure<u64>, total: Measure<u64>| {
            part.value().zip(total.value()).is_none_or(|(a, b)| a <= b)
        };
        let no_work = matches!(self.outcome, CallOutcome::Refused | CallOutcome::Unsent);
        numbers
            .iter()
            .filter_map(Measure::value)
            .all(|&n| n <= strict::SAFE && (!no_work || n == 0))
            && within(self.cached_input_tokens, self.input_tokens)
            && within(self.reasoning_tokens, self.output_tokens)
            && self.model.value().is_none_or(|name| spelled(name))
    }
}

/// A provider name by itself cannot prove a release, model controls or
/// harness identity. Never fill these fields from the requested controls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedControls {
    pub harness_build_digest: Measure<Sha>,
    pub settings_digest: Measure<Sha>,
    pub model_id: Measure<Id>,
    pub model_release: Measure<Id>,
    pub effort: Measure<Id>,
}

impl Default for ObservedControls {
    fn default() -> Self {
        Self {
            harness_build_digest: Measure::unknown(Missing::Unsupported),
            settings_digest: Measure::unknown(Missing::Unsupported),
            model_id: Measure::unknown(Missing::Unsupported),
            model_release: Measure::unknown(Missing::Unsupported),
            effort: Measure::unknown(Missing::Unsupported),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderLimit {
    Rate,
    Allowance,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderReport {
    pub window_digest: Sha,
    pub retry_of: Option<Namespace>,
    pub gap_ms: Measure<u64>,
    pub allowance_wait_ms: Measure<u64>,
    /// Only a limit that ended this attempt. A later timeout after a wait
    /// is infrastructure trouble but cannot authorize a repeat.
    pub provider_limit: Option<ProviderLimit>,
    pub observed: ObservedControls,
    pub calls: Vec<ProviderCall>,
}

impl ProviderReport {
    /// A part of the time went to limits, a missing connection or replies that
    /// broke off. Then running out of time is no result of the worker.
    #[must_use]
    pub fn waited(&self) -> bool {
        self.allowance_wait_ms.value().is_some_and(|&ms| ms > 0)
    }

    /// This attempt could not go on, because its replies kept breaking off.
    /// A single one right at the deadline is not enough.
    #[must_use]
    pub fn replies_kept_breaking(&self) -> bool {
        let broken = |call: &&ProviderCall| call.outcome == CallOutcome::Broken;
        let since = |call: &&ProviderCall| call.outcome != CallOutcome::Accepted;
        let in_a_row = self.calls.iter().rev().take_while(since).filter(broken);
        in_a_row.count() as u64 > MAX_RESENDS
            || self.calls.iter().filter(broken).count() as u64 >= MAX_BROKEN_REPLIES
    }

    pub(super) fn valid(&self, route: &Subscription, report: &Report) -> bool {
        let missing = Measure::unknown(Missing::Missing);
        let na = Measure::unknown(Missing::NotApplicable);
        let gap = match &self.retry_of {
            Some(previous) => {
                route.max_retries == 1
                    && previous != &report.attempt
                    && (self.gap_ms == missing
                        || self.gap_ms.value().is_some_and(|&n| n <= strict::SAFE))
            }
            None => self.gap_ms == na,
        };
        let wait = match report.duration_ms {
            Some(total) => self.allowance_wait_ms.value().is_some_and(|&n| n <= total),
            None if report.end == End::NotStarted => self.allowance_wait_ms == na,
            None => self.allowance_wait_ms == missing,
        };
        if !gap
            || !wait
            || !self
                .calls
                .iter()
                .map(|c| &c.operation)
                .eq(&report.operations)
        {
            return false;
        }
        let mut accepted = 0;
        let mut streak = 0;
        let (mut broken, mut in_a_row) = (0, 0);
        let mut broke = false;
        let mut ids = BTreeSet::new();
        let mut uncertain = false;
        for call in &self.calls {
            if !ids.insert(&call.operation)
                || !call.valid()
                || uncertain
                || streak >= 4
                || in_a_row > MAX_RESENDS
                || broken >= MAX_BROKEN_REPLIES
                || accepted >= route.calls_per_attempt
            {
                return false;
            }
            if call.outcome != CallOutcome::Unsent {
                broke = call.outcome == CallOutcome::Broken;
            }
            match call.outcome {
                CallOutcome::Accepted => {
                    accepted += 1;
                    (streak, in_a_row) = (0, 0);
                }
                CallOutcome::Refused => streak += 1,
                CallOutcome::Unsent => (),
                CallOutcome::Broken => (broken, in_a_row) = (broken + 1, in_a_row + 1),
                CallOutcome::Uncertain => uncertain = true,
            }
        }
        if self.provider_limit.is_some() {
            return report.end == End::Interrupted
                && report.duration_ms.is_some()
                && report.exit_code.is_none()
                && report.oom_kills == Some(0)
                && report.answer.is_none()
                && !uncertain
                && accepted < route.calls_per_attempt;
        }
        // Nobody knows how long the reply that broke off would have taken.
        if broke && report.end == End::Timeout {
            return false;
        }
        // A timeout with an open call says that the coordinator has proof of a
        // model that was still busy. After an answer nobody needed the reply
        // any more. What the call used is another question in both cases.
        !uncertain
            || matches!(
                report.end,
                End::Collected
                    | End::Unusable
                    | End::Unsettled
                    | End::Timeout
                    | End::Cancelled
                    | End::Interrupted
            )
    }

    pub(super) fn apply(&self, attempt: &mut Value) -> Result<()> {
        attempt["retry_of"] = json!(
            self.retry_of
                .as_ref()
                .map(|id| format!("attempt_{}", &**id))
        );
        let controls = &self.observed;
        attempt["observed"]["model_id"] = json!(controls.model_id.value());
        attempt["observed"]["model_release"] = json!(controls.model_release.value());
        attempt["observed"]["effort"] = json!(controls.effort.value());
        attempt["observed_controls_digest"] = json!(controls.settings_digest.value());
        let usage = &mut attempt["usage"];
        usage["basis"] = json!("subscription");
        usage["cost_usd_micros"] = json!(Measure::<u64>::unknown(Missing::Unsupported));
        usage["input_tokens"] = self.sum(|c| c.input_tokens)?;
        usage["cached_input_tokens"] = self.sum(|c| c.cached_input_tokens)?;
        usage["output_tokens"] = self.sum(|c| c.output_tokens)?;
        usage["reasoning_tokens"] = self.sum(|c| c.reasoning_tokens)?;
        Ok(())
    }

    // Refused and unsent operations provably did no work. A lost reply
    // can leave part of the total unknown.
    /// Calls that the provider has worked on, or may have.
    pub fn work(&self) -> impl Iterator<Item = &ProviderCall> {
        self.calls
            .iter()
            .filter(|call| !matches!(call.outcome, CallOutcome::Refused | CallOutcome::Unsent))
    }

    fn sum(&self, field: impl Fn(&ProviderCall) -> Measure<u64>) -> Result<Value> {
        Ok(json!(Measure::sum(self.work().map(field))?))
    }
}

impl Measure<u64> {
    /// Unknown as soon as one part is, and `partial` if another part is known.
    pub fn sum(values: impl IntoIterator<Item = Self>) -> Result<Self> {
        let mut known = false;
        let mut missing = None;
        let mut total = 0;
        for measure in values {
            match measure {
                Measure::Known { value, .. } => {
                    known = true;
                    if value > strict::SAFE - total {
                        return Err(Refusal::Limit("total"));
                    }
                    total += value;
                }
                Measure::Unknown { reason, .. } => {
                    // A partial subtotal already contains a measured part.
                    known |= reason == Missing::Partial;
                    missing = Some(match missing {
                        Some(previous) if previous != reason => Missing::Missing,
                        _ => reason,
                    });
                }
            }
        }
        Ok(match (known, missing) {
            (_, None) => Measure::known(total),
            (true, Some(_)) => Measure::unknown(Missing::Partial),
            (false, Some(reason)) => Measure::unknown(reason),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records of an earlier version must keep their bytes, or nobody could
    /// open such a run.
    #[test]
    fn a_call_without_a_mark_reads_as_it_was_written() {
        let units = Measure::known(1);
        let operation = Sha::try_from("a".repeat(64)).unwrap();
        let mut call = ProviderCall::unreported(operation, CallOutcome::Accepted, units);
        for mark in [None, Some(false), Some(true)] {
            call.summary = mark;
            let bytes = json!(call).to_string();
            assert_eq!(bytes.contains("summary"), mark.is_some());
            assert_eq!(serde_json::from_str::<ProviderCall>(&bytes).unwrap(), call);
        }
    }

    /// Written by hand. `check-report.py` has its own rule for the same table.
    #[test]
    fn only_a_date_or_a_route_can_differ_in_the_name_of_a_model() {
        let table: Vec<(String, String, String)> =
            serde_json::from_str(include_str!("names.json")).unwrap();
        assert!(table.len() > 20);
        for (asked, named, drift) in table {
            let expected = drift == "unknown";
            assert_eq!(may_be(&asked, &named), expected, "{asked} {named}");
            assert_eq!(may_be(&named, &asked), expected, "{named} {asked}");
        }
    }
}
