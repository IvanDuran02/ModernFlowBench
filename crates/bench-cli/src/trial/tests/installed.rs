use super::*;
use std::{
    io::{BufRead, BufReader},
    os::fd::OwnedFd,
    process::{Child, Command, Stdio},
};

pub(in crate::trial) fn plan(model: &str) -> Locked {
    let mut r = request();
    r.expected.model_id = Some(model.to_owned().try_into().unwrap());
    r.expected.effort = Some("high".to_owned().try_into().unwrap());
    lock_plan(r)
}

/// A subscription plan for just this program.
pub(in crate::trial) fn pinned(program: &Path) -> Locked {
    let mut r = fixture::subscription_request();
    r.expected.model_id = Some("gpt-5".to_owned().try_into().unwrap());
    let agent = Installed::inspect(program, &r.expected, None).unwrap();
    let subscription = r.config.subscription.as_mut().unwrap();
    subscription.settings_digest = agent.settings_digest().clone();
    subscription.harness_build_digest = agent.build_digest().clone();
    lock_plan(r)
}

pub(in crate::trial) fn executable(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

// Exercise the same cases on the ordinary test host and in the Linux lab.
pub(in crate::trial) const EXITS: &[(&[u8], i32, End)] = &[
    (b"#!/usr/bin/not-installed\n", 127, End::Interrupted),
    (b"\x7fELF", 127, End::Interrupted),
    (
        b"#!/bin/sh\nprintf partial\nkill -KILL $$\n",
        137,
        End::Interrupted,
    ),
    (b"#!/bin/sh\nexit 127\n", 127, End::Interrupted),
    (b"#!/bin/sh\nprintf partial\nexit 3\n", 3, End::Exited),
    (
        b"#!/usr/bin/python3 -IS\nprint('x' * 524288)\n",
        1,
        End::Exited,
    ),
];

fn local_relay(agent: &Installed, path: &Path) -> String {
    // Replace just the bind destination. Only these tiny fixtures run in CI.
    String::from_utf8(agent.relay())
        .unwrap()
        .replace("/tools/agent", path.to_str().unwrap())
}

fn command(relay: &str, dir: &Path) -> Command {
    let mut command = Command::new("/usr/bin/python3");
    command.env_clear().current_dir(dir);
    command.args(["-IS", "-c", relay, "--mfb-v3"]);
    command
}

fn launch(relay: &str, dir: &Path) -> Child {
    let mut command = command(relay, dir);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    command.spawn().unwrap()
}

/// Where a program is when it ends. The first half of a request can stop
/// before or after the length of its body.
pub(in crate::trial) const STATES: [&str; 6] =
    ["none", "header", "body", "open", "second", "reply"];
/// How it ends. Some close their connection first, and one of them goes on.
pub(in crate::trial) const ENDS: [&str; 6] =
    ["exit", "kill", "done", "close-exit", "close-done", "stay"];

/// Without a connection there is nothing to close. A reply counts as delivered
/// once the connection has taken all of it, so nothing is broken after that.
pub(in crate::trial) fn possible(state: &str, end: &str) -> bool {
    match state {
        "none" => !end.starts_with("close") && end != "stay",
        "reply" => end != "stay",
        _ => true,
    }
}

pub(in crate::trial) fn ending(state: &str, end: &str, patience: f32) -> String {
    let case = format!("({state:?}, {end:?}, {patience})");
    include_str!("../fixtures/endings.py").replace("CASE", &case)
}

/// More than a program reads at once, but not more than a line can carry.
pub(in crate::trial) fn long_reply() -> String {
    let message = json!({"role":"assistant","content":"x".repeat(400_000)});
    json!({"choices":[{"message":message,"finish_reason":"stop"}]}).to_string()
}

/// A relay on this computer, with the test as its coordinator. Both share one
/// socket as in the sandbox.
struct Relay {
    child: Child,
    lines: BufReader<UnixStream>,
    scratch: Scratch,
}

const SESSION: &str = "00000000000000000000000000000001";

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Relay {
    fn start(program: &str) -> Self {
        Self::changed(program, "", "")
    }
    /// With another text in one place of the relay.
    fn changed(program: &str, from: &str, to: &str) -> Self {
        let plan = plan("gpt-5");
        let scratch = Scratch::new();
        let path = scratch.0.join("program");
        executable(&path, program.as_bytes());
        let agent = Installed::inspect(&path, plan.expected(), None).unwrap();
        let (stream, inside) = UnixStream::pair().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let relay = local_relay(&agent, &path);
        assert!(relay.contains(from));
        let child = command(&relay.replacen(from, to, 1), &scratch.0)
            .stdin(OwnedFd::from(inside.try_clone().unwrap()))
            .stdout(OwnedFd::from(inside))
            .spawn()
            .unwrap();
        let mut relay = Self {
            child,
            lines: BufReader::new(stream),
            scratch,
        };
        relay.send(&wire::task(3, SESSION, Some("gpt-5"), "prompt").unwrap());
        relay
    }
    /// The relay gives its program one second to end. Here a busy computer must
    /// not decide what comes first.
    fn patient(program: &str) -> Self {
        let relay = include_str!("../harness/relay.py");
        let from = "ended.wait(1)";
        // A known mistake can lack it.
        if relay.contains(from) {
            Self::changed(program, from, "ended.wait(60)")
        } else {
            Self::start(program)
        }
    }
    fn send(&mut self, line: &[u8]) {
        self.lines.get_mut().write_all(line).unwrap();
    }
    fn reply(&mut self, id: u64, text: &str) {
        self.send(&wire::output(3, SESSION, id, text).unwrap());
    }
    fn line(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        self.lines.read_until(b'\n', &mut line).unwrap();
        (line.pop() == Some(b'\n')).then_some(line)
    }
    fn message(&mut self) -> Option<wire::Message> {
        let line = self.line()?;
        Some(wire::message(3, SESSION, &line).unwrap())
    }
    fn asks(&mut self, number: u64) {
        let message = self.message();
        assert!(
            matches!(message, Some(wire::Message::Infer { id, .. }) if id == number),
            "{message:?}"
        );
    }
    /// The program goes on when it sees this file.
    fn mark(&self, name: &str) {
        fs::write(self.scratch.0.join(name), "").unwrap();
    }
    fn wait_for(&self, name: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.scratch.0.join(name).exists() {
            assert!(Instant::now() < end, "{name}");
            sleep(Duration::from_millis(5));
        }
    }
    /// Give it time for something that it must not do.
    fn stays(&mut self) {
        sleep(Duration::from_millis(200));
        assert_eq!(self.child.try_wait().unwrap(), None);
    }
    /// The coordinator goes away.
    fn hang_up(&mut self) {
        let stream = self.lines.get_ref();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
    }
    /// Nothing comes any more, and this is the status.
    fn ends(mut self, code: i32) {
        assert_eq!(self.line(), None);
        assert_eq!(self.child.wait().unwrap().code(), Some(code));
    }
}

#[test]
fn installed_relay_ends_like_its_program() {
    let check = |state: &str, end: &str| {
        let program = ending(state, end, 60.);
        let mut relay = match end {
            "stay" => Relay::start(&program),
            _ => Relay::patient(&program),
        };
        let calls = match state {
            "none" | "header" | "body" => 0,
            "second" => 2,
            _ => 1,
        };
        let open = matches!(state, "open" | "second");
        for number in 1..=calls {
            relay.asks(number);
            if number < calls || !open {
                relay.reply(number, &long_reply());
            }
        }
        relay.mark("go");
        match end {
            "exit" | "close-exit" => relay.ends(3),
            "kill" => relay.ends(137),
            "stay" => {
                relay.wait_for("closed");
                if open {
                    // Short enough for a single write.
                    let text = r#"{"choices":[{"message":{},"finish_reason":"stop"}]}"#;
                    relay.reply(calls, text);
                }
                assert_eq!(relay.message(), Some(wire::Message::BrokenExchange));
                // Its answer comes too late, and its status counts no more.
                relay.mark("leave");
                relay.stays();
                relay.hang_up();
                relay.ends(1);
            }
            _ => {
                assert_eq!(relay.message(), Some(wire::Message::Answer("done".into())));
                if open {
                    relay.stays();
                    match state {
                        "open" => relay.reply(calls, &long_reply()),
                        _ => relay.hang_up(),
                    }
                }
                relay.ends(0);
            }
        }
    };
    std::thread::scope(|scope| {
        for state in STATES {
            scope.spawn(move || {
                for end in ENDS.into_iter().filter(|end| possible(state, end)) {
                    let case = std::panic::AssertUnwindSafe(|| check(state, end));
                    assert!(std::panic::catch_unwind(case).is_ok(), "{state}, {end}");
                }
            });
        }
    });
}

#[test]
fn installed_relay_never_reports_its_own_fault_as_an_exit() {
    // Before the program starts it counts as not started, afterwards as broken.
    Relay::changed(&ending("none", "done", 0.), "\"--mfb-v3\"", "\"--other\"").ends(127);
    let fault = "raise MemoryError";
    let mut relay = Relay::changed(
        &ending("none", "exit", 0.),
        "process = os.pidfd_open(child.pid)",
        fault,
    );
    assert_eq!(relay.message(), Some(wire::Message::BrokenExchange));
    relay.stays();
}

#[test]
fn installed_relay_does_not_outlive_its_coordinator() {
    let mut relay = Relay::start(&ending("open", "done", 60.));
    relay.asks(1);
    relay.mark("go");
    // Leave the answer unread, so the relay sees an error instead of the end.
    relay.stays();
    let (other, _) = UnixStream::pair().unwrap();
    relay.lines = BufReader::new(other);
    let end = Instant::now() + Duration::from_secs(10);
    while relay.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn installed_relay_refuses_requests_that_it_does_not_know() {
    // The connection stays open, so the relay does not wait for the end of the
    // program.
    let program = |request: &str| {
        let send = "peer = send(head + body)";
        let program = ending("open", "exit", 60.);
        assert!(program.contains(send));
        program.replace(send, &format!("peer = send({request})"))
    };
    for request in [
        "b'GET /v1/chat/completions HTTP/1.1\\r\\n\\r\\n'",
        "b'\\r\\n'",
        "b'nonsense\\r\\n\\r\\n'",
        "head.replace(b'chat', b'text') + body",
        "head.replace(b'Length', b'Size') + body",
        "head.replace(b'Host', b'Transfer-Encoding') + body",
        "head + b'\\xff' * len(body)",
    ] {
        let mut relay = Relay::patient(&program(request));
        assert_eq!(
            relay.message(),
            Some(wire::Message::BrokenExchange),
            "{request}"
        );
        // If the program ends before the coordinator stops it, that is its own.
        relay.mark("go");
        relay.ends(3);
    }
}

#[test]
fn installed_relay_sends_nothing_after_the_answer() {
    // The answer fills the socket. While the relay still writes it, a process
    // that the program has left behind sends a request.
    let program = ending("none", "done", 60.).replace(
        "os.write(1, b\"done\")",
        r#"if os.fork() == 0:
    wait("go")
    peer = send(head + body)
    open("sent", "w").close()
    peer.recv(1)
    os._exit(0)
print("x" * 500_000, end="", flush=True)"#,
    );
    let mut relay = Relay::start(&program);
    // Before the answer that request would be fine. This keeps what it reads.
    assert!(!relay.lines.fill_buf().unwrap().is_empty());
    relay.mark("go");
    relay.wait_for("sent");
    sleep(Duration::from_millis(200));
    let answer = wire::Message::Answer("x".repeat(500_000));
    assert_eq!(relay.message(), Some(answer));
    relay.ends(0);
}

#[test]
fn installed_answer_is_judged_like_the_line_of_a_script() {
    for text in ["", "\\0", "\\xff"] {
        let program = ending("none", "done", 0.).replace("b\"done\"", &format!("b\"{text}\""));
        let mut relay = Relay::start(&program);
        let line = relay.line().unwrap();
        assert_eq!(wire::message(3, SESSION, &line), None, "{text}");
        relay.ends(0);
    }
}

#[test]
fn installed_relay_preserves_unsuccessful_exits_without_an_answer() {
    let plan = plan("gpt-5");
    let scratch = Scratch::new();
    let path = scratch.0.join("program");
    for &(bytes, code, _) in EXITS {
        executable(&path, bytes);
        let agent = Installed::inspect(&path, plan.expected(), None).unwrap();
        let relay = local_relay(&agent, &path);
        let mut child = launch(&relay, &scratch.0);
        let task = wire::task(3, &"0".repeat(32), Some("gpt-5"), &"x".repeat(65536)).unwrap();
        child.stdin.as_mut().unwrap().write_all(&task).unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(code), "{bytes:?}");
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn installed_answer_does_not_wait_for_an_inherited_writer() {
    let plan = plan("gpt-5");
    let scratch = Scratch::new();
    let path = scratch.0.join("program");
    // If the relay waits for EOF the descendant will add unwanted text.
    // Normally it sees the reader close and exits immediately.
    executable(
        &path,
        br#"#!/usr/bin/python3 -IS
import os, select
if os.fork() == 0:
    watch = select.poll()
    watch.register(1, 0)
    if not watch.poll(5000):
        os.write(1, b"late")
    os._exit(0)
os.write(1, b"done")
"#,
    );
    let agent = Installed::inspect(&path, plan.expected(), None).unwrap();
    let relay = local_relay(&agent, &path);
    let mut child = launch(&relay, &scratch.0);
    let task = wire::task(3, &"0".repeat(32), Some("gpt-5"), "print done").unwrap();
    child.stdin.as_mut().unwrap().write_all(&task).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    let message: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(message["answer"], "done");
}

pub(in crate::trial) fn start<'p>(
    fake: &Fake,
    plan: &'p Locked,
    agent: Installed,
    limits: Limits,
) -> Runner<'p> {
    Runner::create_worker(
        Box::new(fake.clone()),
        &fake.dir(),
        plan,
        setup().stamp,
        (&agent.relay(), Some(agent)),
        Installation::default(),
        limits,
    )
    .unwrap()
}

#[test]
fn installed_program_is_never_a_trial_copy() {
    let plan = plan("gpt-5");
    let fake = Fake::new(|inside, _| {
        inside.write(
            format!(
                "{}\n",
                json!({"version":3,"session":inside.session,"answer":"ok"})
            )
            .as_bytes(),
        );
    });
    let path = fake.0.scratch.0.join("program");
    let inspect = |cap| Installed::inspect(&path, plan.expected(), cap);
    assert!(inspect(None).is_err());
    fs::write(&path, b"not executable").unwrap();
    assert!(inspect(None).is_err());
    let marked = format!("{}mfb-canary-{}", "x".repeat(65535), "a".repeat(32));
    executable(&path, marked.as_bytes());
    assert!(inspect(None).is_err());
    executable(&path, b"installed");
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX_FILE as u64 + 1)
        .unwrap();
    let agent = inspect(None).unwrap();
    let digest = agent.build_digest().clone();
    assert_eq!(
        &*digest,
        format!("{:x}", Sha256::digest(fs::read(&path).unwrap()))
    );
    let limits = setup().limits;
    let runner = start(&fake, &plan, agent, limits.clone());
    assert_eq!(runner.run.setup().worker_digest, digest);
    let relay = format!("{:x}", Sha256::digest(&runner.worker));
    for omitted in [&*digest, &relay] {
        assert!(journal::object(&runner.database().unwrap(), omitted).is_none());
    }
    drop(runner);
    assert_eq!(fake.open(&plan).err(), Some(Error::Version));
    let open = |cap| {
        Runner::open_worker(
            Box::new(fake.clone()),
            &fake.dir(),
            &plan,
            Some(inspect(cap).unwrap()),
            Installation::default(),
        )
    };
    assert_eq!(open(Some(42)).err(), Some(Error::Version));
    let mut runner = open(None).unwrap();
    // The run has its own copy of the program.
    let changed = path.clone();
    ON_OPEN.set(Some(Box::new(move || executable(&changed, b"replacement"))));
    let trial = run_next(&mut runner).unwrap();
    assert_eq!(trial.report().end, End::Collected);
    let copy = PathBuf::from(&runner.extra.arguments()[1][1]);
    assert_ne!(copy, path);
    ON_OPEN.set(Some(Box::new(move || {
        super::prepared::rewrite(&copy, b"replacement")
    })));
    let trial = run_next(&mut runner).unwrap();
    assert_eq!(trial.report().end, End::NotStarted);
    assert_eq!(trial.report().detail.as_deref(), Some(harness::CHANGED));
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    drop(runner);
    assert_eq!(open(None).err(), Some(Error::Version));

    let second = Fake::new(|inside, _| {
        let answer = json!({"version":3,"session":inside.session,"answer":"done"});
        inside.write(format!("{answer}\n").as_bytes());
    });
    let mut runner = start(&second, &plan, inspect(None).unwrap(), limits);
    let copy = PathBuf::from(&runner.extra.arguments()[1][1]);
    let stop = move || super::prepared::rewrite(&copy, b"another");
    *second.0.stopping.lock().unwrap() = Some(Box::new(stop));
    assert_eq!(
        run_next(&mut runner).unwrap().report().end,
        End::Interrupted
    );
}

#[test]
fn installed_relay_delivers_one_complete_response_per_call() {
    let plan = plan("deepseek-v4-flash");
    let scratch = Scratch::new();
    let path = scratch.0.join("standin");
    executable(&path, include_bytes!("../fixtures/standin.py"));
    let agent = Installed::inspect(&path, plan.expected(), None).unwrap();
    let relay = local_relay(&agent, &path);
    let fake = Fake::new(move |inside, task| {
        let mut child = launch(&relay, &inside.project);
        let mut input = child.stdin.take().unwrap();
        writeln!(input, "{task}").unwrap();
        // Read the child's own pipe so an early exit produces EOF, even
        // though this fake sandbox still owns its end of the trial socket.
        let mut reader = BufReader::new(&inside.stream);
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            writeln!(&inside.stream, "{line}").unwrap();
            let frame: Value = serde_json::from_str(&line).unwrap();
            if frame.get("infer").is_none() {
                break;
            }
            let mut reply = String::new();
            if reader.read_line(&mut reply).unwrap() == 0 {
                break;
            }
            input.write_all(reply.as_bytes()).unwrap();
        }
        drop(input);
        assert!(child.wait().unwrap().success());
    });
    let account = Account::new(2, 2);
    let mut runner = start(&fake, &plan, agent, account.limits());
    let turn = runner.turn().unwrap().unwrap();
    let mut count = 0;
    let mut provider = |input: &str| {
        assert!(!input.contains("X-Private"));
        let body: Value = serde_json::from_str(input).unwrap();
        assert_eq!(body["stream"], false);
        assert!(body.get("stream_options").is_none());
        assert_eq!(body["model"], "deepseek-v4-flash");
        assert_eq!(body["max_tokens"], 32000);
        assert_eq!(body["reasoning_effort"], "high");
        let reasoning = format!("private reasoning{}", "例".repeat(32000));
        let mut message = json!({"role":"assistant","reasoning_content":reasoning,"content":null});
        let finish = if count == 0 {
            message["tool_calls"] =
                json!([{"type":"function","id":"a","function":{"name":"shell","arguments":"{}"}}]);
            "tool_calls"
        } else {
            assert_eq!(body["messages"][1]["reasoning_content"], reasoning);
            assert_eq!(body["messages"][2]["content"], "exit 0");
            message["content"] = json!("done");
            "length"
        };
        count += 1;
        (demand(),json!({"choices":[{"message":message,"finish_reason":finish}],"usage":{"completion_tokens":32}}).to_string())
    };
    let inference = account.inference(&turn, &mut provider).unwrap();
    let trial = runner.run(turn, Some(inference), &never()).unwrap();
    assert_eq!(
        trial.report().answer.as_deref(),
        Some("done"),
        "{:?}",
        trial.report()
    );
    assert_eq!(count, 2);
    assert_eq!(account.broker.calls(), Ok(2));
    for path in [fake.dir().join("run.sqlite3"), account.journal()] {
        let bytes = fs::read(path).unwrap();
        for marker in ["private history", "private reasoning"] {
            assert!(!bytes.windows(marker.len()).any(|s| s == marker.as_bytes()));
        }
    }
}

#[test]
fn installed_rejects_changes_before_dispatch() {
    let plan = plan("gpt-5");
    let account = Account::new(10, 1);
    for (case, detail) in [
        ("changed", "unapproved model request"),
        ("declared", "model request exceeds 2 MiB"),
        ("broken", "the exchange with the installed program broke"),
        ("large", "model request exceeds 2 MiB"),
        ("limit", "provider context length exceeded"),
    ] {
        let fake = Fake::new(move |inside, _| {
            let mut body = json!({"model":"gpt-5","reasoning_effort":"high","max_completion_tokens":32000,"stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"user","content":"text"}],"tools":[]});
            if case == "changed" {
                body["model"] = json!("other");
            }
            let mut line = json!({"version":3,"session":inside.session});
            if case == "declared" {
                line["error"] = json!("request_too_large");
            } else if case == "broken" {
                line["error"] = json!("broken_exchange");
            } else {
                line["infer"] = json!({"id":1,"input":body.to_string()});
            }
            let mut data = line.to_string();
            if case == "large" {
                data.push_str(&" ".repeat(wire::MAX_REQUEST - data.len()));
            }
            inside.write(format!("{data}\n").as_bytes());
        });
        let agent = Installed::inspect(Path::new("/usr/bin/true"), plan.expected(), None).unwrap();
        let mut runner = start(&fake, &plan, agent, account.limits());
        let turn = runner.turn().unwrap().unwrap();
        let mut provider = |_: &str| {
            (
                demand(),
                r#"{"error":{"code":"context_length_exceeded","message":"private"}}"#.into(),
            )
        };
        let inference = account.inference(&turn, &mut provider).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        let end = match case {
            "broken" => End::Interrupted,
            _ => End::Refused,
        };
        assert_eq!(report.end, end, "{case}");
        assert_eq!(report.detail.as_deref(), Some(detail));
        assert_eq!(report.operations.len(), usize::from(case == "limit"));
    }
    assert_eq!(account.broker.calls(), Ok(1));
}

#[test]
fn installed_body_has_closed_controls_and_tools() {
    let gpt = plan("gpt-5");
    let deep = plan("deepseek-v4-flash");
    let pin = |plan: &Locked| {
        Installed::inspect(Path::new("/usr/bin/true"), plan.expected(), Some(8192)).unwrap()
    };
    let agent = pin(&gpt);
    assert!(agent.verify(&deep).is_err());
    let body = json!({"model":"gpt-5","stream":true,"stream_options":{"include_usage":true},
        "reasoning_effort":"high","max_completion_tokens":8192,
        "messages":[{"role":"user","content":"start"},{"role":"assistant","content":null,
        "tool_calls":[{"type":"function","id":"a","function":{"name":"patch","arguments":"{}"}}]}],
        "tools":[{"type":"function","function":{"name":"patch","description":"patch","parameters":{}}}]});
    let approved = |s: &str| agent.request(&gpt, s).is_ok();
    assert!(approved(&body.to_string()));
    for (path, value) in [
        ("/model", json!("other")),
        ("/reasoning_effort", json!("none")),
        ("/stream", json!(false)),
        ("/max_completion_tokens", json!(32000)),
        ("/tools/0/function/name", json!("edit")),
        ("/tools/0/function/name", json!("write")),
        ("/tools/0/type", json!("extension")),
        ("/messages/0/role", json!("developer")),
        ("/messages/0/content", json!([{"url":"example"}])),
        ("/messages/1/tool_calls/0/function/name", json!("question")),
        ("/messages/1/tool_calls/0/function/arguments", json!({})),
    ] {
        let mut bad = body.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(!approved(&bad.to_string()), "{path}");
    }
    for path in [
        "",
        "/messages/0",
        "/messages/1",
        "/messages/1/tool_calls/0",
        "/tools/0/function",
    ] {
        let mut bad = body.clone();
        bad.pointer_mut(path).unwrap()["extra"] = json!(null);
        assert!(!approved(&bad.to_string()), "{path}");
    }
    let mut strict = body.clone();
    strict["tools"][0]["function"]["strict"] = json!(true);
    assert!(!approved(&strict.to_string()));
    let mut duplicate = body.clone();
    duplicate["tools"]
        .as_array_mut()
        .unwrap()
        .push(body["tools"][0].clone());
    assert!(!approved(&duplicate.to_string()));
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let escaped = marker.as_str().unwrap().replace("mfb", r"\u006dfb");
    assert_eq!(
        agent.request(&gpt, &body.to_string().replace("start", &escaped)),
        Err(marked("request"))
    );
    assert!(!approved(&body.to_string().replacen(
        '{',
        r#"{"model":"other","#,
        1
    )));
    let mut deep_body = body;
    deep_body["model"] = json!("deepseek-v4-flash");
    deep_body["max_tokens"] = json!(8192);
    deep_body
        .as_object_mut()
        .unwrap()
        .remove("max_completion_tokens");
    let agent = pin(&deep);
    assert!(agent.request(&deep, &deep_body.to_string()).is_err());
    assert!(
        agent
            .request(&deep, &deep_body.to_string().replace("patch", "write"))
            .is_ok()
    );
}

#[test]
fn installed_build_and_settings_must_match_the_lock() {
    let mut r = fixture::subscription_request();
    let path = Path::new("/usr/bin/true");
    assert!(Installed::inspect(path, &r.expected, Some(0)).is_err());
    let agent = Installed::inspect(path, &r.expected, None).unwrap();
    let verify = |request| agent.verify(&lock_plan(request));
    r.config.subscription.as_mut().unwrap().settings_digest = agent.settings_digest().clone();
    assert!(verify(r.clone()).is_err());
    r.config.subscription.as_mut().unwrap().harness_build_digest = agent.build_digest().clone();
    assert!(verify(r.clone()).is_ok());
    let changed = Installed::inspect(path, &r.expected, Some(4000)).unwrap();
    r.config.subscription.as_mut().unwrap().settings_digest = changed.settings_digest().clone();
    assert!(verify(r.clone()).is_err());
    r.config.subscription.as_mut().unwrap().settings_digest = agent.settings_digest().clone();
    r.expected.effort = Some("high".to_owned().try_into().unwrap());
    assert!(verify(r.clone()).is_err());
    r.expected.model_id = None;
    assert!(Installed::inspect(path, &r.expected, None).is_err());
}

#[test]
fn installed_bad_replies_belong_to_the_provider() {
    let plan = plan("gpt-5");
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let escaped = marker.to_string().replace("mfb", r"\u006dfb");
    assert_eq!(harness::check_reply(&plan, &escaped), Err(marked("reply")));
    for text in [
        "invalid",
        "{}",
        r#"{"choices":[{"finish_reason":"stop"}]}"#,
        r#"{"choices":[{"message":{}}]}"#,
        r#"{"choices":[{"message":{"tool_calls":[0]},"finish_reason":"stop"}]}"#,
        r#"{"error":{"message":"hidden"}}"#,
    ] {
        assert_eq!(
            harness::check_reply(&plan, text),
            Err((End::Interrupted, "invalid model reply".into()))
        );
    }
}

#[test]
fn installed_relay_bounds_escaped_lines_and_checks_replies() {
    let plan = plan("gpt-5");
    let scratch = Scratch::new();
    let path = scratch.0.join("program");
    executable(
        &path,
        br#"#!/usr/bin/python3 -IS
import http.client, sys, urllib.parse
url = urllib.parse.urlsplit(sys.argv[1])
client = http.client.HTTPConnection(url.hostname, url.port, timeout=10)
test = sys.stdin.read()
body = b'"' * 1100000 if test == "large" else b'{}'
client.request("POST", "/v1/chat/completions", body)
try:
    client.getresponse().read()
except (OSError, http.client.HTTPException):
    pass
print("unexpected answer")
"#,
    );
    let agent = Installed::inspect(&path, plan.expected(), None).unwrap();
    let relay = local_relay(&agent, &path);
    for test in ["large", "session", "id", "version", "broken"] {
        let mut child = launch(&relay, &scratch.0);
        let input = child.stdin.as_mut().unwrap();
        let session = "0".repeat(32);
        input
            .write_all(&wire::task(3, &session, Some("gpt-5"), test).unwrap())
            .unwrap();
        let text = r#"{"choices":[{"message":{},"finish_reason":"stop"}]}"#;
        let id = if test == "id" { 2 } else { 1 };
        let reply = if test == "session" { "other" } else { &session };
        let version = if test == "version" { 2 } else { 3 };
        let response = if test == "broken" {
            b"{}\n".to_vec()
        } else {
            wire::output(version, reply, id, text).unwrap()
        };
        input.write_all(&response).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success());
        let mut lines = result.stdout.lines().map(|line| {
            let line = line.unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        if test == "large" {
            assert_eq!(lines.next().unwrap()["error"], "request_too_large");
        } else {
            assert_eq!(lines.next().unwrap()["infer"]["id"], 1);
            assert_eq!(lines.next().unwrap()["error"], "broken_exchange");
        }
        assert_eq!(lines.next(), None);
    }
}
