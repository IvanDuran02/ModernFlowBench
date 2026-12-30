//! What is recorded about the calls of an installed program, and about it.
use super::{
    installed::{answer, ask},
    *,
};
use modernflowbench_core::suite::ObservedControls;
use tests::installed::{pinned, start as start_installed};

const PROGRAM: &str = "/usr/bin/true";

/// A program that asks until nobody replies, at most this often.
fn asks(most: u64) -> Fake {
    Fake::new(move |worker, _| {
        for id in 1..=most {
            worker.write(ask(&worker.session, "low", id, "text").as_bytes());
            if worker.line().is_none() {
                return;
            }
        }
        worker.write(answer(&worker.session, 200).as_bytes());
    })
}

fn begin<'p>(fake: &Fake, plan: &'p Locked) -> (Runner<'p>, Scratch, Broker, Subscription) {
    *fake.0.exit.lock().unwrap() = (None, Some(0));
    let agent = Installed::labelled(Path::new(PROGRAM), plan.expected(), None).unwrap();
    signed_in(start_installed(fake, plan, agent, quota(plan)))
}

/// A reply that names its model and these numbers of tokens.
fn reports(input: u64, output: u64) -> String {
    json!({"model":"a-name","choices":[{"message":{"content":"text"},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":input,"prompt_cache_hit_tokens":1,"completion_tokens":output,
                 "completion_tokens_details":{"reasoning_tokens":0}}})
    .to_string()
}

fn known(plan: &Locked, effort: Option<&str>) -> ObservedControls {
    let terms = plan.subscription().unwrap();
    let effort = effort.map(|name| Measure::known(name.to_owned().try_into().unwrap()));
    ObservedControls {
        harness_build_digest: Measure::known(terms.harness_build_digest.clone()),
        settings_digest: Measure::known(terms.settings_digest.clone()),
        effort: effort.unwrap_or(Measure::unknown(Missing::Missing)),
        ..Default::default()
    }
}

fn sums(trial: &Trial) -> Value {
    let record: Value =
        serde_json::from_slice(trial.objects().get(trial.attempt()).unwrap()).unwrap();
    let keys = ["input", "cached_input", "output", "reasoning"];
    json!(keys.map(|key| brief(&record["usage"][format!("{key}_tokens")])))
}

#[test]
fn only_what_a_provider_reports_for_accepted_calls_is_counted() {
    use CallOutcome::{Accepted as A, Refused as R, Uncertain as U};
    let plan = pinned(Path::new(PROGRAM));
    let nothing = json!(["missing", "missing", "missing", "missing", "missing"]);
    let no_work = json!([
        "not_applicable",
        "not_applicable",
        "not_applicable",
        "not_applicable",
        "not_applicable"
    ]);
    let first = json!(["a-name", 9, 1, 3, 0]);
    let second = json!(["a-name", 20, 1, 5, 0]);
    let marked = reports(20, 5).replace(r#""text""#, &json!(canary()).to_string());
    let bare = r#"{"choices":[{"message":{},"finish_reason":"stop"}]}"#;
    let huge = reports((1 << 53) - 1, 5);
    let refusal = |text: String| (pause().0, text);
    let lost = (Simulated::Lost { units: 4 }, reports(20, 5));
    for (name, replies, end, calls, total) in [
        (
            "refused and repeated after a wait",
            vec![
                (accepted(1).0, reports(9, 3)),
                refusal(reports(7, 7)),
                (accepted(2).0, reports(20, 5)),
            ],
            End::Collected,
            vec![(A, &first), (R, &no_work), (A, &second)],
            json!([29, 2, 8, 0]),
        ),
        (
            "a lost reply",
            vec![(accepted(1).0, reports(9, 3)), lost],
            End::Unsettled,
            vec![(A, &first), (U, &nothing)],
            json!(["partial", "partial", "partial", "partial"]),
        ),
        (
            "without numbers",
            vec![
                (accepted(1).0, bare.into()),
                (accepted(2).0, reports(20, 5)),
            ],
            End::Collected,
            vec![(A, &nothing), (A, &second)],
            json!(["partial", "partial", "partial", "partial"]),
        ),
        (
            "a reply that nobody can use",
            vec![(accepted(1).0, "{".into())],
            End::Interrupted,
            vec![(A, &nothing)],
            json!(["missing", "missing", "missing", "missing"]),
        ),
        (
            "a reply that the program must not see",
            vec![(accepted(1).0, reports(9, 3)), (accepted(2).0, marked)],
            End::Interrupted,
            vec![(A, &first), (A, &second)],
            json!([29, 2, 8, 0]),
        ),
        (
            "numbers that no record could add",
            vec![(accepted(1).0, huge.clone()), (accepted(2).0, huge)],
            End::Collected,
            vec![(A, &json!(["a-name", "disputed", 1, 5, 0])); 2],
            json!(["disputed", 2, 10, 0]),
        ),
    ] {
        // The program never hears of a refusal.
        let requests = calls.iter().filter(|(outcome, _)| *outcome != R).count();
        let fake = asks(requests as u64);
        let (mut runner, _dir, broker, _) = begin(&fake, &plan);
        let mut replies = replies.into_iter();
        let trial = next(&mut runner, &broker, |_| replies.next().unwrap()).unwrap();
        assert_eq!(trial.report().end, end, "{name} {:?}", trial.report());
        let receipt = runner.receipts().unwrap().remove(0);
        let again = runner.trial(&receipt).unwrap();
        drop(runner);
        // Reading needs neither the program nor its settings.
        let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
        assert!(grades.activity(&receipt).is_ok(), "{name}");
        for trial in [&trial, &again] {
            let provider = trial.provider().unwrap();
            let seen: Vec<_> = provider
                .calls
                .iter()
                .map(|c| (c.outcome, told(c)))
                .collect();
            let calls: Vec<_> = calls
                .iter()
                .map(|(o, told)| (*o, (*told).clone()))
                .collect();
            assert_eq!(seen, calls, "{name}");
            assert_eq!(sums(trial), total, "{name}");
            assert_eq!(provider.observed, known(&plan, Some("low")), "{name}");
        }
    }
}

#[test]
fn a_repeat_after_a_limit_records_its_own_calls() {
    let plan = pinned(Path::new(PROGRAM));
    let (mut runner, _dir, broker, terms) = begin(&asks(2), &plan);
    let mut replies = [limited(), (accepted(1).0, reports(9, 3)), limited()].into_iter();
    let trial = next(&mut runner, &broker, |_| replies.next().unwrap()).unwrap();
    // No provider has accepted a request with this effort yet.
    let provider = trial.provider().unwrap();
    assert_eq!(provider.provider_limit, Some(ProviderLimit::Allowance));
    assert_eq!(provider.observed, known(&plan, None));
    assert_eq!(sums(&trial), json!([0, 0, 0, 0]));

    broker.sign_out().unwrap();
    broker.sign_in(login(terms, b"two")).unwrap();
    let trial = next(&mut runner, &broker, |_| replies.next().unwrap()).unwrap();
    let provider = trial.provider().unwrap();
    assert!(provider.retry_of.is_some());
    assert_eq!(provider.observed, known(&plan, Some("low")));
    assert_eq!(sums(&trial), json!([9, 1, 3, 0]));
}

#[test]
fn a_cancelled_call_still_counts_what_the_provider_did() {
    let plan = pinned(Path::new(PROGRAM));
    let (mut runner, _dir, broker, _) = begin(&asks(1), &plan);
    let cancel = Arc::new(never());
    let signal = cancel.clone();
    broker::tests::concurrent::before_reply(&broker, move || signal.store(true, Ordering::Relaxed));
    let turn = runner.turn().unwrap().unwrap();
    let mut script = |_: &str| (accepted(1).0, reports(9, 3));
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut script,
            &cancel,
            |_| panic!(),
        )
        .unwrap();
    assert_eq!(trial.report().end, End::Cancelled);
    assert_eq!(sums(&trial), json!([9, 1, 3, 0]));
}

#[test]
fn a_call_still_counts_if_the_approval_ends_during_the_reply() {
    let plan = pinned(Path::new(PROGRAM));
    for signed_out in [false, true] {
        let fake = Fake::new(|worker, _| {
            worker.write(ask(&worker.session, "low", 1, "text").as_bytes());
            assert_eq!(worker.line(), None);
        });
        let (mut runner, _dir, broker, terms) = begin(&fake, &plan);
        let trial = next(&mut runner, &broker, |_| {
            match signed_out {
                true => broker.sign_out(),
                false => broker.withdraw_subscription(terms.plan),
            }
            .unwrap();
            (accepted(1).0, reports(9, 3))
        })
        .unwrap();
        assert_eq!(trial.report().end, End::Interrupted, "{:?}", trial.report());
        let calls = &trial.provider().unwrap().calls;
        let told: Vec<_> = calls.iter().map(|c| (c.outcome, told(c))).collect();
        let expected = json!(["a-name", 9, 1, 3, 0]);
        assert_eq!(told, [(CallOutcome::Accepted, expected)]);
        assert_eq!(sums(&trial), json!([9, 1, 3, 0]));
    }
}

#[test]
fn a_call_paid_outside_the_subscription_is_counted_and_ends_everything() {
    use broker::{Call, Outcome};
    struct Mixed(u64, u64);
    impl Provider for Mixed {
        fn send(&mut self, _: &str, _: &Call<'_>) -> Outcome {
            self.0 += 1;
            if self.0 == 1 {
                return Outcome::Accepted {
                    provider_key: Id::of(b"first"),
                    units: Some(1_234_567),
                    reply: reports(9, 3),
                };
            }
            Outcome::Billed {
                provider_key: Id::of(b"second"),
                usd_micros: self.1,
                reply: reports(20, 5),
            }
        }
    }
    let plan = pinned(Path::new(PROGRAM));
    // Some billing sources cost nothing. They are still not the subscription.
    for price in [0, 7] {
        // The program gets no second reply.
        let fake = asks(2);
        let (mut runner, _dir, broker, _) = begin(&fake, &plan);
        let mut provider = Mixed(0, price);
        let mut ask = |runner: &mut Runner<'_>| {
            let turn = runner.turn().unwrap().unwrap();
            let wait = |_| panic!();
            runner.run_subscription(turn, &broker, principal(), &mut provider, &never(), wait)
        };
        let trial = ask(&mut runner).unwrap();
        let calls = &trial.provider().unwrap().calls;
        let told: Vec<_> = calls
            .iter()
            .map(|call| (call.outcome, told(call), brief(&json!(call.quota_units))))
            .collect();
        let accepted = CallOutcome::Accepted;
        let first = (accepted, json!(["a-name", 9, 1, 3, 0]), json!(1_234_567));
        let second = (accepted, json!(["a-name", 20, 1, 5, 0]), json!("disputed"));
        assert_eq!(told, [first, second]);
        assert_eq!(sums(&trial), json!([29, 2, 8, 0]));
        assert_eq!(trial.report().end, End::Interrupted);
        assert_eq!(trial.report().answer, None);
        let detail = trial.report().detail.clone().unwrap();
        assert!(detail.contains("outside the subscription"));
        // Nobody uses this account again, and the user hears why.
        let refused = ask(&mut runner).err();
        let reason = Limit::Quarantined;
        let message = detail;
        assert_eq!(refused, Some(Error::Provider { reason, message }));
        assert_eq!((provider.0, broker.calls()), (2, Ok(2)));
        check_grade(runner, &fake, &plan, "uncertain");
    }
}

#[test]
fn a_program_that_nobody_checked_after_its_stop_was_not_observed() {
    let plan = pinned(Path::new(PROGRAM));
    let nothing = ObservedControls::default();
    let reply = || (accepted(1).0, reports(9, 3));
    // Its coordinator is lost after the call.
    let fake = asks(1);
    let (mut runner, _dir, broker, _) = begin(&fake, &plan);
    runner.crash = Some("stopped");
    assert!(next(&mut runner, &broker, |_| reply()).is_err());
    runner.crash = None;
    runner.turn().unwrap();
    let receipt = runner.receipts().unwrap().remove(0);
    let trial = runner.trial(&receipt).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    assert_eq!(trial.provider().unwrap().observed, nothing);
    assert_eq!(sums(&trial), json!([9, 1, 3, 0]));

    // Its files are others by then.
    let scratch = Scratch::new();
    let path = scratch.0.join("program");
    tests::installed::executable(&path, b"program");
    let plan = pinned(&path);
    let fake = asks(1);
    *fake.0.exit.lock().unwrap() = (None, Some(0));
    let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
    let runner = start_installed(&fake, &plan, agent, quota(&plan));
    let (mut runner, _dir, broker, _) = signed_in(runner);
    // The run has its own copy of the program.
    let copy = PathBuf::from(&runner.extra.arguments()[1][1]);
    let change = move || tests::prepared::rewrite(&copy, b"another");
    *fake.0.stopping.lock().unwrap() = Some(Box::new(change));
    let trial = next(&mut runner, &broker, |_| reply()).unwrap();
    assert_eq!(trial.report().detail.as_deref(), Some(harness::CHANGED));
    assert_eq!(trial.provider().unwrap().observed, nothing);
    assert_eq!(sums(&trial), json!([9, 1, 3, 0]));

    // A script has settings of its own, and nobody reads its replies.
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| {
        worker.ask(1);
        worker.answer();
    });
    let (mut runner, _dir, broker, _) = super::start(&fake, &plan);
    let trial = next(&mut runner, &broker, |_| reply()).unwrap();
    assert_eq!(trial.provider().unwrap().observed, nothing);
    assert_eq!(sums(&trial), json!(vec!["unsupported"; 4]));
}

type Change<'a> = &'a dyn Fn(&mut ObservedControls);

#[test]
fn stored_evidence_names_no_other_program_or_effort() {
    let plan = pinned(Path::new(PROGRAM));
    let (mut runner, _dir, broker, _) = begin(&asks(2), &plan);
    let mut replies = [(accepted(1).0, reports(9, 3)), limited()].into_iter();
    let trial = next(&mut runner, &broker, |_| replies.next().unwrap()).unwrap();
    let id = |name: &str| Measure::known(name.to_owned().try_into().unwrap());
    let other = || Measure::known(Sha::try_from("e".repeat(64)).unwrap());
    let cases: [(&str, bool, Change<'_>); 10] = [
        ("what is known", true, &|_| ()),
        ("nothing", true, &|o| *o = Default::default()),
        ("another program", false, &|o| {
            o.harness_build_digest = other()
        }),
        ("other settings", false, &|o| o.settings_digest = other()),
        ("no settings", false, &|o| {
            o.settings_digest = Measure::unknown(Missing::Unsupported);
        }),
        ("another effort", false, &|o| o.effort = id("high")),
        ("no effort", false, &|o| {
            o.effort = Measure::unknown(Missing::Missing);
        }),
        ("a model", false, &|o| o.model_id = id("gpt-5")),
        ("a release", false, &|o| o.model_release = id("gpt-5")),
        ("only an effort", false, &|o| {
            *o = Default::default();
            o.effort = id("low");
        }),
    ];
    for (name, fits, change) in cases {
        // The same run and the same rows, with other evidence.
        let fake = asks(0);
        let (runner, ..) = begin(&fake, &plan);
        let mut db = runner.database().unwrap();
        let mut turn = runner.turn().unwrap().unwrap();
        let (report, mut provider) = (trial.report(), trial.provider().unwrap().clone());
        turn.attempt = report.attempt.clone();
        journal::provider::lease(&db, &turn, "boot", &provider.window_digest).unwrap();
        journal::launch(&db, &turn.attempt).unwrap();
        for call in &provider.calls {
            journal::operation(&db, &turn.attempt, &call.operation).unwrap();
            journal::provider::call(&db, call).unwrap();
        }
        change(&mut provider.observed);
        let run = &runner.run;
        let trial = run.record_subscription(&plan, report.clone(), None, provider);
        journal::finish(&mut db, &trial.unwrap(), None, Some(5)).unwrap();
        let receipt = runner.receipts().unwrap().remove(0);
        let mismatch = (!fits).then(|| Error::from(Refusal::Mismatch));
        assert_eq!(runner.trial(&receipt).err(), mismatch, "{name}");
        assert_eq!(runner.turn().err(), mismatch, "{name}");
        drop(runner);
        let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
        let read = grades.activity(&receipt).err();
        assert_eq!(read == mismatch, !fits, "{name}: {read:?}");
    }
}
