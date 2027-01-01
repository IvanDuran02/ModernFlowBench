//! What an installed program had sent when a refusal or a failed write of the
//! reply ended its conversation.
use super::*;
use tests::installed::{long_reply, pinned, plan, start as start_installed};
use wire::{MAX_FRAME, MAX_REQUEST};

fn line(session: &str, name: &str, value: Value) -> String {
    json!({"version":3,"session":session,name:value}).to_string() + "\n"
}

pub(super) fn ask(session: &str, effort: &str, id: u64, text: &str) -> String {
    let body = json!({"model":"gpt-5","reasoning_effort":effort,"max_completion_tokens":32000,
        "stream":true,"stream_options":{"include_usage":true},
        "messages":[{"role":"user","content":"text"}],"tools":[]});
    let input = body.to_string().replace("text", text);
    line(session, "infer", json!({"id":id,"input":input}))
}

pub(super) fn answer(session: &str, length: usize) -> String {
    let least = line(session, "answer", json!("")).len();
    line(session, "answer", json!("x".repeat(length - least)))
}

/// How each line of a relay begins.
pub(super) fn opening(session: &str) -> String {
    format!(r#"{{"version":3,"session":"{session}","#)
}

/// The connection between the program and its relay is gone.
pub(super) fn broken(session: &str) -> String {
    line(session, "error", json!("broken_exchange"))
}

/// Everything behind the first request. The answer at the end must not count
/// if something before it settles the attempt.
fn queue(case: &str, session: &str, effort: &str) -> String {
    let ask = |id, text: &str| ask(session, effort, id, text);
    // An approved request as a line of this length.
    let long = |id, length| ask(id, &"x".repeat(length - ask(id, "").len()));
    let first = match case {
        "nothing" => return String::new(),
        "part" => return "{".into(),
        "request" => return ask(2, "again"),
        "longest lines" => return long(2, MAX_REQUEST) + &answer(session, MAX_FRAME),
        "script" => return answer(session, 200).replace(":3", ":2"),
        "answer" => String::new(),
        "broken" => broken(session),
        "too long" => long(2, MAX_REQUEST + 1),
        "more than anybody reads" => long(2, MAX_REQUEST) + &long(3, MAX_REQUEST),
        "unapproved" => ask(2, "again").replace("gpt-5", "gpt-6"),
        // Only the parsed body shows it.
        "marker" => ask(2, &canary().replace("mfb", r"\u006dfb")),
        _ => unreachable!(),
    };
    first + &answer(session, 200)
}

#[test]
fn queued_lines_of_an_installed_program_decide_before_a_repeat() {
    queued_lines(true);
}

#[test]
fn a_failed_reply_write_keeps_the_queued_lines_of_an_installed_program() {
    queued_lines(false);
}

/// After a provider limit, or after a write that failed without a subscription.
fn queued_lines(limit: bool) {
    let program = Path::new("/usr/bin/true");
    let (broken, marked) = (harness::broken_exchange(), marked("request"));
    let refused = |detail: &'static str| Some((End::Refused, Some(detail)));
    let unread = overfull().unwrap_err();
    for (case, settled) in [
        ("nothing", None),
        ("part", None),
        ("request", None),
        ("answer", Some((End::Collected, None))),
        ("longest lines", Some((End::Collected, None))),
        ("broken", Some((broken.0, Some(&*broken.1)))),
        ("too long", refused("model request exceeds 8 MiB")),
        ("unapproved", refused("unapproved model request")),
        ("more than anybody reads", Some((unread.0, Some(&unread.1)))),
        ("marker", Some((marked.0, Some(&marked.1)))),
        ("script", Some((End::Protocol, Some("message 2")))),
    ] {
        twice(|| {
            let (plan, effort) = match limit {
                true => (pinned(program), "low"),
                false => (plan("gpt-5"), "high"),
            };
            let agent = Installed::labelled(program, plan.expected(), None).unwrap();
            // What no ordinary socket buffer holds.
            let queued = Arc::new(Mutex::new(String::new()));
            let lines = queued.clone();
            let fake = Fake::new(move |worker, _| {
                *lines.lock().unwrap() = queue(case, &worker.session, effort);
                worker.write(ask(&worker.session, effort, 1, "first").as_bytes());
                if !limit {
                    worker.stream.shutdown(std::net::Shutdown::Both).unwrap();
                }
                assert_eq!(worker.line(), None);
            });
            STOPPED.set(Some(Box::new(move |stopped, _| {
                let lines = queued.lock().unwrap();
                (stopped.unread, stopped.more) = sandbox::unread(lines.as_bytes());
            })));
            let (trial, next, repeat) = if limit {
                *fake.0.exit.lock().unwrap() = (None, Some(0));
                let runner = start_installed(&fake, &plan, agent, quota(&plan));
                let (mut runner, _dir, broker, _) = signed_in(runner);
                let trial = next(&mut runner, &broker, |_| limited()).unwrap();
                assert_eq!(broker.calls(), Ok(1));
                let turn = runner.turn().unwrap().unwrap();
                (trial, turn.cell, turn.retry_of.is_some())
            } else {
                let account = Account::new(1, 1);
                let mut runner = start_installed(&fake, &plan, agent, account.limits());
                let turn = runner.turn().unwrap().unwrap();
                let mut script = |_: &str| (demand(), long_reply());
                let inference = account.inference(&turn, &mut script).unwrap();
                let trial = runner.run(turn, Some(inference), &never()).unwrap();
                assert_eq!(account.broker.calls(), Ok(1));
                (trial, runner.turn().unwrap().unwrap().cell, false)
            };
            if stalled(&trial) {
                return None;
            }
            let report = trial.report();
            let seen = (report.end, report.detail.as_deref());
            match &settled {
                Some(expected) => assert_eq!(seen, *expected, "{case}"),
                None if limit => assert_eq!(seen.0, End::Interrupted, "{case}"),
                None => assert_eq!(seen.0, End::Exited, "{case}"),
            }
            // Only a refusal that nothing else precedes permits a repeat.
            let limited = limit && settled.is_none();
            assert_eq!((next, repeat), (usize::from(!limited), limited), "{case}");
            if limit {
                let found = trial.provider().unwrap().provider_limit;
                let expected = limited.then_some(ProviderLimit::Allowance);
                assert_eq!(found, expected, "{case}");
            }
            Some(())
        });
    }
}

#[test]
fn an_installed_program_and_its_settings_are_part_of_every_approval() {
    let program = Path::new("/usr/bin/true");
    let plan = pinned(program);
    let fake = Fake::new(|_, _| panic!());
    let agent = Installed::labelled(program, plan.expected(), None).unwrap();
    let settings = agent.settings_digest().clone();
    let runner = start_installed(&fake, &plan, agent, quota(&plan));
    let worker = &runner.run.setup().worker_digest;
    let data = Id::bind(("trial-data-2", plan.draft().digest(), worker, &settings));
    let terms = runner.subscription(principal()).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(terms.data, data);
    assert_eq!(turn.scope(principal(), terms.route).data, data);
}
