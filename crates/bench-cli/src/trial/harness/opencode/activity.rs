//! What the relay reports about the tools of OpenCode. A stand-in sends the
//! events that the real one was seen to send, and starts real commands.
use super::{tests::agent, *};
use crate::{
    broker::{boot_ms, tests::Scratch},
    trial::{recording::NAME, tests::installed::Relay, wire::Message},
};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::LazyLock,
    thread::sleep,
    time::{Duration, Instant},
};

/// `ask` waits for a reply, and `tell` prints the event of a call.
const OPENCODE: &str = r#"#!/usr/bin/python3 -IS
import http.client, json, os, signal, subprocess, sys, time, urllib.parse
signal.alarm(60)  # Nothing stays behind after a test that failed.
config = json.loads(os.environ["OPENCODE_CONFIG_CONTENT"])
url = urllib.parse.urlsplit(config["providers"]["bench"]["settings"]["baseURL"])

def ask(*texts):
    client = http.client.HTTPConnection(url.hostname, url.port, timeout=30)
    messages = [dict(role="user", content=text) for text in texts]
    client.request("POST", "/v1/chat/completions", json.dumps(dict(messages=messages)))
    assert client.getresponse().read().endswith(b"data: [DONE]\n\n")

def now():
    return time.time_ns() // 10**6

def tell(id, tool, given, ended="completed", start=None, end=None, error=None, **about):
    state = dict(status=ended, input=given, time=dict(start=start or now(), end=end or now()),
                 metadata=dict(metadata=about) if about else {})
    if error:
        state["error"] = error
    part = dict(id=id, partID="p", messageID="a", type="tool", tool=tool, state=state)
    print(json.dumps(dict(type="tool_use", part=part)), flush=True)

def bash(command):
    return subprocess.Popen(["/usr/bin/bash", "-c", command], preexec_fn=lambda: signal.alarm(60))

def wait(name):
    while not os.path.exists(name):
        time.sleep(0.005)

def done():
    part = dict(messageID="b", text="done", reason="stop")
    for kind in "step_start", "text", "step_finish":
        print(json.dumps(dict(type=kind, part=part)), flush=True)

"#;

fn start(body: &str) -> Relay {
    changed(body, &[])
}

/// With other texts in the relay.
fn changed(body: &str, texts: &[(&str, &str)]) -> Relay {
    let program = format!("{OPENCODE}{body}");
    Relay::of(Scratch::new(), &program, texts, agent)
}

/// Half a character, which JSON can hold and UTF-8 cannot.
fn half(text: &Value) -> String {
    text.to_string().replace("HALF", r"\ud800")
}

/// One reply with these calls, `call_0` and so on.
fn asks_for(tools: &[(&str, Value)]) -> String {
    let call = |(n, (name, input)): (usize, &(&str, Value))| {
        json!({"type":"function","id":format!("call_{n}"),
               "function":{"name":name,"arguments":half(input)}})
    };
    let calls: Vec<_> = tools.iter().enumerate().map(call).collect();
    json!({"choices":[{"message":{"content":null,"tool_calls":calls},
                       "finish_reason":"tool_calls"}]})
    .to_string()
}

fn command(line: &str) -> (&'static str, Value) {
    ("shell", json!({"command":line}))
}

/// The rows of the report as soon as they are like this.
fn rows(relay: &Relay, fits: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let end = Instant::now() + Duration::from_secs(30);
    let mut last = None;
    while Instant::now() < end {
        // It replaces the whole file, so nobody ever sees a part of it.
        if let Ok(text) = fs::read(relay.path(NAME)) {
            let mut report: Value = serde_json::from_slice(&text).unwrap();
            assert_eq!(report["format"], "activity-report-1");
            assert_eq!(report["final_state"], Value::Null);
            let Value::Array(rows) = report["commands"].take() else {
                panic!("{report}")
            };
            if fits(&rows) {
                return rows;
            }
            last = Some(rows);
        }
        sleep(Duration::from_millis(5));
    }
    panic!("{last:?}")
}

fn answers(relay: &mut Relay) {
    let answer = Message::Answer("done".into(), String::new());
    assert_eq!(relay.message(), Some(answer));
}

fn statuses(rows: &[Value]) -> Vec<&str> {
    rows.iter()
        .map(|row| row["status"].as_str().unwrap())
        .collect()
}

#[test]
fn opencode_reports_how_each_call_ended() {
    let long = "x".repeat(8193);
    let calls = [
        command("cargo test"),
        command("cargo test; exit 125"),
        command("no-rights"),
        command("kill -9 $$"),
        (
            "bash",
            json!({"command":"cargo test &> log","workdir":"src/.."}),
        ),
        ("shell", json!({"command":"ls","workdir":"/missing"})),
        ("read", json!({"path":"a"})),
        ("edit", json!({"path":"a"})),
        command(&long),
        ("shell", json!({"command":"ls HALF","workdir":"a\0b"})),
        // Nothing runs for these three.
        ("shell", json!({"cmd":"ls"})),
        ("shell", json!([])),
        ("webfetch", json!({"url":"http://127.0.0.1/"})),
        command("lost"),
        command("too long"),
    ];
    let mut relay = start(&format!(
        r#"calls = json.loads({asked:?})
ask("prompt")
def over(n, **about):
    tell(f"call_{{n}}", *calls[n], **about)
over(0, status="completed", exit=0)
over(1, status="completed", exit=125)
over(2, status="completed", exit=126)
over(3, status="completed", signal="SIGKILL")
over(4, status="completed", exit=1)
over(5, ended="error", error="Unable to execute command")
over(6, truncated=False)
over(7, ended="error", error="Could not find oldString")
over(8, status="completed", exit=0)
over(9, status="completed", exit=2)
over(10, ended="error", error="Invalid input")
over(11, ended="error", error="Invalid input")
over(12, ended="error", error='No tool named "webfetch" is available')
over(13, status="completed", exit=0, killed=True)
over(14, status="completed", exit=0, timeout=True)
ask("prompt")
done()"#,
        asked = half(&json!(calls))
    ));
    relay.asks(1);
    rows(&relay, |rows| rows.is_empty());
    let replied = boot_ms();
    relay.reply(1, &asks_for(&calls));
    relay.asks(2);
    let rows = rows(&relay, |rows| {
        rows.len() == 12 && statuses(rows)[11] == "unfinished"
    });
    let seen = boot_ms();
    assert_eq!(
        statuses(&rows),
        [
            "passed",
            "failed",
            "unfinished",
            "unfinished",
            "failed",
            "unfinished",
            "passed",
            "failed",
            "passed",
            "failed",
            "unfinished",
            "unfinished"
        ]
    );
    let steps: Vec<_> = rows.iter().map(|row| row["steps"][0].clone()).collect();
    assert_eq!(steps[0], "cargo test");
    assert_eq!(
        steps[4],
        json!(["/usr/bin/bash", "-c", "cargo test &> log"])
    );
    assert_eq!(
        steps[6..8],
        [json!(["harness", "read"]), json!(["harness", "edit"])]
    );
    // The coordinator takes no longer line, and no text that is not UTF-8.
    for hidden in [&steps[8], &steps[9], &rows[9]["cwd"]] {
        let digest = hidden.as_str().unwrap().trim_start_matches('/');
        assert!(digest.starts_with('#') && digest.len() == 65, "{digest}");
    }
    let home = fs::canonicalize(relay.path("")).unwrap();
    assert_eq!(rows[0]["cwd"], json!(home));
    assert_eq!(rows[4]["cwd"], json!(home));
    assert_eq!(rows[5]["cwd"], "/missing");
    for row in &rows {
        let (start, end) = (at(row, "start_ms"), at(row, "end_ms"));
        assert!(replied <= start && start <= end && end <= seen, "{row}");
        assert_eq!(row["start_state"], Value::Null);
        assert_eq!(row["end_state"], Value::Null);
    }
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
}

/// OpenCode repairs these before it runs them. The lab compares that with the
/// real one.
#[test]
fn opencode_repairs_arguments_before_it_runs_them() {
    let text = |given: Value| json!(given.to_string());
    let calls = [
        ("shell", json!({"command":"a","cwd":"src"})),
        ("shell", json!({"command":"b","cwd":"src","workdir":"lib"})),
        ("shell", json!({"command":"c","cwd":"src","workdir":null})),
        ("Bash", json!({"command":"d"})),
        ("shell", text(json!({"command":"e","workdir":"src"}))),
        ("shell", text(json!({"command":"f","cwd":"src"}))),
        // Nothing runs for these two.
        ("shell", text(text(json!({"command":"g"})))),
        ("Bash", json!({"cmd":"h"})),
    ];
    let body = r#"ask("prompt")
for n in range(6):
    tell(f"call_{n}", "shell", {}, exit=0)
tell("call_6", "shell", {}, ended="error", error="Invalid arguments")
tell("call_7", "Bash", {}, ended="error", error="Invalid arguments")
done()"#;
    let mut relay = start(body);
    relay.asks(1);
    relay.reply(1, &asks_for(&calls));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    let home = fs::canonicalize(relay.path("")).unwrap();
    let folders = [("a", "src"), ("b", "lib"), ("c", ""), ("d", "")];
    for (line, folder) in folders.into_iter().chain([("e", "src"), ("f", "")]) {
        let folder: PathBuf = home.join(folder).components().collect();
        assert_eq!(of(&rows, line)["cwd"], json!(folder), "{line}");
    }
    assert_eq!(rows.len(), 6);
}

fn at(row: &Value, key: &str) -> i64 {
    row[key].as_i64().unwrap()
}

/// Waits until the test marks `go`.
const WAITS: &str = "until [ -e go ]; do sleep 0.01; done; exit 3";

/// The only row with this command.
fn of<'a>(rows: &'a [Value], line: &str) -> &'a Value {
    let mut found = rows.iter().filter(|row| row["steps"][0] == line);
    let row = found.next().unwrap();
    assert_eq!(found.next(), None);
    row
}

/// Whether the kernel tells how a process ended that somebody else started. It
/// does since Linux 6.15.
pub(super) fn kernel_tells() -> bool {
    static TELLS: LazyLock<bool> = LazyLock::new(|| {
        let ask = r#"
import fcntl, os, struct
child = os.fork() or os._exit(7)
process = os.pidfd_open(child)
os.waitpid(child, 0)
data = bytearray(struct.pack("=Q56x", 8))
fcntl.ioctl(process, 0xC040FF0B, data)
assert struct.unpack("=Q52xi", data)[0] & 8 and data[60:] == bytes([0, 7, 0, 0])"#;
        let mut python = Command::new("/usr/bin/python3");
        let told = python.args(["-IS", "-c", ask]).output().unwrap();
        println!("exit codes from the kernel: {}", told.status.success());
        told.status.success()
    });
    *TELLS
}

/// The status of a command in the background that ended like this.
fn told(status: &str) -> &str {
    if kernel_tells() { status } else { "background" }
}

/// Starts a command and says that it moved to the background.
const MOVED: &str = r#"
def moved(n, process):
    about = dict(status="running", shellID=f"sh_{n}", pid=process.pid)
    tell(f"call_{n}", "shell", {}, **about)
    return process
"#;

#[test]
fn opencode_takes_the_end_of_a_background_command_from_the_kernel() {
    let ends = [
        ("exit 0", "passed"),
        ("exit 7", "failed"),
        ("exit 125", "failed"),
        ("exit 126", "unfinished"),
        ("kill -9 $$", "unfinished"),
    ]
    .map(|(end, status)| (WAITS.replace("exit 3", end), status));
    let lines = ends.each_ref().map(|end| &end.0);
    let mut relay = start(&format!(
        r#"{MOVED}lines = json.loads({lines:?})
ask("prompt")
started = [moved(n, bash(line)) for n, line in enumerate(lines)]
wait("collect")
for process in started:
    process.wait()
ask("prompt")
done()"#,
        lines = json!(lines).to_string()
    ));
    relay.asks(1);
    relay.reply(1, &asks_for(&lines.map(|line| command(line))));
    let first = rows(&relay, |rows| running(rows) == 5);
    assert!(first.iter().all(|row| row["end_ms"].is_null()), "{first:?}");
    let left = boot_ms();
    relay.mark("go");
    // They are over, but the kernel keeps the outcome until somebody asks for it.
    let open = rows(&relay, |rows| statuses(rows) == ["background"; 5]);
    let over = boot_ms();
    assert!(open.iter().all(|row| row["end_ms"].is_null()), "{open:?}");
    sleep(Duration::from_millis(20));
    relay.mark("collect");
    relay.asks(2);
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    for (line, status) in &ends {
        let row = of(&rows, line);
        assert_eq!(row["status"], told(status), "{line}");
        if kernel_tells() {
            let end = at(row, "end_ms");
            assert!(left <= end && end <= over, "{line}");
        }
    }
}

/// Without the kernel nobody knows the outcome, and nothing takes its place.
#[test]
fn opencode_never_guesses_the_end_of_a_background_command() {
    let before = [
        // One is collected already, the other is only over.
        "process = bash('true'); process.wait()",
        "process = bash('true'); os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)",
    ];
    let live = "process = bash('until [ -e collect ]; do sleep 0.01; done')";
    let cases = [
        (before[0], ("x", "x")),
        (before[1], ("x", "x")),
        // Kernels that do not know the question, or not this part of it.
        (live, (" | 11, 1 << 3", " | 99, 1 << 3")),
        (live, (" | 11, 1 << 3", " | 11, 1 << 60")),
    ];
    for (begin, text) in cases {
        let texts: &[_] = if begin == live { &[text] } else { &[] };
        let body = format!(
            "{MOVED}ask('prompt')\n{begin}\nmoved(0, process)\ntell('call_1', 'shell', {{}}, exit=0)\nwait('collect')\nprocess.wait()\nask('prompt')\ndone()"
        );
        let mut relay = changed(&body, texts);
        relay.asks(1);
        relay.reply(1, &asks_for(&[command("x"), command("next")]));
        // The relay takes one event after the other, so it has seen the first.
        rows(&relay, |rows| statuses(rows).contains(&"passed"));
        relay.mark("collect");
        relay.asks(2);
        relay.reply(2, &asks_for(&[]));
        answers(&mut relay);
        let rows = rows(&relay, |_| true);
        let row = of(&rows, "x");
        assert_eq!(row["status"], "background", "{begin} {text:?}");
        assert_eq!(row["end_ms"], Value::Null);
    }
}

/// An old kernel never says that a process was collected, and one that is only
/// over has no outcome yet.
#[test]
fn opencode_asks_an_old_kernel_only_once() {
    let long = ("\ngrace = 1 ", "\ngrace = 60 ");
    let cases = [
        [
            (
                "watch.register(process, event)",
                "event and watch.register(process, event)",
            ),
            (" | 11, 1 << 3", " | 99, 1 << 3"),
            long,
        ],
        [
            ("exited(process, wait, 0)", "exited(process, 0, 0)"),
            long,
            ("", ""),
        ],
    ];
    for texts in cases {
        let body = format!(
            "{MOVED}ask('prompt')\nprocess = moved(0, bash({WAITS:?}))\nos.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)\ntime.sleep(0.3)\ndone()"
        );
        let used: Vec<_> = texts
            .into_iter()
            .filter(|text| !text.0.is_empty())
            .collect();
        let mut relay = changed(&body, &used);
        relay.asks(1);
        relay.reply(1, &asks_for(&[command("x")]));
        rows(&relay, |rows| running(rows) == 1);
        let began = Instant::now();
        relay.mark("go");
        answers(&mut relay);
        assert!(began.elapsed() < Duration::from_secs(30));
        assert_eq!(statuses(&rows(&relay, |_| true)), ["background"]);
    }
}

/// The kernel can say that there is no such process while it is collected. What
/// was asked must never count as the answer.
#[test]
fn opencode_asks_again_about_a_process_that_was_just_collected() {
    let ask = "            fcntl.ioctl(process, get, data)\n";
    let gone = "                raise ProcessLookupError\n";
    for (when, status) in [("wait == 0", told("failed")), ("True", "background")] {
        let fails = format!("            if {when}:\n{gone}{ask}");
        let body = format!(
            "{MOVED}ask('prompt')\nmoved(0, bash({WAITS:?})).wait()\nask('prompt')\ndone()"
        );
        let mut relay = changed(&body, &[(ask, &fails)]);
        relay.asks(1);
        relay.reply(1, &asks_for(&[command("x")]));
        rows(&relay, |rows| running(rows) == 1);
        relay.mark("go");
        relay.asks(2);
        rows(&relay, |rows| statuses(rows) == [status]);
        relay.reply(2, &asks_for(&[]));
        answers(&mut relay);
        assert_eq!(statuses(&rows(&relay, |_| true)), [status], "{when}");
    }
}

/// OpenCode sends a signal at this limit, and a program can answer it with 0.
#[test]
fn opencode_knows_no_outcome_of_a_command_that_it_may_have_stopped() {
    let limited = json!({"background":true,"timeout":1000});
    let text = json!({"background":"true","timeout":"1000"});
    let cases = [
        (900, "exit 0", &limited, "passed"),
        (901, "exit 0", &limited, "background"),
        (999, "exit 0", &limited, "background"),
        (5000, "exit 0", &limited, "background"),
        (5000, "exit 1", &limited, "background"),
        (5000, "kill $$", &limited, "unfinished"),
        (900, "exit 0", &text, "passed"),
        (901, "exit 0", &text, "background"),
        // These have no limit, or it only moved them to the background.
        (5000, "exit 0", &json!({"background":true}), "passed"),
        (
            5000,
            "exit 0",
            &json!({"background":true,"timeout":0}),
            "passed",
        ),
        (5000, "exit 0", &json!({"timeout":1000}), "passed"),
        (
            5000,
            "exit 0",
            &json!({"background":false,"timeout":1000}),
            "passed",
        ),
        (
            5000,
            "exit 0",
            &json!({"background":"false","timeout":"1000"}),
            "passed",
        ),
    ];
    for (ran, end, given, status) in cases {
        let mut given = given.clone();
        given["command"] = json!("x");
        let now = format!("            at = (call.start + {ran}) * 10**6, 0\n");
        let line = WAITS.replace("exit 3", end);
        let body =
            format!("{MOVED}ask('prompt')\nmoved(0, bash({line:?})).wait()\nask('prompt')\ndone()");
        let mut relay = changed(&body, &[("            at = clock()\n", &now)]);
        relay.asks(1);
        relay.reply(1, &asks_for(&[("shell", given.clone())]));
        rows(&relay, |rows| running(rows) == 1);
        relay.mark("go");
        relay.asks(2);
        relay.reply(2, &asks_for(&[]));
        answers(&mut relay);
        let rows = rows(&relay, |_| true);
        assert_eq!(statuses(&rows), [told(status)], "{ran} {end} {given}");
    }
}

/// Its thread can be late. One that still runs must not hold up the answer.
#[test]
fn opencode_waits_for_the_outcome_of_what_is_over() {
    let late = "            at = clock()\n";
    let texts = [
        (late, &*format!("{late}            time.sleep(0.5)\n")),
        ("\ngrace = 1 ", "\ngrace = 60 "),
    ];
    let body = format!(
        "{MOVED}ask('prompt')\nmoved(0, bash('sleep 50'))\nmoved(1, bash({WAITS:?})).wait()\ndone()"
    );
    let mut relay = changed(&body, &texts);
    relay.asks(1);
    relay.reply(1, &asks_for(&["a", "b"].map(command)));
    rows(&relay, |rows| running(rows) == 2);
    let began = Instant::now();
    relay.mark("go");
    answers(&mut relay);
    assert!(began.elapsed() < Duration::from_secs(30));
    let rows = rows(&relay, |_| true);
    assert_eq!(of(&rows, "a")["status"], "running");
    assert_eq!(of(&rows, "b")["status"], told("failed"));
}

/// Like the program of OpenCode that starts every command.
const STARTS: &str = r#"
open("/proc/self/comm", "w").write("opencode-pty")
"#;

fn running(rows: &[Value]) -> usize {
    rows.iter().filter(|row| row["status"] == "running").count()
}

#[test]
fn opencode_shows_what_still_runs() {
    // Two of them have the same command.
    let calls = [
        command(WAITS),
        command(WAITS),
        command("exit 0"),
        ("read", json!({"path":"a"})),
    ];
    let body = r#"ask("prompt")
begun = now()
time.sleep(0.2)
both = [bash(WAITS), bash(WAITS)]
wait("go")
for process in both:
    process.wait()
tell("call_1", "shell", {"command": WAITS}, status="completed", exit=3, start=begun)
done()"#
        .replace("WAITS", &json!(WAITS).to_string());
    let mut relay = changed(
        &format!("{STARTS}{body}"),
        &[("soon = 0.5 ", "soon = 0.05 ")],
    );
    relay.asks(1);
    let replied = boot_ms();
    relay.reply(1, &asks_for(&calls));
    let begun = rows(&relay, |rows| running(rows) == 2);
    let seen = boot_ms();
    for row in &begun {
        let (start, runs) = (at(row, "start_ms"), row["steps"][0] == WAITS);
        let earliest = replied + if runs { 150 } else { 0 };
        assert!(earliest <= start && start <= seen, "{row}");
        assert_eq!(row["end_ms"], Value::Null);
        assert_eq!(row["status"], if runs { "running" } else { "background" });
    }
    relay.mark("go");
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    let mut ends = statuses(&rows);
    ends.sort_unstable();
    assert_eq!(ends, ["background", "background", "failed", "running"]);
    assert!(rows.is_sorted_by_key(|row| at(row, "start_ms")));
}

#[test]
fn opencode_shows_programs_that_replaced_their_shell() {
    // Another OpenCode on this computer, which also runs a command.
    let code = r#"import subprocess
open("/proc/self/comm", "w").write("opencode-pty")
subprocess.run(["/usr/bin/cat"])"#;
    let mut other = Command::new("/usr/bin/python3");
    let mut other = other
        .args(["-ISc", code])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let calls = ["a", "b", "c", WAITS, "e"].map(command);
    let body = r#"def program():
    return bash("timeout 60 bash -c 'until [ -e go ]; do sleep 0.01; done; exit 3'")
ask("prompt")
all = [program(), program(), program(), bash(WAITS)]
over = bash("exit 0")
os.waitid(os.P_PID, over.pid, os.WEXITED | os.WNOWAIT)
tell("call_4", "shell", {}, status="running", shellID="sh_4", pid=all[0].pid)
open("started", "w").close()
wait("over")
tell("call_1", "shell", {}, status="completed", exit=0)
wait("next")
tell("call_0", "shell", {}, status="completed", exit=3)
tell("call_2", "shell", {}, status="completed", exit=3)
ask("prompt")
wait("looked")
open("go", "w").close()
for process in all:
    process.wait()
done()"#
        .replace("WAITS", &json!(WAITS).to_string());
    // It looks only when all of them run, and says when it has looked for "d".
    let looks = r#"        self.look = time.monotonic() + 0.02
        if not os.path.exists("started"):
            return
        if any(call.line == "d" for call in self.waiting):
            open("looked" if os.path.exists("looks") else "looks", "w").close()
        searched = ["#;
    let texts = [
        ("soon = 0.5 ", "soon = 0.02 "),
        ("        searched = [", looks),
    ];
    let mut relay = changed(&format!("{STARTS}{body}"), &texts);
    relay.asks(1);
    relay.reply(1, &asks_for(&calls));
    // Two of the first three run, and nobody can tell which.
    let first = rows(&relay, |rows| {
        let runs = |line| rows.len() == 5 && of(rows, line)["status"] == "running";
        runs(WAITS) && runs("e")
    });
    for line in ["a", "b", "c"] {
        assert_eq!(of(&first, line)["status"], "background");
    }
    relay.mark("over");
    let both = rows(&relay, |rows| running(rows) == 4);
    assert_eq!(of(&both, "b")["status"], "passed");
    relay.mark("next");
    relay.asks(2);
    relay.reply(2, &asks_for(&[command("d")]));
    answers(&mut relay);
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
    // Those that still ran belong to other calls.
    let rows = rows(&relay, |_| true);
    assert_eq!(of(&rows, "d")["status"], "background");
}

#[test]
fn opencode_times_that_contradict_the_relay_stay_unknown() {
    let calls = ["drift", "early", "late", "backwards", "good", "set"].map(command);
    let body = r#"def ran(n, **times):
    tell(f"call_{n}", "shell", {}, status="completed", exit=0, **times)
ask("prompt")
time.sleep(0.05)
open("drift", "w").close()
ran(0)
ran(1, start=now() - 1000)
ran(2, end=now() + 1000)
ran(3, end=now() - 20)
ran(4)
wait("go")
open("set", "w").close()
ran(5)
done()"#;
    let moved = "time.time_ns() - boot + 4 * 10**6 * os.path.exists('drift') + 3 * 10**7 * os.path.exists('set')";
    let mut relay = changed(body, &[("time.time_ns() - boot", moved)]);
    relay.asks(1);
    let replied = boot_ms();
    relay.reply(1, &asks_for(&calls));
    rows(&relay, |rows| {
        rows.len() == 6 && of(rows, "good")["status"] == "passed"
    });
    relay.mark("go");
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    assert_eq!(of(&rows, "drift")["status"], "passed");
    for line in ["early", "late", "backwards", "set"] {
        let row = of(&rows, line);
        assert_eq!(row["status"], "background", "{line}");
        assert_eq!(row["end_ms"], Value::Null);
        // Nobody knows when it ran, only that it was asked for.
        let start = at(row, "start_ms");
        assert!(replied <= start && start < at(of(&rows, "drift"), "start_ms"));
    }
}

#[test]
fn opencode_times_never_leave_the_trial() {
    let body = r#"ask("prompt")
tell("call_0", "shell", {}, status="completed", exit=0, start=now() - 1000, end=now() + 1000)
done()"#;
    // A small difference is allowed. Here it is a large one.
    let mut relay = changed(body, &[("slack = 5 * 10**6 + ", "slack = 10**12 + ")]);
    relay.asks(1);
    let replied = boot_ms();
    relay.reply(1, &asks_for(&[command("a")]));
    answers(&mut relay);
    let seen = boot_ms();
    let rows = rows(&relay, |_| true);
    let (start, end) = (at(&rows[0], "start_ms"), at(&rows[0], "end_ms"));
    assert!(replied <= start && start <= end && end <= seen, "{rows:?}");
}

#[test]
fn opencode_answers_without_a_report() {
    let good = r#"tell("call_0", "shell", {"command": "a"}, status="completed", exit=0)"#;
    let bad = r#"print(json.dumps(dict(type="tool_use", part=dict(messageID="a"))), flush=True)"#;
    let stranger = good.replace("call_0", "call_9");
    for event in [bad, &stranger, "os.mkdir('mfb-activity-1.json.new')"] {
        let body =
            format!("ask('prompt')\n{good}\nwait('go')\n{event}\nask('prompt')\n{good}\ndone()");
        let mut relay = start(&body);
        relay.asks(1);
        relay.reply(1, &asks_for(&[command("a")]));
        rows(&relay, |rows| statuses(rows) == ["passed"]);
        relay.mark("go");
        relay.asks(2);
        relay.reply(2, &asks_for(&[command("a")]));
        answers(&mut relay);
        assert!(!relay.path(NAME).exists(), "{event}");
    }
}

/// Also at the very end, where the answer is waiting for it.
#[test]
fn opencode_answers_although_the_end_of_its_report_fails() {
    let faults = [
        // No room for another thread.
        ("        thread.start()\n", "        raise RuntimeError\n"),
        ("        self.note(None)\n", "        raise RuntimeError\n"),
        // The other thread is waiting for this one, however long it takes.
        (
            "            if act is None:\n",
            "            if act is None:\n                raise RuntimeError\n",
        ),
    ];
    let slow = (
        "os.unlink(self.path)",
        "time.sleep(0.5) or os.unlink(self.path)",
    );
    for (n, fault) in faults.into_iter().enumerate() {
        let body = format!(
            "{MOVED}ask('prompt')\nprocess = moved(0, bash({WAITS:?}))\nprocess.wait()\ndone()"
        );
        let mut relay = changed(&body, &[fault, slow]);
        relay.asks(1);
        relay.reply(1, &asks_for(&[command("a")]));
        if n == 0 {
            while relay.path(NAME).exists() {
                sleep(Duration::from_millis(5));
            }
        } else {
            rows(&relay, |rows| running(rows) == 1);
        }
        relay.mark("go");
        answers(&mut relay);
        assert!(!relay.path(NAME).exists(), "{fault:?}");
    }
}

/// The relay may only have so many files open. Beyond that it could not take
/// another request, and the answer would never come.
const FEW: (&str, &str) = (
    "\ngrace = 1 ",
    "\nresource.setrlimit(resource.RLIMIT_NOFILE, (50, 50))\ngrace = 60 ",
);

#[test]
fn opencode_answers_after_any_number_of_background_commands() {
    let body = format!(
        r#"{MOVED}ask("prompt")
over = [bash("true") for _ in range(60)]  # Python collects what nobody holds.
for n, process in enumerate(over):
    os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
    moved(n, process)
for n in range(60, 120, 10):
    started = [moved(i, bash("sleep 50")) for i in range(n, n + 10)]
    wait(f"go{{n}}")
    for process in started:
        process.kill()
        process.wait()
ask("prompt")
done()"#
    );
    let mut relay = changed(&body, &[FEW]);
    relay.asks(1);
    let lines: Vec<_> = (0..120).map(|n| n.to_string()).collect();
    let calls: Vec<_> = lines.iter().map(|line| command(line)).collect();
    relay.reply(1, &asks_for(&calls));
    for n in (60..120).step_by(10) {
        let part = &lines[n..n + 10];
        rows(&relay, |rows| {
            let runs = |line: &String| of(rows, line)["status"] == "running";
            rows.len() == 120 && part.iter().all(runs)
        });
        relay.mark(&format!("go{n}"));
    }
    relay.asks(2);
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    for (n, line) in lines.iter().enumerate() {
        let status = if n < 60 {
            "background"
        } else {
            told("unfinished")
        };
        assert_eq!(of(&rows, line)["status"], status, "{line}");
    }
}

/// Nobody watches more of them than half of the files allow.
#[test]
fn opencode_answers_while_any_number_of_commands_run_in_the_background() {
    let body = format!(
        r#"{MOVED}ask("prompt")
started = [moved(n, bash("sleep 50")) for n in range(60)]
wait("go")
ask("prompt")
for process in started:
    process.kill()
    process.wait()
done()"#
    );
    let mut relay = changed(&body, &[FEW]);
    relay.asks(1);
    relay.reply(1, &asks_for(&vec![command("a"); 60]));
    let expected = |status| [vec![status; 25], vec!["background"; 35]].concat();
    rows(&relay, |rows| statuses(rows) == expected("running"));
    relay.mark("go");
    relay.asks(2);
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    assert_eq!(statuses(&rows), expected(told("unfinished")));
}

/// `select` can handle no more than 1024, even if the computer allows more.
#[test]
fn opencode_keeps_half_of_the_files_for_other_things() {
    for (files, at_once) in [(50, "25"), (2000, "512")] {
        let first = "        self.path, self.todo = path";
        let show = format!("        open('shown', 'w').write(str(self.at_once))\n{first}");
        let limit =
            format!("\nresource.setrlimit(resource.RLIMIT_NOFILE, ({files},) * 2)\ngrace = 1 ");
        let mut relay = changed("done()", &[(first, &show), ("\ngrace = 1 ", &limit)]);
        answers(&mut relay);
        assert_eq!(fs::read_to_string(relay.path("shown")).unwrap(), at_once);
    }
}

/// The end comes while the thread that watches a command is still starting.
#[test]
fn opencode_answers_although_a_thread_starts_late_or_never() {
    let start = "thread.start()";
    let late = format!("open('begun', 'w'), late.wait(), {start}");
    let end = "        self.note(None)\n";
    let then = format!("{end}        late.set()\n");
    let first = "        end = time.monotonic() + grace\n        with self.lock:";
    let soon = format!("        threading.Timer(0.5, late.set).start()\n{first}");
    for (grace, from, to, reported) in [
        (60, first, &*soon, Some(told("failed"))),
        (1, end, &*then, Some("running")),
        (1, end, end, None),
    ] {
        let grace = format!("\nlate = threading.Event()\ngrace = {grace} ");
        let texts = [(start, &*late), ("\ngrace = 1 ", &*grace), (from, to)];
        let body = format!(
            "{MOVED}ask('prompt')\nprocess = moved(0, bash({WAITS:?}))\nprocess.wait()\ndone()"
        );
        let mut relay = changed(&body, &texts);
        relay.asks(1);
        relay.reply(1, &asks_for(&[command("a")]));
        relay.wait_for("begun");
        relay.mark("go");
        answers(&mut relay);
        assert_eq!(relay.path(NAME).exists(), reported.is_some());
        if let Some(status) = reported {
            assert_eq!(statuses(&rows(&relay, |_| true)), [status]);
        }
    }
}

/// All of them share the time that is left.
#[test]
fn opencode_waits_only_once_for_many_outcomes() {
    let body = format!(
        r#"{MOVED}ask("prompt")
started = [moved(n, bash("sleep 50")) for n in range(20)]
wait("go")
for process in started:
    process.kill()
    process.wait()
done()"#
    );
    let outcome = "self.note(self.gone, call, at[0], exit_code(watched))";
    let texts = [
        (outcome, "time.sleep(60)"),
        ("\ngrace = 1 ", "\ngrace = 2 "),
    ];
    let mut relay = changed(&body, &texts);
    relay.asks(1);
    relay.reply(1, &asks_for(&vec![command("a"); 20]));
    rows(&relay, |rows| running(rows) == 20);
    let began = Instant::now();
    relay.mark("go");
    answers(&mut relay);
    assert!(began.elapsed() < Duration::from_secs(30));
    assert_eq!(statuses(&rows(&relay, |_| true)), ["background"; 20]);
}

#[test]
fn only_opencode_gets_a_report_from_the_relay() {
    let path = Path::new("/usr/bin/true");
    let policy = agent(path).policy;
    let other = Installed::pinned(tools(path).unwrap(), policy, None);
    let relay = |agent: &Installed| String::from_utf8(agent.relay()).unwrap();
    assert!(!relay(&other).contains(NAME));
}

#[test]
fn opencode_never_waits_long_for_its_report() {
    let ended =
        |n, exit| format!("tell('call_{n}', 'shell', {{}}, status='completed', exit={exit})");
    // Nobody reads from this pipe, so the second row is never written.
    let body = format!(
        "ask('prompt')\n{}\nwait('go')\nos.mkfifo('{NAME}.new')\n{}\ndone()",
        ended(0, 0),
        ended(1, 1)
    );
    let mut relay = start(&body);
    relay.asks(1);
    relay.reply(1, &asks_for(&["a", "b"].map(command)));
    rows(&relay, |rows| {
        rows.len() == 2 && of(rows, "a")["status"] == "passed"
    });
    relay.mark("go");
    answers(&mut relay);
    // The one from before would look complete.
    assert!(!relay.path(NAME).exists());
}

#[test]
fn opencode_leaves_no_report_that_comes_too_late() {
    let texts = [
        (
            "            with self.lock:\n                if not",
            "            time.sleep(1.5)\n            with self.lock:\n                if not",
        ),
        (
            "    settle_activity()\n    fields = ",
            "    settle_activity()\n    time.sleep(2)\n    fields = ",
        ),
    ];
    let mut relay = changed("ask('prompt')\ndone()", &texts);
    relay.asks(1);
    relay.reply(1, &asks_for(&[]));
    answers(&mut relay);
    assert!(!relay.path(NAME).exists());
}

#[test]
fn opencode_ends_only_after_its_report() {
    let calls = vec![command("a"); 300];
    let events = r#"ask("prompt")
for n in range(300):
    tell(f"call_{n}", "shell", {"command": "a"}, status="completed", exit=0)
"#;
    for (end, answered) in [("done()", true), ("sys.stdout.flush()\nos._exit(3)", false)] {
        let other = Scratch::new();
        let folder = other.0.file_name().unwrap().to_str().unwrap();
        let texts = [
            (NAME, &*format!("../{folder}/{NAME}")),
            // The last rows are never written before the program ends.
            (
                "            with self.lock:\n                if not",
                "            time.sleep(0.5)\n            with self.lock:\n                if not",
            ),
            ("\ngrace = 1 ", "\ngrace = 60 "),
        ];
        let mut relay = changed(&format!("{events}{end}"), &texts);
        relay.asks(1);
        relay.reply(1, &asks_for(&calls));
        if answered {
            answers(&mut relay);
        } else {
            relay.drops(3);
        }
        let report: Value = serde_json::from_slice(&fs::read(other.0.join(NAME)).unwrap()).unwrap();
        let rows = report["commands"].as_array().unwrap();
        assert_eq!(statuses(rows), vec!["passed"; 300]);
    }
}
