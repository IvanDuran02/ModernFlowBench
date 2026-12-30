//! What only a run through a subscription has: the names behind its plan,
//! second attempts, calls, tokens and the time spent waiting.
use super::{Place, Result, Time};
use crate::preset::Preset;
use modernflowbench_core::suite::{
    CallOutcome, CellRecord, Id, Locked, Measure, ProviderLimit, Refusal, Trial,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The agent of the plan. Model, provider and account are the words of a
/// person, and the model is what every request asks for.
#[derive(Serialize)]
pub(super) struct Agent {
    pub harness_id: Option<Id>,
    pub harness_version: Option<Id>,
    pub model: String,
    pub effort: Option<Id>,
    pub provider: String,
    pub account: String,
}

impl Agent {
    pub fn new(plan: &Locked, agent: &Preset) -> Self {
        let program = plan.expected();
        Self {
            harness_id: program.harness_id.clone(),
            harness_version: program.harness_version.clone(),
            model: agent.model.clone(),
            effort: agent.effort.clone(),
            provider: agent.subscription.provider.clone(),
            account: agent.subscription.account.clone(),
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

    fn worked(&self) -> bool {
        self.calls.accepted + self.calls.broken + self.calls.uncertain > 0
    }
}

fn named(models: BTreeMap<&str, usize>) -> Vec<Model> {
    let model = |(name, calls): (&str, _)| Model {
        name: name.to_owned(),
        calls,
    };
    models.into_iter().map(model).collect()
}

/// One attempt at a place.
#[derive(Serialize)]
pub(super) struct Provider {
    pub elapsed: Time,
    /// From the end of the first attempt to the start of this one.
    pub gap_ms: Measure<u64>,
    /// Part of the elapsed time.
    pub waiting_ms: Measure<u64>,
    /// The limit that ended this attempt.
    pub limit: Option<ProviderLimit>,
    #[serde(flatten)]
    pub answers: Answers,
}

impl Provider {
    pub fn new(trial: &Trial) -> Option<Self> {
        let provider = trial.provider()?;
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
        Some(Self {
            elapsed: Time::new(report.duration_ms, report.paused_ms, report.pause_reason()),
            gap_ms: provider.gap_ms,
            waiting_ms: provider.allowance_wait_ms,
            limit: provider.provider_limit,
            answers,
        })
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
            if here.iter().any(|a| a.answers.worked()) {
                tokens.push(place.tokens.as_ref().ok_or(Refusal::Mismatch)?);
            }
        }
        Ok(Self {
            second_attempts,
            waiting_ms: Measure::sum(attempts.iter().map(|a| a.waiting_ms))?,
            tokens: Tokens::sum(&tokens)?,
            answers: Answers::sum(attempts.iter().map(|a| &a.answers)),
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::report::Attempt;
    use modernflowbench_core::suite::{End, Missing};

    pub(in crate::report) fn known(value: u64) -> Measure<u64> {
        Measure::known(value)
    }

    pub(in crate::report) fn attempt(calls: Calls, waiting_ms: Measure<u64>) -> Attempt {
        let worked = calls.accepted + calls.broken + calls.uncertain;
        Attempt {
            provider: Some(Provider {
                elapsed: Time::new(Some(1500), Some(0), None),
                gap_ms: Measure::unknown(Missing::NotApplicable),
                waiting_ms,
                limit: None,
                answers: Answers {
                    calls,
                    models: vec![],
                    unnamed_calls: worked,
                },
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
            tokens: Some(Tokens {
                input_tokens: tokens,
                cached_input_tokens: tokens,
                output_tokens: tokens,
                reasoning_tokens: tokens,
            }),
            attempts,
        }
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
        assert_eq!(used.waiting_ms, known(250));
        assert_eq!((used.second_attempts, used.answers.unnamed_calls), (0, 2));
        let calls = used.answers.calls;
        assert_eq!((calls.accepted, calls.refused, calls.unsent), (2, 3, 1));

        // Nothing was used there, so the reason stays the same.
        let used = sum(&[worked(unsupported), idle()]);
        assert_eq!(used.tokens.output_tokens, unsupported);
        let used = sum(&[idle(), place(known(0), vec![])]);
        assert_eq!(used.tokens.reasoning_tokens, known(0));

        // A call without a known end may have used something.
        let lost = place(missing, vec![attempt(uncertain, missing)]);
        let used = sum(&[lost, idle()]);
        assert_eq!(used.tokens.cached_input_tokens, missing);
        assert_eq!(used.waiting_ms, partial);
        assert_eq!(used.answers.calls.uncertain, 1);

        // Nothing but replies that broke off may have used something, too.
        let lost = || place(missing, vec![attempt(broken, known(3000))]);
        let used = sum(&[lost(), idle(), lost()]);
        assert_eq!(used.tokens.input_tokens, missing);
        assert_eq!(
            (used.answers.calls.broken, used.answers.unnamed_calls),
            (6, 6)
        );

        let both = vec![attempt(refused, known(1)), attempt(accepted, known(2))];
        let used = sum(&[worked(known(10)), place(known(5), both)]);
        assert_eq!(used.second_attempts, 1);
        assert_eq!(
            (used.tokens.input_tokens, used.waiting_ms),
            (known(15), known(103))
        );
    }
}
