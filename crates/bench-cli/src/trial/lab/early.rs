//! Agents that are done while their last model call is still open. Nothing of
//! them may run on, and nobody waits for the call before taking their edit.
use super::*;
use crate::broker::{Call, Outcome, Refusal as Declined};
use suite::{CallOutcome, fixture::Parcel};
use tests::{
    installed::{ending, executable, pinned_for},
    subscriptions::{principal, quota, signed_in},
};

const RATES: &str = "src/rates.def";

struct Model<'a>(&'a mut dyn FnMut(&Call<'_>) -> Outcome);

impl Provider for Model<'_> {
    fn send(&mut self, _: &str, call: &Call<'_>) -> Outcome {
        (self.0)(call)
    }
}

/// How the only call ends.
#[derive(Clone, Copy, Debug)]
enum Ends {
    /// Long after the deadline, with a reply or with a proof that the model was
    /// still at work.
    Late(bool),
    /// After a second, when the agent has begun its answer.
    Refused,
    /// The provider asks to wait for most of the time that is left.
    Paused,
    /// At once, with a reply of this length.
    Reply(usize),
}

impl Ends {
    fn outcome(self, call: &Call<'_>) -> Outcome {
        let reply = |length| Outcome::Accepted {
            provider_key: call.operation(),
            units: None,
            reply: "x".repeat(length),
        };
        match self {
            Self::Late(complete) => {
                while call.left().is_some_and(|left| !left.send.is_zero()) {
                    sleep(Duration::from_millis(20));
                }
                sleep(Duration::from_millis(1_000));
                if complete { reply(5) } else { Outcome::Late }
            }
            Self::Refused => {
                sleep(Duration::from_millis(1_000));
                Outcome::Refused(Declined::Allowance {
                    reset_boot_ms: Some(boot_ms() + 60_000),
                })
            }
            Self::Paused => Outcome::Refused(Declined::Rate {
                retry_at_boot_ms: Some(boot_ms() + 40_000),
            }),
            Self::Reply(length) => reply(length),
        }
    }
}

enum Agent<'a> {
    /// Python after its request. `EDIT` is a correct edit.
    Script(&'a str),
    /// A program that closes the connection of its open request. Then it ends
    /// like this.
    Installed(&'static str),
}

struct Case<'a> {
    agent: Agent<'a>,
    seconds: u64,
    ends: Ends,
    end: End,
    grade: &'a str,
}

/// The correct edit for the first place, as a text of Python.
fn edit(plan: &Locked) -> String {
    let task = &plan.schedule()[0].task_id;
    let solutions = Fixture::load().case(task, "solutions").clone();
    solutions["reference"][RATES]["data"].to_string()
}

fn check(case: &Case<'_>) {
    let scratch = Scratch::new();
    let (dir, stamp) = (scratch.0.join("run"), setup().stamp);
    let path = scratch.0.join("program");
    let save = |edit: &str| format!("open({RATES:?}, 'w').write({edit})");
    let (plan, script) = match case.agent {
        Agent::Script(body) => {
            // Every plan of this fixture has the same first task.
            let edit = edit(&subscription_plan(b"", case.seconds));
            let ask = "send(infer=dict(id=1, input='edit'))";
            let script = worker(&format!("EDIT = {edit}\n{ask}\n{body}\ntime.sleep(60)"));
            (subscription_plan(&script, case.seconds), script)
        }
        Agent::Installed(end) => {
            let edit = edit(&subscription_plan(b"", case.seconds));
            let start = "sys.stdin.read()\n";
            let program = ending("open", end, 0.3);
            assert!(program.contains(start));
            let program = program.replace(start, &format!("{start}{}\n", save(&edit)));
            executable(&path, program.as_bytes());
            (pinned_for(&path, case.seconds), vec![])
        }
    };
    let runner = match case.agent {
        Agent::Script(_) => Runner::create(&dir, &plan, stamp, &script, quota(&plan)),
        Agent::Installed(_) => {
            let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
            let none = Installation::default();
            Runner::create_installed(&dir, &plan, stamp, agent, none, quota(&plan))
        }
    };
    let (mut runner, _ledger, broker, _) = signed_in(runner.unwrap());
    let mut calls = 0;
    let mut send = |call: &Call<'_>| {
        calls += 1;
        case.ends.outcome(call)
    };
    let turn = runner.turn().unwrap().unwrap();
    let provider = &mut Model(&mut send);
    let trial = runner.run_subscription(turn, &broker, principal(), provider, &NEVER, |_| ());
    let trial = trial.unwrap();
    let report = trial.report();
    let name = match case.agent {
        Agent::Script(body) => format!("{body}\n{:?}: {report:?}", case.ends),
        Agent::Installed(end) => format!("{end}: {report:?}"),
    };
    assert_eq!((report.end, calls), (case.end, 1), "{name}");
    assert_eq!(report.oom_kills, Some(0), "{name}");
    let in_time = report.duration_ms.unwrap() < 1000 * case.seconds;
    assert_eq!(in_time, case.end == End::Collected, "{name}");
    let evidence = trial.provider().unwrap();
    let call = match case.ends {
        Ends::Late(false) => CallOutcome::Uncertain,
        Ends::Late(true) | Ends::Reply(_) => CallOutcome::Accepted,
        Ends::Refused | Ends::Paused => CallOutcome::Refused,
    };
    assert_eq!(evidence.calls[0].outcome, call, "{name}");
    assert_eq!(evidence.provider_limit, None, "{name}");
    // With its own answer an agent leaves the same record after a lost reply.
    let open = call == CallOutcome::Uncertain && case.end != End::Timeout;
    assert_eq!(trial.cut_off(), Some(open), "{name}");
    let next = runner.turn().unwrap().unwrap();
    assert_eq!((next.cell, next.retry_of.is_some()), (1, false), "{name}");
    let gone = Systemd.clear(&service(&report.attempt));
    assert_eq!(gone, Ok(Proof::Absent), "{name}");

    let receipt = runner.receipts().unwrap().remove(0);
    drop(runner);
    let grades = grading::Grades::open(&dir, &plan).unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut parcel = Parcel;
    let mut checked = grades.check(stamp, &mut parcel).unwrap();
    let grade = checked.grade(&receipt).unwrap().unwrap();
    assert_eq!(grade.record()["outcome"]["reason"], case.grade, "{name}");
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn an_edit_counts_as_soon_as_its_agent_has_answered() {
    let save = format!("open({RATES:?}, 'w').write(EDIT)");
    // Something that the agent left behind spoils the edit after a second.
    let spoil = format!(
        "def spoil():\n  time.sleep(1)\n  while True: open({RATES:?}, 'w').write('#error late')\ndetach(spoil)"
    );
    let busy = format!("{save}\n{spoil}\nsend(answer='done')");
    let late = format!("{save}\ntime.sleep(8.3)\nsend(answer='done')");
    let soon = format!("{save}\ntime.sleep(0.5)\nsend(answer='done')");
    // No socket holds these answers. The rest of the first one comes after the
    // refusal.
    let long = format!(
        "{save}\nwrite = sys.stdout.write\ndef slow(line):\n  write(line[:9]); sys.stdout.flush(); time.sleep(1.5); write(line[9:])\nsys.stdout.write = slow\nsend(answer='x' * 480000)"
    );
    let deaf = format!(
        "{save}\nkept = socket.socket(fileno=1); kept.shutdown(socket.SHUT_RD)\nsend(answer='x' * 480000)"
    );
    let bored = format!("{save}\nos.read(0, 1)\nsend(answer='done')");
    let (collected, timeout) = (End::Collected, End::Timeout);
    let cases = [
        (&*busy, 8, Ends::Late(true), collected, "verified"),
        (
            "send(answer='done')",
            8,
            Ends::Late(false),
            collected,
            "requirement",
        ),
        (&late, 8, Ends::Late(false), timeout, "task_timeout"),
        (&soon, 60, Ends::Paused, collected, "verified"),
        (&long, 60, Ends::Refused, collected, "verified"),
        (&deaf, 60, Ends::Reply(5), collected, "verified"),
        (&bored, 60, Ends::Reply(300_000), collected, "verified"),
    ];
    std::thread::scope(|scope| {
        for (body, seconds, ends, end, grade) in cases {
            scope.spawn(move || {
                check(&Case {
                    agent: Agent::Script(body),
                    seconds,
                    ends,
                    end,
                    grade,
                });
            });
        }
        // One that gives up on a slow model and goes on is still too slow.
        for (agent, complete, end, grade) in [
            ("done", true, collected, "verified"),
            ("stay", false, timeout, "task_timeout"),
        ] {
            scope.spawn(move || {
                check(&Case {
                    agent: Agent::Installed(agent),
                    seconds: 12,
                    ends: Ends::Late(complete),
                    end,
                    grade,
                });
            });
        }
    });
}

/// It closed its connection in time. The call and a pause of the provider went
/// on until after the deadline.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_closed_connection_is_no_timeout() {
    let close = "kept = socket.socket(fileno=1); kept.shutdown(socket.SHUT_RDWR)";
    std::thread::scope(|scope| {
        for (body, end) in [
            (close, End::Protocol),
            ("sys.stdout.close(); os._exit(3)", End::Exited),
        ] {
            scope.spawn(move || {
                check(&Case {
                    agent: Agent::Script(body),
                    seconds: 6,
                    ends: Ends::Late(true),
                    end,
                    grade: "abandoned",
                });
            });
        }
    });
}
