//! What ended the attempt when a provider limit races another event?
use super::*;

fn canary() -> String {
    Fixture::load().case("zero", "oracle")["canary"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_late_coordinator_cannot_extend_a_short_provider_wait() {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = 2;
    let plan = lock_plan(request);
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_| pause(),
            &never(),
            |_| {
                // Skip the one-second retry time and the attempt deadline.
                sleep(Duration::from_millis(2200));
            },
        )
        .unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    assert_eq!(
        trial.report().detail.as_deref(),
        Some("nobody listened for a while")
    );
    assert!(trial.report().paused_ms.unwrap() >= 2000);
    let provider = trial.provider().unwrap();
    assert_eq!(provider.provider_limit, None);
    let wait = *provider.allowance_wait_ms.value().unwrap();
    assert!((1..=1000).contains(&wait));
    let receipt = runner.receipts().unwrap().remove(0);
    let activity = runner.activity(&receipt).unwrap().unwrap();
    let spans = &activity.observed().get().unwrap().provider_limit;
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0][1] - spans[0][0], wait);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    assert_eq!(broker.calls(), Ok(1));
    check_grade(runner, &fake, &plan, "uncertain");
}

#[test]
fn a_worker_exit_during_a_wait_precedes_the_window_stop() {
    let plan = fixture::subscription_plan();
    let (go, waiting) = mpsc::channel();
    let waiting = Mutex::new(waiting);
    let (done, exited) = mpsc::channel();
    let fake = Fake::new(move |worker, _| {
        worker.send("infer", &json!({"id":1,"input":"question"}));
        waiting
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        worker.stream.shutdown(std::net::Shutdown::Both).unwrap();
        done.send(()).unwrap();
    });
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_| pause(),
            &never(),
            |_| {
                go.send(()).unwrap();
                exited.recv_timeout(Duration::from_secs(5)).unwrap();
                *fake.0.exit.lock().unwrap() = (Some(1), Some(0));
                sleep(Duration::from_millis(5));
                broker
                    .end_window(terms.route, Id::of(b"one"), None)
                    .unwrap();
            },
        )
        .unwrap();
    assert_eq!(trial.report().end, End::Exited);
    assert_eq!(trial.report().exit_code, Some(1));
    assert_eq!(broker.calls(), Ok(1));
    assert_no_repeat(runner, trial, &fake, &plan, "abandoned");
}

fn assert_no_repeat(runner: Runner<'_>, trial: Trial, fake: &Fake, plan: &Locked, grade: &str) {
    let provider = trial.provider().unwrap();
    assert_eq!(provider.provider_limit, None);
    assert!(
        provider
            .calls
            .iter()
            .all(|c| c.outcome == CallOutcome::Refused)
    );
    let wait = *provider.allowance_wait_ms.value().unwrap();
    assert!(wait > 0);
    let receipts = runner.receipts().unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        runner.trial(&receipts[0]).unwrap().provider(),
        Some(provider)
    );
    let activity = runner.activity(&receipts[0]).unwrap().unwrap();
    let spans = &activity.observed().get().unwrap().provider_limit;
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0][1] - spans[0][0], wait);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    check_grade(runner, fake, plan, grade);
}

#[test]
fn the_final_stop_can_reveal_an_exit_or_memory_kill_after_a_refusal() {
    let plan = fixture::subscription_plan();
    for (status, end, grade) in [
        ((Some(1), Some(0)), End::Exited, "abandoned"),
        ((Some(0), Some(0)), End::Exited, "abandoned"),
        ((None, Some(1)), End::OutOfMemory, "uncertain"),
        ((None, None), End::Interrupted, "uncertain"),
        ((Some(137), Some(0)), End::Interrupted, "uncertain"),
    ] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let turn = runner.turn().unwrap().unwrap();
        let state = Arc::downgrade(&fake.0);
        *fake.0.stopping.lock().unwrap() = Some(Box::new(move || {
            // The refusal already returned. The worker then ended before
            // the coordinator could finish stopping its room.
            *state.upgrade().unwrap().exit.lock().unwrap() = status;
        }));
        let mut replies = [pause(), limited()].into_iter();
        let trial = runner
            .run_subscription(
                turn,
                &broker,
                principal(),
                &mut |_| replies.next().unwrap(),
                &never(),
                |at| {
                    sleep(Duration::from_millis(5));
                    broker::tests::set_time(&broker, at);
                },
            )
            .unwrap();
        assert_eq!(trial.report().end, end, "{status:?}");
        assert_eq!((trial.report().exit_code, trial.report().oom_kills), status);
        assert_eq!(broker.calls(), Ok(2));
        assert_no_repeat(runner, trial, &fake, &plan, grade);
    }
}

#[test]
fn a_marker_queued_during_a_refused_call_prevents_a_repeat() {
    let plan = fixture::subscription_plan();
    let (go, waiting) = mpsc::channel();
    let waiting = Mutex::new(waiting);
    let (done, wrote) = mpsc::channel();
    let marker = canary();
    let fake = Fake::new(move |worker, _| {
        worker.send("infer", &json!({"id":1,"input":"question"}));
        waiting
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        worker.write(marker.as_bytes());
        done.send(()).unwrap();
        assert_eq!(worker.line(), None);
    });
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    broker::tests::concurrent::before_reply(&broker, move || {
        go.send(()).unwrap();
        wrote.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    let trial = next(&mut runner, &broker, |_| limited()).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    assert_eq!(
        trial.report().detail.as_deref(),
        Some("the request has a grader marker")
    );
    assert_eq!(trial.provider().unwrap().provider_limit, None);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    check_grade(runner, &fake, &plan, "uncertain");
}

#[test]
fn a_marked_provider_reply_never_reaches_a_subscribed_worker() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let trial = next(&mut runner, &broker, |_| (accepted(2).0, canary())).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    assert_eq!(
        trial.report().detail.as_deref(),
        Some("the reply has a grader marker")
    );
    assert_eq!(
        trial.provider().unwrap().calls[0].outcome,
        CallOutcome::Accepted
    );
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
}

#[test]
fn the_run_journal_has_the_open_operation_before_the_provider_replies() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| {
        assert!(worker.ask(1).is_some());
        worker.answer();
    });
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let turn = runner.turn().unwrap().unwrap();
    let attempt = turn.attempt.clone();
    let dir = fake.dir();
    let (found, read) = mpsc::channel();
    broker::tests::concurrent::before_reply(&broker, move || {
        let db = journal::open(&dir).unwrap();
        let rows = journal::operations(&db, &attempt).unwrap();
        let receipts: u64 = db
            .query_row("SELECT count(*) FROM provider_call", [], |r| r.get(0))
            .unwrap();
        found.send((rows, receipts)).unwrap();
    });
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_| accepted(1),
            &never(),
            |_| panic!(),
        )
        .unwrap();
    let (rows, receipts) = read.recv().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows, trial.report().operations);
    assert_eq!(receipts, 0);
}

#[test]
fn setup_does_not_shorten_a_subscribed_attempt() {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = 3;
    let plan = lock_plan(request);
    let fake = Fake::new(|worker, _| {
        assert!(worker.ask(1).is_some());
        worker.answer();
    });
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    // Reserve four seconds before handoff. The lease has ample setup grace.
    broker::tests::set_time(&broker, boot_ms() - 4000);
    let trial = next(&mut runner, &broker, |_| {
        broker::tests::set_time(&broker, boot_ms());
        accepted(1)
    })
    .unwrap();
    assert_eq!(trial.report().end, End::Collected);
    assert_eq!(broker.calls(), Ok(1));
}

#[test]
fn a_retry_too_late_for_this_attempt_allows_a_repeat_in_the_same_window() {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = 10;
    let plan = lock_plan(request);
    let fake = Fake::new(|worker, _| {
        if worker.ask(1).is_some() {
            worker.answer();
        }
    });
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    // The retry is just beyond this attempt's deadline. By the time
    // the refusal arrives, the remaining wait fits in a fresh attempt.
    broker::tests::concurrent::before_reply(&broker, || sleep(Duration::from_millis(250)));
    let mut retry = 0;
    let first = next(&mut runner, &broker, |_| {
        retry = boot_ms() + 10_100;
        (
            Simulated::Refused(Declined::Rate {
                retry_at_boot_ms: Some(retry),
            }),
            String::new(),
        )
    })
    .unwrap();
    assert_eq!(first.report().end, End::Interrupted);
    assert!(
        first
            .report()
            .detail
            .as_deref()
            .unwrap()
            .contains("attempt's deadline")
    );
    assert_eq!(
        first.provider().unwrap().provider_limit,
        Some(ProviderLimit::Rate)
    );
    assert_eq!(
        first.provider().unwrap().allowance_wait_ms,
        Measure::known(0)
    );
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(turn.retry_of.as_ref(), Some(&first.report().attempt));
    let mut notices = Vec::new();
    let second = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_| accepted(1),
            &never(),
            |at| {
                assert_eq!(at, retry);
                notices.push(at);
                broker::tests::set_time(&broker, at);
            },
        )
        .unwrap();
    assert_eq!(notices, [retry]);
    assert_eq!(second.report().end, End::Collected);
    assert_eq!(
        first.provider().unwrap().window_digest,
        second.provider().unwrap().window_digest
    );
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    assert_eq!(broker.calls(), Ok(2));
}

#[test]
fn a_cancelled_wait_for_a_lease_keeps_the_turn_free() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| worker.answer());
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    broker::tests::set_time(&broker, boot_ms());
    peer_pause(&broker, terms);
    let turn = runner.turn().unwrap().unwrap();
    let cancel = never();
    let result = runner.run_subscription(
        turn,
        &broker,
        principal(),
        &mut |_| panic!(),
        &cancel,
        |at| {
            cancel.store(true, Ordering::Relaxed);
            broker::tests::set_time(&broker, at);
        },
    );
    assert_eq!(result.err(), Some(Error::Cancelled));
    assert!(fake.events().is_empty());
    assert!(runner.receipts().unwrap().is_empty());
    assert_eq!(runner.turn().unwrap().unwrap().cell, 0);
    assert_eq!(broker.calls(), Ok(1));
}

#[test]
fn asking_for_a_turn_recovers_a_lost_launch_without_reopening() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| worker.answer());
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    runner.crash = Some("launched");
    assert_eq!(
        next(&mut runner, &broker, |_| panic!()).err(),
        Some(Error::Stuck("launched".into()))
    );
    runner.crash = None;
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(turn.cell, 1);
    assert_eq!(turn.retry_of, None);
    let first = runner.trial(&runner.receipts().unwrap()[0]).unwrap();
    assert_eq!(first.report().end, End::Interrupted);
    assert_eq!(first.provider().unwrap().provider_limit, None);
    assert_eq!(
        runner
            .run_subscription(
                turn,
                &broker,
                principal(),
                &mut |_| panic!(),
                &never(),
                |_| panic!()
            )
            .unwrap()
            .report()
            .end,
        End::Collected
    );
    assert_eq!(broker.calls(), Ok(0));
}

#[test]
fn cancellation_or_revocation_at_stop_cannot_earn_a_repeat() {
    let plan = fixture::subscription_plan();
    for withdraw in [false, true] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let broker = Arc::new(broker);
        let owner = broker.clone();
        let cancel = Arc::new(never());
        let signal = cancel.clone();
        *fake.0.stopping.lock().unwrap() = Some(Box::new(move || {
            if withdraw {
                owner.withdraw_subscription(terms.plan).unwrap();
            } else {
                signal.store(true, Ordering::Relaxed);
            }
        }));
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(
                turn,
                &broker,
                principal(),
                &mut |_| limited(),
                &cancel,
                |_| panic!(),
            )
            .unwrap();
        assert_eq!(
            trial.report().end,
            if withdraw {
                End::Interrupted
            } else {
                End::Cancelled
            }
        );
        assert_eq!(trial.provider().unwrap().provider_limit, None);
        assert_eq!(
            trial.provider().unwrap().calls[0].outcome,
            CallOutcome::Refused
        );
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    }
}

#[test]
fn waking_at_the_deadline_after_a_short_pause_is_a_timeout_before_grading() {
    // Check the decision before the final stop also rules out a repeat
    // because of the long gap between coordinator observations.
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|_, _| panic!());
    let (_runner, _dir, broker, terms) = start(&fake, &plan);
    let lease = broker
        .reserve_subscription(terms, Id::of(b"attempt"))
        .unwrap();
    let now = boot_ms();
    broker::tests::set_time(&broker, now + 2000);
    peer_pause(&broker, terms);
    let mut to = Inference {
        broker: &broker,
        lease,
        request_cap: 1,
        script: &mut |_| panic!(),
    };
    let deadline = now + 10000;
    let (stream, _) = UnixStream::pair().unwrap();
    let mut talk = Talk {
        pool: None,
        db: &Connection::open_in_memory().unwrap(),
        plan: &plan,
        stream: &stream,
        session: "one",
        received: Vec::new(),
        deadline,
        cancel: &never(),
        watch: Watch::scripted(&[(now, now), (deadline, deadline)]),
        timing: Default::default(),
        on_wait: &mut |_| {},
        remaining: 1,
        operations: 0,
        recorder: None,
    };
    assert_eq!(
        talk.subscribed(&mut to, 1, "question").unwrap_err().0,
        End::Timeout
    );
    assert_eq!(talk.timing.limit, None);
    assert_eq!(talk.operations, 0);
}

#[test]
fn a_new_limit_after_a_long_absence_does_not_earn_a_repeat() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_| pause(),
            &never(),
            |_| {
                sleep(Duration::from_millis(1100));
                broker
                    .end_window(terms.route, Id::of(b"one"), None)
                    .unwrap();
            },
        )
        .unwrap();
    assert_eq!(
        trial.report().detail.as_deref(),
        Some("nobody listened for a while")
    );
    assert_no_repeat(runner, trial, &fake, &plan, "uncertain");
}
