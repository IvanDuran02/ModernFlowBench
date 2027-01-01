//! Long tasks in a small window, so that OpenCode has to summarize the
//! conversation. The script says honestly how much of the window is used.
use super::*;
use crate::trial::tests::subscriptions::{accepted, next, quota, signed_in};

const SMALL: Window = Window {
    context: 40_000,
    output: 8_000,
};

/// With a subscription for OpenCode in this window.
fn long_plan(window: Window, seconds: u64, calls: u64) -> Locked {
    tests::plan(MODEL, |fixture, request| {
        tests::portable(fixture);
        let expected = request.expected.clone();
        *request = subscription_request();
        request.config.timeout_seconds = seconds;
        let agent = holding(&expected, MODEL, window);
        let terms = request.config.subscription.as_mut().unwrap();
        terms.settings_digest = agent.settings_digest().clone();
        terms.harness_build_digest = agent.build_digest().clone();
        terms.calls_per_attempt = calls;
        request.expected = expected;
    })
}

/// The first trial of this plan with every request that left it.
fn long(
    plan: &Locked,
    window: Window,
    change: &dyn Fn(&str) -> String,
    reply: &mut dyn FnMut(&Value) -> Value,
) -> (Trial, Vec<Value>, Activity) {
    let scratch = Scratch::new();
    let program = holding(plan.expected(), MODEL, window);
    let relay = change(std::str::from_utf8(&program.relay()).unwrap());
    let worker = (relay.as_bytes(), Some(program));
    let (host, stamp, none) = (Box::new(Systemd), setup().stamp, Installation::default());
    let (dir, limits) = (scratch.0.join("run"), room(quota(plan)));
    let runner = Runner::create_worker(host, &dir, plan, stamp, worker, none, limits).unwrap();
    let (mut runner, _ledger, broker, _) = signed_in(runner);
    let mut seen = Vec::new();
    let trial = next(&mut runner, &broker, |input| {
        let request = serde_json::from_str(input).unwrap();
        let choice = reply(&request);
        seen.push(request);
        let (used, number) = (input.len() / 4, u8::try_from(seen.len()).unwrap());
        let usage = json!({"prompt_tokens":used,"completion_tokens":50,"total_tokens":used + 50});
        let text = json!({"choices":[choice],"usage":usage}).to_string();
        (accepted(number).0, text)
    });
    let activity = runner.activity(&runner.receipts().unwrap()[0]);
    (trial.unwrap(), seen, activity.unwrap().unwrap())
}

fn last(request: &Value) -> &str {
    let messages = request["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let text = last["content"].as_str().unwrap();
    if last["role"] == "user" { text } else { "" }
}

/// Without the texts that the coordinator knows.
fn asks(request: &Value) -> bool {
    let words = [
        "structured summary",
        "consolidated summary",
        "summary template",
    ];
    words.iter().any(|words| last(request).contains(words))
}

fn output(request: &Value) -> u64 {
    request["max_tokens"].as_u64().unwrap()
}

/// About 5,000 tokens.
fn filler() -> Value {
    shell("head -c 20000 /dev/zero | tr '\\0' a")
}

/// About 50,000 tokens of code, as much as OpenCode takes from four commands.
fn code() -> Value {
    let line = r#"    let total = rates.get("standard").unwrap_or(&0) + 1;"#;
    let command = json!({"command":format!("yes '{line}' | head -c 48000")});
    let call = ("shell", command);
    calls(&[call.clone(), call.clone(), call.clone(), call])
}

/// A model that works for this many steps and then answers. Its summaries have
/// the headings that the first request asks for.
struct Worker {
    steps: usize,
    headings: Vec<String>,
    /// Summaries that it does not manage.
    bad: usize,
    /// Its summaries stop at the token limit.
    cut: bool,
    /// The model is not done with a summary before this has passed.
    slow: Duration,
}

impl Worker {
    fn new(steps: usize) -> Self {
        Self {
            steps,
            headings: vec![],
            bad: 0,
            cut: false,
            slow: Duration::ZERO,
        }
    }

    fn summary(&mut self, request: &Value) -> Value {
        sleep(self.slow);
        if self.headings.is_empty() {
            let lines = last(request).lines().filter(|line| line.starts_with('#'));
            self.headings = lines.map(str::to_owned).collect();
        }
        if self.bad > 0 {
            self.bad -= 1;
            return says("I cannot.");
        }
        let parts = self.headings.iter();
        let parts: Vec<_> = parts.map(|line| format!("{line}\n- a fact")).collect();
        let mut summary = says(&parts.join("\n\n"));
        if self.cut {
            summary["finish_reason"] = json!("length");
        }
        summary
    }

    fn reply(&mut self, request: &Value) -> Value {
        if asks(request) {
            return self.summary(request);
        }
        if self.steps == 0 {
            return says("done");
        }
        self.steps -= 1;
        filler()
    }
}

fn marks(trial: &Trial) -> Vec<bool> {
    let calls = trial.provider().unwrap().calls.iter();
    calls.map(|call| call.summary.unwrap()).collect()
}

/// Work before, between and after two summaries. A check that started before
/// the first one ends after it.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_goes_on_after_it_summarized_a_long_conversation() {
    let plan = long_plan(SMALL, 120, 40);
    let body = "import os\n        while not os.path.exists('/work/go'): time.sleep(0.05)";
    let go = shell("touch go; echo 'UPTO(30, \"15\")' >> src/rates.def");
    let mut start = vec![
        calls(&[("shell", json!({"command":CHECK,"timeout":200}))]),
        tests(body),
    ];
    let (mut worker, mut summaries) = (Worker::new(usize::MAX), 0);
    let mut waits = false;
    let same = str::to_owned;
    let (trial, seen, activity) = long(&plan, SMALL, &same, &mut |request| {
        if asks(request) {
            summaries += 1;
            waits = summaries == 1;
            return worker.summary(request);
        }
        if let Some(first) = start.pop() {
            return first;
        }
        if std::mem::take(&mut waits) {
            return go.clone();
        }
        if summaries == 2 {
            return says("done");
        }
        worker.reply(request)
    });
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(report.answer.as_deref(), Some("done"));
    let edit = trial.edit().unwrap().patch();
    let paths: Vec<_> = edit.paths().collect();
    assert!(paths.contains(&"src/rates.def"), "{paths:?}");

    let asked: Vec<_> = seen.iter().map(asks).collect();
    println!("{:?}", seen.iter().map(output).collect::<Vec<_>>());
    println!("{asked:?}");
    assert_eq!(marks(&trial), asked);
    assert_eq!(asked.iter().filter(|asked| **asked).count(), 2);
    let texts = seen.iter().filter(|request| asks(request)).map(last);
    for (text, start) in texts.zip(SUMMARY) {
        assert!(text.starts_with(start), "{text}");
    }
    for (n, request) in seen.iter().enumerate() {
        // Together with the answer everything fits into the window.
        let used = request.to_string().len() as u64 / 4;
        assert!(used + output(request) <= 40_000, "{n}: {used}");
        assert!((1..=8_000).contains(&output(request)));
        if n > 0 && asked[n - 1] {
            assert!(last(request).starts_with("<conversation-checkpoint>"));
            assert_eq!(request["tools"], seen[0]["tools"]);
        }
    }
    // The record of the tools does not depend on the conversation.
    let summary = activity.summary();
    println!("{}", json!(summary));
    assert_eq!(activity.missing_end_from_ms(), None);
    let commands = activity.commands().unwrap().len();
    let ordinary = asked.iter().filter(|asked| !**asked).count();
    assert!((ordinary - 2..ordinary).contains(&commands), "{commands}");
    let checks = summary.checks.get().unwrap();
    let passed = usize::from(kernel_tells());
    assert_eq!((checks.passed, checks.failed), (passed, 0));
}

/// Nobody has to look for a fault of the coordinator. The arm has failed.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_gives_up_after_two_summaries_that_it_cannot_use() {
    let plan = long_plan(SMALL, 120, 40);
    for (bad, cut, end) in [
        (1, false, End::Collected),
        (2, false, End::Exited),
        (0, true, End::Exited),
    ] {
        let mut worker = Worker::new(5);
        (worker.bad, worker.cut) = (bad, cut);
        let same = str::to_owned;
        let (trial, seen, _) = long(&plan, SMALL, &same, &mut |request| worker.reply(request));
        let report = trial.report();
        assert_eq!(report.end, end, "{report:?}");
        let asked: Vec<_> = seen.iter().map(asks).collect();
        println!("{asked:?}");
        assert_eq!(marks(&trial), asked);
        let first = asked.iter().position(|asked| *asked).unwrap();
        assert!(last(&seen[first]).starts_with(SUMMARY[0]));
        if !cut {
            assert!(last(&seen[first + 1]).starts_with(SUMMARY[2]));
        }
        if bad == 1 {
            assert_eq!(report.answer.as_deref(), Some("done"));
            assert!(seen.len() > first + 2);
            continue;
        }
        assert_eq!(seen.len(), first + bad.max(1));
        assert_eq!((report.exit_code, &report.answer), (Some(1), &None));
        let detail = "no answer after a summary of the conversation";
        assert_eq!(report.detail.as_deref(), Some(detail));
        assert!(trial.edit().is_none());
    }
}

/// A summary is a call like any other, for the cap and for the time.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_gets_no_call_and_no_time_for_a_summary() {
    let same = str::to_owned;
    let work = |plan: &Locked, slow: u64| {
        let mut worker = Worker::new(5);
        worker.slow = Duration::from_secs(slow);
        long(plan, SMALL, &same, &mut |request| worker.reply(request))
    };
    let (_, seen, _) = work(&long_plan(SMALL, 120, 40), 0);
    let before = seen.iter().position(asks).unwrap();
    for calls in [before, before + 1] {
        let (trial, seen, _) = work(&long_plan(SMALL, 120, calls as u64), 0);
        let report = trial.report();
        let found = (report.end, report.detail.as_deref());
        assert_eq!(found, (End::Refused, Some("too many requests")));
        assert_eq!(seen.len(), calls);
        assert_eq!(seen.iter().any(asks), calls > before);
    }
    let (trial, seen, _) = work(&long_plan(SMALL, 12, 40), 13);
    let report = trial.report();
    let found = (report.end, report.detail.as_deref());
    assert_eq!(found, (End::Timeout, Some("no answer in time")));
    assert!(asks(seen.last().unwrap()));
    assert_eq!(seen.len(), before + 1);
}

/// The most that OpenCode sends before a summary has to fit into one request.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_summarizes_in_a_wide_window_before_a_request_is_too_long() {
    let wide = Window {
        context: 1_000_000,
        output: 32_000,
    };
    let mut worker = Worker::new(0);
    let (same, mut summaries) = (str::to_owned, 0);
    let plan = long_plan(wide, 240, 40);
    let (trial, seen, _) = long(&plan, wide, &same, &mut |request| {
        if asks(request) {
            summaries += 1;
            return worker.summary(request);
        }
        if summaries > 0 { says("done") } else { code() }
    });
    let report = trial.report();
    let sizes: Vec<_> = seen.iter().map(|r| r.to_string().len()).collect();
    println!("{:?} ms, {sizes:?}", report.duration_ms);
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(report.answer.as_deref(), Some("done"));
    let asked = marks(&trial);
    assert_eq!(asked.iter().position(|asked| *asked), Some(asked.len() - 2));
    // It starts at 850,000 of the tokens that the script counts.
    let before = sizes[sizes.len() - 3];
    assert!((3_100_000..3_400_000).contains(&before), "{before}");
    // The relay keeps the end of a request that is too long. All that is new in
    // the first one after a summary is in there, because it is far from that.
    assert!(sizes[sizes.len() - 1] < 200_000, "{sizes:?}");
}

/// One window where the share decides when it starts, one where the least room
/// decides, and one that is too small for the least room.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_summarizes_when_it_would_by_itself() {
    let wide = Window {
        context: 120_000,
        output: 8_000,
    };
    let given = "    config[\"instructions\"] = list(names)[:1]\n";
    let own = format!("    config[\"compaction\"] = dict(auto=True, background=False)\n{given}");
    let tiny = Window {
        context: 24_000,
        output: 4_000,
    };
    for (window, steps) in [(SMALL, 7), (wide, 23), (tiny, 10)] {
        let plan = long_plan(window, 180, 40);
        let shape = |change: &dyn Fn(&str) -> String| {
            let mut worker = Worker::new(steps);
            let (trial, seen, _) = long(&plan, window, change, &mut |r| worker.reply(r));
            let report = trial.report();
            assert_eq!(report.end, End::Collected, "{report:?}");
            assert!(seen.iter().any(asks), "{} requests", seen.len());
            let size = |request: &Value| request.to_string().len() / 400;
            let shape = seen.iter().map(|r| (asks(r), output(r), size(r)));
            shape.collect::<Vec<_>>()
        };
        let ours = shape(&str::to_owned);
        println!("{ours:?}");
        let theirs = shape(&|relay| {
            assert_eq!(relay.matches(given).count(), 1);
            relay.replace(given, &own)
        });
        assert_eq!(ours, theirs);
    }
}
