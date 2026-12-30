use super::{Arm, Attempt, Place, Report, Time};
use crate::{
    output,
    render::{escape, plain},
};
use modernflowbench_core::suite::activity::Reading;
use serde::Serialize;
use std::{collections::BTreeSet, fmt::Write, io, path::Path};

fn label(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .replace('_', " ")
}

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

impl Place {
    fn verdict(&self) -> String {
        if self.attempts.is_empty() {
            return self.status.replace('_', " ");
        }
        format!("{} ({})", self.status, self.reason.replace('_', " "))
    }

    fn detail(&self, common: &Missing) -> Vec<String> {
        let mut lines = Vec::new();
        for attempt in &self.attempts {
            lines.push(format!(
                "Trial ended {}. {} provider requests recorded.",
                label(attempt.end),
                attempt.operations
            ));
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
            let missing = attempt.measurements(Some(&mut lines));
            lines.extend(missing.difference(common).cloned());
        }
        lines
    }
}

impl Report {
    fn summary(&self, common: &Missing) -> Vec<String> {
        let [a, b] = &self.arms;
        let mut lines: Vec<_> = self
            .arms
            .iter()
            .map(|arm| {
                sentence(
                    &arm.name,
                    arm.scheduled,
                    arm.passed,
                    arm.failed,
                    arm.invalid,
                    self.sealed,
                )
            })
            .collect();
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
        lines.push(format!("The difference ({} minus {}) lies between {} and {} percentage points given missing or unverified results.",
            plain(&b.name), plain(&a.name), percent(self.lower_ppm), percent(self.upper_ppm)));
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
        lines.push("Synthetic run. Harness reports can be incomplete or wrong. These results describe what happened and cannot show cause.".into());
        let count = |n, unit| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
        lines.push(format!("Time covers {} on {} with verdicts in both arms. Check shares use {} with both reports.",
            count(self.paired_rounds, "round"), count(self.paired_tasks, "task"), count(self.reported_rounds, "round")));
        lines.extend(self.arms.iter().map(Arm::time));
        if !common.is_empty() {
            let messages = common.iter().cloned().collect::<Vec<_>>().join(", ");
            lines.push(format!("For all attempts, {messages}."));
        }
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
    use crate::report::ActivityView;
    use modernflowbench_core::suite::activity::{Activity, Observed, Reason};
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
