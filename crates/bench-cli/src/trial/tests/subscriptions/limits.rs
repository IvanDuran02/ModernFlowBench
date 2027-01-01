//! What ended the attempt when a provider limit races another event?
use super::*;

#[test]
fn a_late_coordinator_cannot_extend_a_short_provider_wait() {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = 2;
    let plan = lock_plan(request);
    twice(|| {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let turn = runner.turn().unwrap().unwrap();
        let (sent, mut waited) = (std::cell::Cell::new(0), false);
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
                    waited = sent.get() == 1;
                    // Skip the one-second retry time and the attempt deadline.
                    sleep(Duration::from_millis(2200));
                },
            )
            .unwrap();
        // The computer itself was so slow that the first wait never began.
        if !waited {
            return None;
        }
        assert_eq!(trial.report().end, End::Interrupted);
        assert_eq!(
            trial.report().detail.as_deref(),
            Some("nobody listened for a while")
        );
        assert!(trial.report().paused_ms.unwrap() >= 2000);
        let provider = trial.provider().unwrap();
        assert_eq!(provider.provider_limit, None);
        // Nobody was there, so nobody knows that anybody waited for all of it.
        assert!(*provider.allowance_wait_ms.value().unwrap() < 1000);
        let receipt = runner.receipts().unwrap().remove(0);
        let activity = runner.activity(&receipt).unwrap().unwrap();
        let spans = &activity.observed().get().unwrap().provider_limit;
        assert_eq!(spans.len(), 1);
        assert!((1..1200).contains(&(spans[0][1] - spans[0][0])));
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        assert_eq!(broker.calls(), Ok(1));
        check_grade(runner, &fake, &plan, "uncertain");
        Some(())
    });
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
            &mut |_: &str| pause(),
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
    let receipts = runner.receipts().unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        runner.trial(&receipts[0]).unwrap().provider(),
        Some(provider)
    );
    let [[from, to]] = recorded_waits(&runner, &trial)[..] else {
        panic!()
    };
    assert!(from < to);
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
                &mut |_: &str| replies.next().unwrap(),
                &never(),
                |at| {
                    sleep(Duration::from_millis(5));
                    broker::tests::set_time(&broker, pause_until(at));
                },
            )
            .unwrap();
        assert_eq!(trial.report().end, end, "{status:?}");
        assert_eq!((trial.report().exit_code, trial.report().oom_kills), status);
        assert_eq!(broker.calls(), Ok(2));
        assert_no_repeat(runner, trial, &fake, &plan, grade);
    }
}

/// Every other number of the report and the grade stay the same.
#[test]
fn a_refused_process_is_recorded_and_decides_nothing() {
    let plan = fixture::subscription_plan();
    for refused in [Some(0), Some(3), None] {
        let fake = Fake::new(|worker, _| {
            assert!(worker.ask(1).is_some());
            worker.answer();
        });
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        STOPPED.set(Some(Box::new(move |stopped, _| {
            stopped.counts.refused_processes = refused;
        })));
        let trial = next(&mut runner, &broker, |_| accepted(1)).unwrap();
        let reread = runner.trial(&runner.receipts().unwrap()[0]).unwrap();
        for trial in [&trial, &reread] {
            assert_eq!(trial.report().refused_processes, refused);
        }
        assert_eq!(trial.report().end, End::Collected);
        check_grade(runner, &fake, &plan, "requirement");
    }
}

/// A memory kill there rules it out. This number says less.
#[test]
fn a_refused_process_before_a_limit_keeps_the_repeat() {
    let plan = fixture::subscription_plan();
    for refused in [Some(3), None] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        STOPPED.set(Some(Box::new(move |stopped, _| {
            stopped.counts.refused_processes = refused;
        })));
        let trial = next(&mut runner, &broker, |_| limited()).unwrap();
        assert_eq!(trial.report().refused_processes, refused);
        let limit = trial.provider().unwrap().provider_limit;
        assert_eq!(limit, Some(ProviderLimit::Allowance));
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
            &mut |_: &str| accepted(1),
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
    // The lease of an earlier plan has no room for a wait that hides a late start.
    for earlier in [false, true] {
        let plan = timed(3, earlier);
        let fake = Fake::new(|worker, _| {
            assert!(worker.ask(1).is_some());
            worker.answer();
        });
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        // Reserve four seconds before handoff. The lease has ample setup grace.
        // The broker sees the real time again right before it checks the request.
        let broker = Arc::new(broker);
        let peer = broker.clone();
        broker::tests::set_time(&broker, boot_ms() - 4000);
        RECORDED.set(Some(Box::new(move || {
            broker::tests::set_time(&peer, boot_ms());
        })));
        let trial = next(&mut runner, &broker, |_| accepted(1)).unwrap();
        RECORDED.take();
        assert_eq!(trial.report().end, End::Collected);
        assert_eq!(broker.calls(), Ok(1));
    }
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
    // This attempt already got back all it can, and the retry is just beyond
    // its deadline. By the time the refusal arrives, the remaining wait fits
    // in a fresh attempt.
    WAITED.set(600_000);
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
        Measure::known(600_000)
    );
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(turn.retry_of.as_ref(), Some(&first.report().attempt));
    let mut notices = Vec::new();
    let second = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| accepted(1),
            &never(),
            |at| {
                assert_eq!(at, Wait::Pause(retry));
                notices.push(at);
                broker::tests::set_time(&broker, pause_until(at));
            },
        )
        .unwrap();
    assert_eq!(notices, [Wait::Pause(retry)]);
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
        &mut |_: &str| panic!(),
        &cancel,
        |at| {
            cancel.store(true, Ordering::Relaxed);
            broker::tests::set_time(&broker, pause_until(at));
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
                &mut |_: &str| panic!(),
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
                &mut |_: &str| limited(),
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

/// The part of an attempt that talks to the provider, without a worker.
fn talking(test: impl FnOnce(&mut Talk<'_>, &mut Inference<'_>, Subscription)) {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|_, _| panic!());
    let (_runner, _dir, broker, terms) = start(&fake, &plan);
    let lease = broker
        .reserve_subscription(terms, Id::of(b"attempt"))
        .unwrap();
    let mut to = Inference {
        broker: &broker,
        lease,
        request_cap: 1,
        provider: &mut |_: &str| panic!(),
    };
    let (stream, _worker) = UnixStream::pair().unwrap();
    let mut quiet = |_| {};
    let mut talk = Talk {
        program: None,
        pool: None,
        db: &Connection::open_in_memory().unwrap(),
        plan: &plan,
        stream: &stream,
        session: "one",
        heard: Default::default(),
        halt: &|_| true,
        after: 0,
        offline: Default::default(),
        breaks: Default::default(),
        cancel: &never(),
        watch: Watch::new(Reading::now(), TimeLimit::at(i64::MAX)),
        timing: Default::default(),
        on_wait: RefCell::new(&mut quiet),
        remaining: 1,
        pending: None,
        summary: None,
        operations: 0,
        recorder: None,
    };
    test(&mut talk, &mut to, terms);
}

/// The broker asks just before the request leaves. In an outage the deadline has
/// moved since the last look.
#[test]
fn the_broker_hears_the_deadline_of_this_moment() {
    talking(|talk, _, _| {
        let limit = TimeLimit {
            first: 1000,
            back: Some(5000),
        };
        let looks = [0, 0, 900, 1800].map(|at| (at, at));
        talk.watch = Watch::scripted(&looks, limit);
        talk.watch.wait(talk.watch.mark(), i64::MAX, false);
        let call = Calling {
            talk,
            approval: None,
        };
        assert_eq!([(); 2].map(|()| call.deadline()), [Some(1900), Some(2800)]);
    });
}

#[test]
fn waking_at_the_deadline_after_a_short_pause_is_a_timeout_before_grading() {
    // Check the decision before the final stop also rules out a repeat
    // because of the long gap between coordinator observations.
    talking(|talk, to, terms| {
        let now = boot_ms();
        broker::tests::set_time(to.broker, now + 2000);
        peer_pause(to.broker, terms);
        let deadline = now + 10000;
        // It looks before the pause and twice at its start.
        let mut looks = vec![(now, now); 3];
        looks.resize(20, (deadline, deadline));
        talk.watch = Watch::scripted(&looks, TimeLimit::at(deadline));
        let ended = talk.subscribed(to, 1, "question").unwrap_err();
        assert_eq!(ended, (End::Timeout, "no answer in time".into()));
        assert_eq!(talk.timing.limit, None);
        assert_eq!(talk.operations, 0);
    });
}

#[test]
fn waking_late_adds_nothing_to_the_pause_after_a_broken_reply() {
    talking(|talk, to, _| {
        let now = boot_ms();
        // After the start of the pause this clock is much faster than the real
        // one. So it is already late when the pause ends.
        let looks = (0..100).map(|n| now + 900 * (n - 2).max(0));
        let looks: Vec<_> = looks.map(|at| (at, at)).collect();
        let limit = TimeLimit {
            first: now + 1_000_000,
            back: Some(600_000),
        };
        talk.watch = Watch::scripted(&looks, limit);
        talk.resend(to, None).unwrap();
        let waited = talk.watch.waited_ms();
        assert!((1000..1800).contains(&waited), "{waited}");
    });
}

/// Whoever wakes up after the end of a pause asks once more before it goes on.
#[test]
fn a_late_look_still_hears_of_a_later_end() {
    twice(|| {
        let mut heard = None;
        talking(|talk, to, terms| {
            let now = boot_ms();
            let limit = TimeLimit {
                first: now + 10_000,
                back: Some(600_000),
            };
            talk.watch = Watch::new(Reading::now(), limit);
            let (broker, (sender, told)) = (to.broker, mpsc::channel());
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    let before = (now + 1100 - boot_ms()).max(0);
                    sleep(Duration::from_millis(before as u64));
                    let longer = Simulated::Refused(Declined::Rate {
                        retry_at_boot_ms: Some(now + 2600),
                    });
                    peer_refused(broker, terms, longer);
                    sender.send(()).unwrap();
                });
                // That is later than its own pause of a second, but it is never
                // away for so long.
                ON_PAUSE.set(Some(Box::new(move || {
                    sleep(Duration::from_millis(600));
                    ON_PAUSE.set(Some(Box::new(move || told.recv().unwrap())));
                })));
                talk.resend(to, None).unwrap();
            });
            if talk.watch.absent() {
                return;
            }
            let (over, waited) = (boot_ms() - now, talk.watch.waited_ms());
            assert!(over >= 2600 && waited >= 2400, "{over} {waited}");
            heard = Some(());
        });
        heard
    });
}

/// What nobody knew before the deadline does not earn a repeat either.
#[test]
fn a_later_end_after_the_deadline_changes_nothing() {
    talking(|talk, to, terms| {
        let now = boot_ms();
        let longer = Simulated::Refused(Declined::Rate {
            retry_at_boot_ms: Some(now + 5000),
        });
        peer_refused(to.broker, terms, longer);
        // It has 1500 ms, and its own pause of a second comes back.
        let limit = TimeLimit {
            first: now + 1500,
            back: Some(1000),
        };
        // The broker answers between the last two looks.
        let looks = [0, 0, 0, 800, 900, 1800, 2700].map(|ms| (now + ms, now + ms));
        talk.watch = Watch::scripted(&looks, limit);
        let ended = talk.resend(to, None).unwrap_err();
        assert_eq!(ended, (End::Timeout, "no answer in time".into()));
        assert_eq!(talk.timing.limit, None);
    });
}

/// The broker counts from a slightly later start, so for it there can still be
/// a moment left.
#[test]
fn a_later_end_has_to_leave_time_before_the_last_deadline_of_the_coordinator() {
    talking(|talk, to, terms| {
        let now = boot_ms();
        let longer = Simulated::Refused(Declined::Rate {
            retry_at_boot_ms: Some(now + 2500),
        });
        peer_refused(to.broker, terms, longer);
        let limit = TimeLimit {
            first: now + 1500,
            back: Some(1000),
        };
        talk.watch = Watch::scripted(&[(now, now); 100], limit);
        let (end, _) = talk.resend(to, None).unwrap_err();
        assert_eq!(end, End::Interrupted);
        assert_eq!(talk.timing.limit, Some(ProviderLimit::Rate));
    });
}

/// The provider usually needs a while. But in a plan of an earlier version the
/// worker would pay for that.
#[test]
fn a_pause_before_a_repeat_is_only_long_if_the_time_comes_back() {
    tests::RESEND_MS.set(subscription::RESEND_MS);
    for (back, pauses) in [
        (Some(600_000), [5_000, 30_000]),
        (Some(0), [5_000, 30_000]),
        (None, [1_000, 2_000]),
    ] {
        talking(|talk, _, _| {
            let limit = TimeLimit {
                first: i64::MAX / 2,
                back,
            };
            talk.watch = Watch::new(Reading::now(), limit);
            let shown = [1, 2].map(|in_a_row| {
                talk.breaks.in_a_row = in_a_row;
                talk.resend_ms()
            });
            assert_eq!(shown, pauses, "{back:?}");
        });
    }
}

#[test]
fn a_new_limit_after_a_long_absence_does_not_earn_a_repeat() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let turn = runner.turn().unwrap().unwrap();
    // Nobody can say when this line came.
    let answer = json!({"version":2,"session":&*turn.attempt,"answer":"done"});
    STOPPED.set(Some(Box::new(move |stopped, _| {
        stopped.unread.extend(format!("{answer}\n").as_bytes());
    })));
    let trial = runner
        .run_subscription(
            turn,
            &broker,
            principal(),
            &mut |_: &str| pause(),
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

#[derive(Clone, Copy, Debug)]
enum Stop {
    Allowance,
    Rate,
    Deadline,
}

impl Stop {
    fn reply(self, broker: &Broker, seconds: u64) -> (Simulated, String) {
        let now = boot_ms();
        let timeout = 1000 * seconds as i64;
        let retry = match self {
            Self::Allowance => return limited(),
            Self::Rate => now + timeout + 1000,
            Self::Deadline => {
                // Fits a fresh attempt but misses the last possible deadline.
                broker::tests::set_time(broker, now + 1000);
                now + timeout
            }
        };
        (
            Simulated::Refused(Declined::Rate {
                retry_at_boot_ms: Some(retry),
            }),
            String::new(),
        )
    }
}

#[test]
fn queued_messages_decide_the_result_before_a_provider_repeat() {
    queued_messages(Stop::Allowance);
}

#[test]
fn queued_messages_decide_the_result_before_a_rate_stop() {
    queued_messages(Stop::Rate);
}

#[test]
fn queued_messages_decide_the_result_before_a_pause_beyond_the_deadline() {
    queued_messages(Stop::Deadline);
}

/// What a worker did while the provider was busy, then this refusal.
fn queued_messages(stop: Stop) {
    use End::{Collected, Interrupted, Protocol, Refused};
    use std::net::Shutdown;
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Sent {
        Nothing,
        Partial,
        Request,
        Pass,
        Fail,
        ThenExit,
        AfterRequests,
        Bad,
        WrongId,
        OverBudget,
        TooLong,
        Marker,
        Secret,
        LastAnswer,
        LateAnswer,
        LateBad,
        LateExtra,
        Memory,
        LongAnswer,
        Shut(Shutdown),
        ShutAnswer,
        ShutEnded,
    }
    use Sent::*;
    /// Found only after the stop, so nobody knows when it came.
    fn unseen(sent: Sent) -> bool {
        matches!(
            sent,
            LateAnswer | LateBad | LateExtra | LastAnswer | ThenExit | Memory
        )
    }
    let plan = fixture::subscription_plan();
    let solution = Fixture::load().case(&plan.schedule()[0].task_id, "solutions")
        ["reference"]["src/rates.def"]["data"].as_str().unwrap().to_owned();
    let seconds = plan.timeout_seconds();
    for (sent, end, grade) in [
        (Nothing, Interrupted, "infra"),
        (Partial, Interrupted, "infra"),
        (Request, Interrupted, "infra"),
        (Pass, Collected, "verified"),
        (Fail, Collected, "requirement"),
        (ThenExit, Collected, "requirement"),
        (AfterRequests, Collected, "requirement"),
        (Bad, Protocol, "abandoned"),
        (WrongId, Protocol, "abandoned"),
        (OverBudget, Refused, "abandoned"),
        (TooLong, Protocol, "abandoned"),
        (Marker, Interrupted, "uncertain"),
        (Secret, Interrupted, "uncertain"),
        (LastAnswer, Collected, "requirement"),
        (LateAnswer, Interrupted, "uncertain"),
        (LateBad, Interrupted, "uncertain"),
        (LateExtra, Interrupted, "uncertain"),
        (Memory, End::OutOfMemory, "uncertain"),
        (LongAnswer, Collected, "requirement"),
        // Even a reply could not have led to an answer.
        (Shut(Shutdown::Both), Protocol, "abandoned"),
        (Shut(Shutdown::Write), Protocol, "abandoned"),
        (Shut(Shutdown::Read), Protocol, "abandoned"),
        (ShutAnswer, Collected, "requirement"),
        (ShutEnded, Interrupted, "uncertain"),
    ] {
        twice(|| {
            let solution = solution.clone();
            // The longest lines, which no ordinary socket buffer holds.
            let long = Arc::new(Mutex::new(Vec::new()));
            let lines = long.clone();
            let (ready, queued) = mpsc::channel();
            let (taken, asked) = mpsc::channel();
            let asked = Mutex::new(asked);
            let fake = Fake::new(move |worker, _| {
                if sent == Pass {
                    fs::write(worker.project.join("src/rates.def"), &solution).unwrap();
                }
                let request = |worker: &mut Inside, id| {
                    worker.send("infer", &json!({"id":id,"input":"question"}))
                };
                request(worker, 1);
                let (mut kept, aside) = UnixStream::pair().unwrap();
                let socket = unseen(sent).then(|| std::mem::replace(&mut worker.stream, aside));
                match sent {
                    Nothing | TooLong => (),
                    Partial => worker.write(b"{"),
                    Request => request(worker, 2),
                    Pass | Fail | ThenExit | LastAnswer | LateAnswer | Memory => worker.answer(),
                    AfterRequests | OverBudget | LateExtra => {
                        request(worker, 2);
                        request(worker, 3);
                        if sent != AfterRequests {
                            request(worker, 4);
                        }
                        worker.answer();
                    }
                    Bad | LateBad => {
                        worker.write(b"nonsense\n");
                        worker.answer();
                    }
                    WrongId => request(worker, 3),
                    Shut(how) => worker.stream.shutdown(how).unwrap(),
                    ShutAnswer | ShutEnded => {
                        if sent == ShutAnswer {
                            // Stay in the socket, not behind the request.
                            let asked = asked.lock().unwrap();
                            asked.recv_timeout(Duration::from_secs(5)).unwrap();
                            worker.answer();
                        }
                        worker.stream.shutdown(Shutdown::Both).unwrap();
                    }
                    LongAnswer => {
                        let line = |body: Value| {
                            let mut line = body.to_string().into_bytes();
                            line.resize(wire::MAX_FRAME - 1, b' ');
                            [line, b"\n".to_vec()].concat()
                        };
                        let session = &worker.session;
                        let ask = |id| {
                            line(
                                json!({"version":2,"session":session,"infer":{"id":id,"input":"question"}}),
                            )
                        };
                        let mut lines = lines.lock().unwrap();
                        lines.extend(ask(2));
                        lines.extend(line(json!({"version":2,"session":session,"answer":"done"})));
                    }
                    Marker => worker.write(&canary().as_bytes()[..4]),
                    Secret => {
                        // The marker is visible only after JSON decoding.
                        let escaped = canary()
                            .bytes()
                            .map(|c| format!("\\u{c:04x}"))
                            .collect::<String>();
                        let msg = json!({"version":2,"session":worker.session,"infer":{"id":2,"input":"here"}});
                        worker.write(format!("{msg}\n").replace("here", &escaped).as_bytes());
                    }
                }
                if let Some(socket) = socket {
                    drop(std::mem::replace(&mut worker.stream, socket));
                    kept.read_to_end(&mut lines.lock().unwrap()).unwrap();
                }
                if sent == Pass {
                    // Nothing after the answer is interpreted.
                    worker.write(canary().as_bytes());
                }
                ready.send(()).unwrap();
                if sent == Shut(Shutdown::Read) {
                    // Hold the other direction open until the runner stops it.
                    while worker.stream.write(&[]).is_ok() {
                        sleep(Duration::from_millis(5));
                    }
                } else {
                    assert_eq!(worker.line(), None);
                }
            });
            fake.0.lasting.store(sent != ShutEnded, Ordering::Relaxed);
            let (mut runner, _dir, broker, _) = start(&fake, &plan);
            broker::tests::concurrent::before_reply(&broker, move || {
                taken.send(()).unwrap();
                queued.recv_timeout(Duration::from_secs(5)).unwrap();
            });
            STOPPED.set(Some(Box::new(move |stopped, start| {
                if unseen(sent) {
                    stopped.unread.extend(&*long.lock().unwrap());
                }
                match sent {
                    // Nothing after the answer is interpreted.
                    LastAnswer => stopped.unread.extend(canary().as_bytes()),
                    TooLong => stopped.unread.resize(wire::MAX_FRAME, b' '),
                    Marker => stopped.unread.extend(&canary().as_bytes()[4..]),
                    LateAnswer | LateBad | LateExtra => stopped.at = start + 1000 * seconds as i64,
                    ThenExit => stopped.exit_code = Some(0),
                    Memory => stopped.counts.oom_kills = Some(1),
                    LongAnswer => {
                        let long = long.lock().unwrap();
                        (stopped.unread, stopped.more) = sandbox::unread(&long[..]);
                    }
                    _ => (),
                }
            })));
            let trial = next(&mut runner, &broker, |_| {
                stop.reply(&broker, plan.longest_seconds())
            })
            .unwrap();
            let waits = LINGERED.take();
            if stalled(&trial) {
                return None;
            }
            let p = trial.provider().unwrap();
            let report = trial.report();
            assert_eq!(report.end, end, "{stop:?} {sent:?}: {:?}", report.detail);
            // An answer that is here already need not wait for the worker.
            let waited = matches!(sent, Shut(_) | ShutEnded);
            assert_eq!(waits, u32::from(waited), "{stop:?} {sent:?}");
            assert_eq!(p.calls.len(), 1);
            assert_eq!(p.calls[0].outcome, CallOutcome::Refused);
            assert_eq!(broker.calls(), Ok(1));
            let repeat = grade == "infra";
            let limit = match stop {
                Stop::Allowance => ProviderLimit::Allowance,
                _ => ProviderLimit::Rate,
            };
            assert_eq!(
                p.provider_limit,
                repeat.then_some(limit),
                "{stop:?} {sent:?}"
            );
            let turn = runner.turn().unwrap().unwrap();
            assert_eq!(turn.cell, usize::from(!repeat), "{stop:?} {sent:?}");
            assert_eq!(turn.retry_of.is_some(), repeat);
            // Grading depends on this end and evidence, not which kind
            // of refusal arrived. Check each verdict on the first pass.
            if matches!(stop, Stop::Allowance) || matches!(sent, Pass | Fail) {
                check_grade(runner, &fake, &plan, grade);
            }
            Some(())
        });
    }
}

/// A wait inside of the write would be one in which nobody listens.
#[test]
fn a_slow_reader_only_gets_what_surely_fits() {
    let (stream, _reader) = UnixStream::pair().unwrap();
    stream
        .set_write_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let bytes = vec![b'x'; 1 << 20];
    let error = loop {
        match sandbox::offered(&stream, &bytes) {
            Ok(n) => assert!(0 < n && n <= 1 << 16, "{n}"),
            Err(error) => break error,
        }
    };
    assert!(again(&error), "{error}");
}

/// The conversation is over once a reply cannot be delivered. A worker that
/// goes on writing cannot hold up the stop or a cancellation.
#[test]
fn a_slow_writer_cannot_delay_the_stop_after_shutting_its_connection() {
    for (declared, cancelled) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut request = match declared {
            true => fixture::subscription_request(),
            false => fixture::request(),
        };
        request.config.timeout_seconds = 10;
        let plan = lock_plan(request);
        let (ready, shut) = mpsc::channel();
        let fake = Fake::new(move |worker, _| {
            worker.send("infer", &json!({"id":1,"input":"question"}));
            worker.stream.shutdown(std::net::Shutdown::Read).unwrap();
            ready.send(()).unwrap();
            // More often than a read of the runner gives up.
            for _ in 0..300 {
                if worker.stream.write(b" ").is_err() {
                    break;
                }
                sleep(Duration::from_millis(20));
            }
        });
        fake.0.lasting.store(true, Ordering::Relaxed);
        let cancel = Arc::new(never());
        if cancelled {
            let cancel = cancel.clone();
            ON_LINGER.set(Some(Box::new(move || {
                cancel.store(true, Ordering::Relaxed)
            })));
        }
        let wait = move || shut.recv_timeout(Duration::from_secs(5)).unwrap();
        let trial = if declared {
            let (mut runner, _dir, broker, _) = start(&fake, &plan);
            broker::tests::concurrent::before_reply(&broker, wait);
            let turn = runner.turn().unwrap().unwrap();
            let script = &mut |_: &str| limited();
            runner.run_subscription(turn, &broker, principal(), script, &cancel, |_| {})
        } else {
            let account = Account::new(1, 1);
            let mut runner = fake.create_for(&plan, &account).unwrap();
            broker::tests::concurrent::before_reply(&account.broker, wait);
            let turn = runner.turn().unwrap().unwrap();
            let mut script = |_: &str| (demand(), "text".to_owned());
            let inference = account.inference(&turn, &mut script).unwrap();
            runner.run(turn, Some(inference), &cancel)
        };
        let trial = trial.unwrap();
        let end = [End::Protocol, End::Cancelled][usize::from(cancelled)];
        assert_eq!(trial.report().end, end, "{declared} {cancelled}");
        let ms = trial.report().duration_ms.unwrap();
        assert!(ms < 3_000, "{declared} {cancelled}: {ms} ms");
        if declared {
            assert_eq!(trial.provider().unwrap().provider_limit, None);
        }
    }
}

#[test]
fn queued_lines_keep_the_frame_bound_and_request_order() {
    let plan = fixture::subscription_plan();
    let session = "c".repeat(32);
    let read = |bytes: &[u8]| {
        // In one piece, and then byte by byte as far as it goes.
        let [mut whole, mut parts] = [(); 2].map(|()| Heard::default());
        whole.after(2);
        parts.after(2);
        whole.received.extend(bytes);
        let all = whole.next(None, &plan, &session, 3);
        let found = bytes.iter().find_map(|&byte| {
            parts.received.push(byte);
            parts.next(None, &plan, &session, 3)
        });
        assert_eq!(found, all);
        all
    };
    let answer = json!({"version":2,"session":session,"answer":"done"});
    let request = |id| json!({"version":2,"session":session,"infer":{"id":id,"input":"question"}});
    let done = Some(Ok("done".to_string()));
    assert_eq!(read(format!("{}\n{answer}\n", request(3)).as_bytes()), done);
    let too_many = format!("{}\n{}\n{answer}\n", request(3), request(4));
    assert_eq!(
        read(too_many.as_bytes()).unwrap().unwrap_err().0,
        End::Refused
    );
    for wrong in [request(2).to_string(), request(4).to_string(), "bad".into()] {
        let lines = format!("{wrong}\n{answer}\n");
        assert_eq!(
            read(lines.as_bytes()).unwrap().unwrap_err().0,
            End::Protocol
        );
    }

    let mut bytes = answer.to_string().into_bytes();
    bytes.resize(wire::MAX_FRAME - 1, b' ');
    assert_eq!(read(&bytes), None);
    bytes.push(b'\n');
    assert_eq!(read(&bytes), done);
    bytes.pop();
    bytes.push(b' ');
    assert_eq!(read(&bytes).unwrap().unwrap_err().0, End::Protocol);
    bytes.push(b'\n');
    assert_eq!(read(&bytes).unwrap().unwrap_err().0, End::Protocol);

    for (size, more) in [(wire::MAX_QUEUED, false), (wire::MAX_QUEUED + 1, true)] {
        let (kept, cut) = sandbox::unread(&vec![b' '; size][..]);
        assert_eq!((kept.len(), cut), (size, more));
    }
}
