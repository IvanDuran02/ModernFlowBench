//! An attempt gets back the time in which it had to wait for its provider, up to
//! ten minutes. A plan of an earlier version gives nothing back.
use super::*;
use CallOutcome::{Accepted, Broken, Refused, Unsent};

const BACK_MS: i64 = 600_000;

fn busy(ms: i64) -> Outcome {
    Outcome::Refused(Declined::Rate {
        retry_at_boot_ms: Some(boot_ms() + ms),
    })
}

/// It asks once. Then it answers, or it does nothing at all.
fn worker(idle: bool) -> Fake {
    Fake::new(move |worker, _| {
        if worker.ask(1).is_some() {
            match idle {
                true => assert_eq!(worker.line(), None),
                false => worker.answer(),
            }
        }
    })
}

/// Sends until the provider has nothing more to say. Returns how long it waited,
/// or nothing if this computer stood still in between.
fn send(
    runner: &mut Runner<'_>,
    broker: &Broker,
    provider: impl FnMut(&Call<'_>) -> Outcome,
) -> Option<(Trial, i64)> {
    let mut provider = Counting(vec![], provider);
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner
        .run_subscription(turn, broker, principal(), &mut provider, &never(), |_| ())
        .unwrap();
    if trial.report().paused_ms != Some(0) {
        return None;
    }
    assert_eq!(provider.0.len(), outcomes(&trial).len());
    let waited = &trial.provider().unwrap().allowance_wait_ms;
    let waited = *waited.value().unwrap() as i64;
    Some((trial, waited))
}

fn at_once<T: Sync>(cases: &[T], run: impl Fn(&T) -> Option<()> + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(|| twice(|| run(case)));
        }
    });
}

#[test]
fn a_timeout_counts_if_all_of_the_wait_came_back() {
    // How long it has waited already, and for how long it waits now.
    let cases = [
        (BACK_MS, 0, "task_timeout"),
        (BACK_MS + 1, 0, "infra"),
        (BACK_MS - 2500, 1000, "task_timeout"),
        (BACK_MS - 300, 1000, "infra"),
    ];
    at_once(&cases, |&(before, pause, reason)| {
        let plan = plan(3, 3);
        let fake = worker(true);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        WAITED.set(before);
        let mut pauses = (pause > 0).then_some(pause);
        let (trial, waited) = send(&mut runner, &broker, |_| {
            pauses.take().map_or_else(|| reply(1), busy)
        })?;
        let report = trial.report();
        assert_eq!(report.end, End::Timeout, "{before} {pause} {report:?}");
        // The broker itself begins the pause a moment after the refusal.
        assert!((before..before + pause + 200).contains(&waited), "{waited}");
        assert!(pause == 0 || waited > before, "{waited}");
        let duration = report.duration_ms.unwrap() as i64;
        let deadline = 3000 + waited.min(BACK_MS);
        assert!(duration >= deadline, "{duration} {deadline}");
        assert!(duration < deadline + 1000, "{duration} {deadline}");
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        check_grade(runner, &fake, &plan, reason);
        Some(())
    });
}

/// Three seconds are left to wait, and four to work. Only both together are
/// enough for the shorter pause.
#[test]
fn a_pause_has_to_leave_time_before_the_last_possible_deadline() {
    let cases = [(false, true), (false, false), (true, true), (true, false)];
    at_once(&cases, |&(broken, fits)| {
        let plan = plan(4, 3);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        WAITED.set(BACK_MS - 3000);
        let (mut calls, mut last) = (0, None);
        let (trial, waited) = send(&mut runner, &broker, |call| {
            calls += 1;
            let pause = if fits { 4700 } else { 7000 };
            match calls {
                1 if broken => broke(Some(boot_ms() + pause)),
                1 => busy(pause),
                _ => {
                    last = call.left();
                    reply(1)
                }
            }
        })?;
        let report = trial.report();
        let case = format!("{broken} {fits} {report:?}");
        let first = if broken { Broken } else { Refused };
        let limit = trial.provider().unwrap().provider_limit;
        if fits {
            // It waited longer than it got back, so less than four are left.
            assert_eq!(report.end, End::Collected, "{case}");
            assert_eq!(outcomes(&trial), [first, Accepted], "{case}");
            assert!(waited >= BACK_MS + 1500, "{case} {waited}");
            let left = last.unwrap().send;
            assert!(left <= Duration::from_millis(2300), "{case} {left:?}");
            check_grade(runner, &fake, &plan, "requirement");
            return Some(());
        }
        assert_eq!(outcomes(&trial), [first], "{case}");
        // Nobody begins such a pause.
        assert!(waited < BACK_MS - 2000, "{case} {waited}");
        let turn = runner.turn().unwrap().unwrap();
        if broken {
            assert_eq!((report.end, limit), (End::Unsettled, None), "{case}");
            assert_eq!((turn.cell, turn.retry_of), (1, None), "{case}");
            check_grade(runner, &fake, &plan, "uncertain");
        } else {
            let ended = (End::Interrupted, Some(ProviderLimit::Rate));
            assert_eq!((report.end, limit), ended, "{case}");
            assert_eq!(turn.retry_of.as_ref(), Some(&report.attempt), "{case}");
            check_grade(runner, &fake, &plan, "infra");
        }
        Some(())
    });
}

#[test]
fn a_reply_that_breaks_off_in_time_gives_all_of_it_back() {
    let cases = [(true, false), (false, false), (true, true)];
    at_once(&cases, |&(before, earlier)| {
        let plan = timed(3, earlier);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut left = Vec::new();
        let (trial, waited) = send(&mut runner, &broker, |call| {
            left.push(call.left().unwrap());
            if left.len() == 2 {
                return reply(1);
            }
            let end = Duration::from_millis(if before { 700 } else { 0 });
            while call.left().unwrap().send > end {
                sleep(Duration::from_millis(5));
            }
            broke(None)
        })?;
        let report = trial.report();
        let case = format!("{before} {earlier} {report:?}");
        if before && !earlier {
            assert_eq!(report.end, End::Collected, "{case}");
            assert_eq!(outcomes(&trial), [Broken, Accepted], "{case}");
            let [first, second] = left[..] else { panic!() };
            // The call took all but the last 700 ms, and the pause a second.
            let lost = first.send.as_millis() as i64 - 700 + 1000;
            assert!(waited >= lost - 10, "{case} {waited} {lost}");
            assert!(report.duration_ms > Some(3000), "{case}");
            let lost = first.send.saturating_sub(second.send);
            assert!(lost < Duration::from_millis(1500), "{case} {lost:?}");
            // A late reply has the same time as before.
            let after = [first, second].map(|left| left.reply - left.send);
            assert_eq!(after[0], after[1], "{case}");
            let most = Duration::from_secs(20);
            assert!(!after[0].is_zero() && after[0] <= most, "{case} {after:?}");
            check_grade(runner, &fake, &plan, "requirement");
        } else {
            assert_eq!(report.end, End::Unsettled, "{case}");
            assert_eq!(outcomes(&trial), [Broken], "{case}");
            assert_eq!(waited > 0, earlier, "{case} {waited}");
            check_grade(runner, &fake, &plan, "uncertain");
        }
        Some(())
    });
}

/// What the provider says just before the deadline still counts if the records
/// of it take longer than the time that was left. So does the record of the next
/// try in an outage.
#[test]
fn a_slow_disk_moves_nothing_behind_the_deadline() {
    type Said = fn() -> Outcome;
    let cases: [(CallOutcome, Option<ProviderLimit>, Said); 4] = [
        (Unsent, None, || Outcome::Unsent),
        (Broken, None, || broke(None)),
        (Refused, None, || busy(1500)),
        (Refused, Some(ProviderLimit::Allowance), || {
            Outcome::Refused(Declined::Allowance {
                reset_boot_ms: None,
            })
        }),
    ];
    at_once(&cases, |&(first, limit, said)| {
        let plan = plan(3, 3);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let slow = || sleep(Duration::from_millis(1200));
        tests::RETURNED.set(Some(Box::new(slow)));
        let mut left = Vec::new();
        let sent = send(&mut runner, &broker, |call| {
            if left.is_empty() {
                while call.left().unwrap().send > Duration::from_millis(700) {
                    sleep(Duration::from_millis(5));
                }
            }
            left.push(call.left().unwrap().send);
            if left.len() > 1 {
                return reply(1);
            }
            if first == Unsent {
                let slow = || sleep(Duration::from_millis(900));
                tests::RECORDED.set(Some(Box::new(slow)));
            }
            said()
        });
        tests::RECORDED.take();
        let (trial, waited) = sent?;
        let report = trial.report();
        let case = format!("{first:?} {limit:?} {report:?}");
        assert_eq!(trial.provider().unwrap().provider_limit, limit, "{case}");
        if limit.is_some() {
            // Nobody waits for the next window.
            assert_eq!(waited, 0, "{case}");
            assert_eq!(report.end, End::Interrupted, "{case}");
            assert_eq!(outcomes(&trial), [first], "{case}");
            let turn = runner.turn().unwrap().unwrap();
            assert_eq!(turn.retry_of.as_ref(), Some(&report.attempt), "{case}");
            check_grade(runner, &fake, &plan, "infra");
            return Some(());
        }
        // Without that time it would have been over by now.
        assert!(waited >= 1200, "{case} {waited}");
        assert_eq!(outcomes(&trial), [first, Accepted], "{case}");
        // Only the lost call itself adds to that. A refused one was no loss.
        let most = if first == Refused {
            left[0]
        } else {
            Duration::from_secs(3)
        };
        assert!(left[1] <= most, "{case} {left:?}");
        // A busy computer can need more than that for the answer.
        if report.end == End::Collected {
            check_grade(runner, &fake, &plan, "requirement");
        }
        Some(())
    });
}

/// The time of the worker stands still in an outage, also while the next try is
/// written down and after somebody else's pause within it. Nobody looks at the
/// end of that pause, because the ledger is busy.
#[test]
fn no_time_runs_out_between_the_tries_of_an_outage() {
    twice(|| {
        let plan = plan(4, 3);
        let fake = asking(2);
        let (mut runner, dir, broker, terms) = start(&fake, &plan);
        let mut left = Vec::new();
        let sent = send(&mut runner, &broker, |call| {
            if left.is_empty() {
                while call.left().unwrap().send > Duration::from_secs(2) {
                    sleep(Duration::from_millis(5));
                }
            }
            left.push(call.left().unwrap().send);
            match left.len() {
                1 => reply(1),
                6 => reply(2),
                n => {
                    if n == 3 {
                        let until = boot_ms() + 2500;
                        let refused = Simulated::Refused(Declined::Rate {
                            retry_at_boot_ms: Some(until),
                        });
                        peer_refused(&broker, terms, refused);
                        let ledger = Connection::open(dir.0.join("runner.sqlite3")).unwrap();
                        std::thread::spawn(move || {
                            let before = (until - 50 - boot_ms()).max(0);
                            sleep(Duration::from_millis(before as u64));
                            ledger.execute_batch("BEGIN EXCLUSIVE").unwrap();
                            sleep(Duration::from_millis(750));
                            ledger.execute_batch("ROLLBACK").unwrap();
                        });
                    }
                    // Three of these take longer than all that is left.
                    let slow = || sleep(Duration::from_millis(700));
                    tests::RECORDED.set(Some(Box::new(slow)));
                    Outcome::Unsent
                }
            }
        });
        tests::RECORDED.take();
        let (trial, waited) = sent?;
        assert_eq!(trial.report().end, End::Collected, "{:?}", trial.report());
        let tried = [Accepted, Unsent, Unsent, Unsent, Unsent, Accepted];
        assert_eq!(outcomes(&trial), tried);
        assert!(waited >= 3 * 1700 + 3200, "{waited}");
        let lost = left[1].saturating_sub(left[5]);
        assert!(lost < Duration::from_millis(400), "{left:?}");
        check_grade(runner, &fake, &plan, "requirement");
        Some(())
    });
}

/// Another attempt on this account hears during a pause that it lasts longer.
/// Its call is already on its way. Returns whether that was soon enough.
fn extended(
    broker: &Arc<Broker>,
    terms: Subscription,
    first: i64,
    last: i64,
) -> mpsc::Receiver<bool> {
    let (broker, (going, goes)) = (broker.clone(), mpsc::channel());
    let (sender, told) = mpsc::channel();
    std::thread::spawn(move || {
        let peer = broker.reserve_subscription(terms, Id::of(b"peer")).unwrap();
        let request = Request {
            scope: peer.scope(),
            request: Id::of(b"request"),
            request_cap: 1,
        };
        let limit = broker.infer_while(&peer, request, &(), |_| {
            going.send(()).unwrap();
            let before = (first - 800 - boot_ms()).max(0);
            sleep(Duration::from_millis(before as u64));
            Outcome::Refused(Declined::Rate {
                retry_at_boot_ms: Some(last),
            })
        });
        assert_eq!(limit.unwrap_err(), Limit::Throttled(last));
        sender.send(boot_ms() < first - 200).unwrap();
    });
    goes.recv().unwrap();
    told
}

/// Nobody may ask before the later end either. At the first one the ledger is
/// busy, so the next look comes late.
#[test]
fn all_of_a_pause_that_gets_longer_comes_back() {
    type Said = fn(i64) -> Outcome;
    let cases: [(CallOutcome, bool, Said); 3] = [
        (Refused, true, |until| {
            Outcome::Refused(Declined::Rate {
                retry_at_boot_ms: Some(until),
            })
        }),
        (Broken, true, |until| broke(Some(until))),
        // Nobody knows of this pause but the attempt itself.
        (Broken, false, |_| broke(None)),
    ];
    // Until the last possible deadline there has to be time after the pause.
    let cases: Vec<_> = [true, false]
        .into_iter()
        .flat_map(|fits| cases.map(|case| (fits, case)))
        .collect();
    at_once(&cases, |&(fits, (first, named, said))| {
        let plan = plan(4, 3);
        let fake = worker(false);
        let (mut runner, dir, broker, terms) = start(&fake, &plan);
        let broker = Arc::new(broker);
        let (mut times, mut soon) = (Vec::new(), None);
        let (mut shown, mut ends) = (Vec::new(), Vec::new());
        let turn = runner.turn().unwrap().unwrap();
        let mut provider = |call: &Call<'_>| {
            times.push(boot_ms());
            if times.len() > 1 {
                return reply(1);
            }
            while call.left().unwrap().send > Duration::from_secs(2) {
                sleep(Duration::from_millis(5));
            }
            let now = boot_ms();
            let until = now + if named { 1500 } else { 1000 };
            let last = now + if fits { 3000 } else { BACK_MS + 3000 };
            soon = Some(extended(&broker, terms, until, last));
            ends = vec![until, last];
            let ledger = Connection::open(dir.0.join("runner.sqlite3")).unwrap();
            std::thread::spawn(move || {
                let before = (until - 50 - boot_ms()).max(0);
                sleep(Duration::from_millis(before as u64));
                ledger.execute_batch("BEGIN EXCLUSIVE").unwrap();
                sleep(Duration::from_millis(750));
                ledger.execute_batch("ROLLBACK").unwrap();
            });
            times.push(boot_ms());
            said(until)
        };
        let mut provider = Counting(vec![], &mut provider);
        let trial = runner
            .run_subscription(
                turn,
                &broker,
                principal(),
                &mut provider,
                &never(),
                |wait| {
                    shown.push(wait);
                    // Nobody waits for an end that is too late.
                    assert!(fits || shown.len() <= usize::from(named), "{shown:?}");
                },
            )
            .unwrap();
        let report = trial.report();
        if report.paused_ms != Some(0) || !soon.unwrap().recv().unwrap() {
            return None;
        }
        let limit = &trial.provider().unwrap();
        let waited = *limit.allowance_wait_ms.value().unwrap() as i64;
        let case = format!("{first:?} {named} {fits} {waited} {times:?} {ends:?} {report:?}");
        // The screen names an end only if the provider did.
        let mut pauses = vec![Wait::Pause(ends[0]); usize::from(named)];
        if fits {
            pauses.push(Wait::Pause(ends[1]));
        }
        assert_eq!(shown, pauses, "{case}");
        if !fits {
            assert_eq!(limit.provider_limit, Some(ProviderLimit::Rate), "{case}");
            assert_eq!(report.end, End::Interrupted, "{case}");
            assert_eq!(outcomes(&trial), [first], "{case}");
            let turn = runner.turn().unwrap().unwrap();
            assert_eq!(turn.retry_of.as_ref(), Some(&report.attempt), "{case}");
            check_grade(runner, &fake, &plan, "infra");
            return Some(());
        }
        assert_eq!(outcomes(&trial), [first, Accepted], "{case}");
        // A call whose reply breaks off is lost as well.
        let from = times[usize::from(first == Refused)];
        assert!(waited >= ends[1] - from - 300, "{case}");
        assert!(times[2] >= ends[1], "{case}");
        assert_eq!(report.end, End::Collected, "{case}");
        check_grade(runner, &fake, &plan, "requirement");
        Some(())
    });
}

/// After an outage it is the model again that can be too slow.
#[test]
fn a_connection_that_is_back_excuses_nothing() {
    twice(|| {
        let plan = plan(2, 3);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut tries = 0;
        let (trial, _) = send(&mut runner, &broker, |call| {
            tries += 1;
            if tries == 1 {
                return Outcome::Unsent;
            }
            sending_ends(call);
            Outcome::Late
        })?;
        let report = trial.report();
        assert_eq!(report.end, End::Timeout, "{report:?}");
        let detail = report.detail.as_deref().unwrap();
        assert!(detail.starts_with("At the deadline the model"), "{detail}");
        assert_eq!(outcomes(&trial), [Unsent, CallOutcome::Uncertain]);
        assert_eq!(trial.cut_off(), Some(false));
        check_grade(runner, &fake, &plan, "task_timeout");
        Some(())
    });
}

/// Nobody can tell a missing connection from one that was about to be there.
#[test]
fn a_first_try_that_lasts_until_the_deadline_is_no_excuse() {
    let cases = [
        // The sender had less time than usual, or it did not notice that.
        (true, false, "task_timeout"),
        (false, false, "task_timeout"),
        (true, true, "infra"),
    ];
    at_once(&cases, |&(noticed, earlier, reason)| {
        let plan = timed(2, earlier);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let (trial, waited) = send(&mut runner, &broker, |call| {
            if noticed {
                // It has to stop connecting a moment before the deadline.
                while call.left().unwrap().send > Duration::from_millis(200) {
                    sleep(Duration::from_millis(5));
                }
                return Outcome::NoTime;
            }
            sending_ends(call);
            Outcome::Unsent
        })?;
        let report = trial.report();
        assert_eq!(report.end, End::Timeout, "{report:?}");
        let detail = "The time ran out before there was a connection to the provider.";
        assert_eq!(report.detail.as_deref(), Some(detail));
        assert_eq!(outcomes(&trial), [Unsent]);
        assert_eq!(waited > 0, earlier, "{waited}");
        assert!(report.duration_ms >= Some(2000), "{report:?}");
        // The sandbox has to outlive every wait, with a minute for the end.
        let longest = 62 + if earlier { 0 } else { 600 };
        assert_eq!(fake.0.seconds.load(Ordering::Relaxed), longest);
        // Nobody should lose one place after the other like this.
        assert_eq!(trial.cut_off(), Some(true));
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        check_grade(runner, &fake, &plan, reason);
        Some(())
    });
}

/// The deadline cuts off a later try of the same outage.
#[test]
fn an_outage_that_began_earlier_is_never_a_loss() {
    at_once(&[false, true], |&spent| {
        let plan = plan(3, 3);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        WAITED.set(if spent { BACK_MS - 500 } else { 0 });
        let mut left = Vec::new();
        let (trial, waited) = send(&mut runner, &broker, |call| {
            left.push(call.left().unwrap().send);
            match left.len() {
                1 => Outcome::Unsent,
                2 => {
                    sending_ends(call);
                    Outcome::NoTime
                }
                _ => reply(1),
            }
        })?;
        let report = trial.report();
        if spent {
            // It has nothing left to give back.
            assert_eq!(report.end, End::Timeout, "{report:?}");
            assert_eq!(outcomes(&trial), [Unsent, Unsent]);
            assert!(waited > BACK_MS, "{waited}");
            assert_eq!(trial.cut_off(), Some(true));
            check_grade(runner, &fake, &plan, "infra");
        } else {
            assert_eq!(report.end, End::Collected, "{report:?}");
            assert_eq!(outcomes(&trial), [Unsent, Unsent, Accepted]);
            assert!(waited >= 1000 + 2500, "{waited}");
            assert!(left[2] >= Duration::from_secs(2), "{left:?}");
            assert_eq!(trial.cut_off(), Some(false));
            check_grade(runner, &fake, &plan, "requirement");
        }
        Some(())
    });
}

/// It would have gone on, but the last possible deadline came before the next
/// request could leave.
#[test]
fn an_outage_is_the_reason_even_if_the_time_ends_between_the_records() {
    twice(|| {
        let plan = plan(3, 3);
        let fake = worker(false);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        WAITED.set(BACK_MS);
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            while call.left().unwrap().send > Duration::from_millis(1600) {
                sleep(Duration::from_millis(5));
            }
            let slow = || sleep(Duration::from_millis(900));
            tests::RECORDED.set(Some(Box::new(slow)));
            Outcome::Unsent
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &never());
        tests::RECORDED.take();
        if trial.report().paused_ms != Some(0) {
            return None;
        }
        // The second one has never left.
        assert_eq!(outcomes(&trial), [Unsent, Unsent]);
        assert_eq!(provider.0.len(), 1);
        assert_eq!(trial.report().end, End::Timeout);
        let detail = "The time ran out before there was a connection to the provider.";
        assert_eq!(trial.report().detail.as_deref(), Some(detail));
        assert_eq!(trial.cut_off(), Some(true));
        check_grade(runner, &fake, &plan, "infra");
        Some(())
    });
}

/// No time of the worker runs out in an outage, but the user still decides. That
/// also holds if the only try has given up, and the worker has the rest.
#[test]
fn an_outage_ends_with_a_cancellation_or_without_the_approval() {
    type Said = fn() -> Outcome;
    let cases: [(bool, u64, Said); 4] = [
        (true, 1800, || Outcome::Unsent),
        (false, 1800, || Outcome::Unsent),
        (true, 12, || Outcome::NoTime),
        (false, 12, || Outcome::NoTime),
    ];
    at_once(&cases, |&(cancelled, seconds, said)| {
        let plan = plan(seconds, 3);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let (broker, cancel) = (Arc::new(broker), Arc::new(never()));
        let mut provider = Counting(vec![], |_: &Call<'_>| {
            // Between two tries.
            let (owner, signal) = (broker.clone(), cancel.clone());
            tests::ON_PAUSE.set(Some(Box::new(move || match cancelled {
                true => signal.store(true, Ordering::Relaxed),
                false => owner.withdraw_subscription(terms.plan).unwrap(),
            })));
            said()
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &cancel);
        let (end, detail) = match cancelled {
            true => (End::Cancelled, "cancelled"),
            false => (End::Interrupted, "Revoked"),
        };
        assert_eq!(trial.report().end, end);
        assert_eq!(trial.report().detail.as_deref(), Some(detail));
        // Not only at the deadline.
        let duration = trial.report().duration_ms;
        assert!(duration.is_some_and(|ms| ms < 10_000), "{duration:?}");
        assert_eq!(outcomes(&trial), [Unsent]);
        assert_eq!(provider.0.len(), 1);
        check_grade(runner, &fake, &plan, "uncertain");
        Some(())
    });
}
