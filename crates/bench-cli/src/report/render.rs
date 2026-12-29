use super::{Arm, Place, Report, Time};
use crate::{
    output,
    render::{escape, plain},
};
use modernflowbench_core::suite::activity::Reading;
use serde::Serialize;
use std::{fmt::Write, io, path::Path};

fn label(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .replace('_', " ")
}

fn timing(time: Time) -> String {
    let Some(ms) = time.ms else {
        return format!("unknown ({})", time.reason.unwrap().replace('_', " "));
    };
    match time.paused_ms {
        Some(0) => format!("{ms} ms"),
        Some(paused) => format!("{ms} ms (includes {paused} ms paused)"),
        None => format!(
            "{ms} ms (pause unknown, {})",
            time.pause_reason.unwrap().replace('_', " ")
        ),
    }
}

fn reading<'a, T>(n: &'a Reading<T>, show: impl FnOnce(&'a T) -> String) -> String {
    match n.get() {
        Ok(x) => show(x),
        Err(why) => format!("unknown ({})", label(why)),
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
            let mut s = format!("{ms} ms");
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

impl Place {
    fn verdict(&self) -> String {
        if self.attempts.is_empty() {
            return self.status.replace('_', " ");
        }
        format!("{} ({})", self.status, self.reason.replace('_', " "))
    }

    fn detail(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for attempt in &self.attempts {
            lines.push(format!(
                "Trial ended {}. {} provider requests recorded.",
                label(attempt.end),
                attempt.operations
            ));
            lines.push("Cargo manifest changes unknown (not recorded by this version).".into());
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
            let Some(activity) = &attempt.activity else {
                lines.push("Activity unknown (not recorded)".into());
                continue;
            };
            let summary = &activity.summary;
            let source = if activity.source == "partial" {
                "partly reported"
            } else {
                activity.source
            };
            let split = reading(&summary.split, |s| {
                let mut parts = vec![
                    format!("model {}", s.model_ms),
                    format!("provider limit {}", s.provider_limit_ms),
                    format!("paused {}", s.paused_ms),
                    format!("unknown {}", s.unknown_ms),
                ];
                if summary.checks.get().is_ok() {
                    parts.extend([
                        format!("checks {}", s.checks_ms),
                        format!("mixed {}", s.mixed_ms),
                        format!("other tools {}", s.other_tools_ms),
                        format!("idle {}", s.idle_ms),
                    ]);
                }
                parts.join(", ")
            });
            lines.push(format!("Time in ms ({source})   {split}"));
            lines.push(format!(
                "Observed   between calls {}, CPU {}, peak memory {}",
                reading(&summary.between_calls_ms, |n| format!("{n} ms")),
                reading(&activity.cpu_ms, |n| format!("{n} ms")),
                reading(&activity.peak_memory_bytes, |n| format!("{n} bytes"))
            ));
            lines.push(format!(
                "Harness checks   {}",
                reading(&summary.checks, |c| format!(
                    "{} passed, {} failed, {} unfinished, {} unknown. Final version {}. Share {}.",
                    c.passed,
                    c.failed,
                    c.unfinished,
                    c.unknown_outcome,
                    reading(&c.final_version, label),
                    reading(&c.share, |[n, d]| format!("{n} / {d} ms"))
                ))
            ));
            if let Ok(c) = summary.checks.get() {
                let first = reading(&c.first_check_ms, |&ms| {
                    timing(Time {
                        ms: Some(ms),
                        reason: None,
                        paused_ms: activity.first_check_paused_ms,
                        pause_reason: None,
                    })
                });
                let repeats = reading(&c.repeats, |r| format!("{} ({} ms)", r.count, r.ms));
                lines.push(format!(
                    "First check {first}. Repeats {repeats}. Unrecognized commands {} ms.",
                    c.unrecognized_ms
                ));
            }
        }
        lines
    }
}

impl Report {
    fn summary(&self) -> Vec<String> {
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
        if !self.sealed {
            lines.push("Open run. These results can change.".into());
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
        if let Some(reason) = self.incomplete_reason {
            lines.push(format!(
                "The original evaluation is incomplete (exit 3) because {reason}."
            ));
        }
        lines.push("Synthetic run. Harness reports can be incomplete or wrong. These results describe what happened and cannot show cause.".into());
        lines.push(format!("Time covers {} rounds on {} tasks with verdicts in both arms. Check shares use {} rounds with both reports.",
            self.paired_rounds, self.paired_tasks, self.reported_rounds));
        lines.extend(self.arms.iter().map(Arm::time));
        lines
    }

    pub fn text(&self) -> String {
        let mut out = self.summary().join("\n");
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
        for p in self.schedule() {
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
            for line in p.detail() {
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
        for line in self.summary() {
            writeln!(out, "<p>{}</p>", escape(&line)).unwrap();
        }
        out.push_str("<h2>Final check reported by the harness</h2><div><table><thead><tr><th>Arm</th><th>Final check</th><th>Correct</th><th>Wrong</th><th>Invalid</th></tr></thead><tbody>");
        for arm in &self.arms {
            for (state, [right, wrong, invalid]) in &arm.final_checks {
                writeln!(out,"<tr><th scope=row>{}</th><td>{}</td><td>{right}</td><td>{wrong}</td><td>{invalid}</td></tr>",escape(&arm.name),state.replace('_'," ")).unwrap();
            }
        }
        out.push_str("</tbody></table></div><h2>All scheduled places</h2><div><table><thead><tr><th>Place</th><th>Task</th><th>Round</th><th>Arm</th><th>Result</th><th>Elapsed</th></tr></thead><tbody>");
        for p in self.schedule() {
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
                for line in p.detail() {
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
            write!(out, r#"<testcase classname="{}" name="task-{}-round-{}"><properties><property name="verdict" value="{verdict}"/><property name="elapsed" value="{}"/></properties>"#,escape(&p.arm),p.task,p.round,escape(&timing(p.elapsed))).unwrap();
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
        let dir = output::prepare(Some(destination.to_owned()), "")?;
        output::export(&dir, "report.json", &serde_json::to_string(self)?)?;
        output::export(&dir, "report.html", &self.html())?;
        output::export(&dir, "junit.xml", &self.junit())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::ActivityView;
    use modernflowbench_core::suite::activity::{Activity, Observed, Reason};
    use serde_json::json;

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
