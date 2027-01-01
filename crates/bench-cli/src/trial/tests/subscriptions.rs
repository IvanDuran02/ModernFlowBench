//! A real, private broker and run journal with a thread in place of a sandbox.
mod installed;
mod limits;
mod sending;
mod summaries;
mod usage;
use super::*;
use broker::{Error as Limit, Refusal as Declined, Subscription};
use modernflowbench_core::suite::{CallOutcome, Measure, Missing, ProviderCall, ProviderLimit};

pub(in crate::trial) fn principal() -> Id {
    Id::of(b"reviewer")
}
pub(in crate::trial) fn canary() -> String {
    Fixture::load().case("zero", "oracle")["canary"]
        .as_str()
        .unwrap()
        .to_owned()
}
pub(in crate::trial) fn login(plan: Subscription, window: &[u8]) -> Session {
    Session {
        route: plan.route,
        window: Id::of(window),
        expires_boot_ms: boot_ms() + 3_000_000,
        proof: None,
        guaranteed_through_ms: 0,
    }
}
fn start<'p>(fake: &Fake, plan: &'p Locked) -> (Runner<'p>, Scratch, Broker, Subscription) {
    // A worker blocked on inference normally has to be stopped. Only a
    // worker that ends on its own supplies an exit status to the sandbox.
    *fake.0.exit.lock().unwrap() = (None, Some(0));
    signed_in(fake.create_with(plan, WORKER, quota(plan)).unwrap())
}
pub(in crate::trial) fn quota(plan: &Locked) -> Limits {
    let mut limits = setup().limits;
    limits.inference = Some(Quota::calls(plan.subscription().unwrap().calls_per_attempt));
    limits
}
pub(in crate::trial) fn signed_in(
    runner: Runner<'_>,
) -> (Runner<'_>, Scratch, Broker, Subscription) {
    let terms = runner.subscription(principal()).unwrap();
    let dir = Scratch::new();
    let broker = Broker::create(&dir.0, Id::of(b"runner")).unwrap();
    broker.sign_in(login(terms, b"one")).unwrap();
    broker
        .approve_subscription(terms, true, true, true)
        .unwrap();
    (runner, dir, broker, terms)
}
pub(in crate::trial) fn limited() -> (Simulated, String) {
    (
        Simulated::Refused(Declined::Allowance {
            reset_boot_ms: Some(boot_ms() + 60_000),
        }),
        String::new(),
    )
}
pub(in crate::trial) fn pause() -> (Simulated, String) {
    (
        Simulated::Refused(Declined::Rate {
            retry_at_boot_ms: None,
        }),
        String::new(),
    )
}
pub(in crate::trial) fn accepted(n: u8) -> (Simulated, String) {
    (
        Simulated::Demand {
            provider_key: Id::of(&[n]),
            units: 300,
        },
        "answer".into(),
    )
}
/// A measurement as its value, or else as the reason.
pub(in crate::trial) fn brief(measure: &Value) -> Value {
    let reason = &measure["reason"];
    let known = reason.is_null();
    if known { &measure["value"] } else { reason }.clone()
}
/// Model, input, cached input, output and reasoning.
pub(in crate::trial) fn told(call: &ProviderCall) -> Value {
    json!([
        brief(&json!(call.model)),
        brief(&json!(call.input_tokens)),
        brief(&json!(call.cached_input_tokens)),
        brief(&json!(call.output_tokens)),
        brief(&json!(call.reasoning_tokens)),
    ])
}
pub(in crate::trial) fn next(
    runner: &mut Runner<'_>,
    broker: &Broker,
    mut script: impl FnMut(&str) -> (Simulated, String),
) -> Result<Trial> {
    let turn = runner.turn()?.unwrap();
    runner.run_subscription(turn, broker, principal(), &mut script, &never(), |_| {})
}

#[test]
fn allowance_reset_keeps_the_plan_both_attempts_and_one_grade() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| {
        if worker.ask(1).is_some() {
            assert!(worker.ask(2).is_some());
            worker.answer();
        }
    });
    let (mut runner, dir, broker, terms) = start(&fake, &plan);
    assert_eq!(terms.calls_per_attempt, 3);
    assert_eq!(terms.broken_per_attempt, 10);
    // Two attempts at each place, with three calls and ten broken replies.
    assert_eq!(terms.plan_calls, 26 * plan.schedule().len() as i64);
    assert_eq!(terms.timeout_seconds, plan.timeout_seconds());
    assert_eq!(terms.route.account, Id::of(b"account"));
    assert_eq!(terms.route.provider, Id::of(b"provider"));
    assert_eq!(terms.route.harness_build, Id::of(WORKER));
    assert_eq!(terms.route.destination, Id::of(b"destination"));
    assert_eq!(
        terms.route.model_controls,
        Id::bind((
            "subscription-controls-1",
            plan.expected(),
            Id::of(b"settings").hex(),
            "none"
        ))
    );
    let stale = runner.turn().unwrap().unwrap();
    let first = next(&mut runner, &broker, |_| limited()).unwrap();
    assert_eq!(first.report().end, End::Interrupted);
    let detail = first.report().detail.as_ref().unwrap();
    assert!(detail.contains("Subscription allowance used up"));
    assert!(detail.contains("same account"));
    assert!(detail.contains("Reset expected"));
    let initial = first.provider().unwrap();
    assert_eq!(initial.provider_limit, Some(ProviderLimit::Allowance));
    assert_eq!(initial.calls[0].outcome, CallOutcome::Refused);
    assert_eq!(initial.gap_ms, Measure::unknown(Missing::NotApplicable));
    assert_eq!(
        runner
            .run_subscription(
                stale,
                &broker,
                principal(),
                &mut |_: &str| panic!(),
                &never(),
                |_| {}
            )
            .err(),
        Some(Error::Stale)
    );
    let error = next(&mut runner, &broker, |_| panic!()).err().unwrap();
    assert!(
        matches!(error,Error::Provider{reason:Limit::Allowance(Some(_)),message} if message.contains("Remaining places"))
    );
    assert_eq!(runner.receipts().unwrap().len(), 1);
    assert_eq!(broker.calls(), Ok(1));
    drop(runner);
    drop(broker);

    let broker = Broker::resume(&dir.0, Id::of(b"runner")).unwrap();
    let mut runner = fake.open(&plan).unwrap();
    let mut changed = login(terms, b"two");
    changed.route.account = Id::of(b"another");
    broker.sign_in(changed).unwrap();
    assert_eq!(
        next(&mut runner, &broker, |_| panic!()).err(),
        Some(Error::Scope)
    );
    assert_eq!(runner.receipts().unwrap().len(), 1);
    broker.sign_out().unwrap();
    broker.sign_in(login(terms, b"two")).unwrap();
    let mut n = 0;
    let second = next(&mut runner, &broker, |_| {
        n += 1;
        accepted(n)
    })
    .unwrap();
    assert_eq!(second.report().end, End::Collected);
    let report = second.provider().unwrap();
    assert_eq!(report.retry_of.as_ref(), Some(&first.report().attempt));
    assert_ne!(report.window_digest, initial.window_digest);
    let elapsed: u64 = runner
        .database()
        .unwrap()
        .query_row(
            "SELECT max(stopped_ms)-min(stopped_ms) FROM result",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        report.gap_ms,
        Measure::known(elapsed - second.report().duration_ms.unwrap())
    );
    assert_eq!(report.calls.len(), 2);
    assert_eq!(report.calls[1].quota_units, Measure::known(300));
    assert_eq!(report.calls[1].outcome, CallOutcome::Accepted);
    assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
    let receipts = runner.receipts().unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        runner.trial(&receipts[0]).unwrap().provider(),
        Some(initial)
    );
    assert_eq!(runner.trial(&receipts[1]).unwrap().provider(), Some(report));
    drop(runner);
    drop(broker);

    let existing = || grading::Grades::open_existing(&fake.dir(), &plan);
    assert!(existing().unwrap().is_none());
    let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut parcel = Parcel;
    let mut checked = grades.check(stamp, &mut parcel).unwrap();
    let grade = checked.grade(&receipts[0]).unwrap().unwrap();
    assert_eq!(grade.record()["outcome"]["reason"], "infra");
    let chosen = checked.grade(&receipts[1]).unwrap().unwrap();
    let cells = grades.close(None).unwrap();
    assert_eq!(cells.len(), plan.schedule().len());
    assert_eq!(cells[0].selected(), Some(chosen.digest()));
    assert_eq!(
        cells[0].record()["attempt_ids"].as_array().unwrap().len(),
        2
    );
    let ms = first.report().duration_ms.unwrap() + second.report().duration_ms.unwrap();
    assert_eq!(cells[0].record()["usage"]["duration_ms"]["value"], ms);
    assert_eq!(cells[1].record()["outcome"]["status"], "unrun");
    drop(grades);
    let reopened = grading::Grades::open(&fake.dir(), &plan).unwrap();
    assert_eq!(reopened.cells(None).unwrap()[0].digest(), cells[0].digest());
    drop(reopened);
    let reported = existing().unwrap().unwrap();
    assert_eq!(reported.cells(None).unwrap()[0].digest(), cells[0].digest());
    drop(reported);

    // Neither way opens a run whose journal allows other repeats.
    let db = journal::open(&fake.dir()).unwrap();
    change(&db, "run_update", "UPDATE run SET max_retries=0");
    drop(db);
    let refused = Some(Refusal::Mismatch.into());
    assert_eq!(existing().err(), refused);
    let opened = grading::Grades::open(&fake.dir(), &plan);
    assert_eq!(opened.err(), refused);
}

#[test]
fn a_short_provider_wait_is_visible_and_charged_once() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| {
        assert!(worker.ask(1).is_some());
        worker.answer();
    });
    let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
    let mut announced = Vec::new();
    let turn = runner.turn().unwrap().unwrap();
    let mut script = [pause(), accepted(44)].into_iter();
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| script.next().unwrap(),
            &never(),
            |at| announced.push(at),
        )
        .unwrap();
    assert_eq!(trial.report().end, End::Collected);
    let provider = trial.provider().unwrap();
    assert_eq!(provider.provider_limit, None);
    assert_eq!(announced.len(), 1);
    assert_eq!(provider.calls.len(), 2);
    assert_ne!(provider.calls[0].operation, provider.calls[1].operation);
    assert_eq!(provider.calls[0].outcome, CallOutcome::Refused);
    assert_eq!(provider.calls[1].outcome, CallOutcome::Accepted);
    let [[from, to]] = recorded_waits(&runner, &trial)[..] else {
        panic!()
    };
    assert!(from < to && to <= trial.report().duration_ms.unwrap());
    assert_eq!(broker.calls(), Ok(2));
}

#[test]
fn a_lost_reply_or_cancellation_never_authorizes_a_repeat() {
    let plan = fixture::subscription_plan();
    for cancel_wait in [false, true] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
        let turn = runner.turn().unwrap().unwrap();
        let cancel = never();
        let mut script = |_: &str| {
            if cancel_wait {
                pause()
            } else {
                (Simulated::Lost { units: 4 }, String::new())
            }
        };
        let trial = runner
            .run_subscription(turn, &broker, principal(), &mut script, &cancel, |_| {
                cancel.store(true, Ordering::Relaxed)
            })
            .unwrap();
        assert_eq!(
            trial.report().end,
            if cancel_wait {
                End::Cancelled
            } else {
                End::Unsettled
            }
        );
        let provider = trial.provider().unwrap();
        assert_eq!(provider.provider_limit, None);
        assert_eq!(provider.calls.len(), 1);
        assert_eq!(
            provider.calls[0].outcome,
            if cancel_wait {
                CallOutcome::Refused
            } else {
                CallOutcome::Uncertain
            }
        );
        drop(runner);
        let runner = fake.open(&plan).unwrap();
        assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
        assert_eq!(broker.calls(), Ok(1));
    }
}

fn peer_pause(broker: &Broker, terms: Subscription) {
    peer_refused(broker, terms, pause().0);
}

fn peer_refused(broker: &Broker, terms: Subscription, reply: Simulated) {
    let peer = broker.reserve_subscription(terms, Id::of(b"peer")).unwrap();
    let request = Request {
        scope: peer.scope(),
        request: Id::of(b"request"),
        request_cap: 1,
    };
    assert!(matches!(
        broker.infer(&peer, request, reply),
        Err(Limit::Throttled(_))
    ));
    broker.revoke(&peer).unwrap();
}

#[test]
fn a_peer_pause_before_launch_keeps_the_place_free() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| worker.answer());
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let broker = Arc::new(broker);
    let peer = broker.clone();
    ON_OPEN.set(Some(Box::new(move || {
        broker::tests::set_time(&peer, boot_ms());
        peer_pause(&peer, terms);
    })));
    let stopped = next(&mut runner, &broker, |_| panic!()).unwrap();
    assert_eq!(fake.events(), ["open [1, 0, 0]", "stop [1, 0, 0]"]);
    assert_eq!(stopped.report().end, End::NotStarted);
    assert!(
        stopped
            .report()
            .detail
            .as_deref()
            .unwrap()
            .contains("Provider paused")
    );
    let provider = stopped.provider().unwrap();
    assert_eq!(provider.provider_limit, None);
    assert!(provider.calls.is_empty());
    assert_eq!(
        provider.allowance_wait_ms,
        Measure::unknown(Missing::NotApplicable)
    );
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(turn.place(), &plan.schedule()[0]);
    assert_eq!(turn.retry_of, None);
    let mut notices = Vec::new();
    let done = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| panic!(),
            &never(),
            |at| {
                notices.push(at);
                broker::tests::set_time(&broker, pause_until(at));
            },
        )
        .unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(done.report().end, End::Collected);
    assert_eq!(
        done.provider().unwrap().allowance_wait_ms,
        Measure::known(0)
    );
    assert_eq!(done.provider().unwrap().retry_of, None);
    assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
    let receipts = runner.receipts().unwrap();
    drop(runner);
    let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut parcel = Parcel;
    let mut checked = grades.check(stamp, &mut parcel).unwrap();
    assert!(checked.grade(&receipts[0]).unwrap().is_none());
    let grade = checked.grade(&receipts[1]).unwrap().unwrap();
    assert_eq!(
        grades.close(None).unwrap()[0].selected(),
        Some(grade.digest())
    );
}

#[test]
fn recovery_never_turns_a_launch_or_a_receipt_into_permission_to_retry() {
    let plan = fixture::subscription_plan();
    for point in ["launched", "open call", "answered", "committed"] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
        if point == "open call" {
            let db = runner.database().unwrap();
            let turn = runner.turn().unwrap().unwrap();
            journal::provider::lease(&db, &turn, "earlier boot", &Id::of(b"one").hex()).unwrap();
            journal::launch(&db, &turn.attempt).unwrap();
            journal::operation(&db, &turn.attempt, &Id::of(b"dispatch").hex()).unwrap();
        } else {
            runner.crash = Some(point);
            let result = next(&mut runner, &broker, |_| limited());
            assert_eq!(result.err(), Some(Error::Stuck(point.to_owned())));
        }
        drop(runner);
        let runner = fake.open(&plan).unwrap();
        let receipt = runner.receipts().unwrap().remove(0);
        let trial = runner.trial(&receipt).unwrap();
        let provider = trial.provider().unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
        if point == "committed" {
            assert_eq!(provider.provider_limit, Some(ProviderLimit::Allowance));
            assert_eq!(
                runner.turn().unwrap().unwrap().retry_of.as_ref(),
                Some(&trial.report().attempt)
            );
        } else {
            assert_eq!(provider.provider_limit, None);
            assert_eq!(
                provider.allowance_wait_ms,
                Measure::unknown(Missing::Missing)
            );
            assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
        }
        match point {
            "launched" => assert!(provider.calls.is_empty()),
            "open call" => {
                assert_eq!(trial.report().proof, Proof::Restarted);
                assert_eq!(provider.calls[0].outcome, CallOutcome::Uncertain);
                assert_eq!(
                    provider.calls[0].quota_units,
                    Measure::unknown(Missing::Missing)
                );
            }
            _ => assert_eq!(provider.calls[0].outcome, CallOutcome::Refused),
        }
        assert_eq!(
            broker.calls().unwrap(),
            usize::from(matches!(point, "answered" | "committed")) as u64
        );
    }
}

#[test]
fn the_plan_bounds_repeats_even_when_the_next_window_also_stops() {
    for repeats in [0, 1] {
        let mut request = fixture::subscription_request();
        request.config.subscription.as_mut().unwrap().max_retries = repeats;
        let plan = lock_plan(request);
        let fake = Fake::new(|worker, _| {
            if worker.ask(1).is_some() {
                worker.answer();
            }
        });
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let first = next(&mut runner, &broker, |_| {
            (
                Simulated::Refused(Declined::Rate {
                    retry_at_boot_ms: Some(boot_ms() + 1000 * (1 + plan.longest_seconds() as i64)),
                }),
                String::new(),
            )
        })
        .unwrap();
        assert_eq!(
            first.provider().unwrap().provider_limit,
            Some(ProviderLimit::Rate)
        );
        assert_eq!(
            first.provider().unwrap().allowance_wait_ms,
            Measure::known(0)
        );
        let remaining = plan.schedule().len() - 1 + repeats as usize;
        let expected = format!(
            "Rate limits stopped this plan. Remaining places: {remaining}. Resume this plan on the same account in the next window."
        );
        assert_eq!(first.report().detail.as_ref(), Some(&expected));
        assert_eq!(
            next(&mut runner, &broker, |_| panic!()).err(),
            Some(Error::Provider {
                reason: Limit::RateLimit,
                message: expected
            })
        );
        if repeats == 1 {
            broker.sign_out().unwrap();
            broker.sign_in(login(terms, b"two")).unwrap();
            let second = next(&mut runner, &broker, |_| limited()).unwrap();
            assert_eq!(
                second.provider().unwrap().retry_of.as_ref(),
                Some(&first.report().attempt)
            );
            assert_eq!(
                second.provider().unwrap().provider_limit,
                Some(ProviderLimit::Allowance)
            );
            assert!(
                second
                    .report()
                    .detail
                    .as_deref()
                    .unwrap()
                    .contains(&format!("Remaining places: {}.", plan.schedule().len() - 1))
            );
        }
        assert_eq!(runner.receipts().unwrap().len(), 1 + repeats as usize);
        let turn = runner.turn().unwrap().unwrap();
        assert_eq!(turn.place(), &plan.schedule()[1]);
        assert_eq!(turn.retry_of, None);
        // A limit on a non-repeatable attempt closes its place. The next
        // grade belongs to the following place even if we just repeated.
        broker.sign_out().unwrap();
        broker.sign_in(login(terms, b"three")).unwrap();
        let following = next(&mut runner, &broker, |_| accepted(3)).unwrap();
        assert_eq!(following.report().cell, 1);
        let receipts = runner.receipts().unwrap();
        drop(runner);
        let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut checked = grades.check(stamp, &mut parcel).unwrap();
        let selected = receipts
            .iter()
            .map(|r| checked.grade(r).unwrap().unwrap().digest().to_owned())
            .collect::<Vec<_>>();
        let cells = grades.close(None).unwrap();
        assert_eq!(
            cells[0].selected(),
            Some(selected[repeats as usize].as_str())
        );
        assert_eq!(
            cells[0].record()["attempt_ids"].as_array().unwrap().len(),
            1 + repeats as usize
        );
        assert_eq!(cells[1].selected(), Some(selected.last().unwrap().as_str()));
        assert_eq!(grades.cells(None).unwrap()[1].digest(), cells[1].digest());
    }
}

#[test]
fn timeout_after_a_short_wait_carries_no_permission_to_retry() {
    let run = |earlier| {
        let plan = timed(3, earlier);
        let fake = Fake::new(|worker, _| {
            assert!(worker.ask(1).is_some());
            assert_eq!(worker.line(), None);
        });
        let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
        let mut replies = [pause(), accepted(3)].into_iter();
        let trial = next(&mut runner, &broker, |_| replies.next().unwrap()).unwrap();
        if trial.report().paused_ms > Some(0) {
            return None;
        }
        assert_eq!(trial.report().end, End::Timeout);
        let provider = trial.provider().unwrap();
        assert_eq!(provider.provider_limit, None);
        let waited = *provider.allowance_wait_ms.value().unwrap();
        // The broker begins the pause a moment after the refusal.
        assert!((1..1200).contains(&waited), "{waited}");
        // It got this time back. In a plan of an earlier version it did not, so
        // there the wait excuses it.
        let time = 3000 + if earlier { 0 } else { waited };
        let duration = trial.report().duration_ms.unwrap();
        assert!(duration >= time, "{duration} {time}");
        assert!(!earlier || duration < time + waited, "{duration} {time}");
        assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
        let reason = if earlier { "infra" } else { "task_timeout" };
        check_grade(runner, &fake, &plan, reason);
        Some(())
    };
    for earlier in [false, true] {
        twice(|| run(earlier));
    }
}

/// A plan with this much time for each attempt. Plans of earlier versions do
/// not give back what an attempt waits for its provider.
fn timed(seconds: u64, earlier: bool) -> Locked {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = seconds;
    match earlier {
        true => fixture::earlier_subscription_plan(request),
        false => lock_plan(request),
    }
}

/// Returns the waits that the last activity record shows. They have to fit what
/// counted as waiting. Time in which this computer stood still is only in them.
fn recorded_waits(runner: &Runner<'_>, trial: &Trial) -> Vec<[u64; 2]> {
    let receipt = runner.receipts().unwrap().pop().unwrap();
    let activity = runner.activity(&receipt).unwrap().unwrap();
    let spans = activity.observed().get().unwrap().provider_limit.clone();
    let shown: u64 = spans.iter().map(|[from, to]| to - from).sum();
    let waited = *trial.provider().unwrap().allowance_wait_ms.value().unwrap();
    let paused = trial.report().paused_ms.unwrap();
    let fits = (waited..=waited + paused).contains(&shown);
    assert!(fits, "{spans:?} {waited} {paused}");
    spans
}

fn check_grade(runner: Runner<'_>, fake: &Fake, plan: &Locked, expected: &str) {
    let receipt = runner.receipts().unwrap().remove(0);
    drop(runner);
    let grades = grading::Grades::open(&fake.dir(), plan).unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut parcel = Parcel;
    let mut checked = grades.check(stamp, &mut parcel).unwrap();
    let grade = checked.grade(&receipt).unwrap().unwrap();
    assert_eq!(grade.record()["outcome"]["reason"], expected);
}

#[test]
fn a_slow_reply_or_a_refusal_after_the_deadline_cannot_excuse_a_timeout() {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = 1;
    let plan = lock_plan(request);
    for refused in [false, true] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
        broker::tests::concurrent::before_reply(&broker, || sleep(Duration::from_millis(1100)));
        let trial = next(&mut runner, &broker, |_| {
            if refused { limited() } else { accepted(3) }
        })
        .unwrap();
        assert_eq!(trial.report().end, End::Timeout);
        let provider = trial.provider().unwrap();
        assert_eq!(
            provider.calls[0].outcome,
            if refused {
                CallOutcome::Refused
            } else {
                CallOutcome::Accepted
            }
        );
        assert_eq!(provider.provider_limit, None);
        assert_eq!(provider.allowance_wait_ms, Measure::known(0));
        assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
        check_grade(runner, &fake, &plan, "task_timeout");
    }
}

/// Model a damaged row with the original schema intact.
fn change(db: &Connection, trigger: &str, sql: &str) {
    let definition: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name=?",
            [trigger],
            |row| row.get(0),
        )
        .unwrap();
    db.execute_batch(&format!("DROP TRIGGER {trigger}; {sql}; {definition}"))
        .unwrap();
}

#[test]
fn indexed_provider_evidence_cannot_grant_a_repeat_on_its_own() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
    let trial = next(&mut runner, &broker, |_| (accepted(4).0, String::new())).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    let receipt = runner.receipts().unwrap().remove(0);
    let db = runner.database().unwrap();
    change(
        &db,
        "result_update",
        "UPDATE result SET provider_limit='rate'",
    );
    assert_eq!(runner.turn().err(), Some(Refusal::Mismatch.into()));
    assert_eq!(runner.trial(&receipt).err(), Some(Refusal::Mismatch.into()));
    change(
        &db,
        "result_update",
        "UPDATE result SET provider_limit=NULL",
    );
    change(&db, "run_update", "UPDATE run SET max_retries=0");
    assert_eq!(runner.turn().err(), Some(Refusal::Mismatch.into()));
    change(&db, "run_update", "UPDATE run SET max_retries=1");
    assert!(runner.trial(&receipt).is_ok());
    let stopped: i64 = db
        .query_row("SELECT stopped_ms FROM result", [], |r| r.get(0))
        .unwrap();
    change(
        &db,
        "result_update",
        "UPDATE result SET started=0,stopped_ms=NULL",
    );
    assert_eq!(runner.turn().err(), Some(Refusal::Mismatch.into()));
    change(
        &db,
        "result_update",
        &format!("UPDATE result SET started=1,stopped_ms={stopped}"),
    );
    assert!(runner.turn().unwrap().is_some());
    change(
        &db,
        "call_update",
        "UPDATE provider_call SET receipt=cast(replace(cast(receipt AS TEXT),'300','400') AS BLOB)",
    );
    assert_eq!(runner.trial(&receipt).err(), Some(Refusal::Mismatch.into()));
    drop(db);
    drop(runner);
    let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
    assert_eq!(
        grades.activity(&receipt).err(),
        Some(Refusal::Mismatch.into())
    );
}

#[test]
fn another_boot_does_not_supply_a_gap_or_a_second_allowance() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| {
        if worker.ask(1).is_some() {
            worker.answer();
        }
    });
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let first = next(&mut runner, &broker, |_| limited()).unwrap();
    change(
        &runner.database().unwrap(),
        "lease_update",
        "UPDATE lease SET boot='other boot'",
    );
    drop(runner);
    let mut runner = fake.open(&plan).unwrap();
    assert!(matches!(
        next(&mut runner, &broker, |_| panic!()),
        Err(Error::Provider {
            reason: Limit::Allowance(_),
            ..
        })
    ));
    broker.sign_out().unwrap();
    broker.sign_in(login(terms, b"next")).unwrap();
    let second = next(&mut runner, &broker, |_| accepted(2)).unwrap();
    assert_eq!(
        second.provider().unwrap().retry_of.as_ref(),
        Some(&first.report().attempt)
    );
    assert_eq!(
        second.provider().unwrap().gap_ms,
        Measure::unknown(Missing::Missing)
    );
}

#[test]
fn a_final_reply_can_finish_work_but_cannot_buy_an_extra_call() {
    for extra in [false, true] {
        let plan = fixture::subscription_plan();
        let fake = Fake::new(move |worker, _| {
            for i in 1..=3 {
                assert!(worker.ask(i).is_some());
            }
            if extra {
                assert_eq!(worker.ask(4), None);
            } else {
                worker.answer();
            }
        });
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let mut n = 0;
        let trial = next(&mut runner, &broker, |_| {
            n += 1;
            if n == 3 {
                broker
                    .end_window(terms.route, Id::of(b"one"), None)
                    .unwrap();
                (
                    Simulated::Demand {
                        provider_key: Id::of(b"large"),
                        units: u64::MAX,
                    },
                    "done".into(),
                )
            } else {
                accepted(n)
            }
        })
        .unwrap();
        assert_eq!(
            trial.report().end,
            if extra { End::Refused } else { End::Collected }
        );
        assert_eq!(
            trial.provider().unwrap().calls[2].quota_units,
            Measure::unknown(Missing::Unsupported)
        );
        assert_eq!(trial.provider().unwrap().provider_limit, None);
        assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
        assert!(matches!(
            next(&mut runner, &broker, |_| panic!()),
            Err(Error::Provider {
                reason: Limit::Allowance(None),
                ..
            })
        ));
        assert_eq!(broker.calls(), Ok(3));
        if extra {
            check_grade(runner, &fake, &plan, "abandoned");
        }
    }
}

#[test]
fn a_wait_observes_exhaustion_or_revocation_before_resending() {
    let plan = fixture::subscription_plan();
    for revoke in [true, false] {
        twice(|| {
            let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
            let (mut runner, _dir, broker, terms) = start(&fake, &plan);
            let turn = runner.turn().unwrap().unwrap();
            let (sent, mut pauses, mut late) = (std::cell::Cell::new(0), 0, false);
            let trial = runner
                .run_subscription(
                    turn,
                    &broker,
                    principal(),
                    &mut |_: &str| {
                        sent.set(sent.get() + 1);
                        pause()
                    },
                    &never(),
                    |_| {
                        pauses += 1;
                        // The first pause was over before anybody waited for it.
                        late = sent.get() > 1;
                        if revoke {
                            broker.withdraw_subscription(terms.plan).unwrap();
                        } else {
                            broker
                                .end_window(terms.route, Id::of(b"one"), None)
                                .unwrap();
                        }
                    },
                )
                .unwrap();
            if late || stalled(&trial) {
                return None;
            }
            assert_eq!(pauses, 1);
            assert_eq!(broker.calls(), Ok(1));
            assert_eq!(trial.report().end, End::Interrupted);
            let provider = trial.provider().unwrap();
            assert_eq!(
                provider.provider_limit,
                (!revoke).then_some(ProviderLimit::Allowance)
            );
            assert_eq!(runner.turn().unwrap().unwrap().retry_of.is_none(), revoke);
            Some(())
        });
    }
}

#[test]
fn subscription_turns_require_matching_approvals_and_time_for_cleanup() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|_, _| panic!());
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let try_run = |runner: &mut Runner<'_>, who, stop| {
        let turn = runner.turn().unwrap().unwrap();
        runner
            .run_subscription(
                turn,
                &broker,
                who,
                &mut |_: &str| panic!(),
                &AtomicBool::new(stop),
                |_| panic!(),
            )
            .err()
    };
    assert_eq!(run_next(&mut runner).err(), Some(Error::Scope));
    let turn = runner.turn().unwrap().unwrap();
    let attempt = turn.scope(principal(), terms.route).attempt;
    let approval = Inference {
        broker: &broker,
        lease: broker.reserve_subscription(terms, attempt).unwrap(),
        request_cap: 1,
        provider: &mut |_: &str| panic!(),
    };
    assert_eq!(
        runner.run(turn, Some(approval), &never()).err(),
        Some(Error::Scope)
    );
    assert_eq!(
        try_run(&mut runner, principal(), true),
        Some(Error::Cancelled)
    );
    assert_eq!(
        try_run(&mut runner, Id::of(b"other person"), false),
        Some(Error::Scope)
    );
    broker.sign_out().unwrap();
    let mut login = login(terms, b"one");
    // Nobody knows before how long it has to wait for the provider.
    login.expires_boot_ms = boot_ms() + 1000 * (plan.longest_seconds() as i64 + 50);
    broker.sign_in(login).unwrap();
    assert_eq!(try_run(&mut runner, principal(), false), Some(Error::Scope));
    assert_eq!(broker.calls(), Ok(0));
    assert!(runner.receipts().unwrap().is_empty());
    assert!(fake.events().is_empty());
}

/// The provider asks another plan on the same account to wait until then.
fn pause_of_another_plan(peer: &Broker, terms: Subscription, until: i64) -> Limit {
    let mut other = terms;
    other.plan = Id::of(b"other plan");
    peer.approve_subscription(other, true, true, true).unwrap();
    let lease = peer.reserve_subscription(other, Id::of(b"peer")).unwrap();
    let request = Request {
        scope: lease.scope(),
        request: Id::of(b"pause"),
        request_cap: 1,
    };
    let limit = Simulated::Refused(Declined::Rate {
        retry_at_boot_ms: Some(until),
    });
    let limit = peer.infer(&lease, request, limit).unwrap_err();
    peer.revoke(&lease).unwrap();
    limit
}

#[test]
fn a_peer_limit_between_calls_never_reaches_the_provider_again() {
    let plan = fixture::subscription_plan();
    for allowance in [true, false] {
        let fake = Fake::new(|worker, _| {
            assert!(worker.ask(1).is_some());
            assert_eq!(worker.ask(2), None);
        });
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let broker = Arc::new(broker);
        let (peer, longest) = (broker.clone(), plan.longest_seconds());
        broker::tests::concurrent::before_reply(&broker, move || {
            if allowance {
                peer.end_window(terms.route, Id::of(b"one"), None).unwrap();
            } else {
                let until = boot_ms() + 1000 * (60 + longest as i64);
                let limit = pause_of_another_plan(&peer, terms, until);
                assert_eq!(limit, Limit::RateLimit);
            }
        });
        let mut scripts = 0;
        let trial = next(&mut runner, &broker, |_| {
            scripts += 1;
            accepted(9)
        })
        .unwrap();
        let provider = trial.provider().unwrap();
        assert_eq!(
            provider.provider_limit,
            Some(if allowance {
                ProviderLimit::Allowance
            } else {
                ProviderLimit::Rate
            })
        );
        assert_eq!(provider.calls.len(), 1);
        assert_eq!(provider.calls[0].outcome, CallOutcome::Accepted);
        assert_eq!(scripts, 1);
        let reason = if allowance {
            Limit::Allowance(None)
        } else {
            Limit::RateLimit
        };
        assert_eq!(
            broker.reserve_subscription(terms, Id::of(b"later")).err(),
            Some(reason)
        );
    }
}

#[test]
fn a_stop_during_preparation_leaves_the_operation_proven_unsent() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let broker = Arc::new(broker);
    let peer = broker.clone();
    RECORDED.set(Some(Box::new(move || {
        peer.end_window(terms.route, Id::of(b"one"), None).unwrap()
    })));
    let trial = next(&mut runner, &broker, |_| panic!()).unwrap();
    assert_eq!(broker.calls(), Ok(0));
    let provider = trial.provider().unwrap();
    assert_eq!(provider.provider_limit, Some(ProviderLimit::Allowance));
    assert_eq!(provider.calls[0].outcome, CallOutcome::Unsent);
    assert_eq!(provider.calls[0].quota_units, Measure::known(0));
    assert_eq!(
        runner.turn().unwrap().unwrap().retry_of.as_ref(),
        Some(&trial.report().attempt)
    );
}

#[test]
fn a_peer_pause_after_launch_waits_only_for_the_next_call() {
    let plan = fixture::subscription_plan();
    for ask in [false, true] {
        let fake = Fake::new(move |worker, _| {
            if ask {
                assert!(worker.ask(1).is_some());
            }
            worker.answer();
        });
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let broker = Arc::new(broker);
        let peer = broker.clone();
        LAUNCHED.set(Some(Box::new(move || {
            broker::tests::set_time(&peer, boot_ms() + 2000);
            peer_pause(&peer, terms);
        })));
        let mut waits = Vec::new();
        let turn = runner.turn().unwrap().unwrap();
        let done = runner
            .run_subscription(
                turn,
                &broker,
                principal(),
                &mut |_: &str| accepted(1),
                &never(),
                |at| {
                    waits.push(at);
                    sleep(Duration::from_millis(2));
                    broker::tests::set_time(&broker, pause_until(at));
                },
            )
            .unwrap();
        assert_eq!(done.report().end, End::Collected);
        assert_eq!(waits.len(), usize::from(ask));
        let provider = done.provider().unwrap();
        assert_eq!(provider.calls.len(), usize::from(ask));
        assert_eq!(provider.provider_limit, None);
        let waits = recorded_waits(&runner, &done);
        assert_eq!(waits.len(), usize::from(ask));
        assert!(waits.iter().all(|[from, to]| from < to));
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        assert_eq!(broker.calls(), Ok(1 + u64::from(ask)));
    }
}

#[test]
fn cancelling_after_launch_consumes_the_place_without_starting_work() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|_, _| panic!());
    let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
    let cancel = Arc::new(never());
    let signal = cancel.clone();
    LAUNCHED.set(Some(Box::new(move || {
        signal.store(true, Ordering::Relaxed)
    })));
    let turn = runner.turn().unwrap().unwrap();
    let done = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| panic!(),
            &cancel,
            |_| panic!(),
        )
        .unwrap();
    assert_eq!(done.report().end, End::Cancelled);
    assert_eq!(done.report().duration_ms, Some(0));
    let counts = (done.report().oom_kills, done.report().refused_processes);
    assert_eq!(counts, (Some(0), Some(0)));
    assert_eq!(
        done.provider().unwrap().allowance_wait_ms,
        Measure::known(0)
    );
    assert_eq!(fake.events(), ["open [1, 0, 0]", "stop [1, 1, 0]"]);
    drop(runner);
    let runner = fake.open(&plan).unwrap();
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    check_grade(runner, &fake, &plan, "uncertain");
}

#[test]
fn cancelling_an_accepted_call_keeps_the_charge_and_withholds_the_answer() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
    let cancel = Arc::new(never());
    let signal = cancel.clone();
    broker::tests::concurrent::before_reply(&broker, move || signal.store(true, Ordering::Relaxed));
    let turn = runner.turn().unwrap().unwrap();
    let done = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| accepted(1),
            &cancel,
            |_| panic!(),
        )
        .unwrap();
    assert_eq!(done.report().end, End::Cancelled);
    let provider = done.provider().unwrap();
    assert_eq!(provider.calls[0].outcome, CallOutcome::Accepted);
    assert_eq!(provider.calls[0].quota_units, Measure::known(300));
    assert_eq!(provider.provider_limit, None);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    assert_eq!(broker.calls(), Ok(1));
}

#[test]
fn a_full_journal_stops_before_the_next_send() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _terms) = start(&fake, &plan);
    let turn = runner.turn().unwrap().unwrap();
    // Fill the journal in one transaction instead of inducing 4,107 races.
    // The last slot is written through the normal dispatch path.
    let count = plan.subscription().unwrap().operation_limit() - 1;
    assert_eq!(count, 4107);
    let attempt = turn.attempt.clone();
    let mut db = runner.database().unwrap();
    // Before the task is handed over, this could use up the time for that.
    UNSENT_ROWS.set(Some(Box::new(move || {
        let tx = db.transaction().unwrap();
        for i in 0..count {
            let id = format!("{i:064x}");
            journal::operation(&tx, &attempt, &id).unwrap();
            let call = ProviderCall::unreported(
                id.try_into().unwrap(),
                CallOutcome::Unsent,
                Measure::known(0),
            );
            journal::provider::call(&tx, &call).unwrap();
        }
        tx.commit().unwrap();
        count
    })));
    let mut script = Some(pause());
    let done = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| script.take().unwrap(),
            &never(),
            |at| broker::tests::set_time(&broker, pause_until(at)),
        )
        .unwrap();
    assert_eq!(done.report().end, End::Interrupted);
    assert_eq!(
        done.report().detail.as_deref(),
        Some("Provider operation journal full")
    );
    let provider = done.provider().unwrap();
    assert_eq!(provider.calls.len(), 4108);
    assert_eq!(provider.calls.last().unwrap().outcome, CallOutcome::Refused);
    assert!(
        provider.calls[..4107]
            .iter()
            .all(|c| c.outcome == CallOutcome::Unsent)
    );
    assert_eq!(provider.provider_limit, None);
    assert_eq!(broker.calls(), Ok(1));
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    check_grade(runner, &fake, &plan, "uncertain");
}

#[test]
fn a_single_call_can_survive_an_unsent_race_and_three_refusals() {
    let mut request = fixture::subscription_request();
    request
        .config
        .subscription
        .as_mut()
        .unwrap()
        .calls_per_attempt = 1;
    let plan = lock_plan(request);
    let fake = Fake::new(|worker, _| {
        assert!(worker.ask(1).is_some());
        worker.answer();
    });
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let broker = Arc::new(broker);
    let peer = broker.clone();
    let mut first = true;
    RECORDED.set(Some(Box::new(move || {
        if std::mem::take(&mut first) {
            peer_pause(&peer, terms);
        }
    })));
    let turn = runner.turn().unwrap().unwrap();
    let mut n = 0;
    let mut waits = 0;
    let done = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| {
                n += 1;
                match n {
                    1..=3 => pause(),
                    4 => accepted(2),
                    _ => panic!(),
                }
            },
            &never(),
            |at| {
                waits += 1;
                sleep(Duration::from_millis(5));
                broker::tests::set_time(&broker, pause_until(at))
            },
        )
        .unwrap();
    assert_eq!(done.report().end, End::Collected);
    assert_eq!(waits, 4);
    let receipt = runner.receipts().unwrap().remove(0);
    let activity = runner.activity(&receipt).unwrap().unwrap();
    let spans = &activity.observed().get().unwrap().provider_limit;
    assert_eq!(spans.len(), 4);
    assert!(spans.iter().all(|[start, end]| start < end));
    assert_eq!(
        done.provider().unwrap().allowance_wait_ms,
        Measure::known(spans.iter().map(|[start, end]| end - start).sum())
    );
    let calls = &done.provider().unwrap().calls;
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0].outcome, CallOutcome::Unsent);
    assert!(
        calls[1..4]
            .iter()
            .all(|c| c.outcome == CallOutcome::Refused)
    );
    assert_eq!(calls[4].outcome, CallOutcome::Accepted);
    assert_eq!(broker.calls(), Ok(5));
}
