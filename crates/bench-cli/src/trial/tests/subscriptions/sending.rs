//! Both journals know a request before a provider gets it. A provider gets it
//! once, whatever happens then.
mod broken;
mod early;
mod lines;
mod waiting;
use super::*;
use broker::{Call, Outcome};
use tests::installed::{pinned_for, start as start_installed};

/// Notes every request that reaches it.
struct Counting<F>(Vec<String>, F);

impl<F: FnMut(&Call<'_>) -> Outcome> Provider for Counting<F> {
    fn send(&mut self, _: &str, call: &Call<'_>) -> Outcome {
        self.0.push(call.operation().hex());
        (self.1)(call)
    }
}

fn reply(n: usize) -> Outcome {
    Outcome::Accepted {
        provider_key: Id::bind(n),
        units: None,
        reply: "answer".into(),
    }
}

fn unclear() -> Outcome {
    Outcome::Uncertain {
        retry_at_boot_ms: None,
    }
}

fn broke(retry_at_boot_ms: Option<i64>) -> Outcome {
    Outcome::Broken { retry_at_boot_ms }
}

fn try_next(
    runner: &mut Runner<'_>,
    broker: &Broker,
    provider: &mut dyn Provider,
    cancel: &AtomicBool,
) -> Trial {
    let turn = runner.turn().unwrap().unwrap();
    let wait = |_| panic!("no pause");
    let trial = runner.run_subscription(turn, broker, principal(), provider, cancel, wait);
    trial.unwrap()
}

fn outcomes(trial: &Trial) -> Vec<CallOutcome> {
    let calls = &trial.provider().unwrap().calls;
    calls.iter().map(|call| call.outcome).collect()
}

/// A plan with this much time and this many calls for each attempt.
fn plan(seconds: u64, calls: u64) -> Locked {
    let mut request = fixture::subscription_request();
    request.config.timeout_seconds = seconds;
    let terms = request.config.subscription.as_mut().unwrap();
    terms.calls_per_attempt = calls;
    lock_plan(request)
}

/// It asks this often, and answers unless it gets nothing.
fn asking(times: u64) -> Fake {
    Fake::new(move |worker, _| {
        if (1..=times).all(|id| worker.ask(id).is_some()) {
            worker.answer();
        }
    })
}

#[test]
fn the_last_allowed_call_is_sent_and_the_next_one_is_not() {
    for calls in [1, 3] {
        let plan = plan(1800, calls);
        for extra in [0, 1] {
            let fake = asking(calls + extra);
            let (mut runner, dir, broker, _) = start(&fake, &plan);
            let journals = [
                (fake.dir().join("run.sqlite3"), "operation WHERE id"),
                (dir.0.join("runner.sqlite3"), "dispatch WHERE operation"),
            ];
            let mut provider = Counting(vec![], |call: &Call<'_>| {
                let id = call.operation().hex();
                for (journal, row) in &journals {
                    let known = format!("SELECT count(*) FROM {row}=?");
                    let journal = Connection::open(journal).unwrap();
                    assert_eq!(journal.query_row(&known, [&id], |r| r.get(0)), Ok(1));
                }
                Outcome::Accepted {
                    provider_key: call.operation(),
                    units: Some(5),
                    reply: "answer".into(),
                }
            });
            let trial = try_next(&mut runner, &broker, &mut provider, &never());
            let end = [End::Collected, End::Refused][extra as usize];
            assert_eq!(trial.report().end, end);
            assert_eq!(provider.0.len() as u64, calls);
            assert_eq!(broker.calls(), Ok(calls));
            let noted = trial.report().operations.iter().map(|id| id.to_string());
            assert_eq!(noted.collect::<Vec<_>>(), provider.0);
        }
    }
}

#[test]
fn nothing_is_sent_if_an_attempt_ends_between_its_records() {
    let run = |end| {
        let late = end == End::Timeout;
        let plan = plan(if late { 2 } else { 1800 }, 3);
        let fake = Fake::new(move |worker, _| {
            // Only a first call knows when the time is nearly over.
            assert!(!late || worker.ask(1).is_some());
            assert_eq!(worker.ask(1 + u64::from(late)), None);
        });
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        let (broker, cancel) = (Arc::new(broker), Arc::new(never()));
        let (peer, stop) = (broker.clone(), cancel.clone());
        if !late {
            RECORDED.set(Some(Box::new(move || match end {
                End::Interrupted => peer.withdraw_subscription(terms.plan).unwrap(),
                _ => stop.store(true, Ordering::Relaxed),
            })));
        }
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            assert!(late, "sent");
            while call.left().unwrap().send > Duration::from_millis(600) {
                sleep(Duration::from_millis(5));
            }
            RECORDED.set(Some(Box::new(|| sleep(Duration::from_millis(900)))));
            reply(1)
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &cancel);
        RECORDED.take();
        let (report, found) = (trial.report(), outcomes(&trial));
        assert_eq!(found.last(), Some(&CallOutcome::Unsent), "{report:?}");
        assert_eq!(found.len(), 1 + usize::from(late));
        assert_eq!(broker.calls(), Ok(u64::from(late)));
        trial
    };
    for end in [End::Interrupted, End::Cancelled, End::Timeout] {
        tests::check_end(end, "between the records", || run(end));
    }
}

/// Only a process of its own can be killed. Its folders stay behind.
#[test]
fn a_killed_coordinator_leaves_a_record_and_sends_nothing_again() {
    const CHILD: &str = "MFB_TEST_KILLED_CALL";
    let plan = plan(1800, 3);
    let begin = |place: &Path| {
        let mut fake = asking(1);
        let scratch = Scratch(place.join("run"));
        Arc::get_mut(&mut fake.0).unwrap().scratch = scratch;
        fake
    };
    let kill = || {
        let signal = rustix::process::Signal::KILL;
        rustix::process::kill_process(rustix::process::getpid(), signal).unwrap();
        unreachable!("killed");
    };
    let receive = |place: &Path, call: &Call<'_>| {
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(place.join("received"))
            .unwrap();
        writeln!(file, "{}", call.operation().hex()).unwrap();
    };
    if let Some(at) = std::env::var_os(CHILD) {
        let place = PathBuf::from(std::env::var_os("MFB_TEST_PLACE").unwrap());
        fs::create_dir(place.join("run")).unwrap();
        let fake = begin(&place);
        let (mut runner, dir, broker, _) = start(&fake, &plan);
        std::os::unix::fs::symlink(&dir.0, place.join("broker")).unwrap();
        if at == "recorded" {
            RECORDED.set(Some(Box::new(kill)));
        }
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            if at != "sending" {
                receive(&place, call);
            }
            // This leaves it a pause before it sends the request again.
            if at == "pausing" {
                let _ = spawn(move || {
                    sleep(Duration::from_millis(300));
                    kill();
                });
                return Outcome::Broken {
                    retry_at_boot_ms: None,
                };
            }
            kill();
            unclear()
        });
        try_next(&mut runner, &broker, &mut provider, &never());
        unreachable!("killed");
    }
    for at in ["recorded", "sending", "sent", "pausing"] {
        let received_first = usize::from(["sent", "pausing"].contains(&at));
        let place = Scratch::new();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let name = "a_killed_coordinator_leaves_a_record_and_sends_nothing_again";
        let output = child
            .args([
                "--exact",
                &format!("{}::{name}", module_path!().split_once("::").unwrap().1),
            ])
            .env(CHILD, at)
            .env("MFB_TEST_PLACE", &place.0)
            .output()
            .unwrap();
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(output.status.signal(), Some(9), "{output:?}");
        let ledger = Scratch(fs::read_link(place.0.join("broker")).unwrap());
        let received = || fs::read_to_string(place.0.join("received")).unwrap_or_default();
        assert_eq!(received().lines().count(), received_first);

        let fake = begin(&place.0);
        let mut lost = None;
        for _ in 0..2 {
            let runner = fake.open(&plan).unwrap();
            let receipt = runner.receipts().unwrap().pop().unwrap();
            let trial = runner.trial(&receipt).unwrap();
            assert_eq!(trial.report().end, End::Interrupted);
            let broken = at == "pausing";
            let outcome = [CallOutcome::Uncertain, CallOutcome::Broken][usize::from(broken)];
            assert_eq!(outcomes(&trial), [outcome]);
            assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
            let operation = trial.report().operations[0].clone();
            let broker = Broker::resume(&ledger.0, Id::of(b"runner")).unwrap();
            let entries = broker.journal(None).unwrap();
            // The broker never heard of the first one.
            assert_eq!(entries.len(), usize::from(at != "recorded"));
            for entry in entries {
                assert_eq!(entry.status, Status::Uncertain);
                assert_eq!(entry.operation.hex(), *operation);
            }
            assert!(lost.is_none_or(|lost| lost == operation));
            lost = Some(operation);
        }
        // Its successor goes on with the next place and a request of its own.
        let mut runner = fake.open(&plan).unwrap();
        let broker = Broker::resume(&ledger.0, Id::of(b"runner")).unwrap();
        let terms = runner.subscription(principal()).unwrap();
        broker.sign_in(login(terms, b"one")).unwrap();
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            receive(&place.0, call);
            reply(1)
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &never());
        assert_eq!(
            (trial.report().cell, trial.report().end),
            (1, End::Collected)
        );
        let received = received();
        assert_eq!(received.lines().count(), 1 + received_first);
        assert_ne!(received.lines().last(), lost.as_deref());
    }
}

#[test]
fn a_provider_can_stop_waiting_and_is_never_asked_again() {
    for cancelled in [true, false] {
        let plan = plan(2, 3);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        // Of the 60 seconds after the deadline 40 are for the cleanup. This
        // leaves at most a second and a half for a late reply.
        OPENING_MS.set(18_500);
        let cancel = never();
        let mut late = Duration::ZERO;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            let first = call.left().unwrap();
            assert!(first.send <= Duration::from_secs(2));
            assert!(first.reply > first.send);
            if cancelled {
                cancel.store(true, Ordering::Relaxed);
                assert_eq!(call.left(), None);
            }
            while let Some(left) = call.left() {
                if left.send.is_zero() {
                    late = late.max(left.reply);
                }
                sleep(Duration::from_millis(5));
            }
            unclear()
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &cancel);
        assert_eq!(provider.0.len(), 1);
        let (sent, provider) = (provider.0, trial.provider().unwrap());
        let end = [End::Unsettled, End::Cancelled][usize::from(cancelled)];
        assert_eq!(trial.report().end, end);
        assert_eq!(provider.calls[0].outcome, CallOutcome::Uncertain);
        assert_eq!(*provider.calls[0].operation, *sent[0]);
        let entry = &broker.journal(None).unwrap()[0];
        assert_eq!(entry.status, Status::Uncertain);
        assert_eq!(late.is_zero(), cancelled);
        assert!(late <= Duration::from_millis(1500));
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        check_grade(runner, &fake, &plan, "uncertain");
    }
}

/// The approval can end before the sandbox does.
#[test]
fn nobody_waits_for_a_late_reply_longer_than_the_approval_lasts() {
    let plan = plan(2, 1);
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    // It starts this much earlier. Of the 60 seconds after the deadline 40 are
    // for the cleanup. Without this limit 20 would be left for the reply.
    broker::tests::set_time(&broker, boot_ms() - 10_000);
    let mut late = None;
    let mut provider = Counting(vec![], |call: &Call<'_>| {
        sending_ends(call);
        late = call.left().map(|left| left.reply);
        unclear()
    });
    let trial = try_next(&mut runner, &broker, &mut provider, &never());
    assert_eq!(trial.report().end, End::Unsettled);
    let short = late.is_some_and(|reply| reply <= Duration::from_secs(10));
    assert!(short, "{late:?}");
}

/// Until nothing more can be sent, as at the deadline.
fn sending_ends(call: &Call<'_>) {
    let began = Instant::now();
    while call.left().is_some_and(|left| !left.send.is_zero()) {
        // No plan of these tests has more time.
        assert!(began.elapsed() < Duration::from_secs(60), "no deadline");
        sleep(Duration::from_millis(5));
    }
}

/// The worker cannot use a late reply, so it does not matter what it says.
#[test]
fn a_late_reply_is_a_timeout_even_if_nobody_could_use_it() {
    let program = Path::new("/usr/bin/true");
    let case = |late: bool, installed: bool, text: &str| {
        let seconds = if late { 2 } else { 1800 };
        let plan = match installed {
            true => pinned_for(program, seconds),
            false => plan(seconds, 1),
        };
        let fake = Fake::new(move |worker, _| {
            let line = match installed {
                true => installed::ask(&worker.session, "low", 1, "first"),
                false => {
                    let ask = json!({"id":1,"input":"text"});
                    json!({"version":2,"session":worker.session,"infer":ask}).to_string() + "\n"
                }
            };
            worker.write(line.as_bytes());
            assert_eq!(worker.line(), None);
        });
        *fake.0.exit.lock().unwrap() = (None, Some(0));
        let runner = if installed {
            let agent = Installed::labelled(program, plan.expected(), None).unwrap();
            start_installed(&fake, &plan, agent, quota(&plan))
        } else {
            fake.create_with(&plan, WORKER, quota(&plan)).unwrap()
        };
        let (mut runner, _dir, broker, _) = signed_in(runner);
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            if late {
                sending_ends(call);
            }
            Outcome::Accepted {
                provider_key: Id::of(b"reply"),
                units: None,
                reply: text.into(),
            }
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &never());
        let ended = (trial.report().end, outcomes(&trial));
        let end = if late { End::Timeout } else { End::Interrupted };
        assert_eq!(ended, (end, vec![CallOutcome::Accepted]), "{text:?}");
        let reason = if late { "task_timeout" } else { "uncertain" };
        check_grade(runner, &fake, &plan, reason);
    };
    std::thread::scope(|scope| {
        for late in [true, false] {
            for (installed, text) in [(false, ""), (false, "a\0b"), (true, "{"), (true, "{}")] {
                let case = &case;
                scope.spawn(move || case(late, installed, text));
            }
        }
    });
}

/// Whether the call was paid is one question. Who lost is another.
#[test]
fn only_a_model_that_was_provably_busy_makes_an_open_call_a_loss() {
    struct Case {
        name: &'static str,
        /// The provider returns only after the deadline.
        after: bool,
        /// It says that the model was still busy.
        proof: bool,
        cancelled: bool,
        waited: bool,
        killed: bool,
        end: End,
        detail: &'static str,
        reason: &'static str,
    }
    let usual = |name| Case {
        name,
        after: true,
        proof: true,
        cancelled: false,
        waited: false,
        killed: false,
        end: End::Unsettled,
        detail: "Provider outcome unknown.",
        reason: "uncertain",
    };
    let cases = [
        Case {
            end: End::Timeout,
            detail: "At the deadline the model was still answering.",
            reason: "task_timeout",
            ..usual("a busy model")
        },
        Case {
            waited: true,
            end: End::Timeout,
            detail: "At the deadline the model was still answering.",
            reason: "task_timeout",
            ..usual("a busy model after a pause of the provider")
        },
        Case {
            proof: false,
            ..usual("a broken connection, or no proof")
        },
        Case {
            after: false,
            ..usual("a proof before the deadline")
        },
        Case {
            cancelled: true,
            end: End::Cancelled,
            detail: "",
            ..usual("a busy model and a cancellation")
        },
        Case {
            proof: false,
            after: false,
            cancelled: true,
            end: End::Cancelled,
            detail: "",
            ..usual("a cancellation")
        },
        Case {
            killed: true,
            detail: "At the deadline the model was still answering.",
            ..usual("a busy model and a worker without memory")
        },
    ];
    let run = |case: &Case| {
        let plan = plan(4, 3);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        *fake.0.exit.lock().unwrap() = (None, Some(u64::from(case.killed)));
        if !case.after {
            // The records after the call can take until the deadline.
            let wait = || sleep(Duration::from_millis(4100));
            broker::tests::concurrent::before_reply(&broker, wait);
        }
        let cancel = never();
        let mut pause = case.waited;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            if std::mem::take(&mut pause) {
                return Outcome::Refused(Declined::Rate {
                    retry_at_boot_ms: None,
                });
            }
            if case.after {
                sending_ends(call);
            }
            cancel.store(case.cancelled, Ordering::Relaxed);
            match case.proof {
                true => Outcome::Late,
                false => unclear(),
            }
        });
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(turn, &broker, principal(), &mut provider, &cancel, |_| ())
            .unwrap();
        let sent = 1 + usize::from(case.waited);
        assert_eq!(trial.report().end, case.end, "{}", case.name);
        let detail = trial.report().detail.as_deref().unwrap_or_default();
        assert!(detail.starts_with(case.detail), "{}: {detail}", case.name);
        assert_eq!(provider.0.len(), sent, "{}", case.name);
        // The account does not know what it paid for in any of them.
        let last = trial.provider().unwrap().calls.last().unwrap();
        assert_eq!(last.outcome, CallOutcome::Uncertain, "{}", case.name);
        // The broker lists its entries by operation, not by time.
        let mut entries = broker.journal(None).unwrap().into_iter();
        let entry = entries.find(|entry| entry.operation.hex() == *last.operation);
        assert_eq!(entry.unwrap().status, Status::Uncertain, "{}", case.name);
        check_grade(runner, &fake, &plan, case.reason);
    };
    std::thread::scope(|scope| {
        for case in &cases {
            let run = &run;
            scope.spawn(move || run(case));
        }
    });
}

/// The proof says nothing about this computer or about the approval.
#[test]
fn a_model_that_was_too_slow_loses_only_if_nothing_else_happened() {
    let program = Scratch::new();
    let program = program.0.join("program");
    tests::installed::executable(&program, b"program");
    let plan = pinned_for(&program, 2);
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    *fake.0.exit.lock().unwrap() = (None, Some(0));
    let agent = Installed::labelled(&program, plan.expected(), None).unwrap();
    let runner = start_installed(&fake, &plan, agent, quota(&plan));
    let (mut runner, _dir, broker, _) = signed_in(runner);
    let slow = |call: &Call<'_>| {
        sending_ends(call);
        Outcome::Late
    };
    let copy = PathBuf::from(&runner.extra.arguments()[1][1]);
    let change = move || tests::prepared::rewrite(&copy, b"another");
    *fake.0.stopping.lock().unwrap() = Some(Box::new(change));
    let trial = try_next(&mut runner, &broker, &mut Counting(vec![], slow), &never());
    let ended = |trial: &Trial| (trial.report().end, trial.report().detail.clone());
    assert_eq!(
        ended(&trial),
        (End::Interrupted, Some(harness::CHANGED.into()))
    );

    let plan = self::plan(2, 1);
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, terms) = start(&fake, &plan);
    let mut provider = Counting(vec![], |call: &Call<'_>| {
        let outcome = slow(call);
        broker.withdraw_subscription(terms.plan).unwrap();
        outcome
    });
    let trial = try_next(&mut runner, &broker, &mut provider, &never());
    assert_eq!(trial.report().end, End::Interrupted, "{:?}", ended(&trial));
    check_grade(runner, &fake, &plan, "uncertain");
}

/// Then the pieces from before the sleep come long after the deadline.
#[test]
fn a_sleep_during_a_call_never_makes_the_model_too_slow() {
    const CHILD: &str = "MFB_TEST_SLOW_MODEL";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let name = "trial::tests::subscriptions::sending::a_sleep_during_a_call_never_makes_the_model_too_slow";
        crate::suite::tests::ran_one_test(child.args(["--exact", name]).env(CHILD, "1"));
        return;
    }
    let plan = plan(3, 1);
    let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let mut provider = Counting(vec![], |call: &Call<'_>| {
        tests::stand_still();
        sending_ends(call);
        Outcome::Late
    });
    let trial = try_next(&mut runner, &broker, &mut provider, &never());
    let report = trial.report();
    assert_eq!(report.end, End::Interrupted);
    assert_eq!(
        report.detail.as_deref(),
        Some("nobody listened for a while")
    );
    assert!(report.paused_ms >= Some(1_000));
    assert_eq!(outcomes(&trial), [CallOutcome::Uncertain]);
    check_grade(runner, &fake, &plan, "uncertain");
}

/// Nobody can look up a single call at some providers, so it stays open.
#[test]
fn a_run_goes_on_after_a_call_that_stays_open() {
    for end in [End::Timeout, End::Unsettled] {
        let mut request = fixture::subscription_request();
        request.config.timeout_seconds = 4;
        let terms = request.config.subscription.as_mut().unwrap();
        (terms.calls_per_attempt, terms.max_retries) = (2, 0);
        let plan = lock_plan(request);
        let places = plan.schedule().len();
        let fake = asking(2);
        let (mut runner, _dir, broker, terms) = start(&fake, &plan);
        // Ten replies of each attempt may break off.
        assert_eq!(terms.plan_calls, 12 * places as i64);
        let mut calls = 0;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            calls += 1;
            match (calls, end) {
                (1, End::Timeout) => {
                    sending_ends(call);
                    Outcome::Late
                }
                (1, _) => unclear(),
                _ => reply(calls),
            }
        });
        for place in 0..places {
            let trial = try_next(&mut runner, &broker, &mut provider, &never());
            let expected = if place == 0 { end } else { End::Collected };
            assert_eq!((trial.report().cell, trial.report().end), (place, expected));
        }
        assert_eq!(runner.turn(), Ok(None));
        // One request of the first attempt, and all of the others.
        assert_eq!(provider.0.len(), 2 * places - 1);
        let entries = broker.journal(None).unwrap();
        let open: Vec<_> = entries
            .iter()
            .filter(|entry| entry.status == Status::Uncertain)
            .map(|entry| entry.operation.hex())
            .collect();
        assert_eq!(open, provider.0[..1]);
        // Its attempt keeps the twelve calls that it reserved, not only one.
        let another = |n: &usize| broker.reserve_subscription(terms, Id::bind(n));
        let more = (0..).take_while(|n| another(n).is_ok()).count();
        let room = |kept: usize| (12 * places - kept - 2 * (places - 1)) / 12;
        assert_eq!(more, room(12));
        assert_ne!(more, room(1));
    }
}

#[test]
fn a_missing_connection_is_tried_again_as_another_call() {
    let plan = plan(1800, 1);
    let fake = asking(1);
    let (mut runner, _dir, broker, _) = start(&fake, &plan);
    let mut tries = 0;
    let mut provider = Counting(vec![], |_: &Call<'_>| {
        tries += 1;
        if tries < 3 { Outcome::Unsent } else { reply(1) }
    });
    let trial = try_next(&mut runner, &broker, &mut provider, &never());
    assert_eq!(trial.report().end, End::Collected);
    use CallOutcome::{Accepted, Unsent};
    assert_eq!(outcomes(&trial), [Unsent, Unsent, Accepted]);
    let report = trial.provider().unwrap();
    let units = report
        .calls
        .iter()
        .map(|call| brief(&json!(call.quota_units)));
    // This provider does not say how much of the allowance it used.
    assert_eq!(
        units.collect::<Vec<_>>(),
        [json!(0), json!(0), json!("missing")]
    );
    let ids: BTreeSet<_> = provider.0.iter().collect();
    assert_eq!(ids.len(), 3);
    let spans = recorded_waits(&runner, &trial);
    assert_eq!(spans.len(), 2);
    assert!(
        spans.iter().all(|[from, to]| to - from >= 1000),
        "{spans:?}"
    );
}

/// Only a plan of an earlier version excuses a timeout after any wait. There the
/// deadline comes in the pause after a try, or ends the first try.
#[test]
fn a_missing_connection_never_makes_an_attempt_of_an_earlier_plan_lose() {
    let run = |lasting| {
        let plan = timed(2, true);
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        let mut tried = 0;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            let began = Instant::now();
            while lasting && !call.left().unwrap().send.is_zero() {
                sleep(Duration::from_millis(5));
            }
            tried = began.elapsed().as_millis() as u64;
            Outcome::Unsent
        });
        let trial = try_next(&mut runner, &broker, &mut provider, &never());
        // If the deadline comes while the second try is written down, that try
        // is in the record, but it never reaches the provider.
        let (tries, calls) = (provider.0.len(), outcomes(&trial));
        let most = if lasting { 1 } else { 2 };
        assert!(1 <= tries && tries <= calls.len() && calls.len() <= most);
        assert_eq!(calls, vec![CallOutcome::Unsent; calls.len()]);
        let waited = *trial.provider().unwrap().allowance_wait_ms.value().unwrap();
        let paused = trial.report().paused_ms.unwrap();
        assert!(waited + paused >= tried, "{waited} {paused} {tried}");
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        if trial.report().end == End::Timeout {
            check_grade(runner, &fake, &plan, "infra");
        }
        trial
    };
    for lasting in [false, true] {
        tests::check_end(End::Timeout, lasting, || run(lasting));
    }
}

#[test]
fn an_attempt_gives_up_after_a_minute_without_a_connection() {
    // The provider answers in between, even if only with a refusal.
    for reached in [false, true] {
        let plan = plan(1800, 3);
        let fake = asking(1);
        let (mut runner, _dir, broker, _) = start(&fake, &plan);
        OFFLINE.set(Some(boot_ms() - 59_500));
        let mut tries = 0;
        let mut provider = Counting(vec![], |call: &Call<'_>| {
            tries += 1;
            assert!(tries <= 3, "it goes on");
            // Zero has to mean that the deadline has passed.
            let left = call.left().unwrap().send;
            assert!(left > Duration::from_secs(1700), "{left:?}");
            match (reached, tries) {
                (true, 1) => Outcome::Refused(Declined::Rate {
                    retry_at_boot_ms: None,
                }),
                (true, 3) => reply(1),
                _ => Outcome::Unsent,
            }
        });
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(turn, &broker, principal(), &mut provider, &never(), |_| ())
            .unwrap();
        assert_eq!(provider.0.len(), [1, 3][usize::from(reached)]);
        let report = trial.report();
        if reached {
            assert_eq!(report.end, End::Collected);
        } else {
            assert_eq!(report.end, End::Interrupted);
            assert!(report.detail.as_ref().unwrap().starts_with("No connection"));
            assert_eq!(trial.provider().unwrap().provider_limit, None);
            check_grade(runner, &fake, &plan, "uncertain");
        }
    }
}

/// Such plans have one approval for each attempt, and no rule for a repeat.
#[test]
fn an_older_plan_takes_no_missing_connection_for_a_loss() {
    let plan = locked();
    for (outcome, end, detail) in [
        (Outcome::Unsent, End::Interrupted, "No connection"),
        (unclear(), End::Unsettled, "Uncertain"),
        (Outcome::Late, End::Unsettled, "Uncertain"),
        (reply(1), End::Unsettled, "Uncertain"),
    ] {
        let fake = Fake::new(|worker, _| assert_eq!(worker.ask(1), None));
        let account = Account::new(2, 2);
        let mut runner = fake.create_for(&plan, &account).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut outcome = Some(outcome);
        let mut provider = Counting(vec![], |_: &Call<'_>| outcome.take().unwrap());
        let inference = account.inference(&turn, &mut provider).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        assert_eq!(report.end, end);
        assert!(report.detail.as_ref().unwrap().starts_with(detail));
        assert_eq!(provider.0.len(), 1);
    }
}
