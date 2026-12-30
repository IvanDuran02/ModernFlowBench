use crate::Demo;
use serde_json::Value;

/// Can move the cursor, start another line or turn the reading direction.
pub(crate) fn moves(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{fffe}' | '\u{ffff}' | '\u{2028}' | '\u{2029}' | '\u{061c}'
        )
        || matches!(c, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Keep untrusted strings on one line, outside CI directives and formulas.
/// XML/HTML escaping is a separate step and always uses a text context.
pub fn plain(s: &str) -> String {
    let mut text = s.replace(moves, " ");
    for marker in [':', '#'] {
        let pair = marker.to_string().repeat(2);
        while text.contains(&pair) {
            text = text.replace(&pair, &format!("{marker} {marker}"));
        }
    }
    if text.trim_start().starts_with(['=', '+', '-', '@']) {
        text.insert(0, '\'');
    }
    text
}

pub(crate) fn escape(s: &str) -> String {
    plain(s)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn field(v: &Value) -> String {
    escape(v.as_str().unwrap_or("unknown"))
}

fn cost(arm: &Value) -> String {
    match (
        arm["total_usd_micros"].as_u64(),
        arm["observed_per_delivery_usd_micros"].as_u64(),
    ) {
        (None, _) => "Unknown spend".into(),
        (_, None) => "No deliveries".into(),
        (_, Some(0)) => "$0".into(),
        (_, Some(c)) => format!("{c} µUSD"),
    }
}

fn difference(report: &Value) -> String {
    match report["delta_ppm"].as_i64() {
        Some(ppm) => format!("{:+} pp", ppm as f64 / 10_000.0),
        None => "Unavailable".into(),
    }
}

fn spend(r: &Value) -> String {
    let mut total = 0_u64;
    for index in 0..2 {
        let Some(micros) = r["arms"][index]["total_usd_micros"].as_u64() else {
            return "Unknown spend".into();
        };
        let Some(sum) = total.checked_add(micros) else {
            return "Unknown spend".into();
        };
        total = sum;
    }
    if total == 0 {
        "$0".into()
    } else {
        format!("{total} µUSD")
    }
}

fn classification(r: &Value) -> &'static str {
    match r["classification"].as_str() {
        Some("descriptive") => "Descriptive only",
        Some("incomplete") => "Incomplete run",
        Some("unmatched") => "Unmatched workflows",
        _ => "Exploratory",
    }
}

fn bounds(r: &Value) -> String {
    let pp = |name: &str| {
        r[name]
            .as_i64()
            .map(|n| format!("{:+} pp", n as f64 / 10000.0))
            .unwrap_or_else(|| "Unavailable".into())
    };
    format!("{} to {}", pp("lower_ppm"), pp("upper_ppm"))
}

fn elapsed(v: &Value) -> String {
    v.as_u64()
        .map(|t| format!("{t} ms"))
        .unwrap_or_else(|| "Unknown".into())
}

pub fn summary(demo: &Demo) -> String {
    let r = &demo.report;
    let arms = r["arms"].as_array().unwrap();
    let sum = |field: &str| arms.iter().map(|a| a[field].as_u64().unwrap()).sum::<u64>();
    let graded = sum("passed") + sum("failed");
    format!(
        "Synthetic inventory-v1   {graded}/{} graded   {}\nBaseline   {}/{}     Current   {}/{}     Difference   {}\n{}. No winner declared.\nMissing-data bounds   {}\nRun {}   Report {}   Local only",
        sum("scheduled"),
        spend(r),
        arms[0]["passed"],
        arms[0]["scheduled"],
        arms[1]["passed"],
        arms[1]["scheduled"],
        difference(r),
        classification(r),
        bounds(r),
        field(&r["run_id"]),
        field(&r["report_id"])
    )
}

pub fn html(demo: &Demo) -> String {
    let r = &demo.report;
    let mut arms = String::new();
    for a in r["arms"].as_array().unwrap() {
        let missing = a["invalid"].as_u64().unwrap() + a["unrun"].as_u64().unwrap();
        arms += &format!(
            "<tr><th scope=row>{}</th><td>{} / {}</td><td>{}</td><td>{missing}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            field(&a["arm_id"]),
            a["passed"],
            a["scheduled"],
            a["failed"],
            elapsed(&a["p50_ms"]),
            elapsed(&a["p95_ms"]),
            cost(a)
        );
    }
    let paired = match (
        r["arms"][0]["weighted_rate_ppm"].as_i64(),
        r["arms"][1]["weighted_rate_ppm"].as_i64(),
    ) {
        (Some(a), Some(b)) => format!(
            "Inventory filter · {}% baseline → {}% current",
            a as f64 / 10000.0,
            b as f64 / 10000.0
        ),
        _ => "Inventory filter · Matched change unavailable".into(),
    };
    let mut rows = String::new();
    for cell in &demo.cells {
        let key = &cell["cell"];
        let outcome = &cell["outcome"];
        rows += &format!(
            "<tr><th scope=row>{}</th><td>{}</td><td>{}</td><td class=\"{}\">{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            field(&key["task_id"]),
            field(&key["arm_id"]),
            key["repetition"].as_u64().unwrap_or_default(),
            field(&outcome["status"]),
            field(&outcome["status"]),
            field(&outcome["reason"]),
            field(&outcome["regression"]),
            elapsed(&cell["usage"]["duration_ms"]["value"])
        );
    }
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Inventory demo · ModernFlowBench</title><style>{}</style></head>
<body><header><b>ModernFlowBench</b><span>Local only · Synthetic</span></header>
<main><h1>Inventory filter</h1>
<p>One scripted task · Two repetitions per workflow · No model calls</p>
<section>Strict delivery difference · current minus baseline<strong>{}</strong>
{}. No winner declared.
<p>Missing-data bounds · {}</p></section>
<h2>Workflow results</h2><div><table aria-label="Workflow results">
<thead><tr><th>Workflow</th><th>Delivered</th><th>Failed</th><th>Missing</th><th>p50</th><th>p95</th><th>Per delivery</th></tr></thead>
<tbody>{arms}</tbody></table></div>
<p>Durations use a virtual clock. Synthetic spend · {}. No model tokens used.</p>
<h2>Attempts in dispatch order</h2><div><table aria-label="Scheduled cells">
<thead><tr><th>Task</th><th>Workflow</th><th>Rep</th><th>Verdict</th><th>Reason</th><th>Regression</th><th>Elapsed</th></tr></thead>
<tbody>{rows}</tbody></table></div>
<p>{paired}. Repetitions are independent.</p></main>
<footer>inventory-v1 · paired-1<br>{}<br>{}</footer></body></html>
"#,
        include_str!("report.css"),
        difference(r),
        classification(r),
        bounds(r),
        spend(r),
        field(&r["run_id"]),
        field(&r["report_id"])
    )
}

pub fn junit(demo: &Demo) -> String {
    let (mut failures, mut errors) = (0, 0);
    let mut tests = String::new();
    for row in &demo.cells {
        let key = &row["cell"];
        let verdict = &row["outcome"];
        let reason = field(&verdict["reason"]);
        let evidence = match verdict["status"].as_str() {
            Some("pass") => String::new(),
            Some("fail") => {
                failures += 1;
                format!(r#"<failure message="{reason}"/>"#)
            }
            _ => {
                errors += 1;
                format!(r#"<error message="{reason}"/>"#)
            }
        };
        let timing = row["usage"]["duration_ms"]["value"]
            .as_u64()
            .map(|t| format!(r#" time="{:.3}""#, t as f64 / 1000.0))
            .unwrap_or_default();
        tests += &format!(
            r#"<testcase classname="{}" name="{}-{}"{timing}><properties><property name="verdict" value="{}"/><property name="reason" value="{reason}"/></properties>{evidence}</testcase>
"#,
            field(&key["task_id"]),
            field(&key["arm_id"]),
            key["repetition"].as_u64().unwrap_or_default(),
            field(&verdict["status"])
        );
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="inventory-v1" tests="{}" failures="{failures}" errors="{errors}">
{tests}</testsuite>
"#,
        demo.cells.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hostile_report() {
        let pack: Value = serde_json::from_str(include_str!(
            "../../../plan/m0/fixtures/inventory-v1/fixture.json"
        ))
        .unwrap();
        for value in pack["sentinels"]["display_text"]
            .as_object()
            .unwrap()
            .values()
        {
            let text = plain(value.as_str().unwrap());
            assert!(!text.contains("::") && !text.chars().any(char::is_control));
            assert!(!text.starts_with('='));
            let mut demo = Demo {
                report: serde_json::from_str(include_str!("../../../plan/m0/examples/report.json"))
                    .unwrap(),
                cells: vec![
                    json!({"cell":{"task_id":value,"arm_id":value,"repetition":1},"outcome":{"reason":value,"status":"invalid"}}),
                ],
            };
            demo.report["run_id"] = value.clone();
            for rendered in [html(&demo), junit(&demo), summary(&demo)] {
                for forbidden in ["<img", "<b>LABEL", "::warning", "\x1b", "\x01", "<name>"] {
                    assert!(!rendered.contains(forbidden));
                }
            }
            assert!(junit(&demo).contains("errors=\"1\""));
        }
    }

    #[test]
    fn incomplete_display() {
        let mut demo = Demo {
            report: serde_json::from_str(include_str!("../../../plan/m0/examples/report.json"))
                .unwrap(),
            cells: vec![],
        };
        demo.report["arms"][0]["total_usd_micros"] = Value::Null;
        demo.report["classification"] = json!("incomplete");
        demo.report["lower_ppm"] = json!(-250000);
        demo.report["upper_ppm"] = json!(500000);
        demo.report["delta_ppm"] = Value::Null;
        for text in [html(&demo), summary(&demo)] {
            assert!(
                text.contains("Unknown spend")
                    && text.contains("Incomplete run")
                    && text.contains("Missing-data bounds")
                    && text.contains("-25 pp to +50 pp")
            );
        }
        assert_eq!(plain("\u{2066}\u{2067}\u{2068}\u{2069}"), "    ");
        assert!(!plain("###vso[task]::::test").contains("##"));
        assert_eq!(plain("##vso[task]\u{202e}x"), "# #vso[task] x");
    }

    #[test]
    fn unavailable_cost() {
        assert_eq!(cost(&json!({})), "Unknown spend");
        assert_eq!(cost(&json!({"total_usd_micros":0})), "No deliveries");
        assert_eq!(
            cost(&json!({"total_usd_micros":0,"observed_per_delivery_usd_micros":0})),
            "$0"
        );
    }
}

#[cfg(test)]
#[test]
#[ignore = "run with BENCH_TEST_BROWSER in CI"]
fn instrumented_hostile_report() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let pack: Value = serde_json::from_str(include_str!(
        "../../../plan/m0/fixtures/inventory-v1/fixture.json"
    ))
    .unwrap();
    let fields = &pack["sentinels"]["display_text"];
    let demo = Demo {
        report: serde_json::from_str(include_str!("../../../plan/m0/examples/report.json"))
            .unwrap(),
        cells: vec![serde_json::json!({
            "cell":{"task_id":fields["label"],"arm_id":fields["filename"],"repetition":1},
            "outcome":{"status":"invalid","reason":fields["diff"],"regression":fields["diagnostic"]}
        })],
    };
    let mut child = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/check-render.py"
        ))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&[html(&demo), junit(&demo)]).unwrap())
        .unwrap();
    assert!(child.wait().unwrap().success());
}
