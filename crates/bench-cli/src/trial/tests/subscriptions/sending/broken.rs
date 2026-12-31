//! A reply can break off for good. The same request is sent again, as the user
//! has approved, and the worker never hears of it.
use super::*;
use CallOutcome::{Accepted, Broken, Refused, Uncertain, Unsent};

/// How long a call takes before its reply breaks off.
const BROKEN_MS: i64 = 300;

/// One letter for each request, with the first of its outcome.
fn outcome(letter: char) -> CallOutcome {
    match letter {
        'A' => Accepted,
        'B' => Broken,
        'N' => Unsent,
        'R' => Refused,
        _ => Uncertain,
    }
}

/// Sends exactly these outcomes, and notes each input, operation and time.
struct Script(&'static str, Vec<(String, String, i64)>);

impl Provider for Script {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        let letter = self.0.chars().nth(self.1.len()).expect("one request more");
        let sent = (input.into(), call.operation().hex(), boot_ms());
        self.1.push(sent);
        match outcome(letter) {
            Accepted => Outcome::Accepted {
                provider_key: call.operation(),
                units: None,
                reply: format!("about {input}"),
            },
            Broken => {
                sleep(Duration::from_millis(BROKEN_MS as u64));
                broke(None)
            }
            Refused => Outcome::Refused(Declined::Rate {
                retry_at_boot_ms: None,
            }),
            Unsent => Outcome::Unsent,
            Uncertain => unclear(),
        }
    }
}

fn broke(retry_at_boot_ms: Option<i64>) -> Outcome {
    Outcome::Broken { retry_at_boot_ms }
}

/// Each of its requests is different and has to get its own reply.
fn curious(times: u64) -> Fake {
    Fake::new(move |worker, _| {
        for id in 1..=times {
            let input = format!("question {id}");
            worker.send("infer", &json!({"id":id,"input":input}));
            let Some(line) = worker.line() else { return };
            assert!(line.contains(&format!("about {input}\"")), "{line}");
        }
        worker.answer();
    })
}

#[test]
fn a_request_is_sent_again_after_its_reply_broke_off() {
    use End::{Collected, Refused as Lost, Unsettled};
    let run = |(script, before, calls, asks, end): (&'static str, u64, u64, u64, End)| {
        let plan = plan(1800, calls);
        let fake = curious(asks);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        BROKEN.set(before);
        let mut provider = Script(script, vec![]);
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(turn, &broker, principal(), &mut provider, &never(), |_| ())
            .unwrap();
        assert_eq!(trial.report().end, end, "{script} {:?}", trial.report());
        let sent = provider.1;
        let expected: Vec<_> = script.chars().map(outcome).collect();
        assert_eq!(sent.len(), expected.len(), "{script}");
        assert_eq!(outcomes(&trial), expected, "{script}");
        let ids: BTreeSet<_> = sent.iter().map(|(_, id, _)| id).collect();
        assert_eq!(ids.len(), sent.len(), "{script}");
        let entries = broker.journal(None).unwrap();
        assert_eq!(entries.len(), sent.len(), "{script}");

        let (mut question, mut in_a_row, mut least) = (1, 0, 0);
        for (n, (input, id, at)) in sent.iter().enumerate() {
            assert_eq!(*input, format!("question {question}"), "{script}");
            let mut entries = entries.iter();
            let entry = entries.find(|entry| entry.operation.hex() == *id).unwrap();
            let open = entry.status == Status::Uncertain;
            assert_eq!(open, matches!(expected[n], Broken | Uncertain), "{script}");
            match expected[n] {
                Accepted => (question, in_a_row) = (question + 1, 0),
                Broken => {
                    let mut pause = BROKEN_MS;
                    if let Some((_, _, next)) = sent.get(n + 1) {
                        pause += [1000, 2000][in_a_row];
                        assert!(next - at >= pause, "{script} {n} {}", next - at);
                    }
                    least += pause as u64;
                    in_a_row += 1;
                }
                Unsent | Refused => least += 1000,
                Uncertain => (),
            }
        }
        let provider = trial.provider().unwrap();
        let waited = *provider.allowance_wait_ms.value().unwrap();
        assert!(waited >= least, "{script} {waited} {least}");
        let kept = script.ends_with("BBB");
        assert_eq!(provider.replies_kept_breaking(), kept, "{script}");
        let receipt = &runner.receipts().unwrap()[0];
        let activity = runner.activity(receipt).unwrap().unwrap();
        let spans = &activity.observed().get().unwrap().provider_limit;
        let recorded: u64 = spans.iter().map(|[from, to]| to - from).sum();
        assert_eq!(recorded, waited, "{script}");
        // There is no automatic repeat after any of these endings.
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1, "{script}");
        match end {
            Lost => check_grade(runner, &fake, &plan, "abandoned"),
            Unsettled => check_grade(runner, &fake, &plan, "uncertain"),
            _ => (),
        }
    };
    let cases = [
        // Exactly the calls of the plan, and the last one can break off as well.
        ("BABA", 0, 2, 2, Collected),
        ("BBABBA", 0, 2, 2, Collected),
        // A worker that never stops asking loses as before.
        ("BAA", 0, 2, 3, Lost),
        // The third in a row, or the tenth in all.
        ("BBB", 0, 2, 1, Unsettled),
        ("BAB", 8, 2, 2, Unsettled),
        ("BABA", 7, 2, 2, Collected),
        // Everything else keeps its own rule.
        ("RBRA", 0, 1, 1, Collected),
        ("BNA", 0, 1, 1, Collected),
        ("BU", 0, 2, 1, Unsettled),
    ];
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(move || run(case));
        }
    });
}

#[test]
fn a_provider_can_say_when_to_ask_again() {
    let plan = plan(1800, 1);
    let fake = asking(1);
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let (mut retry, mut asked) = (0, 0);
    let mut provider = Counting(vec![], |_: &Call<'_>| {
        if retry == 0 {
            retry = boot_ms() + 1600;
            return broke(Some(retry));
        }
        asked = boot_ms();
        reply(1)
    });
    let mut notices = Vec::new();
    let notice = |until| {
        // Nobody else uses this account window before.
        let peer = broker.reserve_subscription(terms, Id::of(b"peer"));
        assert_eq!(peer.err(), Some(Limit::Throttled(until)));
        notices.push(until);
    };
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner
        .run_subscription(turn, &broker, principal(), &mut provider, &never(), notice)
        .unwrap();
    assert_eq!(trial.report().end, End::Collected);
    assert_eq!(outcomes(&trial), [Broken, Accepted]);
    assert_eq!(notices, [retry]);
    assert!(asked >= retry, "{asked} {retry}");
}

#[test]
fn nothing_is_sent_again_after_a_cancellation_or_without_the_approval() {
    // The last one is cancelled during the call that breaks off, and it was
    // the last that may do so.
    for (cancelled, before) in [(true, 0), (false, 0), (true, 9)] {
        let plan = plan(1800, 3);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let cancel = never();
        BROKEN.set(before);
        let mut provider = Counting(vec![], |_: &Call<'_>| {
            cancel.store(before > 0, Ordering::Relaxed);
            broke(Some(boot_ms() + 20_000))
        });
        let stop = |_| match cancelled {
            true => cancel.store(true, Ordering::Relaxed),
            false => broker.withdraw_subscription(terms.plan).unwrap(),
        };
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(turn, &broker, principal(), &mut provider, &cancel, stop)
            .unwrap();
        let end = [End::Interrupted, End::Cancelled][usize::from(cancelled)];
        assert_eq!(trial.report().end, end);
        assert!(trial.report().duration_ms < Some(10_000));
        let detail = trial.report().detail.as_deref();
        assert_eq!(
            detail,
            Some(["Revoked", "cancelled"][usize::from(cancelled)])
        );
        assert_eq!(provider.0.len(), 1);
        assert_eq!(outcomes(&trial), [Broken]);
        check_grade(runner, &fake, &plan, "uncertain");
    }
}

#[test]
fn without_time_for_another_request_a_broken_reply_is_no_loss() {
    const HOUR: i64 = 3_600_000;
    // What the first call does, whether somebody hears of a pause, and what a
    // second call gets.
    let run = |name: &str| {
        let plan = plan(3, 3);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut calls = 0;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            calls += 1;
            match (name, calls) {
                ("after the deadline", 1) => {
                    sending_ends(call);
                    broke(None)
                }
                ("before the pause ends", 1) => broke(Some(boot_ms() + HOUR)),
                ("waking up too late", 1) => broke(Some(boot_ms() + 1000)),
                ("without a connection", 1) => broke(None),
                ("without a connection", 2) => {
                    sending_ends(call);
                    Outcome::Unsent
                }
                _ => panic!("{name}: sent again"),
            }
        });
        let mut notices = 0;
        let notice = |_| {
            notices += 1;
            sleep(Duration::from_secs(3));
        };
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(turn, &broker, principal(), &mut provider, &never(), notice)
            .unwrap();
        assert_eq!(notices, usize::from(name == "waking up too late"), "{name}");
        let report = trial.report();
        assert_eq!(report.end, End::Unsettled, "{name} {report:?}");
        let detail = report.detail.as_deref().unwrap();
        assert!(detail.starts_with("The last reply broke off"), "{detail}");
        let expected = [Broken, Unsent];
        assert_eq!(outcomes(&trial), expected[..provider.0.len()], "{name}");
        let provider = trial.provider().unwrap();
        assert!(!provider.replies_kept_breaking(), "{name}");
        assert_eq!(provider.provider_limit, None, "{name}");
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1, "{name}");
        check_grade(runner, &fake, &plan, "uncertain");
    };
    std::thread::scope(|scope| {
        for name in [
            "after the deadline",
            "before the pause ends",
            "waking up too late",
            "without a connection",
        ] {
            scope.spawn(move || run(name));
        }
    });
}

/// The wait before it was not the worker's fault, as after a refusal.
#[test]
fn a_model_can_still_be_too_slow_after_a_broken_reply() {
    tests::check_end(End::Timeout, "too slow", || {
        let plan = plan(3, 3);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut calls = 0;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            calls += 1;
            if calls == 1 {
                return broke(None);
            }
            sending_ends(call);
            Outcome::Late { answering: true }
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &never());
        assert_eq!(outcomes(&trial), [Broken, Uncertain]);
        if trial.report().end == End::Timeout {
            check_grade(runner, &fake, &plan, "infra");
        }
        trial
    });
}
