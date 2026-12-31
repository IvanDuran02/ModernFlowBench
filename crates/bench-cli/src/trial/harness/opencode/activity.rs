//! What the relay reports about the tools of OpenCode. A stand-in sends the
//! events that the real one was seen to send, and starts real commands.
use super::{tests::agent, *};
use crate::{
    broker::{boot_ms, tests::Scratch},
    trial::{recording::NAME, tests::installed::Relay, wire::Message},
};
use std::{
    fs,
    thread::sleep,
    time::{Duration, Instant},
};

/// `ask` waits for a reply, and `tell` prints the event of a call.
const OPENCODE: &str = r#"#!/usr/bin/python3 -IS
import http.client, json, os, subprocess, sys, time, urllib.parse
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
    return subprocess.Popen(["/usr/bin/bash", "-c", command])

def wait(name):
    while not os.path.exists(name):
        time.sleep(0.005)

def done():
    part = dict(messageID="b", text="done", reason="stop")
    for kind in "step_start", "text", "step_finish":
        print(json.dumps(dict(type=kind, part=part)), flush=True)

"#;

fn start(body: &str) -> Relay {
    changed(body, "", "")
}

/// With another text in the relay.
fn changed(body: &str, from: &str, to: &str) -> Relay {
    let program = format!("{OPENCODE}{body}");
    Relay::of(Scratch::new(), &program, from, to, agent)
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
        rows.len() == 10 && statuses(rows)[9] == "failed"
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
            "failed"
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

#[test]
fn opencode_leaves_the_end_of_a_background_command_to_its_process() {
    let calls = [WAITS, "a", "b", "c", "d", "e", "f"].map(command);
    let body = r#"def shell(n, line, code):
    process = bash(line)
    if code is None:
        process.wait()
    tell(f"call_{n}", "shell", {"command": line}, status="running", shellID=f"sh_{n}", pid=process.pid)
    return process
def result(n, text):
    return (f'<background-result kind="shell" id="sh_{n}" state="completed" command="x">\n'
            f"{text}\n</background-result>")
ask("prompt")
first = shell(0, WAITS, 3)
wait("go")
first.wait()
shell(1, "true", None)
shell(2, "true", None)
shell(3, "true", None)
shell(5, "true", None)
last = shell(6, "until [ -e end ]; do sleep 0.01; done", 0)
wait("then")
results = [result(0, "text\n\nExit code: 3"), result(1, "Exit code: 7\n"),
           result(2, "(no output)\n\nExit code: 137 (SIGKILL)"), result(3, "ok") + "cut off",
           result(4, "x\n\nExit code: 2"), result(5, "x").replace("completed", "lost"),
           result(6, "x\n")]
ask("prompt", *results)
shell(4, "true", None)
open("end", "w").close()
last.wait()
done()"#
        .replace("WAITS", &json!(WAITS).to_string());
    let mut relay = start(&body);
    relay.asks(1);
    relay.reply(1, &asks_for(&calls));
    let running = rows(&relay, |rows| {
        rows.first().is_some_and(|row| row["status"] == "running")
    });
    assert_eq!(running[0]["end_ms"], Value::Null);
    let left = boot_ms();
    relay.mark("go");
    // They are over, but nobody has said how they ended.
    let open = rows(&relay, |rows| {
        let count = |status| rows.iter().filter(|row| row["status"] == status).count();
        (count("background"), count("running")) == (6, 1)
    });
    assert!(open.iter().all(|row| row["end_ms"].is_null()), "{open:?}");
    relay.mark("then");
    relay.asks(2);
    // The last one still runs, whatever OpenCode says about it.
    let told = rows(&relay, |rows| rows[0]["status"] == "failed");
    assert!(
        told.iter().any(|row| row["status"] == "running"),
        "{told:?}"
    );
    let sent = boot_ms();
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    assert_eq!(
        statuses(&rows),
        [
            "failed",
            "passed",
            "unfinished",
            "background",
            "failed",
            "background",
            "passed"
        ]
    );
    assert!(left <= at(&rows[0], "end_ms") && at(&rows[0], "end_ms") <= sent);
    assert_eq!(rows[3]["end_ms"], Value::Null);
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
    let mut relay = changed(&body, "soon = 0.5 ", "soon = 0.05 ");
    relay.asks(1);
    let replied = boot_ms();
    relay.reply(1, &asks_for(&calls));
    let begun = rows(&relay, |rows| {
        rows.iter().filter(|row| row["status"] == "running").count() == 2
    });
    let seen = boot_ms();
    for row in &begun {
        assert!(replied <= at(row, "start_ms") && at(row, "start_ms") <= seen);
        assert_eq!(row["end_ms"], Value::Null);
        let runs = row["steps"][0] == WAITS;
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
fn opencode_times_need_a_steady_clock() {
    let calls = ["a", "b", "c"].map(command);
    let body = r#"ask("prompt")
wait("go")
tell("call_0", "shell", {"command": "a"}, status="completed", exit=0, start=1, end=now() + 10**6)
open("slow", "w").close()
tell("call_1", "shell", {"command": "b"}, status="completed", exit=0)
wait("then")
open("set", "w").close()
tell("call_2", "shell", {"command": "c"}, status="completed", exit=0)
done()"#;
    let moved = "time.time_ns() - boot + 4 * 10**6 * os.path.exists('slow') + 10**9 * os.path.exists('set')";
    let mut relay = changed(body, "time.time_ns() - boot", moved);
    relay.asks(1);
    let replied = boot_ms();
    relay.reply(1, &asks_for(&calls));
    sleep(Duration::from_millis(20));
    relay.mark("go");
    let two = rows(&relay, |rows| {
        rows.iter().filter(|row| row["status"] == "passed").count() == 2
    });
    // Its own times are only used between the reply and the event.
    let first = two.iter().find(|row| row["steps"][0] == "a").unwrap();
    assert!(at(first, "start_ms") >= replied && at(first, "start_ms") < replied + 20);
    assert!(at(first, "end_ms") >= replied + 20 && at(first, "end_ms") <= boot_ms());
    relay.mark("then");
    answers(&mut relay);
    let rows = rows(&relay, |_| true);
    let last = rows.iter().find(|row| row["steps"][0] == "c").unwrap();
    assert_eq!(last["status"], "background");
    assert_eq!(last["end_ms"], Value::Null);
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
    let scratch = Scratch::new();
    let path = scratch.0.join("program");
    fs::write(&path, "").unwrap();
    let agent = agent(&path);
    let other = Installed::pinned(tools(&path).unwrap(), agent.policy, None);
    let relay = |agent: &Installed| String::from_utf8(agent.relay()).unwrap();
    assert!(!relay(&other).contains(NAME));
}

#[test]
fn opencode_never_waits_long_for_its_report() {
    let good = r#"tell("call_0", "shell", {"command": "a"}, status="completed", exit=0)"#;
    let body = format!("ask('prompt')\n{good}\nask('prompt')\ndone()");
    let mut relay = changed(
        &body,
        "            os.replace(",
        "            time.sleep(60)\n            os.replace(",
    );
    relay.asks(1);
    relay.reply(1, &asks_for(&[command("a")]));
    relay.asks(2);
    relay.reply(2, &asks_for(&[]));
    answers(&mut relay);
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
        let mut relay = changed(
            &format!("{events}{end}"),
            NAME,
            &format!("../{folder}/{NAME}"),
        );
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
