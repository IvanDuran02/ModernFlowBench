//! A worker can answer while its last request is still open. Its edit counts
//! from then on, whatever the call costs or says.
use super::lines::{long_reply, signal};
use super::*;
use CallOutcome::{Accepted, Broken, Refused, Uncertain, Unsent};
use std::{net::Shutdown, sync::atomic::AtomicI64};

pub(super) const RATES: &str = "src/rates.def";

/// An edit that passes all checks of the first place.
pub(super) fn solution(plan: &Locked) -> String {
    let solutions = Fixture::load()
        .case(&plan.schedule()[0].task_id, "solutions")
        .clone();
    let data = &solutions["reference"][RATES]["data"];
    data.as_str().unwrap().to_owned()
}

/// Writes this, asks, answers after some time and waits for its end.
fn finishing(edit: String, after: Duration) -> Fake {
    Fake::new(move |worker, _| {
        fs::write(worker.project.join(RATES), &edit).unwrap();
        worker.send("infer", &json!({"id":1,"input":"question"}));
        sleep(after);
        worker.answer();
        assert_eq!(worker.line(), None, "a reply after the answer");
    })
}

/// Whether the only sandbox has been stopped.
fn stopped(fake: &Fake) -> bool {
    let events = fake.0.events.lock().unwrap();
    events.iter().any(|event| event.starts_with("stop"))
}

/// The provider is busy until the sandbox has been stopped.
fn until_stopped(fake: &Fake) {
    let start = Instant::now();
    while !stopped(fake) {
        assert!(start.elapsed() < Duration::from_secs(20), "nobody listened");
        sleep(Duration::from_millis(2));
    }
}

pub(super) type Waits = RefCell<Vec<Wait>>;

/// The provider is busy until the coordinator says that only the bill is
/// missing.
pub(super) fn until_told(call: &Call<'_>, waits: &Waits) {
    let start = Instant::now();
    while waits.borrow().is_empty() {
        assert!(call.left().is_some());
        assert!(start.elapsed() < Duration::from_secs(20), "nobody listened");
        sleep(Duration::from_millis(2));
    }
    assert!(matches!(waits.borrow()[..], [Wait::Bill(_)]));
}

/// One attempt with this provider. Each wait is noted.
fn attempt(
    runner: &mut Runner<'_>,
    broker: &Broker,
    provider: &mut dyn Provider,
    cancel: &AtomicBool,
    waits: &Waits,
) -> Trial {
    let turn = runner.turn().unwrap().unwrap();
    let wait = |wait| waits.borrow_mut().push(wait);
    let trial = runner.run_subscription(turn, broker, principal(), provider, cancel, wait);
    trial.unwrap()
}

pub(super) fn ended(trial: &Trial) -> (End, &str) {
    let report = trial.report();
    (report.end, report.detail.as_deref().unwrap_or_default())
}

/// The provider needs longer than the time that is left. The task is done
/// before that, or a moment too late.
#[test]
fn an_answer_in_time_is_graded_however_long_the_call_takes() {
    let plan = plan(5, 3);
    let pass = solution(&plan);
    let wrong = pass.replacen("refused", "4", 1);
    assert_ne!(pass, wrong);
    let (soon, late) = (Duration::from_millis(200), Duration::from_millis(5300));
    let moved = Duration::from_millis(500);
    let cases = [
        (&pass, 0, soon, true, End::Collected, "verified"),
        (&wrong, 0, soon, true, End::Collected, "requirement"),
        (&pass, 0, soon, false, End::Collected, "verified"),
        // In time only because of an earlier wait for the provider.
        (&pass, 4800, moved, true, End::Collected, "verified"),
        // Nobody reads it, because it may have come too late.
        (&pass, 0, late, true, End::Timeout, "task_timeout"),
        (&pass, 0, late, false, End::Timeout, "task_timeout"),
    ];
    std::thread::scope(|scope| {
        for (edit, waited, after, complete, end, grade) in cases {
            let plan = &plan;
            scope.spawn(move || {
                let run = || {
                    let fake = finishing(edit.clone(), after);
                    let (mut runner, _dir, broker, _) = start(&fake, plan);
                    let began = boot_ms();
                    WAITED.set(waited);
                    let mut provider = Counting(vec![], |call: &Call<'_>| {
                        sending_ends(call);
                        sleep(Duration::from_millis(700));
                        if end == End::Collected {
                            // The edit was taken before that.
                            for entry in fs::read_dir(&fake.0.scratch.0).unwrap() {
                                let file = entry.unwrap().path().join("work").join(RATES);
                                if file.exists() {
                                    fs::write(file, "#error too late\n").unwrap();
                                }
                            }
                        }
                        match complete {
                            true => reply(1),
                            false => Outcome::Late,
                        }
                    });
                    let waits = Waits::default();
                    let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
                    let waits = waits.into_inner();
                    if trial.report().paused_ms >= Some(1_000) {
                        return None;
                    }
                    assert!(boot_ms() - began >= 5_700);
                    let name = format!("{after:?} {complete} {grade}");
                    assert_eq!(ended(&trial).0, end, "{name}: {:?}", trial.report());
                    assert_eq!(provider.0.len(), 1, "{name}");
                    let call = if complete { Accepted } else { Uncertain };
                    assert_eq!(outcomes(&trial), [call], "{name}");
                    // The record does not say what became of the open call. Only
                    // in a timeout it means that the model was too slow.
                    let open = !complete && end != End::Timeout;
                    assert_eq!(trial.cut_off(), Some(open), "{name}");
                    // The rest of the call was no time of the worker.
                    let ms = trial.report().duration_ms.unwrap();
                    let waited = waited as u64;
                    let receipt = runner.receipts().unwrap().remove(0);
                    let activity = runner.activity(&receipt).unwrap().unwrap();
                    let observed = activity.observed().get().unwrap();
                    let busy = &observed.model;
                    assert_eq!(busy.len(), 1, "{name}");
                    assert!(busy[0][1] <= ms, "{name}: {busy:?} {ms}");
                    assert_eq!(
                        trial.provider().unwrap().allowance_wait_ms,
                        Measure::known(waited)
                    );
                    assert_eq!(trial.report().paused_ms, Some(0), "{name}");
                    if end == End::Collected {
                        assert!(ms < 5_000 + waited, "{name}: {ms}");
                        // Without the wait this would be too late.
                        assert!(waited == 0 || ms >= 5_000, "{name}: {ms}");
                        let [Wait::Bill(until)] = waits[..] else {
                            panic!("{name}: {waits:?}")
                        };
                        assert!(until > began + 5_000, "{name}");
                    } else {
                        assert!(ms >= 5_000, "{name}: {ms}");
                        assert_eq!(waits, [], "{name}");
                    }
                    assert_eq!(runner.turn().unwrap().unwrap().cell, 1, "{name}");
                    check_grade(runner, &fake, plan, grade);
                    Some(())
                };
                // A busy computer can stall more than one of them.
                let run = (0..5).find_map(|_| run());
                run.expect("every trial was stalled");
            });
        }
    });
}

/// The sandbox needs longer to stop than the time that is left. The answer comes
/// during the call, or while the worker should still read the reply.
#[test]
fn an_answer_does_not_count_if_its_sandbox_was_stopped_too_late() {
    let run = |replied: bool| {
        let plan = plan(4, 3);
        let edit = solution(&plan);
        let fake = Fake::new(move |worker, _| {
            fs::write(worker.project.join(RATES), &edit).unwrap();
            worker.send("infer", &json!({"id":1,"input":"question"}));
            if replied {
                worker.stream.read_exact(&mut [0; 9]).unwrap();
            }
            sleep(Duration::from_millis(2_000));
            worker.answer();
            while worker.stream.write(&[]).is_ok() {
                sleep(Duration::from_millis(5));
            }
        });
        let slow = || sleep(Duration::from_millis(2_100));
        *fake.0.stopping.lock().unwrap() = Some(Box::new(slow));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            if !replied {
                sending_ends(call);
                return Outcome::Late;
            }
            Outcome::Accepted {
                provider_key: Id::of(b"long"),
                units: None,
                reply: "x".repeat(300_000),
            }
        });
        let waits = Waits::default();
        let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
        let expected = (End::Interrupted, "stopped after the deadline");
        assert_eq!(ended(&trial), expected, "{replied}");
        let call = if replied { Accepted } else { Uncertain };
        assert_eq!(outcomes(&trial), [call]);
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        check_grade(runner, &fake, &plan, "uncertain");
    };
    std::thread::scope(|scope| {
        for replied in [false, true] {
            let run = &run;
            scope.spawn(move || run(replied));
        }
    });
}

/// The worker answers while the coordinator waits for room in the socket. That
/// wait takes 50 ms, so after it the time would be over.
#[test]
fn an_answer_right_before_the_deadline_is_heard_while_a_reply_is_written() {
    let last_ms = 45;
    let run = || {
        let plan = plan(1, 3);
        let needed = Arc::new(AtomicBool::new(false));
        let answer = needed.clone();
        let (answered, written) = signal();
        let written = Arc::new(written);
        let began = Arc::new(AtomicI64::new(0));
        let start_ms = began.clone();
        let fake = Fake::new(move |worker, _| {
            start_ms.store(boot_ms(), Ordering::Relaxed);
            worker.send("infer", &json!({"id":1,"input":"question"}));
            // The time can be over before the coordinator has to wait.
            while !needed.load(Ordering::Relaxed) {
                if worker.stream.write(&[]).is_err() {
                    return;
                }
                sleep(Duration::from_millis(1));
            }
            worker.answer();
            answered();
            while worker.stream.write(&[]).is_ok() {
                sleep(Duration::from_millis(5));
            }
        });
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut provider = Counting(vec![], |_: &Call<'_>| {
            let (began, answer, written) = (began.clone(), answer.clone(), written.clone());
            ON_PAUSE.set(Some(Box::new(move || {
                let until = began.load(Ordering::Relaxed) + 1_000 - last_ms;
                sleep(Duration::from_millis((until - boot_ms()).max(0) as u64));
                answer.store(true, Ordering::Relaxed);
                written();
            })));
            long_reply(false)
        });
        let waits = Waits::default();
        let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
        trial.report().end
    };
    // On a busy computer one try can be too late for everybody.
    let heard = |_| [End::Collected, End::Interrupted].contains(&run());
    assert!((0..10).any(heard));
}

/// This computer could not start a thread for it. The worker may have answered
/// in time, unless somebody looked for an answer after the call.
#[test]
fn a_call_to_which_nobody_listened_is_never_the_fault_of_the_worker() {
    type Case = (&'static str, u64, End, &'static str, &'static str);
    let cases: [Case; 4] = [
        (
            "late",
            1,
            End::Interrupted,
            "nobody could listen",
            "uncertain",
        ),
        (
            "replied late",
            1,
            End::Interrupted,
            "nobody could listen",
            "uncertain",
        ),
        ("replied", 1, End::Collected, "", "verified"),
        (
            "busy later",
            2,
            End::Timeout,
            "At the deadline",
            "task_timeout",
        ),
    ];
    let run = |&(name, calls, end, detail, grade): &Case| {
        let plan = plan(3, 3);
        let edit = solution(&plan);
        let (wrote, written) = signal();
        let fake = Fake::new(move |worker, _| {
            fs::write(worker.project.join(RATES), &edit).unwrap();
            for id in 1..calls {
                worker.ask(id).unwrap();
            }
            worker.send("infer", &json!({"id":calls,"input":"question"}));
            if calls == 1 {
                worker.answer();
            }
            wrote();
            while worker.stream.write(&[]).is_ok() {
                sleep(Duration::from_millis(5));
            }
        });
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        UNHEARD.set(true);
        let mut left = calls;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            left -= 1;
            if left > 0 {
                return reply(1);
            }
            written();
            if name != "replied" {
                sending_ends(call);
            }
            match name {
                "late" | "busy later" => Outcome::Late,
                _ => reply(2),
            }
        });
        let waits = Waits::default();
        let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
        assert!(!UNHEARD.get(), "{name}");
        let (ended, said) = ended(&trial);
        assert!(ended == end && said.starts_with(detail), "{name} {said}");
        check_grade(runner, &fake, &plan, grade);
    };
    std::thread::scope(|scope| {
        for case in &cases {
            let run = &run;
            scope.spawn(move || run(case));
        }
    });
}

/// The time of the worker is over, so nobody took anything from it.
#[test]
fn a_sleep_while_only_the_bill_is_missing_changes_nothing() {
    const CHILD: &str = "MFB_TEST_BILL_PAUSE";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let name = "trial::tests::subscriptions::sending::early::a_sleep_while_only_the_bill_is_missing_changes_nothing";
        crate::suite::tests::ran_one_test(child.args(["--exact", name]).env(CHILD, "1"));
        return;
    }
    let plan = plan(60, 3);
    let fake = finishing(solution(&plan), Duration::ZERO);
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let waits = Waits::default();
    let (began, mut told) = (boot_ms(), 0);
    let mut provider = Counting(vec![], |call: &Call<'_>| {
        until_told(call, &waits);
        told = boot_ms();
        tests::stand_still();
        reply(1)
    });
    let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
    assert_eq!(ended(&trial).0, End::Collected);
    assert_eq!(trial.report().paused_ms, Some(0));
    let ms = trial.report().duration_ms.unwrap() as i64;
    assert!(ms <= told - began, "{ms} {told} {began}");
    check_grade(runner, &fake, &plan, "verified");
}

/// It can change the bill and stop the run, but the worker has never got it.
#[test]
fn what_a_reply_says_after_the_answer_never_changes_the_verdict() {
    let text = |text: String| Outcome::Accepted {
        provider_key: Id::of(b"reply"),
        units: None,
        reply: text,
    };
    type Said = Box<dyn Fn() -> Outcome + Sync>;
    let rate = |ms: i64| {
        Outcome::Refused(Declined::Rate {
            retry_at_boot_ms: Some(boot_ms() + ms),
        })
    };
    // Whether nobody knows if the connection was still there.
    let cases: [(&str, CallOutcome, bool, Said); 14] = [
        ("a reply", Accepted, false, Box::new(|| reply(1))),
        (
            "nothing",
            Accepted,
            false,
            Box::new(move || text(String::new())),
        ),
        (
            "a NUL",
            Accepted,
            false,
            Box::new(move || text("a\0b".into())),
        ),
        (
            "a marker",
            Accepted,
            false,
            Box::new(move || text(canary())),
        ),
        (
            "too much",
            Accepted,
            false,
            Box::new(move || text("x".repeat(wire::MAX_FRAME))),
        ),
        (
            "another bill",
            Accepted,
            false,
            Box::new(|| Outcome::Billed {
                provider_key: Id::of(b"paid"),
                usd_micros: 5,
                reply: "answer".into(),
            }),
        ),
        ("a broken reply", Broken, false, Box::new(|| broke(None))),
        (
            "a broken reply and a long pause",
            Broken,
            false,
            Box::new(|| broke(Some(boot_ms() + 9_000_000))),
        ),
        ("no connection", Unsent, false, Box::new(|| Outcome::Unsent)),
        (
            "an empty allowance",
            Refused,
            false,
            Box::new(|| {
                Outcome::Refused(Declined::Allowance {
                    reset_boot_ms: Some(boot_ms() + 60_000),
                })
            }),
        ),
        (
            "a short pause",
            Refused,
            false,
            Box::new(move || rate(1_000)),
        ),
        (
            "a long pause",
            Refused,
            false,
            Box::new(move || rate(9_000_000)),
        ),
        ("no outcome", Uncertain, true, Box::new(unclear)),
        // Before the deadline this proves nothing.
        (
            "a model at work",
            Uncertain,
            true,
            Box::new(|| Outcome::Late),
        ),
    ];
    let run = |(name, outcome, lost, said): &(&str, CallOutcome, bool, Said)| {
        let (name, lost) = (*name, *lost);
        let plan = plan(120, 3);
        let fake = finishing(solution(&plan), Duration::ZERO);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let waits = Waits::default();
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            until_told(call, &waits);
            said()
        });
        let began = Instant::now();
        let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
        assert!(began.elapsed() < Duration::from_secs(40), "{name}");
        assert_eq!(ended(&trial), (End::Collected, ""), "{name}");
        assert_eq!(provider.0.len(), 1, "{name}");
        assert_eq!(outcomes(&trial), [*outcome], "{name}");
        // Nothing more is sent, so nobody waits for the provider either.
        assert_eq!(waits.borrow().len(), 1, "{name}");
        let evidence = trial.provider().unwrap();
        assert_eq!(evidence.provider_limit, None, "{name}");
        assert_eq!(evidence.allowance_wait_ms, Measure::known(0), "{name}");
        assert_eq!(trial.paid_outside(), name == "another bill", "{name}");
        assert_eq!(trial.cut_off(), Some(lost), "{name}");
        let next = runner.turn().unwrap().unwrap();
        assert_eq!((next.cell, next.retry_of.is_some()), (1, false), "{name}");
        // The account says the same as without the answer.
        let again = attempt_error(&mut runner, &broker, next);
        let stops = matches!(name, "an empty allowance" | "a long pause" | "another bill");
        assert_eq!(again.is_some(), stops, "{name}: {again:?}");
        check_grade(runner, &fake, &plan, "verified");
    };
    for some in cases.chunks(7) {
        std::thread::scope(|scope| {
            for case in some {
                let run = &run;
                scope.spawn(move || run(case));
            }
        });
    }
}

/// Why the next place cannot start.
fn attempt_error(runner: &mut Runner<'_>, broker: &Broker, turn: Turn) -> Option<Error> {
    let provider = &mut Counting(vec![], |_: &Call<'_>| reply(2));
    // A pause of the account is not what this is about.
    let cancel = never();
    let wait = |_| cancel.store(true, Ordering::Relaxed);
    let result = runner.run_subscription(turn, broker, principal(), provider, &cancel, wait);
    match result {
        Err(Error::Cancelled) | Ok(_) => None,
        Err(error) => Some(error),
    }
}

/// Before the answer the user ends the attempt, afterwards only the wait.
#[test]
fn ctrl_c_and_a_withdrawal_end_an_attempt_only_before_its_answer() {
    for (cancels, before) in [(true, true), (true, false), (false, true), (false, false)] {
        let plan = plan(60, 3);
        let (go, ready) = mpsc::channel::<()>();
        let ready = Mutex::new(ready);
        let edit = solution(&plan);
        let fake = Fake::new(move |worker, _| {
            fs::write(worker.project.join(RATES), &edit).unwrap();
            worker.send("infer", &json!({"id":1,"input":"question"}));
            let _ = ready.lock().unwrap().recv();
            worker.answer();
            assert_eq!(worker.line(), None);
        });
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let cancel = never();
        let mut go = Some(go);
        let (mut left, waits) = (None, Waits::default());
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            let end = || match cancels {
                true => cancel.store(true, Ordering::Relaxed),
                false => broker.withdraw_subscription(terms.plan).unwrap(),
            };
            if before {
                end();
                drop(go.take());
                until_stopped(&fake);
                // The answer is there as well now, and it does not count.
                sleep(Duration::from_millis(300));
            } else {
                drop(go.take());
                until_told(call, &waits);
                end();
            }
            left = Some(call.left());
            unclear()
        });
        let trial = attempt(&mut runner, &broker, &mut provider, &cancel, &waits);
        assert_eq!(provider.0.len(), 1);
        let name = format!("{cancels} {before}");
        let end = match (cancels, before) {
            (_, false) => End::Collected,
            (true, true) => End::Cancelled,
            (false, true) => End::Interrupted,
        };
        assert_eq!(ended(&trial).0, end, "{name}");
        // Nobody says that this work counts if it does not.
        assert_eq!(waits.borrow().is_empty(), before, "{name}");
        // Only the user can skip the bill.
        assert_eq!(left.unwrap().is_none(), cancels, "{name}");
        assert_eq!(outcomes(&trial), [Uncertain], "{name}");
        let lost = !(cancels && before);
        assert_eq!(trial.cut_off(), Some(lost), "{name}");
        let entry = &broker.journal(None).unwrap()[0];
        assert_eq!(entry.status, Status::Uncertain, "{name}");
        let grade = if before { "uncertain" } else { "verified" };
        check_grade(runner, &fake, &plan, grade);
    }
}

/// Nobody needs the next request any more, whatever the coordinator waits for.
#[test]
fn an_answer_ends_every_wait_before_another_request() {
    type Said = fn() -> Outcome;
    let cases: [(&str, CallOutcome, Said); 5] = [
        ("rate", Refused, || {
            Outcome::Refused(Declined::Rate {
                retry_at_boot_ms: Some(boot_ms() + 50_000),
            })
        }),
        ("broken", Broken, || broke(None)),
        ("broken with a time", Broken, || {
            broke(Some(boot_ms() + 50_000))
        }),
        ("offline", Unsent, || Outcome::Unsent),
        ("offline for a minute", Unsent, || Outcome::Unsent),
    ];
    let run = |(name, outcome, said): &(&str, CallOutcome, Said), shuts: bool| {
        let plan = plan(120, 3);
        let edit = solution(&plan);
        let (go, ready) = mpsc::channel();
        let ready = Mutex::new(ready);
        ON_PAUSE.set(Some(Box::new(move || go.send(()).unwrap())));
        let fake = Fake::new(move |worker, _| {
            fs::write(worker.project.join(RATES), &edit).unwrap();
            worker.send("infer", &json!({"id":1,"input":"question"}));
            let _ = ready.lock().unwrap().recv();
            // The shortest of these waits takes a second.
            match shuts {
                true => worker.stream.shutdown(Shutdown::Both).unwrap(),
                false => worker.answer(),
            }
        });
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        if shuts {
            *fake.0.exit.lock().unwrap() = (Some(3), Some(0));
        }
        if *name == "offline for a minute" {
            OFFLINE.set(Some(boot_ms() - OFFLINE_MS));
        }
        let mut provider = Counting(vec![], |_: &Call<'_>| said());
        let began = Instant::now();
        let waits = Waits::default();
        let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
        assert!(began.elapsed() < Duration::from_secs(40), "{name}");
        let (end, grade) = match shuts {
            true => (End::Exited, "abandoned"),
            false => (End::Collected, "verified"),
        };
        assert_eq!(ended(&trial).0, end, "{name} {shuts}");
        assert_eq!(outcomes(&trial), [*outcome], "{name} {shuts}");
        let evidence = trial.provider().unwrap();
        assert_eq!(evidence.provider_limit, None, "{name} {shuts}");
        let ms = trial.report().duration_ms.unwrap();
        let waits = recorded_waits(&runner, &trial);
        let fits = matches!(waits[..], [[from, to]] if from < to && to <= ms);
        assert!(fits, "{name} {shuts}: {waits:?} {ms}");
        check_grade(runner, &fake, &plan, grade);
    };
    std::thread::scope(|scope| {
        for case in &cases {
            for shuts in [false, true] {
                let run = &run;
                scope.spawn(move || run(case, shuts));
            }
        }
    });
}

/// The next request has not been sent yet, because the account has to wait.
#[test]
fn an_answer_ends_a_pause_that_another_plan_has_caused() {
    let plan = plan(120, 3);
    let edit = solution(&plan);
    let (go, ready) = mpsc::channel::<()>();
    let ready = Mutex::new(ready);
    let fake = Fake::new(move |worker, _| {
        fs::write(worker.project.join(RATES), &edit).unwrap();
        assert!(worker.ask(1).is_some());
        worker.send("infer", &json!({"id":2,"input":"question"}));
        let _ = ready.lock().unwrap().recv();
        worker.answer();
        assert_eq!(worker.line(), None);
    });
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let broker = Arc::new(broker);
    let peer = broker.clone();
    broker::tests::concurrent::before_reply(&broker, move || {
        let until = boot_ms() + 50_000;
        let limit = pause_of_another_plan(&peer, terms, until);
        assert_eq!(limit, Limit::Throttled(until));
    });
    let mut provider = Counting(vec![], |_: &Call<'_>| reply(1));
    let (mut waits, cancel) = (vec![], never());
    let began = Instant::now();
    let turn = runner.turn().unwrap().unwrap();
    let on_wait = |wait| {
        waits.push(wait);
        go.send(()).unwrap();
    };
    let trial =
        runner.run_subscription(turn, &broker, principal(), &mut provider, &cancel, on_wait);
    let trial = trial.unwrap();
    assert!(began.elapsed() < Duration::from_secs(40));
    assert_eq!(ended(&trial).0, End::Collected);
    assert_eq!(outcomes(&trial), [Accepted]);
    assert!(matches!(waits[..], [Wait::Pause(_)]));
    assert_eq!(trial.provider().unwrap().provider_limit, None);
    check_grade(runner, &fake, &plan, "verified");
}

/// A worker that reads nothing more can still write. Its answer may come while
/// the coordinator waits for its end.
#[test]
fn an_answer_counts_while_the_coordinator_waits_for_the_end() {
    let plan = plan(60, 3);
    let edit = solution(&plan);
    let (go, ready) = mpsc::channel::<()>();
    let ready = Mutex::new(ready);
    let fake = Fake::new(move |worker, _| {
        fs::write(worker.project.join(RATES), &edit).unwrap();
        worker.send("infer", &json!({"id":1,"input":"question"}));
        worker.stream.shutdown(Shutdown::Read).unwrap();
        let _ = ready.lock().unwrap().recv();
        worker.answer();
        while worker.stream.write(&[]).is_ok() {
            sleep(Duration::from_millis(5));
        }
    });
    fake.0.lasting.store(true, Ordering::Relaxed);
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let shared = fake.clone();
    ON_LINGER.set(Some(Box::new(move || {
        go.send(()).unwrap();
        until_stopped(&shared);
    })));
    let mut provider = Counting(vec![], |_: &Call<'_>| reply(1));
    let waits = Waits::default();
    let trial = attempt(&mut runner, &broker, &mut provider, &never(), &waits);
    assert_eq!(ended(&trial), (End::Collected, ""));
    assert_eq!(outcomes(&trial), [Accepted]);
    check_grade(runner, &fake, &plan, "verified");
}
