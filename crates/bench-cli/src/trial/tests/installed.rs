use super::*;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use std::{
    io::{BufRead, BufReader},
    os::{fd::OwnedFd, unix::process::CommandExt},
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
    pinned_for(program, 1800)
}
pub(in crate::trial) fn pinned_for(program: &Path, seconds: u64) -> Locked {
    let mut r = fixture::subscription_request();
    r.config.timeout_seconds = seconds;
    r.expected.model_id = Some("gpt-5".to_owned().try_into().unwrap());
    let agent = Installed::labelled(program, &r.expected, None).unwrap();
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
    // Replace just the two places of a sandbox. Only these tiny fixtures run in CI.
    let report = path.with_file_name(recording::NAME);
    String::from_utf8(agent.relay())
        .unwrap()
        .replace("/tools/agent", path.to_str().unwrap())
        .replace(&harness::activity(), report.to_str().unwrap())
}

fn command(relay: &str, dir: &Path) -> Command {
    let mut command = Command::new("/usr/bin/python3");
    command.env_clear().env("KEPT", "yes").current_dir(dir);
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
pub(in crate::trial) struct Relay {
    child: Child,
    lines: BufReader<UnixStream>,
    scratch: Scratch,
}

/// Returns when each thread has stopped. The signal alone does not wait for that.
fn stop(process: Pid) {
    kill_process(process, Signal::STOP).unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    let running = |thread: io::Result<fs::DirEntry>| {
        let stat = fs::read_to_string(thread.unwrap().path().join("stat"));
        !stat.unwrap().contains(") T ")
    };
    let threads = format!("/proc/{}/task", process.as_raw_nonzero());
    while fs::read_dir(&threads).unwrap().any(running) {
        assert!(Instant::now() < end);
        sleep(Duration::from_millis(1));
    }
}

/// Lets a program end while its relay is stopped. It has written its number to
/// `ready` and waits for `go`.
fn unseen(relay: Pid, dir: &Path) {
    let end = Instant::now() + Duration::from_secs(30);
    let until = |done: &dyn Fn() -> bool| {
        while !done() {
            assert!(Instant::now() < end);
            sleep(Duration::from_millis(5));
        }
    };
    until(&|| dir.join("ready").exists());
    let program = fs::read_to_string(dir.join("ready")).unwrap();
    stop(relay);
    fs::write(dir.join("go"), "").unwrap();
    until(&|| {
        let stat = fs::read_to_string(format!("/proc/{program}/stat"));
        stat.unwrap().contains(") Z ")
    });
    kill_process(relay, Signal::CONT).unwrap();
}

/// Waits for that, in a program.
const READY: &str = r#"with open("new", "w") as file:
    file.write(str(os.getpid()))
os.rename("new", "ready")
wait("go")
"#;

const SESSION: &str = "00000000000000000000000000000001";
/// How much of what it left behind the relay passes on.
const MOST_LEFT: usize = 1 << 20;

/// How each line of the relay begins.
fn opening(session: &str) -> String {
    format!(r#"{{"version":3,"session":"{session}","#)
}

fn answer(text: &str) -> wire::Message {
    wire::Message::Answer(text.into(), String::new())
}

impl Drop for Relay {
    fn drop(&mut self) {
        // A program can leave others behind, and there is no sandbox that ends
        // them. They are all in the group of the relay.
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        let _ = self.child.wait();
    }
}

impl Relay {
    fn start(program: &str) -> Self {
        Self::changed(program, "", "")
    }
    /// With another text in the relay.
    fn changed(program: &str, from: &str, to: &str) -> Self {
        Self::of(Scratch::new(), program, &[(from, to)], |path| {
            Installed::labelled(path, plan("gpt-5").expected(), None).unwrap()
        })
    }
    /// In a folder that can have files already.
    pub(in crate::trial) fn of(
        scratch: Scratch,
        program: &str,
        texts: &[(&str, &str)],
        agent: impl Fn(&Path) -> Installed,
    ) -> Self {
        let path = scratch.0.join("program");
        executable(&path, program.as_bytes());
        let agent = agent(&path);
        let (stream, inside) = UnixStream::pair().unwrap();
        for limit in [UnixStream::set_read_timeout, UnixStream::set_write_timeout] {
            limit(&stream, Some(Duration::from_secs(10))).unwrap();
        }
        let mut relay = local_relay(&agent, &path);
        for (from, to) in texts {
            assert!(relay.contains(from));
            relay = relay.replace(from, to);
        }
        let child = command(&relay, &scratch.0)
            .process_group(0)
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
        Self::changed(program, "\ngrace = 1 ", "\ngrace = 60 ")
    }
    fn send(&mut self, line: &[u8]) {
        self.lines.get_mut().write_all(line).unwrap();
    }
    pub(in crate::trial) fn reply(&mut self, id: u64, text: &str) {
        self.send(&wire::output(3, SESSION, id, text).unwrap());
    }
    fn line(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        self.lines.read_until(b'\n', &mut line).unwrap();
        (line.pop() == Some(b'\n')).then_some(line)
    }
    pub(in crate::trial) fn message(&mut self) -> Option<wire::Message> {
        let line = self.line()?;
        Some(wire::message(3, SESSION, &line).unwrap())
    }
    pub(in crate::trial) fn asks(&mut self, number: u64) {
        let message = self.message();
        assert!(
            matches!(message, Some(wire::Message::Infer { id, .. }) if id == number),
            "{message:?}"
        );
    }
    /// The next bytes, and nothing behind them for now.
    fn part(&mut self, size: usize) -> String {
        let mut part = vec![0; size];
        self.lines.read_exact(&mut part).unwrap();
        self.stays();
        assert!(self.lines.buffer().is_empty() && !self.writes());
        String::from_utf8(part).unwrap()
    }
    /// Whether there is something to read.
    fn writes(&self) -> bool {
        sandbox::queued(self.lines.get_ref(), &mut [0; 1]).is_ok()
    }
    /// The program goes on when it sees this file.
    pub(in crate::trial) fn mark(&self, name: &str) {
        fs::write(self.scratch.0.join(name), "").unwrap();
    }
    pub(in crate::trial) fn wait_for(&self, name: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.scratch.0.join(name).exists() {
            assert!(Instant::now() < end, "{name}");
            sleep(Duration::from_millis(5));
        }
    }
    /// A file next to the program.
    pub(in crate::trial) fn path(&self, name: &str) -> PathBuf {
        self.scratch.0.join(name)
    }
    /// Give it time for something that it must not do.
    fn stays(&mut self) {
        sleep(Duration::from_millis(200));
        assert_eq!(self.child.try_wait().unwrap(), None);
    }
    /// The program ends, and only then does the relay see anything of it.
    fn unseen(&mut self) {
        unseen(Pid::from_child(&self.child), &self.scratch.0);
    }
    /// The relay sees all of this at once.
    fn paused(&mut self, act: impl FnOnce(&mut Self)) {
        let relay = Pid::from_child(&self.child);
        stop(relay);
        act(self);
        kill_process(relay, Signal::CONT).unwrap();
    }
    /// The coordinator goes away.
    fn hang_up(&mut self) {
        let stream = self.lines.get_ref();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
    }
    /// Nothing comes any more, and this is the status.
    fn ends(self, code: i32) {
        self.drops(code);
    }
    /// The same. Gives what came without the end of a line.
    pub(in crate::trial) fn drops(mut self, code: i32) -> String {
        let mut rest = String::new();
        self.lines.read_to_string(&mut rest).unwrap();
        assert!(!rest.contains('\n'), "{rest}");
        assert_eq!(self.child.wait().unwrap().code(), Some(code));
        rest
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
                // Also during a call. No reply can repair that.
                relay.wait_for("closed");
                assert_eq!(relay.message(), Some(wire::Message::BrokenExchange));
                // Its answer comes too late, and its status counts no more.
                relay.mark("leave");
                relay.stays();
                relay.hang_up();
                relay.ends(1);
            }
            _ => {
                // The part of a request that it left is there to be checked.
                let left = match state {
                    "body" => r#"{"model": "gpt-5", "reasoning_effort": "high", "ma"#,
                    _ => "",
                };
                let answer = wire::Message::Answer("done".into(), left.into());
                assert_eq!(relay.message(), Some(answer));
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

/// A provider limit can come before the relay knows how its program ends. Until
/// then the coordinator has to know that nobody waits for the reply any more.
#[test]
fn installed_relay_says_at_once_that_nobody_waits_for_the_reply() {
    let opening = opening(SESSION);
    for (done, code) in [("os.write(1, b\"done\")", 0), ("os._exit(3)", 3)] {
        let program = ending("open", "stay", 60.).replace("os.write(1, b\"done\")", done);
        let mut relay = Relay::patient(&program);
        relay.asks(1);
        relay.stays();
        assert!(!relay.writes(), "the program still waits");
        relay.mark("go");
        assert_eq!(relay.part(opening.len()), opening);
        // Whatever comes later belongs to the same line.
        relay.mark("leave");
        if code == 0 {
            let line = [opening.as_bytes(), &relay.line().unwrap()].concat();
            let message = wire::message(3, SESSION, &line);
            assert_eq!(message, Some(answer("done")));
            relay.reply(1, &long_reply());
            relay.ends(0);
        } else {
            assert_eq!(relay.drops(code), "");
        }
    }
    // What a program leaves behind is not longer because of that.
    let print = "print(chr(1) * 300_000, end='', flush=True)\nos._exit(3)";
    let program = ending("open", "stay", 60.).replace("os.write(1, b\"done\")", print);
    let (soon, late) = ("[], [peer], [], 0.1)", "[], [peer], [], 60)");
    let texts = [("\ngrace = 1 ", "\ngrace = 60 "), (soon, late)];
    let mut relay = Relay::of(Scratch::new(), &program, &texts, |path| {
        Installed::labelled(path, plan("gpt-5").expected(), None).unwrap()
    });
    relay.asks(1);
    relay.mark("go");
    assert_eq!(relay.part(opening.len()), opening);
    relay.mark("leave");
    let rest = relay.drops(3);
    assert!(rest.starts_with(r#""dropped":"\u0001"#));
    assert_eq!(opening.len() + rest.len(), MOST_LEFT - 1);

    // The last line can be there first. Its writer waits for the reply, which
    // only the other thread reads.
    let (starts, slow) = (
        "    global begun\n",
        "    global begun\n    time.sleep(0.5)\n",
    );
    let mut relay = Relay::changed(&ending("open", "close-done", 60.), starts, slow);
    relay.asks(1);
    relay.mark("go");
    assert_eq!(relay.message(), Some(answer("done")));
    relay.reply(1, &long_reply());
    relay.ends(0);
}

/// The coordinator stops reading when a line is too long. Everything that the
/// relay sends of such a request has to come before that, and it is the end.
#[test]
fn installed_relay_passes_on_the_end_of_a_request_that_is_too_long() {
    let opening = opening(SESSION);
    let installed = Installed::labelled(Path::new("/usr/bin/true"), plan("gpt-5").expected(), None);
    let installed = installed.unwrap();
    let many = wire::MAX_REQUEST;
    for (body, text) in [
        (
            format!("b'x' * {} + b'new'", 2 * many),
            "x".repeat(many) + "new",
        ),
        // It fits, but not as JSON in JSON.
        (
            format!("b'\"' * {} + b'new'", many - 3),
            r#"\""#.repeat(many - 3) + "new",
        ),
        // Bytes that are no text.
        (
            format!("b'x' * {many} + bytes([255]) + b'new'"),
            "x".repeat(many) + "\u{fffd}new",
        ),
    ] {
        let length = r"b'Length: %d\r\nOld: ' % len(body)";
        let sends = format!("body = {body}\nhead = head.replace(b'Length: ', {length})");
        let ends = "peer = send(head + body)\nwait(\"leave\")";
        let program = ending("none", "done", 60.)
            .replace("os.write(1, b\"done\")", &format!("{sends}\n{ends}"));
        let mut relay = Relay::start(&program);
        let line = relay.part(many);
        let end = format!(r#"{text}"}}}}"#);
        let end = &end[end.len() - (many - opening.len())..];
        assert!(line == format!("{opening}{end}"), "{body}");
        // With one byte less the coordinator would go on reading. One more would
        // never be read.
        for (size, seen) in [(many, None), (many + 1, Some(harness::too_large()))] {
            assert_eq!(harness::oversized(Some(&installed), size), seen);
        }
        // It waits for the stop, whatever the program does.
        relay.mark("leave");
        relay.stays();
        relay.hang_up();
        relay.ends(1);
    }
}

#[test]
fn installed_relay_can_be_late() {
    // Its last output is still in the pipe.
    let mut relay = Relay::start(&queued(&[], "os.write(1, b\"done\")"));
    relay.unseen();
    assert_eq!(relay.message(), Some(answer("done")));
    relay.ends(0);
    let fails = "os.write(1, b\"partial\")\nos._exit(3)";
    let mut relay = Relay::start(&queued(&[], fails));
    relay.unseen();
    assert!(relay.drops(3).contains("partial"));

    // The program has closed its connection before the reply came.
    let mut relay = Relay::start(&ending("open", "stay", 60.));
    relay.asks(1);
    relay.paused(|relay| {
        relay.mark("go");
        relay.wait_for("closed");
        // Short enough for a single write.
        let text = r#"{"choices":[{"message":{},"finish_reason":"stop"}]}"#;
        relay.reply(1, text);
    });
    assert_eq!(relay.message(), Some(wire::Message::BrokenExchange));
}

/// Ends with these requests in the queue, so the relay reads them only after the
/// end. The first connection stays empty and is in their way until then.
fn queued(requests: &[&str], last: &str) -> String {
    let sends: String = (requests.iter().enumerate())
        .map(|(n, request)| format!("peer{n} = send({request})\n"))
        .collect();
    let last = format!("idle = send(b'')\n{sends}{READY}{last}");
    ending("none", "done", 60.).replace("os.write(1, b\"done\")", &last)
}

/// Ends while a process that it left behind still does this.
fn outlived(first: &str, then: &str) -> String {
    ending("none", "done", 60.).replace(
        "os.write(1, b\"done\")",
        &format!("{first}\nif os.fork() == 0:\n    {then}\nos.write(1, b\"done\")"),
    )
}

/// Twelve processes that it left behind never stop to connect.
pub(in crate::trial) fn crowded(end: &str) -> String {
    let crowd = r#"if any(os.fork() == 0 for _ in range(12)):
    while True:
        try:
            peer = send(b"")
            peer.recv(1)
        except ConnectionRefusedError:
            os._exit(0)
        except OSError:
            pass
time.sleep(0.3)
"#;
    ending("none", "done", 60.).replace("os.write(1, b\"done\")", &format!("{crowd}{end}"))
}

/// This text for a program, which must not have a marker itself.
fn bytes(text: &str) -> String {
    let hex: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    format!("bytes.fromhex('{hex}')")
}

/// Nobody waits for this text. A script would have sent it.
#[test]
fn installed_leftovers_are_checked_for_markers() {
    let plan = plan("gpt-5");
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let marker = marker.as_str().unwrap();
    let run = |program: &str, code: u64, calls: u64, late: bool| {
        twice(|| {
            let scratch = Scratch::new();
            let path = scratch.0.join("program");
            // It ends only after its request has arrived. Otherwise nobody sends it.
            let go = scratch.0.join("go");
            let program = match late {
                true => program.to_owned(),
                false => program.replace("wait(\"go\")", &format!("wait({go:?})")),
            };
            executable(&path, program.as_bytes());
            let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
            let relay = local_relay(&agent, &path);
            assert!(relay.contains("\ngrace = 1 "));
            let relay = relay.replace("\ngrace = 1 ", "\ngrace = 60 ");
            let gone = Arc::new(AtomicBool::new(false));
            let left = gone.clone();
            let fake = Fake::new(move |inside, task| {
                let output = OwnedFd::from(inside.stream.try_clone().unwrap());
                let mut command = command(&relay, &inside.project);
                command.stdin(Stdio::piped()).stdout(output);
                let mut child = command.spawn().unwrap();
                // Waiting would close it, like a coordinator that goes away.
                let mut input = child.stdin.take().unwrap();
                writeln!(input, "{task}").unwrap();
                if late {
                    unseen(Pid::from_child(&child), &inside.project);
                }
                assert_eq!(child.wait().unwrap().code(), Some(code as i32));
                left.store(true, Ordering::Relaxed);
            });
            *fake.0.exit.lock().unwrap() = (Some(code), Some(0));
            let account = Account::new(2, 2);
            let mut runner = start(&fake, &plan, agent, account.limits());
            let turn = runner.turn().unwrap().unwrap();
            let mut provider = |_: &str| {
                fs::write(&go, "").unwrap();
                // The relay never waits for a coordinator that is busy.
                let end = Instant::now() + Duration::from_secs(10);
                while !gone.load(Ordering::Relaxed) {
                    assert!(Instant::now() < end);
                    sleep(Duration::from_millis(5));
                }
                (demand(), long_reply())
            };
            let inference = account.inference(&turn, &mut provider).unwrap();
            let trial = runner.run(turn, Some(inference), &never()).unwrap();
            for path in [fake.dir().join("run.sqlite3"), account.journal()] {
                let bytes = fs::read(path).unwrap();
                for text in ["mfb-canary", "private text", "dropped"] {
                    assert!(!bytes.windows(text.len()).any(|s| s == text.as_bytes()));
                }
            }
            if stalled(&trial) {
                return None;
            }
            assert_eq!(account.broker.calls(), Ok(calls));
            let report = trial.report();
            assert_eq!(report.operations.len() as u64, calls);
            assert_eq!(report.exit_code, Some(code));
            Some((report.end, report.detail.clone(), report.answer.clone()))
        })
    };
    let found = (End::Interrupted, Some(marked("request").1), None);

    // The program fails. The last one is six times as long in JSON.
    let (none, long, escaped) = (("b''", 0), ("b'x'", 600_000), ("b'\\1'", 500_000));
    for (state, (fill, extra)) in [
        ("none", none),
        ("none", long),
        ("none", escaped),
        ("body", none),
        ("open", none),
        ("open", long),
    ] {
        let run = |text: &str| {
            let text = bytes(text);
            let program = ending(state, "exit", 60.);
            let program = match state {
                "body" => program.replace("body[:50]", &format!("b'{{' + {text}")),
                _ => program.replace("b\"partial\"", &format!("{text} + {fill} * {extra}")),
            };
            // Too much output is a failure of the program.
            let code = if extra > wire::MAX_FRAME { 1 } else { 3 };
            run(&program, code, u64::from(state == "open"), false)
        };
        assert_eq!(run(marker), found, "{state}, {fill}, {extra}");
        assert_eq!(
            run("private text").0,
            End::Exited,
            "{state}, {fill}, {extra}"
        );
    }

    // It succeeds. What it left counts for nothing else, no matter how long.
    let good = (End::Collected, None, Some("done".to_owned()));
    let half = |body: &str, end: &str, code: u64| {
        let head = "head.replace(b'Length: ', b'Length: 19000')";
        let program = ending("body", end, 0.);
        let program = program.replace("head + body[:50]", &format!("{head} + {body}"));
        run(&program, code, 0, false)
    };
    let done = |text: &str| half(&bytes(text), "done", 0);
    assert_eq!(done(marker), found);
    assert_eq!(done(&marker.replace("mfb", r"\u006dfb")), found);
    assert_eq!(done("private text"), good);
    // Of a long one only the end counts, where a conversation grows. That also
    // holds if the program fails, and if no line could hold all of it.
    let (text, limit) = (bytes(marker), MOST_LEFT - marker.len());
    let behind = |count: usize| format!("{text} + b'x' * {count}");
    assert_eq!(half(&behind(limit), "done", 0), found);
    assert_eq!(half(&behind(limit + 1), "done", 0), good);
    let long = format!("b'\"' * {} + {text}", wire::MAX_REQUEST);
    assert_eq!(half(&long, "done", 0), found);
    assert_eq!(half(&long, "exit", 3), found);
    assert_eq!(half(&behind(limit), "exit", 3).0, End::Exited);

    // A request that the relay reads only after the end is not sent.
    let late = |text: &str, last: &str, code: u64| {
        let program = queued(&["head + body"], last);
        let content = format!("content={}.decode()", bytes(text));
        run(
            &program.replace("content=\"text\"", &content),
            code,
            0,
            true,
        )
    };
    let (done, exit) = ("os.write(1, b'done')", "os._exit(3)");
    assert_eq!(late("private text", done, 0), good);
    assert_eq!(late("private text", exit, 3).0, End::Exited);
    assert_eq!(late(marker, done, 0), found);
    assert_eq!(late(marker, exit, 3), found);
}

/// The coordinator stops these relays, and nobody reads the rest.
#[test]
fn installed_text_is_checked_at_the_stop_if_it_can_matter() {
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let marker = marker.as_str().unwrap();
    let run = |seconds: u64, program: &str| {
        let scratch = Scratch::new();
        let path = scratch.0.join("program");
        executable(&path, program.as_bytes());
        let mut r = request();
        r.expected.model_id = Some("gpt-5".to_owned().try_into().unwrap());
        r.config.timeout_seconds = seconds;
        let plan = lock_plan(r);
        let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
        let relay = local_relay(&agent, &path);
        let fake = Fake::new(move |inside, task| {
            let output = OwnedFd::from(inside.stream.try_clone().unwrap());
            let mut command = command(&relay, &inside.project);
            command.stdin(Stdio::piped()).stdout(output);
            let mut child = command.spawn().unwrap();
            writeln!(child.stdin.as_mut().unwrap(), "{task}").unwrap();
            while !sandbox::deaf(&inside.stream) {
                sleep(Duration::from_millis(5));
            }
            child.kill().unwrap();
            child.wait().unwrap();
        });
        *fake.0.exit.lock().unwrap() = (None, Some(0));
        let account = Account::new(1, 1);
        let mut runner = start(&fake, &plan, agent, account.limits());
        let turn = runner.turn().unwrap().unwrap();
        let mut provider = |_: &str| panic!("nothing may be sent");
        let inference = account.inference(&turn, &mut provider).unwrap();
        runner.run(turn, Some(inference), &never()).unwrap()
    };

    // A request that is too long. Only its end goes to the coordinator. A
    // conversation grows there, and the tools behind it stay the same. As JSON
    // in JSON each of these quotes takes four bytes, twice as many as before.
    let found = (End::Interrupted, Some(marked("request").1));
    let refused = (End::Refused, Some(harness::too_large().1));
    let most = wire::MAX_REQUEST;
    for (before, text, behind, expected) in [
        (most / 2, marker, 60_000, found),
        (most / 2, "private text", 60_000, refused.clone()),
        // This was in a request before, and nobody looks at it again.
        (0, marker, most, refused),
    ] {
        let old = format!("dict(role='assistant', content='\"' * {before})");
        let new = format!("dict(role='tool', content={}.decode())", bytes(text));
        let program = ending("open", "done", 5.)
            .replace("messages=[", &format!("messages=[{old}, {new}, "))
            .replace("tools=[]", &format!("tools=['x' * {behind}]"));
        let trial = run(60, &program);
        let report = trial.report();
        assert_eq!((report.end, report.detail.clone()), expected, "{before}");
        assert_eq!(report.operations.len(), 0);
    }

    // What it has printed by the deadline was in no request, so it did not lead
    // to anything. A marker there changes nothing.
    for text in [marker, "private text"] {
        let print = format!("os.write(1, {})\nwait('go')", bytes(text));
        let program = ending("none", "done", 4.).replace("os.write(1, b\"done\")", &print);
        check_end(End::Timeout, text, || run(2, &program));
    }
}

/// The coordinator can be busy and read nothing. No socket holds this text.
#[test]
fn installed_relay_waits_for_nobody_at_its_end() {
    let program = ending("none", "exit", 60.).replace("b\"partial\"", "b'x' * 400_000");
    let mut relay = Relay::patient(&program);
    let end = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = relay.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < end, "it still waits");
        sleep(Duration::from_millis(5));
    };
    assert_eq!(status.code(), Some(3));
    let mut left = vec![];
    relay.lines.read_to_end(&mut left).unwrap();
    assert!((100_000..400_000).contains(&left.len()), "{}", left.len());
}

#[test]
fn installed_relay_sends_no_request_after_the_end() {
    let left = |answer: &str, left: &str| wire::Message::Answer(answer.into(), left.into());
    let done = "os.write(1, b\"done\")";
    let whole = {
        let mut relay = Relay::start(&ending("open", "done", 60.));
        let message = relay.message();
        relay.mark("go");
        match message {
            Some(wire::Message::Infer { input, .. }) => input,
            other => panic!("{other:?}"),
        }
    };
    for (request, rest) in [
        ("head + body", &*whole),
        // Nothing is wrong with the program, so none of this may cost anything.
        ("head.replace(b'Host', b'Transfer-Encoding') + body", ""),
        ("head.replace(b'Length: ', b'Length: 9999999')", ""),
        ("b'nonsense\\r\\n\\r\\n'", ""),
    ] {
        let mut relay = Relay::patient(&queued(&[request], done));
        relay.unseen();
        assert_eq!(relay.message(), Some(left("done", rest)), "{request}");
        relay.ends(0);
        let mut relay = Relay::patient(&queued(&[request], "os._exit(3)"));
        relay.unseen();
        let line = relay.drops(3);
        assert_eq!(line.is_empty(), rest.is_empty(), "{request}");
        assert!(line.contains(&rest.replace('"', "\\\"")), "{request}");
    }
    // More than one. None of them gets a reply.
    let both = format!("{}{whole}", &whole[..50]);
    let two = |last: &str| queued(&["head + body[:50]", "head + body"], last);
    let mut relay = Relay::patient(&two(done));
    relay.unseen();
    assert_eq!(relay.message(), Some(left("done", &both)));
    relay.ends(0);
    let whole_ones = |last: &str| queued(&["head + body", "head + body"], last);
    let quoted = whole.repeat(2).replace('"', "\\\"");
    let mut relay = Relay::patient(&whole_ones("os._exit(3)"));
    relay.unseen();
    assert!(relay.drops(3).contains(&quoted));

    // Nor is one missed while the relay takes it from the queue.
    let slow = [
        "grace = 60",
        "class Provider(Provider):",
        "    def fileno(self):  # Asked whenever something looks at the queue.",
        "        time.sleep(0.2)",
        "        return super().fileno()",
        "    def get_request(self):",
        "        time.sleep(0.1)",
        "        request = super().get_request()",
        "        time.sleep(0.5)",
        "        return request",
    ];
    let slow = format!("\n{}\n\nclass Text:", slow.join("\n"));
    let program = queued(&["head + body"], done);
    let mut relay = Relay::changed(&program, "\nclass Text:", &slow);
    relay.unseen();
    assert_eq!(relay.message(), Some(left("done", &whole)));
    relay.ends(0);

    // A process that it left behind still has the connection.
    let leaves = format!("if os.fork() == 0:\n    time.sleep(20)\n    os._exit(0)\n{done}");
    let mut relay = Relay::patient(&queued(&["head + body"], &leaves));
    relay.unseen();
    assert_eq!(relay.message(), Some(left("done", &whole)));
    relay.ends(0);

    // Behind an open call nobody would read it, so waiting is no use.
    let program = ending("open", "done", 60.);
    let program = program.replace(done, &format!("send(head + body)\n{done}"));
    let mut relay = Relay::patient(&program);
    relay.asks(1);
    relay.mark("go");
    assert_eq!(relay.message(), Some(answer("done")));
    relay.reply(1, &long_reply());
    relay.ends(0);

    // It ends just when the relay has decided to pass a request on. The answer
    // is the last line even then.
    let ends = ending("open", "done", 60.).replace("wait(\"go\")", "wait(\"passing\")");
    let slow = "            open('passing', 'w').close()\n            time.sleep(0.5)\n";
    let settled = "            settled.clear()\n";
    let mut relay = Relay::changed(&ends, settled, &format!("{slow}{settled}"));
    relay.asks(1);
    assert_eq!(relay.message(), Some(answer("done")));
    relay.reply(1, &long_reply());
    relay.ends(0);

    // A program that prints too much has lost, although it goes on.
    let text = wire::MAX_FRAME + (1 << 16) + 1;
    let print = format!("print(\"x\" * {text}, end=\"\", flush=True)\ntime.sleep(60)");
    let relay = Relay::patient(&whole_ones(&print));
    relay.mark("go");
    assert!(relay.drops(1).contains(&quoted));

    // It has closed its connection before the relay could pass the request on.
    let large = 128_000_000;
    let length = format!("head.replace(b'Length: ', b'Length: {large}\\r\\nOld: ')");
    for (first, last, error, rest) in [
        (
            "head + body[:-1]",
            "body[-1:]",
            Some(wire::Message::BrokenExchange),
            &*whole,
        ),
        (
            &format!("{length} + b'x' * {}", large - 1),
            "b'x'",
            None,
            &"x".repeat(MOST_LEFT),
        ),
    ] {
        let close = "peer.close()\nopen(\"closed\", \"w\").close()\nwait(\"leave\")";
        let program = format!("peer = send({first})\n{READY}peer.sendall({last})\n{close}\n{done}");
        let program = ending("none", "done", 60.).replace(done, &program);
        let closes = |relay: &mut Relay| {
            relay.wait_for("ready");
            relay.paused(|relay| {
                relay.mark("go");
                relay.wait_for("closed");
            });
        };
        let mut relay = Relay::start(&program);
        closes(&mut relay);
        match error {
            Some(error) => assert_eq!(relay.message(), Some(error), "{last}"),
            None => assert!(relay.part(wire::MAX_REQUEST).ends_with("xxx\"}}")),
        }
        // It does not keep all of a request that is too large.
        let status = fs::read_to_string(format!("/proc/{}/status", relay.child.id())).unwrap();
        let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
        let most = most.unwrap().trim().strip_suffix(" kB").unwrap();
        assert!(most.parse::<usize>().unwrap() * 1024 < large, "{most} kB");
        // A program that ends does the same, just before it is gone.
        let mut relay = Relay::patient(&program);
        closes(&mut relay);
        relay.stays();
        relay.mark("leave");
        assert!(relay.message() == Some(left("done", rest)), "{last}");
        relay.ends(0);
    }
}

/// Here is no sandbox that ends them together with the relay.
#[test]
fn installed_leftovers_end_with_their_test() {
    let mut relay = Relay::patient(&outlived("peer = send(b'')", "time.sleep(60)"));
    assert_eq!(relay.message(), Some(answer("done")));
    let name = relay.path("program").into_os_string().into_encoded_bytes();
    let runs = || {
        let processes = fs::read_dir("/proc").unwrap().flatten();
        let mut lines = processes.filter_map(|p| fs::read(p.path().join("cmdline")).ok());
        lines.any(|line| line.windows(name.len()).any(|part| part == name))
    };
    assert!(runs());
    relay.ends(0);
    let end = Instant::now() + Duration::from_secs(30);
    while runs() {
        assert!(Instant::now() < end);
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn installed_leftovers_never_cost_the_answer() {
    let most = MOST_LEFT;
    let program = |answer: &str, body: &str| {
        let head = "head.replace(b'Length: ', b'Length: 1900')";
        ending("body", "done", 0.)
            .replace("head + body[:50]", &format!("{head} + {body}"))
            .replace("os.write(1, b\"done\")", answer)
    };
    let print = |count| format!("print(chr(1) * {count}, end='', flush=True)");
    let done = print(1);
    // Only the end if it is long. It may begin with a part of a character.
    for (body, left) in [
        ("b'new' + b'x' * 1_200_000", "x".repeat(most)),
        ("b'x' * 1_200_000 + b'new'", "x".repeat(most - 3) + "new"),
        (
            "b'\\1' * 300_000",
            "0001".to_owned() + &"\u{1}".repeat(most / 6),
        ),
        (
            "'ö'.encode() * 600_000 + b'\\xff'",
            "ö".repeat(most / 2 - 2) + "\u{fffd}",
        ),
        (
            "'ö'.encode() * 600_000 + b'x'",
            "ö".repeat(most / 2 - 1) + "x",
        ),
        ("b'\"' * 600_000 + b'x'", "\"".repeat(most / 2 - 1) + "x"),
    ] {
        let mut relay = Relay::patient(&program(&done, body));
        let message = wire::Message::Answer("\u{1}".into(), left);
        assert!(relay.message() == Some(message), "{body}");
        relay.ends(0);
    }
    // JSON can write an emoji as two codes, and here each takes seven bytes. One
    // code alone is no text, and the line would not count with it.
    for count in 0..14 {
        let body = format!(r"(r'\ud83d\udce6' * 80_000 + 'x' * {count}).encode()");
        let mut relay = Relay::patient(&program(&done, &body));
        let Some(wire::Message::Answer(text, left)) = relay.message() else {
            panic!("{count}")
        };
        let codes = most - count;
        let kept = codes / 7 * 5 + (codes % 7).min(5) + count;
        assert_eq!((&*text, left.len()), ("\u{1}", kept), "{count}");
        assert!(("ud83dudce6".repeat(80_000) + &"x".repeat(count)).ends_with(&left));
        relay.ends(0);
    }
    // Even behind the longest answer there is room for all of it.
    let longest = print(wire::MAX_FRAME);
    let mut relay = Relay::patient(&program(&longest, "b'x' * 1_200_000"));
    let line = String::from_utf8(relay.line().unwrap()).unwrap();
    assert!(line.contains(&format!(r#","dropped":"{}""#, "x".repeat(most))));
    assert!((6 * wire::MAX_FRAME + most..wire::MAX_REQUEST).contains(&line.len()));
    relay.ends(0);
    // A program that fails leaves no more than that, also if JSON needs more.
    let fails = format!("{}\nos._exit(3)", print(300_000));
    // It gives up soon if nobody reads. Here the computer may only be busy.
    let (soon, late) = ("[], [peer], [], 0.1)", "[], [peer], [], 60)");
    let relay = Relay::changed(&program(&fails, "b'x'"), soon, late);
    assert_eq!(relay.drops(3).len(), most - 1);
    // Nobody waits for a process that the program has left behind. The relay
    // has a minute here, and this test does not.
    for (first, then, rest) in [
        ("peer = send(b'')", "time.sleep(20)", 0),
        ("peer = send(head[:-20])", "time.sleep(20)", 0),
        ("peer = send(head + body[:50])", "time.sleep(20)", 50),
        // Several of them never stop to connect, until nobody is there.
        (
            "peers = []",
            "[os.fork() for _ in range(4)]\n    while True: peers.append(send(b''))",
            0,
        ),
    ] {
        let mut relay = Relay::patient(&outlived(first, then));
        let Some(wire::Message::Answer(text, left)) = relay.message() else {
            panic!("{then}")
        };
        assert_eq!((&*text, left.len()), ("done", rest), "{first}, {then}");
        relay.ends(0);
    }
    // Twelve of them connect again as soon as the relay lets them go. It reads
    // slowly here, so that somebody always waits.
    let slow = "\ngrace = 60\nHTTPServer.verify_request = lambda *_: time.sleep(0.05) or True ";
    for (end, code) in [("os.write(1, b\"done\")", 0), ("os._exit(3)", 3)] {
        let mut relay = Relay::changed(&crowded(end), "\ngrace = 1 ", slow);
        if code == 0 {
            assert_eq!(relay.message(), Some(answer("done")));
        }
        relay.ends(code);
    }
    // One sends its request in single bytes, for hours.
    let first = "peer = send(head.replace(b'Length: ', b'Length: 9999999'))";
    let then = "while True:\n        peer.send(b'x')\n        time.sleep(0.001)";
    let slow = "\ngrace = 60\nread = Incoming.readinto\n\
                Incoming.readinto = lambda *args: time.sleep(0.005) or read(*args)\n\
                \n\nclass Handler(";
    let mut relay = Relay::changed(&outlived(first, then), "\nclass Handler(", slow);
    assert!(matches!(relay.message(), Some(wire::Message::Answer(text, _)) if text == "done"));
    relay.ends(0);
    // Whatever goes wrong with all of this, the answer arrives.
    let program = queued(&["head + body"], "os.write(1, b\"done\")");
    for (from, to) in [
        ("def unsent():\n", "def unsent():\n    raise MemoryError\n"),
        (
            "def busy(self):\n",
            "def busy(self):\n        return True\n",
        ),
    ] {
        let mut relay = Relay::changed(&program, from, to);
        relay.unseen();
        let message = relay.message();
        assert!(
            matches!(&message, Some(wire::Message::Answer(text, _)) if text == "done"),
            "{from}{message:?}"
        );
        relay.ends(0);
    }
}

#[test]
fn installed_relay_never_reports_its_own_fault_as_an_exit() {
    // Before the program starts it counts as not started, afterwards as broken.
    Relay::changed(&ending("none", "done", 0.), "\"--mfb-v3\"", "\"--other\"").ends(127);
    let fault = "raise MemoryError";
    let mut relay = Relay::changed(
        &ending("none", "exit", 0.),
        "process = server.program = os.pidfd_open(child.pid)",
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
    let answer = answer(&"x".repeat(500_000));
    assert_eq!(relay.message(), Some(answer));
    relay.ends(0);
}

#[test]
fn installed_relay_waits_for_an_idle_connection() {
    let program = || {
        let send = "peer = send(head + body)";
        ending("open", "done", 60.).replacen(send, &format!("idle = send(b'')\n    {send}"), 1)
    };
    let mut relay = Relay::start(
        &program().replace("wait(\"go\")", "wait(\"go\"); idle.close(); peer.recv(1)"),
    );
    relay.stays();
    relay.mark("go");
    // The request comes later, but only once.
    relay.asks(1);
    relay.reply(1, &long_reply());
    assert_eq!(relay.message(), Some(answer("done")));
    relay.ends(0);

    // The program can end and leave this connection to another process. That is
    // no longer in the way of the request behind it.
    let mut relay = Relay::patient(&program().replace(
        "wait(\"go\")",
        "peer.close()\n        if os.fork() == 0:\n            time.sleep(5)\n            os._exit(0)",
    ));
    let Some(wire::Message::Answer(text, left)) = relay.message() else {
        panic!("no answer")
    };
    assert_eq!(text, "done");
    let left: Value = serde_json::from_str(&left).unwrap();
    assert_eq!(left["messages"][0]["content"], "text");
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
        let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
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
    let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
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
    let inspect = |cap| Installed::labelled(&path, plan.expected(), cap);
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
    let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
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
        ("broken", "the exchange with the installed program broke"),
        ("large", "model request exceeds 8 MiB"),
        ("limit", "provider context length exceeded"),
    ] {
        let fake = Fake::new(move |inside, _| {
            let mut body = json!({"model":"gpt-5","reasoning_effort":"high","max_completion_tokens":32000,"stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"user","content":"text"}],"tools":[]});
            if case == "changed" {
                body["model"] = json!("other");
            }
            let mut line = json!({"version":3,"session":inside.session});
            if case == "broken" {
                line["error"] = json!("broken_exchange");
            } else {
                line["infer"] = json!({"id":1,"input":body.to_string()});
            }
            let mut data = line.to_string();
            if case == "large" {
                data.push_str(&" ".repeat(wire::MAX_REQUEST - data.len()));
            }
            inside.write(format!("{data}\n").as_bytes());
            assert_eq!(inside.line(), None);
        });
        let agent = Installed::labelled(Path::new("/usr/bin/true"), plan.expected(), None).unwrap();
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
        Installed::labelled(Path::new("/usr/bin/true"), plan.expected(), Some(8192)).unwrap()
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
        ("/messages/1/tool_calls/0/function/name", json!("")),
        ("/messages/1/tool_calls/0/function/name", json!("a b")),
        (
            "/messages/1/tool_calls/0/function/name",
            json!("n".repeat(65)),
        ),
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
    // A model called a tool that nobody offered. That is only a report.
    for name in ["bash", "functions_read", &"n".repeat(64)] {
        let mut old = body.clone();
        old["messages"][1]["tool_calls"][0]["function"]["name"] = json!(name);
        assert!(approved(&old.to_string()), "{name}");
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
    // With little room left the program asks for less, and nobody asks for
    // more in its place.
    let sent = |body: &Value| {
        let sent = agent.request(&gpt, &body.to_string()).ok()?;
        Some(serde_json::from_str::<Value>(&sent).unwrap())
    };
    let mut small = body.clone();
    for (limit, fine) in [
        (json!(1), true),
        (json!(8191), true),
        (json!(0), false),
        (json!(8193), false),
        (json!(-1), false),
        (json!(1.5), false),
        (json!("1"), false),
        (json!(null), false),
    ] {
        small["max_completion_tokens"] = limit.clone();
        let found = sent(&small).map(|body| body["max_completion_tokens"].clone());
        assert_eq!(found, fine.then_some(limit));
    }
    // A request for a summary can come without tools.
    let mut bare = body.clone();
    bare["tools"] = json!(null);
    assert_eq!(sent(&bare), None);
    for name in ["tools", "max_completion_tokens"] {
        bare.as_object_mut().unwrap().remove(name);
        match name {
            "tools" => assert_eq!(sent(&bare).unwrap().get("tools"), None),
            _ => assert_eq!(sent(&bare), None),
        }
    }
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

/// Two models can share a label. Only the exact name is the model.
#[test]
fn installed_model_keeps_its_exact_name_behind_a_label() {
    let longest = "m".repeat(64);
    for (name, label) in [
        ("deepseek-v4.1-flash", "deepseek-v4-1-flash"),
        ("vendor/Name_2.1:free", "vendor-name_2-1-free"),
        (&longest, &longest),
    ] {
        assert_eq!(&*harness::model_id(name).unwrap(), label);
    }
    let unnamed = Some(Refusal::Config("model name").into());
    let long = longest.clone() + "m";
    for name in [
        "", "4o", "-m", "a name", "naïve", "a#high", "a@1", "{env:A}", &long,
    ] {
        assert_eq!(harness::model_id(name).err(), unnamed, "{name}");
    }

    let program = Path::new("/usr/bin/true");
    let mut r = fixture::subscription_request();
    r.expected.model_id = harness::model_id("deepseek-v4.1-flash").ok();
    let agent = |name| Installed::inspect(program, &r.expected, name, harness::WINDOW);
    assert_eq!(agent("deepseek-v4.1").err(), unnamed);
    let names = ["deepseek-v4.1-flash", "deepseek-v4-1-flash"];
    let agents = names.map(|name| agent(name).unwrap());
    let terms = r.config.subscription.as_mut().unwrap();
    terms.harness_build_digest = agents[0].build_digest().clone();
    terms.settings_digest = agents[0].settings_digest().clone();
    let plan = lock_plan(r.clone());
    assert!(agents[0].verify(&plan).is_ok());
    assert!(agents[1].verify(&plan).is_err());
    for (n, agent) in agents.iter().enumerate() {
        for (m, name) in names.iter().enumerate() {
            let body = json!({"model":name,"stream":true,"stream_options":{"include_usage":true},
                "reasoning_effort":"low","max_tokens":32000,
                "messages":[{"role":"user","content":"start"}],"tools":[]});
            let sent = agent.request(&plan, &body.to_string());
            assert_eq!(sent.is_ok(), n == m, "{name}");
            if let Ok(sent) = sent {
                let sent: Value = serde_json::from_str(&sent).unwrap();
                assert_eq!(sent["model"], *name);
            }
        }
    }

    // A marker in the name is in the label as well.
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    r.expected.model_id = harness::model_id(&format!("m.{}", marker.as_str().unwrap())).ok();
    let refused = Fixture::load().propose(r, &mut fixture::Parcel).err();
    assert_eq!(refused, Some(Refusal::Leak("expected.model_id".into())));
}

#[test]
fn installed_relay_knows_the_plan_by_its_label() {
    let program = queued(&[], "os.write(1, b\"done\")");
    let agent = |path: &Path| {
        Installed::inspect(path, plan("gpt-5").expected(), "GPT.5", harness::WINDOW).unwrap()
    };
    let mut relay = Relay::of(Scratch::new(), &program, &[], agent);
    relay.unseen();
    let answer = wire::Message::Answer("done".into(), String::new());
    assert_eq!(relay.message(), Some(answer));
    relay.ends(0);
}

#[test]
fn installed_rules_for_a_family_ignore_capitals() {
    for (name, edit, limit) in [
        ("vendor/GPT-5.1", "patch", "max_completion_tokens"),
        ("vendor/GPT-OSS-1", "edit", "max_completion_tokens"),
        ("vendor/GPT-4.1", "edit", "max_completion_tokens"),
        ("vendor/DeepSeek-V4.1", "edit", "max_tokens"),
    ] {
        let plan = plan(&harness::model_id(name).unwrap());
        let program = Path::new("/usr/bin/true");
        let agent = Installed::inspect(program, plan.expected(), name, harness::WINDOW).unwrap();
        for tool in ["patch", "edit"] {
            let tool = json!({"type":"function",
                "function":{"name":tool,"description":"d","parameters":{}}});
            let body = json!({"model":name,"stream":true,"stream_options":{"include_usage":true},
                "reasoning_effort":"high",limit:32000,
                "messages":[{"role":"user","content":"start"}],"tools":[tool]});
            let sent = agent.request(&plan, &body.to_string()).is_ok();
            assert_eq!(sent, tool["function"]["name"] == edit, "{name}, {tool}");
        }
    }
}

#[test]
fn an_unset_effort_is_never_sent() {
    let program = Path::new("/usr/bin/true");
    let mut r = fixture::subscription_request();
    r.expected.effort = None;
    let agent = Installed::labelled(program, &r.expected, None).unwrap();
    let terms = r.config.subscription.as_mut().unwrap();
    terms.harness_build_digest = agent.build_digest().clone();
    terms.settings_digest = agent.settings_digest().clone();
    let plan = lock_plan(r);
    assert!(agent.verify(&plan).is_ok());
    let mut body = json!({"model":"model","stream":true,"stream_options":{"include_usage":true},
        "max_completion_tokens":32000,"messages":[{"role":"user","content":"start"}],"tools":[]});
    let sent = agent.request(&plan, &body.to_string()).unwrap();
    assert!(!sent.contains("effort"));
    // Whatever level the program chooses, nobody has approved it.
    for effort in [json!("medium"), json!(null)] {
        body["reasoning_effort"] = effort;
        assert!(agent.request(&plan, &body.to_string()).is_err());
    }
}

#[test]
fn installed_build_and_settings_must_match_the_lock() {
    let mut r = fixture::subscription_request();
    let path = Path::new("/usr/bin/true");
    assert!(Installed::labelled(path, &r.expected, Some(0)).is_err());
    let agent = Installed::labelled(path, &r.expected, None).unwrap();
    let verify = |request| agent.verify(&lock_plan(request));
    r.config.subscription.as_mut().unwrap().settings_digest = agent.settings_digest().clone();
    assert!(verify(r.clone()).is_err());
    r.config.subscription.as_mut().unwrap().harness_build_digest = agent.build_digest().clone();
    assert!(verify(r.clone()).is_ok());
    let changed = Installed::labelled(path, &r.expected, Some(4000)).unwrap();
    r.config.subscription.as_mut().unwrap().settings_digest = changed.settings_digest().clone();
    assert!(verify(r.clone()).is_err());
    r.config.subscription.as_mut().unwrap().settings_digest = agent.settings_digest().clone();
    r.expected.effort = Some("high".to_owned().try_into().unwrap());
    assert!(verify(r.clone()).is_err());
    r.expected.model_id = None;
    assert!(Installed::labelled(path, &r.expected, None).is_err());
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
fn installed_relay_checks_replies() {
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
client.request("POST", "/v1/chat/completions", b"{}")
try:
    client.getresponse().read()
except (OSError, http.client.HTTPException):
    pass
print("unexpected answer")
"#,
    );
    let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
    let relay = local_relay(&agent, &path);
    for test in ["session", "id", "version", "broken"] {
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
        let mut lines = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map(|line| {
                let line = line.unwrap();
                serde_json::from_str::<Value>(&line).unwrap()
            });
        assert_eq!(lines.next().unwrap()["infer"]["id"], 1);
        input.write_all(&response).unwrap();
        assert_eq!(lines.next().unwrap()["error"], "broken_exchange");
        drop(child.stdin.take());
        assert_eq!(lines.next(), None);
        assert!(!child.wait().unwrap().success());
    }
}
