use super::*;
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
};

fn plan(model: &str) -> Locked {
    let mut r = request();
    r.expected.model_id = Some(model.to_owned().try_into().unwrap());
    r.expected.effort = Some("high".to_owned().try_into().unwrap());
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

fn launch(relay: &str, dir: &Path) -> std::process::Child {
    Command::new("/usr/bin/python3")
        .env_clear()
        .current_dir(dir)
        .args(["-IS", "-c", relay, "--mfb-v3"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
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

fn start<'p>(fake: &Fake, plan: &'p Locked, agent: Installed, limits: Limits) -> Runner<'p> {
    Runner::create_worker(
        Box::new(fake.clone()),
        &fake.dir(),
        plan,
        setup().stamp,
        (&agent.relay(), Some(agent)),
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
        )
    };
    assert_eq!(open(Some(42)).err(), Some(Error::Version));
    let mut runner = open(None).unwrap();
    let changed = path.clone();
    ON_OPEN.set(Some(Box::new(move || executable(&changed, b"replacement"))));
    let trial = run_next(&mut runner).unwrap();
    assert_eq!(trial.report().end, End::NotStarted);
    assert_eq!(trial.report().detail.as_deref(), Some(harness::CHANGED));
    assert_eq!(runner.turn().unwrap().unwrap().cell, 0);
    drop(runner);
    assert_eq!(open(None).err(), Some(Error::Version));

    let second = Fake::new(|inside, _| {
        let answer = json!({"version":3,"session":inside.session,"answer":"done"});
        inside.write(format!("{answer}\n").as_bytes());
    });
    let mut runner = start(&second, &plan, inspect(None).unwrap(), limits);
    *second.0.stopping.lock().unwrap() = Some(Box::new(move || executable(&path, b"another")));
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
        assert_eq!(report.end, End::Refused, "{case}");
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
        let message: Value = serde_json::from_slice(&result.stdout).unwrap();
        if test == "large" {
            assert_eq!(message["error"], "request_too_large");
        } else {
            assert_eq!(message["infer"]["id"], 1);
        }
    }
}
