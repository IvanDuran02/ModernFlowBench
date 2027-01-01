//! Long answers, unfinished lines and closed connections next to a call. A
//! script and an installed program have to get the same verdict, except for one
//! that closes its connection and goes on.
use super::early::{RATES, Waits, ended, solution, until_told};
use super::installed::opening;
use super::*;
use CallOutcome::{Accepted, Broken, Refused, Uncertain};
use std::{net::Shutdown, thread::scope};

/// A worker with a passing edit, and what it writes.
struct Speaker<'a> {
    worker: &'a mut Inside,
    installed: bool,
}

impl Speaker<'_> {
    fn ask(&mut self) {
        let line = match self.installed {
            true => installed::ask(&self.worker.session, "low", 1, "first"),
            false => {
                let ask = json!({"id":1,"input":"text"});
                json!({"version":2,"session":self.worker.session,"infer":ask}).to_string() + "\n"
            }
        };
        self.worker.write(line.as_bytes());
    }

    /// An answer whose line has this length.
    fn answer(&self, length: usize) -> String {
        match self.installed {
            true => installed::answer(&self.worker.session, length),
            false => {
                let line =
                    |text: &str| json!({"version":2,"session":self.worker.session,"answer":text});
                let least = line("").to_string().len() + 1;
                line(&"x".repeat(length - least)).to_string() + "\n"
            }
        }
    }

    /// A line that can never lead to an answer.
    fn mistake(&mut self) {
        let line = match self.installed {
            true => installed::broken(&self.worker.session),
            false => "nonsense\n".into(),
        };
        self.worker.write(line.as_bytes());
    }

    /// Nothing more comes, and nobody reads either.
    fn rest(&mut self) {
        while self.worker.stream.write(&[]).is_ok() {
            sleep(Duration::from_millis(5));
        }
    }
}

/// One side calls the first one when it has come far enough, and the other side
/// waits for that with the second one. A fixed time would be too short on a slow
/// computer.
pub(super) fn signal() -> (
    impl Fn() + Clone + Send + Sync + 'static,
    impl Fn() + Send + Sync + 'static,
) {
    let (tell, told) = mpsc::channel();
    let told = Mutex::new(told);
    let tell = move || {
        let _ = tell.send(());
    };
    let wait = move || {
        let told = told.lock().unwrap();
        told.recv_timeout(Duration::from_secs(20)).unwrap();
    };
    (tell, wait)
}

/// What one attempt has to end with.
struct Expected<'a> {
    name: &'a str,
    end: End,
    grade: &'a str,
    calls: &'a [CallOutcome],
}

/// One attempt with this time. A worker without an exit status goes on.
fn check(
    (installed, seconds, exit): (bool, u64, Option<u64>),
    work: impl Fn(&mut Speaker<'_>) + Send + Sync + 'static,
    send: impl FnMut(&Call<'_>) -> Outcome,
    on_wait: impl FnMut(Wait),
    expected: &Expected<'_>,
) -> Trial {
    let program = Path::new("/usr/bin/true");
    let plan = match installed {
        true => pinned_for(program, seconds),
        false => plan(seconds, 3),
    };
    let edit = solution(&plan);
    let fake = Fake::new(move |worker, _| {
        fs::write(worker.project.join(RATES), &edit).unwrap();
        work(&mut Speaker { worker, installed });
    });
    *fake.0.exit.lock().unwrap() = (exit, Some(0));
    fake.0.lasting.store(exit.is_none(), Ordering::Relaxed);
    let runner = if installed {
        let agent = Installed::labelled(program, plan.expected(), None).unwrap();
        start_installed(&fake, &plan, agent, quota(&plan))
    } else {
        fake.create_with(&plan, WORKER, quota(&plan)).unwrap()
    };
    let (mut runner, _dir, broker, _) = signed_in(runner);
    let mut provider = Counting(vec![], send);
    let turn = runner.turn().unwrap().unwrap();
    let stay = never();
    let trial = runner.run_subscription(turn, &broker, principal(), &mut provider, &stay, on_wait);
    let trial = trial.unwrap();
    let name = format!("{} {installed}", expected.name);
    assert_eq!(ended(&trial).0, expected.end, "{name}: {:?}", ended(&trial));
    assert_eq!(outcomes(&trial), expected.calls, "{name}");
    let limited = trial.provider().unwrap().provider_limit.is_some();
    let next = runner.turn().unwrap().unwrap();
    assert_eq!(next.cell, usize::from(!limited), "{name}");
    check_grade(runner, &fake, &plan, expected.grade);
    trial
}

fn refusal() -> Outcome {
    Outcome::Refused(Declined::Allowance {
        reset_boot_ms: Some(boot_ms() + 60_000),
    })
}

/// A good reply that no socket holds.
pub(super) fn long_reply(installed: bool) -> Outcome {
    Outcome::Accepted {
        provider_key: Id::of(b"long"),
        units: None,
        reply: match installed {
            true => tests::installed::long_reply(),
            false => "x".repeat(300_000),
        },
    }
}

/// No socket holds it, so the worker has to wait until somebody reads. It comes
/// in pieces, with one big write, or from a worker that does not want to read
/// any more.
#[test]
fn an_answer_larger_than_a_socket_counts_however_its_call_ends() {
    type Said = fn() -> Outcome;
    type Case = (&'static str, &'static str, bool, Said, CallOutcome);
    let cases: [Case; 9] = [
        ("refused", "pieces", false, refusal, Refused),
        ("refused", "pieces", true, refusal, Refused),
        ("refused", "whole", true, refusal, Refused),
        ("refused", "shut", false, refusal, Refused),
        ("replied", "pieces", true, || long_reply(true), Accepted),
        ("replied", "shut", false, || reply(1), Accepted),
        ("broken", "whole", false, || broke(None), Broken),
        ("open", "whole", false, unclear, Uncertain),
        ("open", "shut", true, unclear, Uncertain),
    ];
    let run = |&(name, shape, installed, said, outcome): &Case| {
        let (wrote, written) = signal();
        let (finished, answered) = signal();
        let (go_on, needed) = signal();
        ON_PAUSE.set(Some(Box::new(go_on.clone())));
        // A real sandbox has five seconds to end, and this one ends at once.
        ON_LINGER.set(Some(Box::new(move || {
            go_on();
            answered();
        })));
        let work = move |speaker: &mut Speaker<'_>| {
            speaker.ask();
            let whole = shape != "pieces";
            let answer = speaker.answer(if whole { 480_000 } else { 300_000 });
            if shape == "shut" {
                speaker.worker.stream.shutdown(Shutdown::Read).unwrap();
            }
            let (first, rest) = answer.as_bytes().split_at(1);
            speaker.worker.write(first);
            wrote();
            if name == "refused" {
                // The coordinator knows of the limit and waits for this line.
                needed();
            }
            let pieces = if whole { 1 } else { 8 };
            for piece in rest.chunks(rest.len().div_ceil(pieces)) {
                speaker.worker.write(piece);
                sleep(Duration::from_millis(15));
            }
            finished();
            speaker.rest();
        };
        let told = std::cell::Cell::new(false);
        let send = |call: &Call<'_>| {
            written();
            // Nobody can say when an open call would end.
            while name == "open" && !told.get() {
                assert!(call.left().is_some());
                sleep(Duration::from_millis(5));
            }
            said()
        };
        let expected = Expected {
            name: &format!("{name} {shape}"),
            end: End::Collected,
            grade: "verified",
            calls: &[outcome],
        };
        let on_wait = |_| told.set(true);
        check((installed, 1_800, None), work, send, on_wait, &expected);
    };
    for some in cases.chunks(5) {
        scope(|scope| {
            for case in some {
                scope.spawn(|| run(case));
            }
        });
    }
}

/// After a limit the coordinator waits for the rest of a line, but not for ever.
#[test]
fn an_unfinished_line_delays_the_end_only_for_a_moment() {
    scope(|scope| {
        for installed in [false, true] {
            for (name, line, least) in [("no line", "", 0), ("a beginning", "{", 1_500)] {
                scope.spawn(move || {
                    let (wrote, written) = signal();
                    let work = move |speaker: &mut Speaker<'_>| {
                        speaker.ask();
                        speaker.worker.write(line.as_bytes());
                        wrote();
                        speaker.rest();
                    };
                    let send = |_: &Call<'_>| {
                        written();
                        refusal()
                    };
                    // A beginning is no mistake and no answer, so the limit
                    // stays the reason. Only a relay says with it that its
                    // program does not wait any more.
                    let limited = !installed || line.is_empty();
                    let expected = Expected {
                        name,
                        end: End::Interrupted,
                        grade: if limited { "infra" } else { "uncertain" },
                        calls: &[Refused],
                    };
                    let case = (installed, 60, None);
                    let trial = check(case, work, send, |_| (), &expected);
                    let limit = trial.provider().unwrap().provider_limit;
                    assert_eq!(limit, limited.then_some(ProviderLimit::Allowance));
                    let broke = ended(&trial).1 == harness::broken_exchange().1;
                    assert_eq!(broke, !limited, "{name} {installed}");
                    let ms = trial.report().duration_ms.unwrap();
                    assert!((least..20_000).contains(&ms), "{name} {installed}: {ms}");
                });
            }
        }
    });
}

/// The program has closed its connection, and the relay has said so with the
/// beginning of its last line. Then the refusal comes. What the program does next
/// decides, and it never gets another try.
#[test]
fn a_program_that_does_not_wait_for_its_reply_gets_no_other_try() {
    type Case<'a> = (&'static str, u64, End, &'static str, &'a str);
    let broken = harness::broken_exchange().1;
    let cases: [Case<'_>; 5] = [
        ("answers", 60, End::Collected, "verified", ""),
        ("goes on", 60, End::Interrupted, "uncertain", &*broken),
        ("fails", 60, End::Exited, "abandoned", "no answer"),
        ("says nothing", 60, End::Interrupted, "uncertain", &*broken),
        (
            "is late",
            3,
            End::Timeout,
            "task_timeout",
            "no answer in time",
        ),
    ];
    let run = |&(name, seconds, end, grade, detail): &Case<'_>| {
        let (wrote, written) = signal();
        let (go_on, needed) = signal();
        ON_PAUSE.set(Some(Box::new(go_on)));
        let work = move |speaker: &mut Speaker<'_>| {
            speaker.ask();
            let opening = opening(&speaker.worker.session);
            speaker.worker.write(opening.as_bytes());
            wrote();
            // The coordinator knows of the limit and waits for this line.
            needed();
            let rest = match name {
                "answers" => "\"answer\":\"done\"}\n",
                "goes on" => "\"error\":\"broken_exchange\"}\n",
                "fails" => return speaker.worker.stream.shutdown(Shutdown::Both).unwrap(),
                _ => return speaker.rest(),
            };
            speaker.worker.write(rest.as_bytes());
            speaker.rest();
        };
        let send = |call: &Call<'_>| {
            written();
            while seconds < 60 && call.left().unwrap().send > Duration::from_millis(700) {
                sleep(Duration::from_millis(5));
            }
            refusal()
        };
        let expected = Expected {
            name,
            end,
            grade,
            calls: &[Refused],
        };
        let case = (true, seconds, (name == "fails").then_some(3));
        let trial = check(case, work, send, |_| (), &expected);
        assert_eq!(ended(&trial).1, detail, "{name}");
        assert_eq!(trial.provider().unwrap().provider_limit, None, "{name}");
    };
    scope(|scope| {
        for case in &cases {
            scope.spawn(|| run(case));
        }
    });
}

/// The stop ends the program as well, which closes its connection. If the relay
/// lives a moment longer, it says so. That proves nothing about a program that
/// was waiting for its reply.
#[test]
fn a_connection_that_the_stop_has_closed_leaves_the_other_try() {
    STOPPED.set(Some(Box::new(|stopped, _| {
        stopped.unread.extend(opening("any").as_bytes());
    })));
    let work = |speaker: &mut Speaker<'_>| {
        speaker.ask();
        speaker.rest();
    };
    let expected = Expected {
        name: "stopped",
        end: End::Interrupted,
        grade: "infra",
        calls: &[Refused],
    };
    let trial = check((true, 60, None), work, |_| refusal(), |_| (), &expected);
    let limit = trial.provider().unwrap().provider_limit;
    assert_eq!(limit, Some(ProviderLimit::Allowance));
}

/// An answer behind more bytes than anybody keeps could be there, and nobody
/// has read it. So the limit is no reason for another try.
#[test]
fn nobody_reads_more_than_can_be_checked() {
    let (wrote, written) = signal();
    let work = move |speaker: &mut Speaker<'_>| {
        let session = speaker.worker.session.clone();
        speaker.ask();
        let ask = |id, text: &str| installed::ask(&session, "low", id, text);
        let long = |id| ask(id, &"x".repeat(wire::MAX_REQUEST - ask(id, "").len()));
        let lines = long(2) + &long(3) + &speaker.answer(200);
        // Nobody reads on after the first part, so the rest has to wait.
        let (read, unread) = lines.as_bytes().split_at(wire::MAX_QUEUED + 1);
        speaker.worker.write(read);
        wrote();
        speaker.worker.write(unread);
        speaker.rest();
    };
    let send = |_: &Call<'_>| {
        written();
        refusal()
    };
    let expected = Expected {
        name: "too much",
        end: End::Interrupted,
        grade: "uncertain",
        calls: &[Refused],
    };
    let trial = check((true, 60, None), work, send, |_| (), &expected);
    assert_eq!(ended(&trial).1, overfull().unwrap_err().1);
}

/// Too much at once is no reason to stop listening for good.
#[test]
fn a_worker_is_heard_again_when_there_is_room() {
    let (wrote, written) = signal();
    let work = move |speaker: &mut Speaker<'_>| {
        let session = speaker.worker.session.clone();
        speaker.ask();
        let ask = |id, text: &str| installed::ask(&session, "low", id, text);
        let second = ask(2, &"x".repeat(wire::MAX_REQUEST - ask(2, "").len()));
        // The first part ends in the middle of this one, and what is left is
        // more than anybody reads at once.
        let third = ask(3, &"x".repeat(wire::MAX_FRAME + 100_000));
        let lines = second + &third + &speaker.answer(200);
        let (first, rest) = lines.as_bytes().split_at(wire::MAX_QUEUED + 1);
        speaker.worker.write(first);
        wrote();
        speaker.worker.write(rest);
        speaker.rest();
    };
    let waits = Waits::default();
    let mut calls = 0;
    let send = |call: &Call<'_>| {
        calls += 1;
        if calls == 1 {
            written();
            // All of it has been read by then.
            sleep(Duration::from_millis(300));
        } else {
            until_told(call, &waits);
        }
        let message = json!({"role":"assistant","content":"text"});
        Outcome::Accepted {
            provider_key: call.operation(),
            units: None,
            reply: json!({"choices":[{"message":message,"finish_reason":"stop"}]}).to_string(),
        }
    };
    let expected = Expected {
        name: "room again",
        end: End::Collected,
        grade: "verified",
        calls: &[Accepted, Accepted],
    };
    let tell = |wait| waits.borrow_mut().push(wait);
    check((true, 60, None), work, send, tell, &expected);
}

/// What the coordinator makes of the rest of a line, with this many milliseconds
/// left and after this was heard.
fn rest_of_line(
    program: Option<&Installed>,
    plan: &Locked,
    stream: &UnixStream,
    left: i64,
    heard: Heard,
) -> Option<Ended<String>> {
    let deadline = boot_ms() + left;
    let mut quiet = |_| {};
    let mut talk = Talk {
        program,
        pool: None,
        db: &Connection::open_in_memory().unwrap(),
        plan,
        stream,
        session: "one",
        heard: Mutex::new(heard),
        halt: &|_| true,
        after: 0,
        offline: Default::default(),
        breaks: Default::default(),
        cancel: &never(),
        watch: Watch::new(Reading::now(), TimeLimit::at(deadline)),
        timing: Default::default(),
        on_wait: RefCell::new(&mut quiet),
        remaining: 1,
        pending: Some((1, 3)),
        summary: None,
        operations: 1,
        recorder: None,
    };
    talk.rest_of_line(None)
}

/// The deadline wins over that wait. A connection that has ended needs none, and
/// neither does more than anybody can check, or no line at all.
#[test]
fn nobody_waits_for_the_rest_of_a_line_that_cannot_count() {
    let plan = plan(60, 3);
    for (case, left, over) in [
        ("late", 50, false),
        ("closed", 60_000, true),
        ("full", 60_000, false),
        ("nothing", 60_000, false),
    ] {
        let (stream, mut worker) = UnixStream::pair().unwrap();
        let mut heard = Heard::default();
        if case != "nothing" {
            heard.received.extend(b"{");
            worker.write_all(b"\"version\":2,").unwrap();
        }
        heard.full = case == "full";
        // A worker that is still there, unless this drops it.
        let kept = (case != "closed").then_some(worker);
        let begun = boot_ms();
        let end = rest_of_line(None, &plan, &stream, left, heard);
        // Without the deadline this takes one and a half seconds.
        assert!(boot_ms() - begun < 1_400, "{case}");
        assert_eq!(end.is_some(), over, "{case}");
        drop(kept);
    }
}

/// The relay can write at any moment between two steps of the coordinator. What
/// it says is never lost because of that.
#[test]
fn one_look_decides_about_the_rest_of_a_line() {
    let program = Path::new("/usr/bin/true");
    let plan = pinned_for(program, 60);
    let agent = Installed::labelled(program, plan.expected(), None).unwrap();
    let begins = opening("one");
    // It begins right after the look that finds nothing. The stop comes next, and
    // it can close the connection as well. So this says nothing any more.
    let (stream, mut worker) = UnixStream::pair().unwrap();
    let line = begins.clone();
    ON_LOOK.set(Some(Box::new(move || {
        worker.write_all(line.as_bytes()).unwrap();
        std::mem::forget(worker);
    })));
    let end = rest_of_line(Some(&agent), &plan, &stream, 60_000, Heard::default());
    assert_eq!(end, None);
    // The rest comes in time, but this computer stands still after a look.
    let (stream, mut worker) = UnixStream::pair().unwrap();
    worker.write_all(begins.as_bytes()).unwrap();
    ON_LOOK.set(Some(Box::new(move || {
        worker.write_all(b"\"answer\":\"done\"}\n").unwrap();
        sleep(Duration::from_millis(1_600));
        std::mem::forget(worker);
    })));
    let end = rest_of_line(Some(&agent), &plan, &stream, 60_000, Heard::default());
    assert_eq!(end, Some(Ok("done".into())));
}

/// The worker reads only the beginning of the reply, and then it is done.
#[test]
fn nobody_waits_until_a_finished_worker_has_read_its_reply() {
    scope(|scope| {
        for installed in [false, true] {
            for finished in [true, false] {
                scope.spawn(move || {
                    let work = move |speaker: &mut Speaker<'_>| {
                        speaker.ask();
                        speaker.worker.stream.read_exact(&mut [0; 9]).unwrap();
                        if finished {
                            let answer = speaker.answer(200);
                            speaker.worker.write(answer.as_bytes());
                        }
                        speaker.rest();
                    };
                    let send = |_: &Call<'_>| long_reply(installed);
                    let (end, grade) = match finished {
                        true => (End::Collected, "verified"),
                        false => (End::Timeout, "task_timeout"),
                    };
                    let expected = Expected {
                        name: "a long reply",
                        end,
                        grade,
                        calls: &[Accepted],
                    };
                    let trial = check((installed, 4, None), work, send, |_| (), &expected);
                    let ms = trial.report().duration_ms.unwrap();
                    assert_eq!(ms < 3_000, finished, "{installed} {ms}");
                });
            }
        }
    });
}

/// A connection that was closed in time says enough. A reply after the deadline
/// or an earlier pause of the provider cannot turn it into a timeout.
#[test]
fn a_closed_connection_is_judged_as_if_there_were_no_deadline() {
    let run = |installed: bool, paused: bool, exit: Option<u64>| {
        let (asked, last) = mpsc::channel();
        let last = Mutex::new(last);
        let work = move |speaker: &mut Speaker<'_>| {
            speaker.ask();
            let _ = last.lock().unwrap().recv();
            speaker.worker.stream.shutdown(Shutdown::Both).unwrap();
        };
        let mut pause = paused;
        let send = |call: &Call<'_>| {
            if std::mem::take(&mut pause) {
                return Outcome::Refused(Declined::Rate {
                    retry_at_boot_ms: Some(boot_ms() + 200),
                });
            }
            asked.send(()).unwrap();
            sending_ends(call);
            reply(1)
        };
        let (end, grade) = match (exit, installed) {
            (None, false) => (End::Protocol, "abandoned"),
            (None, true) => (End::Interrupted, "uncertain"),
            (Some(3), _) => (End::Exited, "abandoned"),
            _ => (End::Interrupted, "uncertain"),
        };
        let expected = Expected {
            name: &format!("{paused} {exit:?}"),
            end,
            grade,
            calls: &[Refused, Accepted][usize::from(!paused)..],
        };
        let trial = check((installed, 4, exit), work, send, |_| (), &expected);
        let waited = &trial.provider().unwrap().allowance_wait_ms;
        assert_eq!(*waited.value().unwrap() > 0, paused);
        if exit.is_none() && installed {
            assert_eq!(ended(&trial).1, harness::broken_exchange().1);
        }
    };
    scope(|scope| {
        for installed in [false, true] {
            for (paused, exit) in [
                (false, None),
                (true, None),
                (true, Some(3)),
                // Nobody knows who sent the signal.
                (false, Some(137)),
            ] {
                scope.spawn(move || run(installed, paused, exit));
            }
        }
    });
}

/// A mistake ends nothing early. What it means still depends on how the call
/// ends, as if the mistake had come after the reply. An installed program gives
/// up on a slow model and goes on, and this is no way out of a loss.
#[test]
fn a_mistake_during_a_call_is_judged_when_the_call_has_ended() {
    type Said = fn(&Call<'_>) -> Outcome;
    let cases: [(&str, Said, CallOutcome, End, &str); 5] = [
        (
            "a slow model",
            |call| {
                sending_ends(call);
                Outcome::Late
            },
            Uncertain,
            End::Timeout,
            "task_timeout",
        ),
        (
            "no outcome",
            |_| unclear(),
            Uncertain,
            End::Unsettled,
            "uncertain",
        ),
        (
            "a reply",
            |_| reply(1),
            Accepted,
            End::Protocol,
            "abandoned",
        ),
        (
            "a late reply",
            |call| {
                sending_ends(call);
                reply(1)
            },
            Accepted,
            End::Protocol,
            "abandoned",
        ),
        (
            "a limit",
            |_| refusal(),
            Refused,
            End::Protocol,
            "abandoned",
        ),
    ];
    scope(|scope| {
        for (name, said, outcome, end, grade) in cases {
            for installed in [false, true] {
                // Without an open call the mistake itself counts.
                let (end, grade) = match end {
                    End::Protocol if installed => (End::Interrupted, "uncertain"),
                    end => (end, grade),
                };
                scope.spawn(move || {
                    let (wrote, written) = signal();
                    let work = move |speaker: &mut Speaker<'_>| {
                        speaker.ask();
                        speaker.mistake();
                        wrote();
                        speaker.rest();
                    };
                    let send = |call: &Call<'_>| {
                        written();
                        sleep(Duration::from_millis(300));
                        said(call)
                    };
                    let expected = Expected {
                        name,
                        end,
                        grade,
                        calls: &[outcome],
                    };
                    let trial = check((installed, 3, None), work, send, |_| (), &expected);
                    // Nobody knows whether the connection is still there.
                    assert_eq!(trial.cut_off(), Some(name == "no outcome"), "{name}");
                    if end == End::Interrupted {
                        assert_eq!(ended(&trial).1, harness::broken_exchange().1);
                    }
                });
            }
        }
    });
}
