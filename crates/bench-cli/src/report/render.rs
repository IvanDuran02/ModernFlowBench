use super::{
    Arm, Attempt, Disturbed, Grading, Place, Reached, Report, Time,
    subscription::{Agent, Answers, Known, LowerBounds, Provider, Tokens, Usage},
    tasks_of,
};
use crate::{
    output,
    render::{escape, plain},
};
use modernflowbench_core::suite::{self, Measure, ProviderLimit, activity::Reading};
use serde::Serialize;
use std::{collections::BTreeSet, fmt::Write, io, path::Path};

fn label(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .replace('_', " ")
}

/// The time in the model is something else and has its own number.
const LOST: &str = "time lost to limits, missing connections and broken replies";

fn milliseconds(ms: u64) -> String {
    format!("{ms} ms")
}

// Preserve every recorded millisecond, including short pauses inside
// long trials. Avoid both floating-point rounding and trailing zeroes.
fn seconds(ms: u64) -> String {
    let minutes = ms / 60_000;
    let mut result = String::new();
    if minutes > 0 {
        write!(result, "{minutes} min").unwrap();
        if ms.is_multiple_of(60_000) {
            return result;
        }
        result.push(' ');
    }
    result.push_str(&(ms / 1_000 % 60).to_string());
    if !ms.is_multiple_of(1_000) {
        result.push_str(format!(".{:03}", ms % 1_000).trim_end_matches('0'));
    }
    result.push_str(" s");
    result
}

fn duration(ms: u64) -> String {
    if ms < 1_000 {
        milliseconds(ms)
    } else {
        seconds(ms)
    }
}

fn timing(time: Time) -> String {
    let unit = if time.ms.is_some_and(|ms| ms >= 1_000) {
        seconds
    } else {
        milliseconds
    };
    elapsed(time, unit)
}

fn elapsed(time: Time, show: fn(u64) -> String) -> String {
    let Some(ms) = time.ms else {
        return format!("unknown ({})", time.reason.unwrap().replace('_', " "));
    };
    let value = show(ms);
    match time.paused_ms {
        Some(0) => value,
        Some(paused) => format!("{value} (includes {} paused)", show(paused)),
        None => format!(
            "{value} (pause unknown, {})",
            time.pause_reason.unwrap().replace('_', " ")
        ),
    }
}

fn percent(ppm: i64) -> String {
    let number = format!("{:.4}", ppm as f64 / 10_000.);
    number
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn sentence(
    name: &str,
    n: usize,
    right: usize,
    failed: usize,
    invalid: usize,
    sealed: bool,
) -> String {
    let missing = n - right - failed - invalid;
    let state = if sealed { "unrun" } else { "not run yet" };
    let mut name = plain(name).replace('_', " ");
    name[..1].make_ascii_uppercase();
    format!(
        "{name} got {right} of {n} scheduled task attempts right. {failed} failed, {invalid} invalid, {missing} {state}."
    )
}

impl Arm {
    fn time(&self) -> String {
        let p = &self.paired;
        let elapsed = |value: Option<u64>| {
            let Some(ms) = value else {
                return format!("unknown ({})", p.reason.unwrap().replace('_', " "));
            };
            let mut s = duration(ms);
            if p.includes_pause == Some(true) {
                s.push_str(" (includes pauses)");
            }
            if let Some(reason) = p.pause_reason {
                write!(s, " (pause unknown, {})", reason.replace('_', " ")).unwrap();
            }
            s
        };
        let share = match p.reported_share_ppm {
            Some(n) => format!("{}%", percent(n as i64)),
            None => "unknown (no paired reports)".into(),
        };
        format!(
            "{}   total {}   weighted mean {}   reported check share {share}",
            plain(&self.name),
            elapsed(p.total_ms),
            elapsed(p.weighted_mean_ms)
        )
    }
}

fn measure(value: Measure<u64>, show: impl Fn(u64) -> String) -> String {
    match value {
        Measure::Known { value, .. } => show(value),
        Measure::Unknown { reason, .. } => format!("unknown ({})", label(reason)),
    }
}

fn partial(total: Measure<u64>) -> bool {
    total == Measure::unknown(suite::Missing::Partial)
}

/// The known part of a total, if only some of its calls have a number.
fn bound((total, known): (Measure<u64>, Known), show: impl Fn(u64) -> String) -> String {
    match partial(total) {
        true => format!("at least {}", show(known.at_least)),
        false => measure(total, show),
    }
}

/// Behind such a part. `of` counts all calls that used something, or may have.
fn gap((total, known): (Measure<u64>, Known), of: usize) -> String {
    match partial(total) {
        true => format!(" ({} of {of} calls unknown)", known.unknown_calls),
        false => String::new(),
    }
}

fn units(used: Measure<u64>, known: &LowerBounds, of: usize) -> String {
    let used = (used, known.quota_units);
    bound(used, |n| count(n as usize, "unit")) + &gap(used, of)
}

pub(super) fn count(n: usize, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

impl Agent {
    fn lines(&self) -> [String; 4] {
        let program = self.harness_id.as_deref();
        let program = program.map_or("unknown".into(), plain);
        let version = match self.harness_version {
            Some(version) => {
                format!("{version}. The approved build says so, the run did not report a version")
            }
            None => "unknown".into(),
        };
        let effort = match &self.effort {
            Some(effort) => format!("effort {}", plain(effort)),
            None => "effort not set, the provider decides".into(),
        };
        [
            format!(
                "Every request asks for the model {}, {effort}. The agent is {program}, version {version}.",
                plain(&self.model),
            ),
            format!(
                "Provider {}, account {}, as you named them. Nobody has checked the account.",
                plain(&self.provider),
                plain(&self.account)
            ),
            match self.quota_unit {
                Some("usd_micros") => "One unit of the allowance is a millionth of a dollar in the provider's own count. That is not what you paid.",
                _ => "The allowance is in the provider's own units.",
            }
            .into(),
            match self.context_tokens {
                Some(tokens) => format!("The model can hold {tokens} tokens. Close to that OpenCode asks for a summary of the conversation and goes on with it."),
                None => "This run is from an earlier version. OpenCode never summarized a conversation there.".into(),
            },
        ]
    }
}

impl Tokens {
    fn all(&self) -> [Measure<u64>; 4] {
        [
            self.input_tokens,
            self.cached_input_tokens,
            self.output_tokens,
            self.reasoning_tokens,
        ]
    }

    fn text(&self, known: &LowerBounds, of: usize) -> String {
        let all = self.all();
        if all[0].value().is_none() && !partial(all[0]) && all.iter().all(|n| *n == all[0]) {
            return format!("tokens {}", measure(all[0], |n| n.to_string()));
        }
        let [input, cached, output, reasoning] = all;
        let all = [
            (input, known.input_tokens),
            (cached, known.cached_input_tokens),
            (output, known.output_tokens),
            (reasoning, known.reasoning_tokens),
        ];
        // Mostly the same calls lack all four.
        let gaps = all.map(|one| gap(one, of));
        let same = gaps.iter().all(|gap| *gap == gaps[0]);
        let show = |n: usize| {
            let gap = if same { "" } else { &*gaps[n] };
            bound(all[n], |n| n.to_string()) + gap
        };
        let [input, cached, output, reasoning] = [0, 1, 2, 3].map(show);
        let gap = if same { &*gaps[0] } else { "" };
        format!("tokens in {input}, cached {cached}, out {output}, reasoning {reasoning}{gap}")
    }
}

impl Answers {
    fn models(&self) -> String {
        let unnamed = count(self.unnamed_calls, "call");
        let named = self.models.iter();
        let mut parts: Vec<_> = named
            .map(|model| format!("{} ({})", plain(&model.name), count(model.calls, "call")))
            .collect();
        match (parts.is_empty(), self.unnamed_calls) {
            (true, 0) => return "no answers".into(),
            (true, _) => return format!("no model named in the answers ({unnamed})"),
            (false, 0) => (),
            (false, _) => parts.push(format!("no name ({unnamed})")),
        }
        format!("model in the answers {}", parts.join(", "))
    }

    fn counts(&self) -> String {
        let parts: Vec<_> = [
            (self.calls.accepted, "accepted"),
            (self.calls.refused, "refused"),
            (self.calls.unsent, "not sent"),
            (self.calls.broken, "with a reply that broke off"),
            (self.calls.uncertain, "with an unknown end"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        if parts.is_empty() {
            return "none".into();
        }
        parts.join(", ")
    }
}

impl Usage {
    fn partial(&self) -> bool {
        partial(self.quota_units) || self.tokens.all().into_iter().any(partial)
    }

    fn lines(&self, arm: &str) -> [String; 2] {
        let arm = plain(arm);
        let (known, of) = (&self.lower_bounds, self.answers.work());
        [
            format!("{arm}   {}", self.answers.models()),
            format!(
                "{arm}   {}   allowance used {}   calls for a summary {}   {LOST} {}   {}",
                self.tokens.text(known, of),
                units(self.quota_units, known, of),
                measure(self.summary_calls, |n| n.to_string()),
                measure(self.waiting_ms, duration),
                count(self.second_attempts, "second attempt")
            ),
        ]
    }
}

/// What waiting for the provider has changed in the results.
fn returned<'a>(
    back: Option<u64>,
    arms: impl Iterator<Item = (&'a String, &'a Usage)>,
) -> Vec<String> {
    let rule = match back {
        Some(seconds) => format!("If an attempt has to wait for the provider, it gets up to {} back. A timeout after a longer wait is excused, so it has no verdict.", duration(1000 * seconds)),
        None => "If an attempt has to wait for the provider, its deadline stays the same. A timeout after any wait is excused, so it has no verdict.".into(),
    };
    let arm = |(arm, usage): (&String, &Usage)| {
        format!(
            "{}   waiting time given back {}   excused timeouts {}   lost without an answer {}",
            plain(arm),
            measure(usage.returned_ms, duration),
            usage.excused_timeouts,
            usage.unanswered
        )
    };
    std::iter::once(rule).chain(arms.map(arm)).collect()
}

/// Whether two arms got answers under different names. An arm without any
/// name says nothing.
fn differ<'a>(arms: impl Iterator<Item = &'a Usage>) -> bool {
    let names = |usage: &'a Usage| -> Vec<_> {
        let models = usage.answers.models.iter();
        models.map(|model| &model.name).collect()
    };
    let mut named = arms.map(names).filter(|names| !names.is_empty());
    let first = named.next();
    named.any(|names| Some(&names) != first.as_ref())
}

impl Provider {
    fn lines(&self, n: usize, of: usize, end: &str) -> Vec<String> {
        let name = match of {
            1 => "Trial".into(),
            _ => format!("Attempt {n} of {of}"),
        };
        let mut head = format!("{name} ended {end}.");
        head.push_str(match self.limit {
            Some(ProviderLimit::Rate) => " A rate limit of the provider ended it.",
            Some(ProviderLimit::Allowance) => " The allowance was used up.",
            None => "",
        });
        if self.excused_timeout {
            head.push_str(" It had to wait for the provider too long, so this is excused.");
        }
        if self.unanswered {
            head.push_str(" An answer of the provider did not arrive, so it has no verdict.");
        }
        if n < of {
            head.push_str(" The next attempt decides the result.");
        }
        let mut lines = vec![head];
        if n > 1 {
            let gap = measure(self.gap_ms, duration);
            lines.push(format!("Since the attempt before   {gap}"));
        }
        lines.push(format!(
            "Elapsed   {}, {LOST} {}",
            timing(self.elapsed),
            measure(self.waiting_ms, duration)
        ));
        lines.push(format!(
            "Calls to the model   {}   {}",
            self.answers.counts(),
            self.answers.models()
        ));
        if self.summary_calls != Measure::known(0) {
            let asked = measure(self.summary_calls, |n| n.to_string());
            lines.push(format!("Calls for a summary of the conversation   {asked}"));
        }
        let used = units(self.quota_units, &self.lower_bounds, self.answers.work());
        lines.push(format!("Allowance used   {used}"));
        lines
    }
}

// The key includes the reason. If one attempt has a different reason
// (or a value), keep this measurement in the individual rows.
type Missing = BTreeSet<String>;

struct Measurements<'a> {
    // The summary only needs the missing entries. Format the known
    // values once, as we emit each row.
    lines: Option<&'a mut Vec<String>>,
    missing: Missing,
}

impl Measurements<'_> {
    fn add<'a, T>(
        &mut self,
        name: &str,
        value: &'a Reading<T>,
        show: impl FnOnce(&'a T) -> String,
    ) {
        match value.get() {
            Ok(v) => {
                if let Some(lines) = &mut self.lines {
                    lines.push(format!("{name} {}", show(v)));
                }
            }
            Err(why) => {
                self.missing
                    .insert(format!("{name} unknown ({})", label(why)));
            }
        }
    }
}

impl Attempt {
    fn measurements(&self, lines: Option<&mut Vec<String>>) -> Missing {
        let mut m = Measurements {
            lines,
            missing: Missing::new(),
        };
        m.missing
            .insert("Cargo manifest changes unknown (not recorded by this version)".into());
        let Some(activity) = &self.activity else {
            m.missing.insert("Activity unknown (not recorded)".into());
            return m.missing;
        };
        let summary = &activity.summary;
        let source = if activity.source == "partial" {
            "partly reported"
        } else {
            activity.source
        };
        m.add("Time", &summary.split, |s| {
            let mut parts = vec![
                format!("model {}", duration(s.model_ms)),
                format!("provider limit {}", duration(s.provider_limit_ms)),
                format!("paused {}", duration(s.paused_ms)),
                format!("unknown {}", duration(s.unknown_ms)),
            ];
            if summary.checks.get().is_ok() {
                parts.extend([
                    format!("checks {}", duration(s.checks_ms)),
                    format!("mixed {}", duration(s.mixed_ms)),
                    format!("other tools {}", duration(s.other_tools_ms)),
                    format!("idle {}", duration(s.idle_ms)),
                ]);
            }
            format!("({source})   {}", parts.join(", "))
        });
        m.add(
            "Between calls (observed)",
            &summary.between_calls_ms,
            |&n| duration(n),
        );
        m.add("CPU", &activity.cpu_ms, |&n| duration(n));
        m.add("Peak memory", &activity.peak_memory_bytes, |n| {
            format!("{n} bytes")
        });
        m.add("Harness checks", &summary.checks, |c| {
            format!(
                "{} passed, {} failed, {} unfinished, {} unknown. Unrecognized commands {}.",
                c.passed,
                c.failed,
                c.unfinished,
                c.unknown_outcome,
                duration(c.unrecognized_ms)
            )
        });
        if let Ok(c) = summary.checks.get() {
            m.add("Final version", &c.final_version, label);
            m.add("Check share", &c.share, |&[n, d]| {
                format!("{} / {}", duration(n), duration(d))
            });
            m.add("First check", &c.first_check_ms, |&ms| {
                timing(Time {
                    ms: Some(ms),
                    reason: None,
                    paused_ms: activity.first_check_paused_ms,
                    pause_reason: None,
                })
            });
            m.add("Repeats", &c.repeats, |r| {
                format!("{} ({})", r.count, duration(r.ms))
            });
        }
        m.missing
    }
}

fn common_unknowns(schedule: &[&Place]) -> Missing {
    let mut attempts = schedule.iter().flat_map(|place| &place.attempts);
    let Some(first) = attempts.next() else {
        return Missing::new();
    };
    let mut common = first.measurements(None);
    for attempt in attempts {
        let missing = attempt.measurements(None);
        common.retain(|entry| missing.contains(entry));
    }
    common
}

impl Grading {
    fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.grades > 1 {
            lines.push(format!("Graded {} times, because other programs on the computer got in the way. The last grade counts.", self.grades));
        }
        if let Some(what) = self.disturbed_by {
            let what = match what {
                "memory" => "used up the memory",
                _ => "kept the processors busy",
            };
            lines.push(format!(
                "Other programs {what} during the last grade, so there is no verdict."
            ));
        }
        lines
    }
}

impl Place {
    fn verdict(&self) -> String {
        if self.attempts.is_empty() {
            return self.status.replace('_', " ");
        }
        let open = match self.provisional {
            Some(true) => ", not final",
            _ => "",
        };
        let reason = self.reason.replace('_', " ");
        format!("{} ({reason}{open})", self.status)
    }

    fn detail(&self, common: &Missing) -> Vec<String> {
        let mut lines = Vec::new();
        for (n, attempt) in self.attempts.iter().enumerate() {
            let end = label(attempt.end);
            match &attempt.provider {
                Some(provider) => {
                    lines.extend(provider.lines(n + 1, self.attempts.len(), &end));
                }
                None => lines.push(format!(
                    "Trial ended {end}. {} provider requests recorded.",
                    attempt.operations
                )),
            }
            if !attempt.checks.is_empty() {
                let checks = attempt
                    .checks
                    .iter()
                    .enumerate()
                    .map(|(n, c)| {
                        format!("{} {} ({})", n + 1, plain(&c.result), plain(&c.assurance))
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(format!("Grader checks   {checks}"));
            }
            lines.extend(attempt.grading.iter().flat_map(Grading::lines));
            lines.extend(attempt.limits.iter().flat_map(Reached::lines));
            let missing = attempt.measurements(Some(&mut lines));
            lines.extend(missing.difference(common).cloned());
        }
        if let Some(tokens) = self.tokens.as_ref().filter(|_| !lines.is_empty()) {
            let all = if self.attempts.len() > 1 {
                "Both attempts"
            } else {
                "Used"
            };
            let parts = || self.attempts.iter().filter_map(|a| a.provider.as_ref());
            let known = LowerBounds::sum(parts().map(|part| part.lower_bounds));
            let of = parts().map(|part| part.answers.work()).sum();
            lines.push(format!("{all}   {}", tokens.text(&known, of)));
        }
        lines
    }
}

impl Report {
    fn summary(&self, common: &Missing) -> Vec<String> {
        let [a, b] = &self.arms;
        let mut lines = Vec::new();
        if tasks_of(&self.places) == 1 {
            lines.push("There is only one task, so this cannot show whether one arm is better than another, whatever the results are.".into());
        }
        lines.extend(self.arms.iter().map(|arm| {
            sentence(
                &arm.name,
                arm.scheduled,
                arm.passed,
                arm.failed,
                arm.invalid,
                self.sealed,
            )
        }));
        if let Some(p) = self.others.first() {
            let count = |s: &str| self.others.iter().filter(|p| p.status == s).count();
            lines.push(sentence(
                &p.arm,
                self.others.len(),
                count("pass"),
                count("fail"),
                count("invalid"),
                self.sealed,
            ));
        }
        lines.extend(self.limits());
        lines.push(format!("The difference ({} minus {}) lies between {} and {} percentage points given missing or unverified results.",
            plain(&b.name), plain(&a.name), percent(self.lower_ppm), percent(self.upper_ppm)));
        let used = self.arms.iter().map(|arm| (&arm.name, &arm.provider));
        let other = self.others.first().map(|p| (&p.arm, &self.other));
        let used: Vec<_> = used.chain(other).collect();
        if let Some(agent) = &self.agent {
            let used = used
                .iter()
                .filter_map(|(arm, usage)| Some((*arm, usage.as_ref()?)));
            lines.extend(returned(agent.provider_wait_seconds, used));
        }
        if self.delta_ppm.is_none() {
            lines.push(
                "A matched comparison needs verified worker settings and complete verdicts.".into(),
            );
        }
        if self.regrade.is_some() {
            lines.push("Exploratory regrade. The original evaluation stands.".into());
        }
        if self.secondary {
            lines.push("Secondary comparison.".into());
        }
        if self.evaluation_exit_code == 1 {
            lines.push("The original run failed its regression gate.".into());
        }
        if !self.sealed {
            let note = if self.evaluation_exit_code == 3 {
                "Open run. The original evaluation is incomplete (exit 3)."
            } else {
                "Open run. These results can change."
            };
            lines.push(note.into());
        } else if let Some(reason) = self.incomplete_reason {
            lines.push(format!(
                "The original evaluation is incomplete (exit 3) because {reason}."
            ));
        }
        let kind = match self.agent {
            Some(_) => "Run through a subscription, so its cost in dollars is unknown.",
            None => "Synthetic run.",
        };
        lines.push(format!("{kind} Harness reports can be incomplete or wrong. These results describe what happened and cannot show cause."));
        lines.push(self.system());
        lines.push(format!("Time covers {} on {} with verdicts in both arms. Check shares use {} with both reports.",
            count(self.paired_rounds, "round"), count(self.paired_tasks, "task"), count(self.reported_rounds, "round")));
        lines.extend(self.arms.iter().map(Arm::time));
        if let Some(agent) = &self.agent {
            lines.push("Each time includes the time lost to limits, missing connections and broken replies, also what an attempt got back. A place with a second attempt counts the time and tokens of both.".into());
            lines.extend(agent.lines());
            lines.push("The answers carry the name that the provider gives its model. It does not show which release worked.".into());
        }
        if differ(used.iter().filter_map(|(_, usage)| usage.as_ref())) {
            lines.push("The answers do not name the same models in every arm. A difference between the arms can come from that.".into());
        }
        let places = self.places.iter().chain(&self.others);
        let other = places.filter(|place| place.drift == "mismatch").count();
        if other > 0 {
            lines.push(format!(
                "At {} the answers name another model than the one that was asked for.",
                count(other, "place")
            ));
        }
        lines.extend(self.disturbed());
        for (arm, usage) in &used {
            lines.extend(usage.iter().flat_map(|usage| usage.lines(arm)));
        }
        if used
            .iter()
            .filter_map(|row| row.1.as_ref())
            .any(Usage::partial)
        {
            lines.push("Where it says at least, some calls have no number. That is only the known part and not a total, so do not compare it with another arm.".into());
        }
        if !common.is_empty() {
            let messages = common.iter().cloned().collect::<Vec<_>>().join(", ");
            lines.push(format!("For all attempts, {messages}."));
        }
        lines
    }

    /// Whether all agents worked on the same system, as far as anybody can tell.
    fn system(&self) -> String {
        let Some(changes) = &self.system_changes else {
            return "Nobody looked whether the system of this computer changed during this run, because it is from an earlier version.".into();
        };
        let Some(first) = changes.first() else {
            return "There is no sign that the system of this computer changed before the last attempt ended. A file that was rewritten in place leaves none, and nobody looks after that attempt.".into();
        };
        let all = self.places.len() + self.others.len();
        let when = match first.during_attempt {
            // A lost attempt was over by then.
            true => "after the start of",
            // It can be the second one.
            false => "before",
        };
        let signs = count(changes.len(), "sign");
        format!(
            "The system of this computer may have changed during this run, first noticed {when} an attempt at place {} of {all}. {signs} in total: each time the kernel was another one, or something was added to a folder of the system or removed from it. This is a sign and no proof. Installing an unrelated program leaves the same sign, and a file that was rewritten in place leaves none.",
            first.position
        )
    }

    /// How far other programs got in the way of each arm, if they did at all.
    fn disturbed(&self) -> Vec<String> {
        let arms = self.arms.iter().map(|arm| &arm.name);
        let arms = arms.chain(self.others.first().map(|place| &place.arm));
        let all = || self.places.iter().chain(&self.others);
        let rows = arms.filter_map(|arm| {
            let found = Disturbed::new(all().filter(|place| place.arm == *arm))?;
            Some((arm, found.graded_again, found.without_verdict))
        });
        let rows: Vec<_> = rows.collect();
        if rows.iter().all(|row| row.1 + row.2 == 0) {
            return vec![];
        }
        let mut lines = vec!["Other programs on this computer got in the way of some grades. A slow solution then reaches a limit more often than a fast one, so missing verdicts are not spread by chance.".to_owned()];
        lines.extend(rows.into_iter().map(|(arm, again, without)| {
            format!(
                "{}   graded again {}   without a verdict because of other programs {}",
                plain(arm),
                count(again, "attempt"),
                count(without, "attempt")
            )
        }));
        lines
    }

    pub fn text(&self) -> String {
        let schedule = self.schedule();
        let common = common_unknowns(&schedule);
        let mut out = self.summary(&common).join("\n");
        out.push_str("\n\nFinal check reported by harness     Correct   Wrong   Invalid\n");
        for arm in &self.arms {
            for (state, [right, wrong, invalid]) in &arm.final_checks {
                writeln!(
                    out,
                    "{:<18} {:<16} {right:>7} {wrong:>7} {invalid:>9}",
                    plain(&arm.name),
                    state.replace('_', " ")
                )
                .unwrap();
            }
        }
        out.push_str("\nAll places in scheduled order\n");
        for p in schedule {
            writeln!(
                out,
                "#{}  Task {}, round {}   {}   {}   {}",
                p.position,
                p.task,
                p.round,
                plain(&p.arm),
                p.verdict(),
                timing(p.elapsed)
            )
            .unwrap();
            for line in p.detail(&common) {
                writeln!(out, "  {line}").unwrap();
            }
        }
        out
    }

    pub fn html(&self) -> String {
        let mut out = format!(
            r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Task results · ModernFlowBench</title><style>{}
details {{ padding: .4rem 0 }} summary {{ cursor: pointer }} li {{ white-space: normal; min-width: 18rem }}
</style></head><body><header><b>ModernFlowBench</b>Local only</header>
<main><h1>Task results</h1>"#,
            include_str!("../report.css")
        );
        let schedule = self.schedule();
        let common = common_unknowns(&schedule);
        for line in self.summary(&common) {
            writeln!(out, "<p>{}</p>", escape(&line)).unwrap();
        }
        out.push_str("<h2>Final check reported by the harness</h2><div><table><thead><tr><th>Arm</th><th>Final check</th><th>Correct</th><th>Wrong</th><th>Invalid</th></tr></thead><tbody>");
        for arm in &self.arms {
            for (state, [right, wrong, invalid]) in &arm.final_checks {
                writeln!(out,"<tr><th scope=row>{}</th><td>{}</td><td>{right}</td><td>{wrong}</td><td>{invalid}</td></tr>",escape(&arm.name),state.replace('_'," ")).unwrap();
            }
        }
        out.push_str("</tbody></table></div><h2>All scheduled places</h2><div><table><thead><tr><th>Place</th><th>Task</th><th>Round</th><th>Arm</th><th>Result</th><th>Elapsed</th></tr></thead><tbody>");
        for p in schedule {
            write!(
                out,
                "<tr><th scope=row>{}</th><td>{}</td><td>{}</td><td>{}</td><td>",
                p.position,
                p.task,
                p.round,
                escape(&p.arm)
            )
            .unwrap();
            let result = escape(&p.verdict());
            if p.attempts.is_empty() {
                out.push_str(&result);
            } else {
                write!(out, "<details><summary>{result}</summary><ul>").unwrap();
                for line in p.detail(&common) {
                    write!(out, "<li>{}</li>", escape(&line)).unwrap();
                }
                out.push_str("</ul></details>");
            }
            writeln!(out, "</td><td>{}</td></tr>", escape(&timing(p.elapsed))).unwrap();
        }
        out.push_str("</tbody></table></div></main></body></html>\n");
        out
    }

    pub fn junit(&self) -> String {
        let rows = self.schedule();
        let failures = rows.iter().filter(|p| p.status == "fail").count();
        let errors = rows
            .iter()
            .filter(|p| p.observation().outcome.strict_pass().is_none())
            .count();
        let mut out = format!(
            "<testsuite name=\"ModernFlowBench\" tests=\"{}\" failures=\"{failures}\" errors=\"{errors}\">\n",
            rows.len()
        );
        for p in rows {
            let verdict = escape(&p.verdict());
            write!(out, r#"<testcase classname="{}" name="task-{}-round-{}"><properties><property name="verdict" value="{verdict}"/><property name="elapsed" value="{}"/></properties>"#,escape(&p.arm),p.task,p.round,escape(&elapsed(p.elapsed, milliseconds))).unwrap();
            match p.status.as_str() {
                "pass" => (),
                "fail" => write!(out, "<failure message=\"{verdict}\"/>").unwrap(),
                _ => write!(out, "<error message=\"{verdict}\"/>").unwrap(),
            }
            out.push_str("</testcase>\n");
        }
        out.push_str("</testsuite>\n");
        out
    }

    /// The caller chooses a new directory under a trusted parent outside
    /// the tested project. Never reuse it or append to an earlier export.
    pub fn export(&self, destination: &Path) -> io::Result<()> {
        self.export_with(destination, |_| {})
    }

    /// As in [`Self::export`], announcing each file only after publication.
    pub fn export_with(
        &self,
        destination: &Path,
        mut written: impl FnMut(&'static str),
    ) -> io::Result<()> {
        let dir = output::prepare(Some(destination.to_owned()), "")?;
        output::export(&dir, "report.json", &serde_json::to_string(self)?)?;
        written("report.json");
        output::export(&dir, "report.html", &self.html())?;
        written("report.html");
        output::export(&dir, "junit.xml", &self.junit())?;
        written("junit.xml");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{
        ActivityView, Change, compare,
        limits::Sizes,
        subscription::{
            Calls, Model,
            tests::{attempt, known, place},
        },
    };
    use modernflowbench_core::suite::{
        Missing as Unknown,
        activity::{Activity, Observed, Reason},
    };
    use serde_json::json;

    #[test]
    fn readable_time_keeps_subsecond_pauses() {
        assert_eq!(duration(850), "850 ms");
        assert_eq!(duration(1_001), "1.001 s");
        assert_eq!(duration(60_000), "1 min");
        assert_eq!(duration(90_000), "1 min 30 s");
        assert_eq!(duration(1_834_211), "30 min 34.211 s");
        let time = Time {
            ms: Some(90_000),
            reason: None,
            paused_ms: Some(400),
            pause_reason: None,
        };
        assert_eq!(timing(time), "1 min 30 s (includes 0.4 s paused)");
        assert_eq!(
            elapsed(time, milliseconds),
            "90000 ms (includes 400 ms paused)"
        );
    }

    #[test]
    fn an_attempt_says_what_the_provider_did() {
        let unknown = Measure::unknown(Unknown::Missing);
        let calls = Calls {
            refused: 2,
            unsent: 1,
            broken: 3,
            uncertain: 1,
            ..Default::default()
        };
        let mut first = attempt(calls, known(1200));
        first.provider.as_mut().unwrap().limit = Some(ProviderLimit::Rate);
        first.provider.as_mut().unwrap().excused_timeout = true;
        let mut second = attempt(Calls::default(), unknown);
        second.provider.as_mut().unwrap().gap_ms = known(61_000);
        second.provider.as_mut().unwrap().summary_calls = known(2);
        second.provider.as_mut().unwrap().unanswered = true;
        let lines = place(known(4), vec![first, second]).detail(&Missing::new());
        let expected = [
            "Attempt 1 of 2 ended collected. A rate limit of the provider ended it. It had to wait for the provider too long, so this is excused. The next attempt decides the result.",
            "Elapsed   1.5 s, time lost to limits, missing connections and broken replies 1.2 s",
            "Calls to the model   2 refused, 1 not sent, 3 with a reply that broke off, 1 with an unknown end   no model named in the answers (4 calls)",
            "Allowance used   unknown (missing)",
            "Attempt 2 of 2 ended collected. An answer of the provider did not arrive, so it has no verdict.",
            "Since the attempt before   1 min 1 s",
            "Elapsed   1.5 s, time lost to limits, missing connections and broken replies unknown (missing)",
            "Calls to the model   none   no answers",
            "Calls for a summary of the conversation   2",
            "Allowance used   0 units",
            "Both attempts   tokens in 4, cached 4, out 4, reasoning 4",
        ];
        let found: Vec<_> = lines
            .iter()
            .filter(|line| !line.contains("not recorded"))
            .collect();
        assert_eq!(found, expected);

        // The known part of a total is no total.
        let calls = Calls {
            accepted: 2,
            broken: 1,
            ..Default::default()
        };
        let partial = Measure::unknown(Unknown::Partial);
        let mut one = place(partial, vec![attempt(calls, known(0))]);
        let lines = one.detail(&Missing::new());
        let text = "tokens in at least 80, cached at least 60, out at least 40, reasoning at least 20 (1 of 3 calls unknown)";
        assert_eq!(lines.last().unwrap(), &format!("Used   {text}"));
        let units = "at least 10 units (1 of 3 calls unknown)";
        assert!(lines.contains(&format!("Allowance used   {units}")));
        let usage = Usage::new([&one].into_iter()).unwrap();
        let used = format!("ordinary   {text}   allowance used {units}   calls");
        assert!(usage.lines("ordinary")[1].starts_with(&used));
        // A provider can leave out only some of the numbers.
        let tokens = one.tokens.as_mut().unwrap();
        tokens.output_tokens = known(7);
        tokens.reasoning_tokens = Measure::unknown(Unknown::Unsupported);
        let text = "Used   tokens in at least 80 (1 of 3 calls unknown), cached at least 60 (1 of 3 calls unknown), out 7, reasoning unknown (unsupported)";
        assert_eq!(one.detail(&Missing::new()).last().unwrap(), text);
        let mut agent = Agent {
            harness_id: None,
            harness_version: None,
            harness_version_source: None,
            model: "Vendor/Model-1".into(),
            effort: None,
            context_tokens: None,
            provider: "Go".into(),
            account: "work".into(),
            quota_unit: None,
            provider_wait_seconds: None,
            limits: Sizes {
                processes: 1024,
                memory_mib: 2048,
            },
        };
        let effort = "Vendor/Model-1, effort not set, the provider decides.";
        assert!(agent.lines()[0].contains(effort));
        assert!(agent.lines()[0].ends_with("version unknown."));
        assert!(agent.lines()[2].ends_with("in the provider's own units."));
        assert!(agent.lines()[3].contains("never summarized"));
        agent.effort = "low".to_owned().try_into().ok();
        agent.harness_version = Some("2.6.7");
        agent.quota_unit = Some("usd_micros");
        assert!(agent.lines()[0].contains("Vendor/Model-1, effort low."));
        let source = "version 2.6.7. The approved build says so, the run did not report a version.";
        assert!(agent.lines()[0].ends_with(source));
        assert!(agent.lines()[2].contains("a millionth of a dollar"));
    }

    #[test]
    fn an_attempt_says_what_other_programs_did() {
        let lines = |grades, disturbed_by| {
            let grading = Grading {
                grades,
                disturbed_by,
            };
            grading.lines()
        };
        assert!(lines(1, None).is_empty());
        let text =
            "Other programs used up the memory during the last grade, so there is no verdict.";
        assert_eq!(lines(1, Some("memory")), [text]);
        assert!(lines(3, Some("processors"))[1].contains("kept the processors busy"));
        assert!(lines(2, None)[0].starts_with("Graded 2 times, because other programs"));
    }

    /// Of a run that noticed no change of the system.
    fn report(places: Vec<Place>) -> Report {
        let made = compare::reduce(&places, ["ordinary", "current"]).unwrap();
        Report {
            format: "private-report-2",
            reducer: "paired-subscription-1",
            run_id: "run".into(),
            plan_digest: "a".repeat(64),
            sealed: true,
            regrade: None,
            secondary: false,
            basis: "subscription".into(),
            agent: None,
            tasks: None,
            evaluation_exit_code: 0,
            system_changes: Some(vec![]),
            system_changes_reason: None,
            incomplete_reason: None,
            arms: made.arms,
            delta_ppm: made.score.delta_ppm,
            lower_ppm: made.score.lower_ppm,
            upper_ppm: made.score.upper_ppm,
            paired_tasks: made.paired_tasks,
            paired_rounds: made.paired_rounds,
            reported_rounds: made.reported_rounds,
            places,
            others: vec![],
            other: None,
        }
    }

    #[test]
    fn a_single_task_comes_with_a_warning_before_everything_else() {
        let warning = "There is only one task, so this cannot show whether one arm is better than another, whatever the results are.";
        for (tasks, warned) in [(vec![1], true), (vec![1, 1], true), (vec![1, 2], false)] {
            let place = |(n, &task): (usize, &usize), arm: &str| Place {
                position: 2 * n + 1 + usize::from(arm == "current"),
                task,
                round: n as u64 + 1,
                arm: arm.into(),
                ..place(known(0), vec![])
            };
            let rounds = tasks.iter().enumerate();
            let places: Vec<_> = rounds
                .flat_map(|round| ["ordinary", "current"].map(|arm| place(round, arm)))
                .collect();
            let report = report(places);
            let (text, html) = (report.text(), report.html());
            assert_eq!(text.starts_with(warning), warned, "{text}");
            let first = html.split("<h1>Task results</h1>").nth(1).unwrap();
            assert_eq!(first.starts_with(&format!("<p>{warning}</p>")), warned);
            assert_eq!(html.matches(warning).count(), usize::from(warned));
        }
    }

    #[test]
    fn each_arm_says_what_waiting_has_changed() {
        let mut waited = attempt(Calls::default(), known(700_000));
        let provider = waited.provider.as_mut().unwrap();
        (provider.returned_ms, provider.excused_timeout) = (known(600_000), true);
        provider.unanswered = true;
        let usage = |attempts| Usage::new([place(known(0), attempts)].iter()).unwrap();
        let (one, other) = ("ordinary".to_owned(), "current".to_owned());
        let (used, idle) = (usage(vec![waited]), usage(vec![]));
        let lines = |back| returned(back, [(&one, &used), (&other, &idle)].into_iter());
        let expected = [
            "If an attempt has to wait for the provider, it gets up to 10 min back. A timeout after a longer wait is excused, so it has no verdict.",
            "ordinary   waiting time given back 10 min   excused timeouts 1   lost without an answer 1",
            "current   waiting time given back 0 ms   excused timeouts 0   lost without an answer 0",
        ];
        assert_eq!(lines(Some(600)), expected);
        assert!(lines(None)[0].contains("its deadline stays the same. A timeout after any wait"));
        assert_eq!(lines(None)[1..], expected[1..]);
    }

    #[test]
    fn a_report_says_whether_the_system_changed() {
        let arms = ["ordinary", "current"];
        let places = (1..).zip(arms).map(|(position, arm)| Place {
            position,
            arm: arm.into(),
            ..place(known(0), vec![])
        });
        let mut report = report(places.collect());
        let sign = |position, during_attempt| Change {
            position,
            during_attempt,
        };
        let changed = "The system of this computer may have changed during this run, first noticed";
        for (changes, line) in [
            (
                Some(vec![]),
                "There is no sign that the system of this computer changed before the last attempt ended. A file that was rewritten in place leaves none, and nobody looks after that attempt.".to_owned(),
            ),
            (
                Some(vec![sign(2, false)]),
                format!("{changed} before an attempt at place 2 of 2. 1 sign in total"),
            ),
            (
                Some(vec![sign(1, true), sign(2, false), sign(2, true)]),
                format!("{changed} after the start of an attempt at place 1 of 2. 3 signs in total"),
            ),
            (None, "Nobody looked whether the system of this computer changed".into()),
        ] {
            let proof = changes.as_ref().is_some_and(|changes| !changes.is_empty());
            report.system_changes = changes;
            for (shown, start) in [(report.text(), ""), (report.html(), "<p>")] {
                let start = format!("{start}{line}");
                let mut lines = shown.lines().filter(|found| found.starts_with(&start));
                let line = lines.next().unwrap();
                assert_eq!(line.contains("This is a sign and no proof."), proof);
                assert!(lines.next().is_none(), "{shown}");
                assert_eq!(shown.matches("system of this computer").count(), 1);
            }
        }
    }

    #[test]
    fn different_names_in_two_arms_are_said_in_words() {
        let usage = |names: &[&str]| {
            let mut attempt = attempt(Calls::default(), known(0));
            let answers = &mut attempt.provider.as_mut().unwrap().answers;
            answers.models = names
                .iter()
                .map(|name| Model {
                    name: (*name).into(),
                    calls: 1,
                })
                .collect();
            Usage::new([place(known(0), vec![attempt])].iter()).unwrap()
        };
        for (arms, expected) in [
            (vec![usage(&["a"]), usage(&["a"]), usage(&["a"])], false),
            (vec![usage(&["a"]), usage(&["a"]), usage(&["b"])], true),
            (vec![usage(&["a", "b"]), usage(&["b"])], true),
            (vec![usage(&["a"]), usage(&[])], false),
            (vec![usage(&[]), usage(&["a"]), usage(&["b"])], true),
            (vec![], false),
        ] {
            assert_eq!(differ(arms.iter()), expected);
        }
    }

    #[test]
    fn missing_is_not_zero_and_partial_is_not_complete() {
        let legacy = Time {
            ms: Some(42),
            reason: None,
            paused_ms: None,
            pause_reason: Some("not_recorded"),
        };
        assert_eq!(timing(legacy), "42 ms (pause unknown, not recorded)");
        let observed = Reading::known(Observed {
            duration_ms: 80,
            pauses: vec![[10, 30]],
            provider_limit: vec![],
            model: vec![],
            between_calls: vec![],
            cutoff_ms: None,
            file_states: vec![],
            cpu_ms: Reading::missing(Reason::Unavailable),
            peak_memory_bytes: Reading::missing(Reason::Limit),
        });
        let partial = json!({"commands":[
            {"start_ms":20,"end_ms":40,"steps":[["pytest"]],"cwd":"/work","status":"failed","start_state":1,"end_state":1},
            {"start_ms":50,"end_ms":null,"steps":[["pytest"]],"cwd":"/work","status":"background","start_state":1,"end_state":null}
        ],"final_state":1});
        let view = |bytes| {
            ActivityView::from(
                Activity::record("c".repeat(64).try_into().unwrap(), observed.clone(), bytes)
                    .unwrap(),
            )
        };
        let absent = view(None);
        assert_eq!(absent.source, "observed");
        assert_eq!(
            absent.summary.checks.get().unwrap_err(),
            Reason::NotReported
        );
        let partial = view(Some(partial.to_string().as_bytes()));
        assert_eq!(partial.source, "partial");
        assert_eq!(partial.first_check_paused_ms, Some(10));
        assert_eq!(
            partial.summary.checks.get().unwrap().share.get(),
            Err(Reason::MissingEnd)
        );
    }
}
