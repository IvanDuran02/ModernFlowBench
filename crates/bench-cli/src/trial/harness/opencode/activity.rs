//! What the relay reports about the tools of OpenCode. A stand-in sends the
//! events that the real one was seen to send, and starts real commands.
use super::{tests::agent, *};
use crate::{
    broker::{boot_ms, tests::Scratch},
    trial::{recording::NAME, tests::installed::Relay, wire::Message},
};
use std::{
    fs,
    process::{Command, Stdio},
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

/// Commands that OpenCode moved to the background, and what it says at their end.
const MOVED: &str = r#"
def shell(n, line, at=None):
    process = bash(line)
    if line == "true":
        process.wait()
    about = dict(status="running", shellID=f"sh_{n}", pid=process.pid)
    tell(f"call_{n}", "shell", {}, start=at, end=at, **about)
    return process
def result(n, text):
    return (f'<background-result kind="shell" id="sh_{n}" state="completed" command="x">\n'
            f"{text}\n</background-result>")
"#;

/// Its process tells when it ended, a later message to the model how. With
/// `late`, the relay comes to that message only after the last process ended.
fn background(late: bool) {
    let body = r#"ask("prompt")
first = shell(0, WAITS)
wait("go")
first.wait()
for n in 1, 2, 3, 4:
    shell(n, "true")
last = shell(5, WAITS.replace("go", "end"))
wait("then")
before = now()
ask("prompt", result(0, "text\n\nExit code: 3"), result(1, "Exit code: 7\n"),
    result(2, "(no output)\n\nExit code: 137 (SIGKILL)"), result(3, "x") + "cut off",
    result(4, "x").replace("completed", "lost"), result(5, "x"),
    result(6, "x\n\nExit code: 2"), result(7, "x"))
time.sleep(0.2)
shell(6, "true", before)
shell(7, "true")
open("end", "w").close()
last.wait()
open("over", "w").close()
done()"#
        .replace("WAITS", &json!(WAITS).to_string());
    let from = "        self.last = at, body\n";
    let to = format!(
        "{from}        while {} and 'Exit' in body and not os.path.exists('over'):\n            time.sleep(0.01)\n",
        if late { "True" } else { "False" }
    );
    let mut relay = changed(&format!("{MOVED}{body}"), &[(from, &to)]);
    relay.asks(1);
    relay.reply(
        1,
        &asks_for(&["0", "1", "2", "3", "4", "5", "6", "7"].map(command)),
    );
    let first = rows(&relay, |rows| running(rows) == 1);
    assert_eq!(of(&first, "0")["end_ms"], Value::Null);
    let left = boot_ms();
    relay.mark("go");
    // They are over, but nobody has said how they ended.
    let open = rows(&relay, |rows| {
        of(rows, "5")["status"] == "running" && running(rows) == 1
    });
    assert!(open.iter().all(|row| row["end_ms"].is_null()), "{open:?}");
    relay.mark("then");
    relay.asks(2);
    if !late {
        // The last one still runs, although OpenCode said that it had passed.
        let told = rows(&relay, |rows| of(rows, "0")["status"] == "failed");
        assert_eq!(of(&told, "5")["status"], "background");
    }
    let sent = boot_ms();
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    let ends = [
        ("0", "failed"),
        ("1", "passed"),
        ("2", "unfinished"),
        ("3", "background"),
        ("4", "background"),
        ("5", "background"),
        // Its event came after the result.
        ("6", "failed"),
        // It began after its result.
        ("7", "background"),
    ];
    for (line, status) in ends {
        let row = of(&rows, line);
        assert_eq!(row["status"], status, "{line}");
        assert_eq!(row["end_ms"].is_null(), status == "background", "{line}");
    }
    let end = |line| at(of(&rows, line), "end_ms");
    assert!(left <= end("0"));
    // Nobody saw the end of this one, but it was over when OpenCode said so.
    assert!(late || end("0") <= sent && end("6") <= sent);
}

#[test]
fn opencode_leaves_the_end_of_a_background_command_to_its_process() {
    background(false);
}

#[test]
fn opencode_never_confirms_a_command_that_still_ran() {
    background(true);
}

/// All of these forms come from version 2.6.7. Only an exit with 0 leaves no
/// trace, so a line that nobody knows would look like a check that passed.
#[test]
fn opencode_passes_only_a_background_command_that_exited_with_0() {
    let ends = [
        ("ok", "ok\n", "passed"),
        ("silent", "(no output, exit code 0)", "passed"),
        ("lost", "x\n\nCommand was killed", "unfinished"),
        (
            "daemon",
            "x\n\n\nCommand was killed: the process daemon stopped",
            "unfinished",
        ),
        ("reason", "x\n\nCommand was killed: a\n\nb", "unfinished"),
        (
            "limit",
            "x\n\nCommand timed out after 2 seconds.\nExit code: 0",
            "unfinished",
        ),
        ("unsure", "(no output)", "background"),
        ("unknown", "x\n\nExit code: unknown", "unfinished"),
        // The command itself can write such a line as well.
        ("printf '\\n\\nExit code: 0'", "\n\nExit code: 0", "passed"),
        ("next", "x\nExit code: 101", "passed"),
        ("line", "x\n\nExit code: 101\n", "passed"),
        (
            "printf '\\n\\nExit code: 1'",
            "\n\nExit code: 1",
            "background",
        ),
        ("other", "\n\nExit code: 1", "failed"),
    ];
    let texts: Vec<_> = ends.iter().map(|end| end.1).collect();
    let mut relay = start(&format!(
        r#"{MOVED}texts = json.loads({asked:?})
ask("prompt")
for n in range(len(texts)):
    shell(n, "true")
ask("prompt", *(result(n, text) for n, text in enumerate(texts)))
done()"#,
        asked = json!(texts).to_string()
    ));
    relay.asks(1);
    relay.reply(1, &asks_for(&ends.each_ref().map(|end| command(end.0))));
    relay.asks(2);
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    for (line, _, status) in ends {
        assert_eq!(of(&rows, line)["status"], status, "{line}");
    }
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
tell("call_4", "shell", {}, status="running", shellID="sh_4", pid=all[0].pid)
time.sleep(0.3)
open("started", "w").close()
wait("over")
tell("call_1", "shell", {}, status="completed", exit=0)
wait("next")
tell("call_0", "shell", {}, status="completed", exit=3)
tell("call_2", "shell", {}, status="completed", exit=3)
ask("prompt")
time.sleep(0.3)
open("go", "w").close()
for process in all:
    process.wait()
done()"#
        .replace("WAITS", &json!(WAITS).to_string());
    let mut relay = changed(
        &format!("{STARTS}{body}"),
        &[("soon = 0.5 ", "soon = 0.02 ")],
    );
    relay.asks(1);
    relay.reply(1, &asks_for(&calls));
    relay.wait_for("started");
    // Two of the first three run, and nobody can tell which.
    let first = rows(&relay, |_| true);
    for line in ["a", "b", "c"] {
        assert_eq!(of(&first, line)["status"], "background");
    }
    assert_eq!(of(&first, WAITS)["status"], "running");
    assert_eq!(of(&first, "e")["status"], "running");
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
