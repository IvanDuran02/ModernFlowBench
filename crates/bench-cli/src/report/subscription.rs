//! What only a run through a subscription has: the names behind its plan,
//! second attempts, calls, tokens and the time spent waiting.
use super::{Place, Result, Time, limits::Sizes};
use crate::{preset::Preset, remote::quota_unit, trial::harness::approved_version};
use modernflowbench_core::suite::{
    CallOutcome, CellRecord, End, Id, Locked, Measure, Missing, ProviderCall, ProviderLimit,
    Refusal, Trial,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The agent of the plan. Model, provider and account are the words of a
/// person, and the model is what every request asks for.
#[derive(Serialize)]
pub(super) struct Agent {
    pub harness_id: Option<Id>,
    pub harness_version: Option<&'static str>,
    /// Where the version comes from. The run itself does not report one.
    pub harness_version_source: Option<&'static str>,
    pub model: String,
    pub effort: Option<Id>,
    /// Unknown in a run of an earlier version, which never summarized.
    pub context_tokens: Option<u32>,
    pub provider: String,
    pub account: String,
    /// What one unit of the allowance is, if this program knows it.
    pub quota_unit: Option<&'static str>,
    /// Each attempt gets back so much of its time for waiting. Nothing in a plan
    /// of an earlier version.
    pub provider_wait_seconds: Option<u64>,
    pub limits: Sizes,
}

impl Agent {
    pub fn new(plan: &Locked, agent: &Preset) -> Self {
        let route = plan.subscription();
        let version = route.and_then(|route| approved_version(&route.harness_build_digest));
        Self {
            harness_id: plan.expected().harness_id.clone(),
            harness_version: version,
            harness_version_source: version.map(|_| "approved_build"),
            model: agent.model.clone(),
            effort: agent.effort.clone(),
            context_tokens: agent.context_tokens,
            provider: agent.subscription.provider.clone(),
            account: agent.subscription.account.clone(),
            quota_unit: quota_unit(&agent.subscription.destination),
            provider_wait_seconds: route.and_then(|route| route.provider_wait_seconds),
            limits: Sizes::new(agent),
        }
    }
}

/// By what the provider did with them.
#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Calls {
    pub accepted: usize,
    pub refused: usize,
    pub unsent: usize,
    /// The reply can no longer arrive. It may have used something.
    pub broken: usize,
    pub uncertain: usize,
}

/// The name in the answers, which only the provider vouches for.
#[derive(Clone, Serialize)]
pub(super) struct Model {
    pub name: String,
    pub calls: usize,
}

#[derive(Clone, Default, Serialize)]
pub(super) struct Answers {
    pub calls: Calls,
    pub models: Vec<Model>,
    /// Calls that the provider worked on, or may have, without a usable name.
    pub unnamed_calls: usize,
}

impl Answers {
    fn sum<'a>(parts: impl Iterator<Item = &'a Self>) -> Self {
        let mut sum = Self::default();
        let mut models = BTreeMap::<&str, usize>::new();
        for part in parts {
            sum.calls.accepted += part.calls.accepted;
            sum.calls.refused += part.calls.refused;
            sum.calls.unsent += part.calls.unsent;
            sum.calls.broken += part.calls.broken;
            sum.calls.uncertain += part.calls.uncertain;
            sum.unnamed_calls += part.unnamed_calls;
            for model in &part.models {
                *models.entry(&model.name).or_default() += model.calls;
            }
        }
        sum.models = named(models);
        sum
    }

    /// Calls that used something, or may have.
    pub fn work(&self) -> usize {
        self.calls.accepted + self.calls.broken + self.calls.uncertain
    }
}

fn named(models: BTreeMap<&str, usize>) -> Vec<Model> {
    let model = |(name, calls): (&str, _)| Model {
        name: name.to_owned(),
        calls,
    };
    models.into_iter().map(model).collect()
}

/// What the calls with a number add up to. The total is at least that.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(super) struct Known {
    pub at_least: u64,
    /// Calls that the provider worked on, or may have, without this number.
    pub unknown_calls: usize,
}

impl Known {
    fn new(one: Measure<u64>) -> Self {
        Self {
            at_least: one.value().copied().unwrap_or(0),
            unknown_calls: one.value().is_none().into(),
        }
    }

    fn and(self, other: Self) -> Self {
        Self {
            // It stays true and a number that every reader of JSON can hold.
            at_least: (self.at_least + other.at_least).min((1 << 53) - 1),
            unknown_calls: self.unknown_calls + other.unknown_calls,
        }
    }
}

/// Next to the totals, never in their place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(super) struct LowerBounds {
    pub input_tokens: Known,
    pub cached_input_tokens: Known,
    pub output_tokens: Known,
    pub reasoning_tokens: Known,
    pub quota_units: Known,
}

impl LowerBounds {
    fn new(call: &ProviderCall) -> Self {
        Self {
            input_tokens: Known::new(call.input_tokens),
            cached_input_tokens: Known::new(call.cached_input_tokens),
            output_tokens: Known::new(call.output_tokens),
            reasoning_tokens: Known::new(call.reasoning_tokens),
            quota_units: Known::new(call.quota_units),
        }
    }

    pub fn sum(parts: impl Iterator<Item = Self>) -> Self {
        parts.fold(Self::default(), |sum, part| Self {
            input_tokens: sum.input_tokens.and(part.input_tokens),
            cached_input_tokens: sum.cached_input_tokens.and(part.cached_input_tokens),
            output_tokens: sum.output_tokens.and(part.output_tokens),
            reasoning_tokens: sum.reasoning_tokens.and(part.reasoning_tokens),
            quota_units: sum.quota_units.and(part.quota_units),
        })
    }
}

/// One attempt at a place.
#[derive(Serialize)]
pub(super) struct Provider {
    pub elapsed: Time,
    /// From the end of the first attempt to the start of this one.
    pub gap_ms: Measure<u64>,
    /// Part of the elapsed time.
    pub waiting_ms: Measure<u64>,
    /// How far that moved the deadline.
    pub returned_ms: Measure<u64>,
    /// It ran out of time, but it had to wait for longer than it got back.
    pub excused_timeout: bool,
    /// It has no verdict because an answer of the provider did not arrive.
    pub unanswered: bool,
    /// How much of the allowance the calls used, in the provider's own unit.
    pub quota_units: Measure<u64>,
    pub lower_bounds: LowerBounds,
    /// Accepted calls in which the harness asked for a summary.
    pub summary_calls: Measure<u64>,
    /// The limit that ended this attempt.
    pub limit: Option<ProviderLimit>,
    #[serde(flatten)]
    pub answers: Answers,
}

/// 1 for a call that asked for a summary of the conversation.
fn summary(call: &ProviderCall) -> Measure<u64> {
    let known = |asked: bool| Measure::known(asked.into());
    call.summary
        .map_or(Measure::unknown(Missing::Unsupported), known)
}

impl Provider {
    pub fn new(plan: &Locked, trial: &Trial) -> Result<Option<Self>> {
        let Some(provider) = trial.provider() else {
            return Ok(None);
        };
        let report = trial.report();
        let mut answers = Answers::default();
        for call in &provider.calls {
            *match call.outcome {
                CallOutcome::Accepted => &mut answers.calls.accepted,
                CallOutcome::Refused => &mut answers.calls.refused,
                CallOutcome::Unsent => &mut answers.calls.unsent,
                CallOutcome::Broken => &mut answers.calls.broken,
                CallOutcome::Uncertain => &mut answers.calls.uncertain,
            } += 1;
        }
        let mut models = BTreeMap::<&str, usize>::new();
        for call in provider.work() {
            match call.model.value() {
                Some(name) => *models.entry(name).or_default() += 1,
                None => answers.unnamed_calls += 1,
            }
        }
        answers.models = named(models);
        let accepted = provider.calls.iter();
        let accepted = accepted.filter(|call| call.outcome == CallOutcome::Accepted);
        let waiting_ms = provider.allowance_wait_ms;
        let waited = waiting_ms.value().copied();
        Ok(Some(Self {
            elapsed: Time::new(report.duration_ms, report.paused_ms, report.pause_reason()),
            gap_ms: provider.gap_ms,
            waiting_ms,
            returned_ms: waited.map_or(waiting_ms, |ms| Measure::known(plan.given_back_ms(ms))),
            excused_timeout: report.end == End::Timeout
                && waited.is_some_and(|ms| plan.excuses(ms)),
            unanswered: trial.unanswered(),
            quota_units: Measure::sum(provider.work().map(|call| call.quota_units))?,
            lower_bounds: LowerBounds::sum(provider.work().map(LowerBounds::new)),
            summary_calls: Measure::sum(accepted.map(summary))?,
            limit: provider.provider_limit,
            answers,
        }))
    }
}

/// Cached input is part of the input, reasoning is part of the output.
#[derive(Clone, Copy, Serialize)]
pub(super) struct Tokens {
    pub input_tokens: Measure<u64>,
    pub cached_input_tokens: Measure<u64>,
    pub output_tokens: Measure<u64>,
    pub reasoning_tokens: Measure<u64>,
}

impl Tokens {
    pub fn cell(cell: &CellRecord) -> Result<Self> {
        let usage = &cell.record()["usage"];
        let read = |key: &str| Measure::deserialize(&usage[key]).map_err(|_| Refusal::Mismatch);
        Ok(Self {
            input_tokens: read("input_tokens")?,
            cached_input_tokens: read("cached_input_tokens")?,
            output_tokens: read("output_tokens")?,
            reasoning_tokens: read("reasoning_tokens")?,
        })
    }

    fn sum(parts: &[&Self]) -> Result<Self> {
        let sum = |field: fn(&Self) -> Measure<u64>| Measure::sum(parts.iter().map(|p| field(p)));
        Ok(Self {
            input_tokens: sum(|p| p.input_tokens)?,
            cached_input_tokens: sum(|p| p.cached_input_tokens)?,
            output_tokens: sum(|p| p.output_tokens)?,
            reasoning_tokens: sum(|p| p.reasoning_tokens)?,
        })
    }
}

/// Everything that one arm used, over all attempts at all of its places.
#[derive(Serialize)]
pub(super) struct Usage {
    pub second_attempts: usize,
    pub waiting_ms: Measure<u64>,
    pub returned_ms: Measure<u64>,
    pub excused_timeouts: usize,
    pub unanswered: usize,
    pub quota_units: Measure<u64>,
    pub lower_bounds: LowerBounds,
    pub summary_calls: Measure<u64>,
    #[serde(flatten)]
    pub tokens: Tokens,
    #[serde(flatten)]
    pub answers: Answers,
}

impl Usage {
    pub fn new<'a>(places: impl Iterator<Item = &'a Place>) -> Result<Self> {
        let mut second_attempts = 0;
        let (mut attempts, mut tokens) = (Vec::new(), Vec::new());
        for place in places {
            let before = attempts.len();
            attempts.extend(place.attempts.iter().filter_map(|a| a.provider.as_ref()));
            let here = &attempts[before..];
            second_attempts += here.len().saturating_sub(1);
            // As within a place, no work is no gap in the total.
            if here.iter().any(|a| a.answers.work() > 0) {
                tokens.push(place.tokens.as_ref().ok_or(Refusal::Mismatch)?);
            }
        }
        let worked = attempts.iter().filter(|a| a.answers.work() > 0);
        let answered = attempts.iter().filter(|a| a.answers.calls.accepted > 0);
        Ok(Self {
            second_attempts,
            waiting_ms: Measure::sum(attempts.iter().map(|a| a.waiting_ms))?,
            returned_ms: Measure::sum(attempts.iter().map(|a| a.returned_ms))?,
            excused_timeouts: attempts.iter().filter(|a| a.excused_timeout).count(),
            unanswered: attempts.iter().filter(|a| a.unanswered).count(),
            quota_units: Measure::sum(worked.map(|a| a.quota_units))?,
            lower_bounds: LowerBounds::sum(attempts.iter().map(|a| a.lower_bounds)),
            summary_calls: Measure::sum(answered.map(|a| a.summary_calls))?,
            tokens: Tokens::sum(&tokens)?,
            answers: Answers::sum(attempts.iter().map(|a| &a.answers)),
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::preset::tests::example;
    use crate::report::{Attempt, Reached};
    use modernflowbench_core::suite::{
        Locked, Missing, ObservedControls, Proof, ProviderReport, Quota, Report, Run,
        fixture::{self, Fixture, Parcel},
    };
    use serde_json::json;

    pub(in crate::report) fn known(value: u64) -> Measure<u64> {
        Measure::known(value)
    }

    pub(in crate::report) fn attempt(calls: Calls, waiting_ms: Measure<u64>) -> Attempt {
        let (accepted, lost) = (calls.accepted, calls.broken + calls.uncertain);
        let worked = accepted + lost;
        let bound = |each: u64| Known {
            at_least: each * accepted as u64,
            unknown_calls: lost,
        };
        Attempt {
            provider: Some(Provider {
                elapsed: Time::new(Some(1500), Some(0), None),
                gap_ms: Measure::unknown(Missing::NotApplicable),
                waiting_ms,
                returned_ms: waiting_ms,
                excused_timeout: false,
                unanswered: false,
                quota_units: match (accepted, lost) {
                    (_, 0) => known(5 * accepted as u64),
                    (0, _) => Measure::unknown(Missing::Missing),
                    _ => Measure::unknown(Missing::Partial),
                },
                lower_bounds: LowerBounds {
                    input_tokens: bound(40),
                    cached_input_tokens: bound(30),
                    output_tokens: bound(20),
                    reasoning_tokens: bound(10),
                    quota_units: bound(5),
                },
                summary_calls: known(0),
                limit: None,
                answers: Answers {
                    calls,
                    models: vec![],
                    unnamed_calls: worked,
                },
            }),
            grading: None,
            limits: Some(Reached {
                refused_processes: Some(0),
                oom_kills: Some(0),
                verifier_processes: None,
                calls: None,
            }),
            end: End::Collected,
            operations: worked,
            build: None,
            completion_ppm: None,
            checks: vec![],
            cargo_manifests: None,
            cargo_manifests_reason: "not_recorded",
            activity: None,
            activity_reason: Some("not_recorded"),
        }
    }

    pub(in crate::report) fn place(tokens: Measure<u64>, attempts: Vec<Attempt>) -> Place {
        Place {
            position: 1,
            task: 1,
            weight: 1,
            round: 1,
            arm: "ordinary".into(),
            status: "pass".into(),
            reason: "verified".into(),
            regression: "none".into(),
            drift: "unknown".into(),
            elapsed: Time::new(Some(1500), Some(0), None),
            cost_usd_micros: serde_json::Value::Null,
            provisional: Some(false),
            tokens: Some(Tokens {
                input_tokens: tokens,
                cached_input_tokens: tokens,
                output_tokens: tokens,
                reasoning_tokens: tokens,
            }),
            attempts,
        }
    }

    /// Only the plan and the settings are needed for it, never the run.
    #[test]
    fn only_an_approved_build_has_a_version() {
        let approved = "cff1806e924875ca92d97f15c9c50d3a61c85a8d7d5a6a5f1d5ab3e82ccab9f1";
        for (build, version, source) in [
            (approved.to_owned(), Some("2.6.7"), Some("approved_build")),
            ("c".repeat(64), None, None),
        ] {
            let mut request = fixture::subscription_request();
            let route = request.config.subscription.as_mut().unwrap();
            route.harness_build_digest = build.try_into().unwrap();
            let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
            let digest = draft.digest().to_owned();
            let plan = draft.lock(&digest).unwrap();
            for (address, unit) in [
                ("https://opencode.ai/inference/go", Some("usd_micros")),
                ("https://opencode.ai/inference", None),
            ] {
                let mut settings = example();
                settings["subscription"]["destination"] = json!(address);
                let agent = Agent::new(&plan, &serde_json::from_value(settings).unwrap());
                assert_eq!(agent.harness_version, version);
                assert_eq!(agent.harness_version_source, source);
                assert_eq!(agent.quota_unit, unit);
                assert_eq!(agent.provider_wait_seconds, Some(600));
            }
        }
    }

    /// An attempt in which somebody waited this long, and how it ended.
    fn waited(plan: &Locked, ms: Measure<u64>, end: End) -> Provider {
        let mut setup = fixture::setup();
        setup.limits.inference = Some(Quota::calls(3));
        let call = ProviderCall::unreported(
            "a".repeat(64).try_into().unwrap(),
            CallOutcome::Accepted,
            known(1),
        );
        let report = Report {
            attempt: "1".repeat(32).try_into().unwrap(),
            cell: 0,
            end,
            detail: None,
            duration_ms: ms.value().map(|_| 1000 * plan.longest_seconds()),
            paused_ms: ms.value().map(|_| 0),
            omitted: None,
            operations: vec![call.operation.clone()],
            answer: None,
            exit_code: (end == End::Exited).then_some(1),
            oom_kills: ms.value().map(|_| 0),
            refused_processes: ms.value().map(|_| 0),
            proof: Proof::Emptied,
        };
        let provider = ProviderReport {
            window_digest: "8".repeat(64).try_into().unwrap(),
            retry_of: None,
            gap_ms: Measure::unknown(Missing::NotApplicable),
            allowance_wait_ms: ms,
            provider_limit: None,
            observed: ObservedControls::default(),
            calls: vec![call],
        };
        let run = Run::new(plan, setup).unwrap();
        let trial = run.record_subscription(plan, report, None, provider);
        Provider::new(plan, &trial.unwrap()).unwrap().unwrap()
    }

    #[test]
    fn only_a_timeout_after_more_waiting_than_came_back_is_excused() {
        let plan = fixture::subscription_plan();
        let earlier = fixture::earlier_subscription_plan(fixture::subscription_request());
        for (plan, ms, back, excused) in [
            (&plan, 0, 0, false),
            (&plan, 1, 1, false),
            (&plan, 600_000, 600_000, false),
            (&plan, 600_001, 600_000, true),
            (&earlier, 0, 0, false),
            (&earlier, 1, 0, true),
        ] {
            for end in [End::Timeout, End::Exited] {
                let shown = waited(plan, known(ms), end);
                let excused = excused && end == End::Timeout;
                assert_eq!(shown.waiting_ms, known(ms));
                assert_eq!(shown.returned_ms, known(back));
                assert_eq!(shown.excused_timeout, excused, "{ms} {end:?}");
            }
        }
        // After a crash nobody knows how long it took.
        let unknown = Measure::unknown(Missing::Missing);
        let shown = waited(&plan, unknown, End::Interrupted);
        assert_eq!((shown.returned_ms, shown.excused_timeout), (unknown, false));
    }

    #[test]
    fn an_attempt_without_work_leaves_the_totals_of_an_arm_alone() {
        let accepted = Calls {
            accepted: 1,
            ..Default::default()
        };
        let refused = Calls {
            refused: 3,
            unsent: 1,
            ..Default::default()
        };
        let uncertain = Calls {
            uncertain: 1,
            ..Default::default()
        };
        let broken = Calls {
            broken: 3,
            ..Default::default()
        };
        let sum = |places: &[Place]| Usage::new(places.iter()).unwrap();
        let idle = || place(known(0), vec![attempt(refused, known(50))]);
        let [unsupported, missing, partial] =
            [Missing::Unsupported, Missing::Missing, Missing::Partial].map(Measure::unknown);

        let worked = |tokens| place(tokens, vec![attempt(accepted, known(100))]);
        let used = sum(&[worked(known(10)), idle(), worked(known(7))]);
        assert_eq!(used.tokens.input_tokens, known(17));
        assert_eq!((used.waiting_ms, used.quota_units), (known(250), known(10)));
        assert_eq!((used.second_attempts, used.answers.unnamed_calls), (0, 2));
        let calls = used.answers.calls;
        assert_eq!((calls.accepted, calls.refused, calls.unsent), (2, 3, 1));

        // Nothing was used there, so the reason stays the same.
        let used = sum(&[worked(unsupported), idle()]);
        assert_eq!(used.tokens.output_tokens, unsupported);
        let quiet = || {
            let mut quiet = worked(known(1));
            let provider = quiet.attempts[0].provider.as_mut();
            provider.unwrap().summary_calls = unsupported;
            quiet
        };
        assert_eq!(sum(&[quiet(), idle()]).summary_calls, unsupported);
        assert_eq!(sum(&[quiet(), worked(known(1))]).summary_calls, partial);
        let used = sum(&[idle(), place(known(0), vec![])]);
        assert_eq!(used.tokens.reasoning_tokens, known(0));

        // A call without a known end may have used something.
        let lost = place(missing, vec![attempt(uncertain, missing)]);
        let used = sum(&[lost, idle()]);
        assert_eq!(used.tokens.cached_input_tokens, missing);
        assert_eq!((used.waiting_ms, used.quota_units), (partial, missing));
        assert_eq!(used.answers.calls.uncertain, 1);

        // Nothing but replies that broke off may have used something, too.
        let lost = || place(missing, vec![attempt(broken, known(3000))]);
        let used = sum(&[lost(), worked(known(10))]);
        assert_eq!(used.quota_units, partial);
        let part = |at_least, unknown_calls| Known {
            at_least,
            unknown_calls,
        };
        let bounds = used.lower_bounds;
        assert_eq!(
            (bounds.quota_units, bounds.reasoning_tokens),
            (part(5, 3), part(10, 3))
        );
        // Every reader of JSON can hold it.
        let most = part((1 << 53) - 1, 1);
        assert_eq!(most.and(part(1, 0)), most);
        let used = sum(&[lost(), idle(), lost()]);
        assert_eq!(
            (used.tokens.input_tokens, used.quota_units),
            (missing, missing)
        );
        assert_eq!(
            (used.answers.calls.broken, used.answers.unnamed_calls),
            (6, 6)
        );

        // Each attempt gets back what its plan allows.
        let mut late = attempt(accepted, known(700_000));
        let provider = late.provider.as_mut().unwrap();
        (provider.returned_ms, provider.excused_timeout) = (known(600_000), true);
        let mut open = attempt(accepted, known(0));
        open.provider.as_mut().unwrap().unanswered = true;
        let [late, open] = [late, open].map(|one| place(known(1), vec![one]));
        let used = sum(&[worked(known(1)), late, open, idle()]);
        assert_eq!(
            (used.waiting_ms, used.returned_ms),
            (known(700_150), known(600_150))
        );
        assert_eq!((used.excused_timeouts, used.unanswered), (1, 1));

        let both = vec![attempt(refused, known(1)), attempt(accepted, known(2))];
        let used = sum(&[worked(known(10)), place(known(5), both)]);
        assert_eq!(used.second_attempts, 1);
        assert_eq!(
            (used.tokens.input_tokens, used.waiting_ms),
            (known(15), known(103))
        );
    }
}
