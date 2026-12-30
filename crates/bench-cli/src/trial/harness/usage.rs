//! What a provider reports about a call that it has accepted, and what is
//! certain about the program that made it. Only the parser knows a protocol.
//! Nothing here can end a trial, and nothing comes from the program.
use super::Installed;
use crate::trial::{Locked, Sha};
use modernflowbench_core::suite::{
    CallOutcome, Id, Measure, Missing, ObservedControls, ProviderCall,
};
use serde_json::Value;

pub(in crate::trial) struct Usage {
    model: Measure<String>,
    input: Measure<u64>,
    cached: Measure<u64>,
    output: Measure<u64>,
    reasoning: Measure<u64>,
    /// Input and output. Only a check of the others.
    total: Measure<u64>,
}

impl Usage {
    /// Write it into the receipt of an accepted call.
    pub(in crate::trial) fn record(mut self, call: &mut ProviderCall) {
        // For example, a provider can count reasoning outside its output.
        if !self.adds_up() {
            for number in [
                &mut self.input,
                &mut self.cached,
                &mut self.output,
                &mut self.reasoning,
            ] {
                if number.value().is_some() {
                    *number = disputed();
                }
            }
        }
        // Nobody knows which of two contradictory numbers is wrong.
        for (part, total) in [
            (&mut self.cached, &mut self.input),
            (&mut self.reasoning, &mut self.output),
        ] {
            if part.value().zip(total.value()).is_some_and(|(a, b)| a > b) {
                (*part, *total) = (disputed(), disputed());
            }
        }
        call.model = self.model;
        call.input_tokens = self.input;
        call.cached_input_tokens = self.cached;
        call.output_tokens = self.output;
        call.reasoning_tokens = self.reasoning;
    }

    /// Whether the reported total fits, as far as anybody can tell.
    fn adds_up(&self) -> bool {
        let parts = [self.input, self.output];
        let sum: u64 = parts.iter().filter_map(Measure::value).sum();
        match self.total.value() {
            Some(&total) if parts.iter().all(|part| part.value().is_some()) => total == sum,
            Some(&total) => total >= sum,
            None => self.total == Measure::unknown(Missing::Missing),
        }
    }
}

fn disputed<T>() -> Measure<T> {
    Measure::unknown(Missing::Disputed)
}

/// A number that a provider reports. The sums of an attempt and of its repeat
/// always fit, because no call can have this many tokens.
fn count(value: &Value) -> Measure<u64> {
    match value.as_u64() {
        Some(n) if u32::try_from(n).is_ok() => Measure::known(n),
        None if value.is_null() => Measure::unknown(Missing::Missing),
        _ => disputed(),
    }
}

/// The name that a provider gives its model. It proves nothing.
fn name(plan: &Locked, value: &Value) -> Measure<String> {
    match value.as_str() {
        Some(name) if plan.leaks(name.as_bytes()) => Measure::unknown(Missing::Redacted),
        Some(name)
            if (1..=128).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Measure::known(name.into())
        }
        None if value.is_null() => Measure::unknown(Missing::Missing),
        _ => disputed(),
    }
}

/// One number under two names.
fn same(one: Measure<u64>, other: Measure<u64>) -> Measure<u64> {
    let missing = Measure::unknown(Missing::Missing);
    if other == missing || one == other {
        one
    } else if one == missing {
        other
    } else {
        disputed()
    }
}

/// From a complete Chat Completions reply, even one that no program can use.
fn chat(plan: &Locked, text: &str) -> Usage {
    let reply: Value = serde_json::from_str(text).unwrap_or_default();
    let usage = &reply["usage"];
    Usage {
        model: name(plan, &reply["model"]),
        input: count(&usage["prompt_tokens"]),
        // DeepSeek documents both names for it.
        cached: same(
            count(&usage["prompt_tokens_details"]["cached_tokens"]),
            count(&usage["prompt_cache_hit_tokens"]),
        ),
        output: count(&usage["completion_tokens"]),
        reasoning: count(&usage["completion_tokens_details"]["reasoning_tokens"]),
        total: count(&usage["total_tokens"]),
    }
}

/// What is certain after these calls of a program with these files and
/// settings. A model is only known by the name that its provider gives.
pub(in crate::trial) fn observed(
    build: &Sha,
    settings: &Sha,
    effort: Option<&Id>,
    calls: &[ProviderCall],
) -> ObservedControls {
    let accepted = |call: &ProviderCall| call.outcome == CallOutcome::Accepted;
    let effort = effort.filter(|_| calls.iter().any(accepted)).cloned();
    ObservedControls {
        harness_build_digest: Measure::known(build.clone()),
        settings_digest: Measure::known(settings.clone()),
        effort: effort.map_or(Measure::unknown(Missing::Missing), Measure::known),
        ..Default::default()
    }
}

impl Installed {
    pub(in crate::trial) fn usage(&self, plan: &Locked, text: &str) -> Usage {
        chat(plan, text)
    }

    /// The effort is the one in every body that [`Self::request`] approves.
    pub(in crate::trial) fn observed(&self, calls: &[ProviderCall]) -> ObservedControls {
        let effort = self.policy.effort.as_ref();
        observed(self.build_digest(), self.settings_digest(), effort, calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::tests::{
        installed::pinned,
        subscriptions::{canary, told},
    };
    use modernflowbench_core::suite::ProviderCall;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn a_reported_number_is_known_missing_or_disputed() {
        let program = Path::new("/usr/bin/true");
        let plan = pinned(program);
        let agent = Installed::labelled(program, plan.expected(), None).unwrap();
        let read = |text: &str| {
            let (op, units) = ("a".repeat(64).try_into().unwrap(), Measure::known(1));
            let mut call = ProviderCall::unreported(op, CallOutcome::Accepted, units);
            agent.usage(&plan, text).record(&mut call);
            assert_eq!(call.quota_units, units);
            told(&call)
        };
        let usage = |usage: Value| read(&json!({"model":"m","usage":usage}).to_string());
        let nothing = json!(["missing", "missing", "missing", "missing", "missing"]);
        for text in ["", "{", "[]", "7", "{}", r#"{"model":null,"usage":null}"#] {
            assert_eq!(read(text), nothing, "{text}");
        }
        let all = json!({"prompt_tokens":9,"prompt_tokens_details":{"cached_tokens":4},
            "completion_tokens":3,"completion_tokens_details":{"reasoning_tokens":3}});
        assert_eq!(usage(all), json!(["m", 9, 4, 3, 3]));
        let none = json!({"prompt_tokens":0,"prompt_tokens_details":{"cached_tokens":0},
            "completion_tokens":0,"completion_tokens_details":{"reasoning_tokens":0}});
        assert_eq!(usage(none), json!(["m", 0, 0, 0, 0]));
        let part = json!({"completion_tokens":3,"total_tokens":12});
        assert_eq!(
            usage(part),
            json!(["m", "missing", "missing", 3, "missing"])
        );

        // One of two contradictory numbers is wrong. The others still count.
        let large = u64::from(u32::MAX);
        for (field, value, seen) in [
            ("prompt_tokens", json!(3), json!(["disputed", "disputed"])),
            ("prompt_tokens", json!(4), json!([4, 4])),
            ("prompt_tokens", json!(large), json!([large, 4])),
            ("prompt_tokens", json!(large + 1), json!(["disputed", 4])),
            ("prompt_tokens", json!(-9), json!(["disputed", 4])),
            ("prompt_tokens", json!(9.5), json!(["disputed", 4])),
            ("prompt_tokens", json!("9"), json!(["disputed", 4])),
            ("prompt_cache_hit_tokens", json!(4), json!([9, 4])),
            ("prompt_cache_hit_tokens", json!(5), json!([9, "disputed"])),
            (
                "prompt_cache_hit_tokens",
                json!("4"),
                json!([9, "disputed"]),
            ),
            ("prompt_tokens_details", json!(null), json!([9, "missing"])),
        ] {
            let mut told = json!({"prompt_tokens":9,"completion_tokens":3,
                "prompt_tokens_details":{"cached_tokens":4}});
            told[field] = value.clone();
            let mut expected = json!(["m", seen[0], seen[1], 3, "missing"]);
            assert_eq!(usage(told.clone()), expected, "{field} {value}");
            if field == "prompt_cache_hit_tokens" && seen[1] == 4 {
                told["prompt_tokens_details"] = json!({});
                assert_eq!(usage(told.clone()), expected);
            }
            told["completion_tokens_details"] = json!({"reasoning_tokens":4});
            (expected[3], expected[4]) = (json!("disputed"), json!("disputed"));
            assert_eq!(usage(told), expected, "{field} {value}");
        }

        // Nobody knows which number is wrong if the total does not fit.
        let (none, wrong) = (json!("missing"), json!("disputed"));
        let base = json!({"prompt_tokens":9,"prompt_tokens_details":{"cached_tokens":4},
            "completion_tokens":5,"completion_tokens_details":{"reasoning_tokens":2}});
        for (absent, total, fits) in [
            ("", json!(null), true),
            ("", json!(14), true),
            ("", json!(13), false),
            // Reasoning or cached input is not in the numbers that it is part of.
            ("", json!(16), false),
            ("", json!(18), false),
            ("", json!("14"), false),
            ("", json!(-14), false),
            ("prompt_tokens", json!(5), true),
            ("prompt_tokens", json!(14), true),
            ("prompt_tokens", json!(4), false),
            ("completion_tokens", json!(9), true),
            ("completion_tokens", json!(8), false),
        ] {
            let mut told = base.clone();
            told["total_tokens"] = total.clone();
            let mut expected = json!(["m", 9, 4, 5, 2]);
            if !fits {
                expected = json!(["m", wrong, wrong, wrong, wrong]);
            }
            for (i, field) in [(1, "prompt_tokens"), (3, "completion_tokens")] {
                if absent == field {
                    told[field] = json!(null);
                    expected[i] = none.clone();
                }
            }
            assert_eq!(usage(told), expected, "{absent} {total}");
        }
        let outside = json!({"prompt_tokens":10,"completion_tokens":50,"total_tokens":100,
            "completion_tokens_details":{"reasoning_tokens":40}});
        assert_eq!(usage(outside), json!(["m", wrong, none, wrong, wrong]));

        let longest = "m".repeat(128);
        let marker = format!("m{}", canary());
        for (name, seen) in [
            (json!("other/model-2.1:x"), "other/model-2.1:x"),
            (json!(longest), &*longest),
            (json!(longest.clone() + "m"), "disputed"),
            (json!(""), "disputed"),
            (json!("a name"), "disputed"),
            (json!("naïve"), "disputed"),
            (json!(["m"]), "disputed"),
            (json!(marker), "redacted"),
            (json!(marker + &longest), "redacted"),
        ] {
            assert_eq!(read(&json!({"model":name}).to_string())[0], seen, "{name}");
        }
    }
}
