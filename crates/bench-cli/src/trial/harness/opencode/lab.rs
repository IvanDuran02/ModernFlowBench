//! The real OpenCode in the real sandbox. A script gives the replies, so none
//! of this uses the network, an account or a setting of the user.
use super::{activity::kernel_tells, *};
use crate::{
    broker::tests::Scratch,
    prepare::rust,
    trial::{
        End, Installation, Limits, Runner, Systemd, Trial,
        harness::{WINDOW, model_id},
        lab::prepared::{archives, library, toolchain},
        tests::{Account, demand, setup},
    },
};
use modernflowbench_core::suite::{
    activity::{Activity, Reason, Status},
    fixture::{Fixture, request, subscription_request},
};
use std::{
    ffi::OsString,
    fs,
    slice::from_ref,
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};

mod compaction;
mod limits;

static NEVER: AtomicBool = AtomicBool::new(false);
/// Its label has no dot.
const MODEL: &str = "deepseek-v4.1-flash";

/// The first arm has the rules of the project.
fn plan(model: &str, seconds: u64) -> Locked {
    let ruled = |plan: &Locked| {
        let start = plan.start(&plan.schedule()[0].arm_id).unwrap();
        start.source.files().contains_key("AGENTS.md")
    };
    let mut plans = (0..100).map(|seed| {
        tests::plan(model, |fixture, request| {
            tests::portable(fixture);
            request.config.timeout_seconds = seconds;
            request.seed = seed;
        })
    });
    plans.find(ruled).unwrap()
}

fn installed() -> OsString {
    let path = std::env::var_os("BENCH_TEST_OPENCODE");
    path.unwrap_or_else(|| "/usr/bin/opencode".into())
}

fn program(expected: &Identity, model: &str) -> Installed {
    holding(expected, model, WINDOW)
}

fn holding(expected: &Identity, model: &str, window: Window) -> Installed {
    Installed::opencode(installed().as_ref(), expected, model, window).unwrap()
}

/// With one of the two models of these tests.
fn agent(plan: &Locked) -> Installed {
    let expected = plan.expected();
    let fits = |model: &&str| expected.model_id == model_id(model).ok();
    program(expected, [MODEL, "gpt-5"].into_iter().find(fits).unwrap())
}

/// Room for OpenCode, but not for a compiler.
fn room(limits: Limits) -> Limits {
    Limits {
        memory_bytes: 512 << 20,
        home_bytes: 64 << 20,
        scratch_bytes: 64 << 20,
        tasks: 96,
        ..limits
    }
}

fn says(text: &str) -> Value {
    json!({"message":{"role":"assistant","content":text},"finish_reason":"stop"})
}

/// One reply with all these calls. Text stands for arguments as they are.
fn calls(tools: &[(&str, Value)]) -> Value {
    let call = |(n, (name, input)): (usize, &(&str, Value))| {
        let input = input.as_str().map_or(input.to_string(), str::to_owned);
        json!({"type":"function","id":format!("call_{n}"),
               "function":{"name":name,"arguments":input}})
    };
    let calls: Vec<_> = tools.iter().enumerate().map(call).collect();
    json!({"message":{"role":"assistant","reasoning_content":"I think.",
                      "content":"I look at it.","tool_calls":calls},
           "finish_reason":"tool_calls"})
}

fn shell(command: &str) -> Value {
    calls(&[("shell", json!({"command":command}))])
}

/// Run the first trial. Gives also every approved request. Nothing else left
/// the coordinator, and nothing twice.
fn run(
    plan: &Locked,
    cancel: &AtomicBool,
    reply: &mut dyn FnMut(usize) -> Value,
) -> (Trial, Vec<Value>) {
    run_with(agent(plan), plan, &str::to_owned, cancel, reply)
}

/// The same with this OpenCode, and with a change to the text of the relay.
fn run_with(
    program: Installed,
    plan: &Locked,
    change: &dyn Fn(&str) -> String,
    cancel: &AtomicBool,
    reply: &mut dyn FnMut(usize) -> Value,
) -> (Trial, Vec<Value>) {
    let (trial, seen, _) = record(program, plan, change, cancel, reply);
    (trial, seen)
}

/// The same with what was recorded about its time.
fn record(
    program: Installed,
    plan: &Locked,
    change: &dyn Fn(&str) -> String,
    cancel: &AtomicBool,
    reply: &mut dyn FnMut(usize) -> Value,
) -> (Trial, Vec<Value>, Activity) {
    let own = (program, Installation::default());
    run_on(own, plan, room, change, cancel, reply)
}

/// The same in a project with these tools, and with another room.
fn run_on(
    (program, tools): (Installed, Installation),
    plan: &Locked,
    room: fn(Limits) -> Limits,
    change: &dyn Fn(&str) -> String,
    cancel: &AtomicBool,
    reply: &mut dyn FnMut(usize) -> Value,
) -> (Trial, Vec<Value>, Activity) {
    let scratch = Scratch::new();
    let account = Account::new(20, 20);
    let limits = room(account.limits());
    let dir = scratch.0.join("run");
    let relay = change(std::str::from_utf8(&program.relay()).unwrap());
    let worker = (relay.as_bytes(), Some(program));
    let (host, stamp) = (Box::new(Systemd), setup().stamp);
    let mut runner = Runner::create_worker(host, &dir, plan, stamp, worker, tools, limits).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let mut seen = Vec::new();
    let mut provider = |input: &str| {
        seen.push(serde_json::from_str(input).unwrap());
        let choice = reply(seen.len() - 1);
        let usage = json!({"prompt_tokens":9,"completion_tokens":3,"total_tokens":12});
        let text = json!({"choices":[choice],"usage":usage}).to_string();
        (demand(), text)
    };
    let inference = account.inference(&turn, &mut provider).unwrap();
    let trial = runner.run(turn, Some(inference), cancel).unwrap();
    assert_eq!(account.broker.calls(), Ok(seen.len() as u64));
    let receipt = &runner.receipts().unwrap()[0];
    let activity = runner.activity(receipt).unwrap().unwrap();
    (trial, seen, activity)
}

/// What the tools of the reply before this request gave back.
fn results(request: &Value) -> Vec<&str> {
    let messages = request["messages"].as_array().unwrap();
    let tail = messages.iter().rev().take_while(|m| m["role"] == "tool");
    let mut results: Vec<_> = tail.map(|m| m["content"].as_str().unwrap()).collect();
    results.reverse();
    results
}

/// The names in the last message with calls.
fn names(request: &Value) -> Vec<&str> {
    let messages = request["messages"].as_array().unwrap();
    let calls = messages
        .iter()
        .rev()
        .find_map(|m| m["tool_calls"].as_array());
    let calls = calls.unwrap().iter();
    calls
        .map(|call| call["function"]["name"].as_str().unwrap())
        .collect()
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_edits_checks_and_answers() {
    let patch = "*** Begin Patch\n*** Update File: src/rates.def\n@@\n UPTO(20, \"9\")\n\
                 +UPTO(30, \"15\")\n*** End Patch\n";
    let edits = [
        (
            MODEL,
            "edit",
            json!({"path":"src/rates.def","oldString":"UPTO(20, \"9\")\n",
                   "newString":"UPTO(20, \"9\")\nUPTO(30, \"15\")\n"}),
        ),
        ("gpt-5", "patch", json!({"patchText":patch})),
    ];
    for (model, tool, input) in edits {
        let script = [
            calls(&[
                ("read", json!({"path":"/work/src/rates.def"})),
                ("glob", json!({"pattern":"**/*.def"})),
                ("grep", json!({"pattern":"UPTO"})),
            ]),
            calls(&[(tool, input)]),
            shell("grep -c UPTO src/rates.def; exit 7"),
            says("Parcels up to 30 kg cost 15."),
        ];
        let (trial, seen) = run(&plan(model, 60), &NEVER, &mut |n| script[n].clone());
        let report = trial.report();
        assert_eq!(report.end, End::Collected, "{report:?}");
        let answer = report.answer.as_deref();
        assert_eq!(answer, Some("Parcels up to 30 kg cost 15."));
        let edit = trial.edit().unwrap().patch();
        assert_eq!(edit.paths().collect::<Vec<_>>(), ["src/rates.def"]);
        assert_eq!(seen.len(), 4);
        assert!(seen[0].to_string().contains("Keep prices in src/rates.def"));
        for (request, texts) in seen[1..].iter().zip([
            &["1: UPTO(5", "/work/src/rates.def", "Line 2: UPTO(20"][..],
            &["src/rates.def"],
            &["3\n\nExit code: 7"],
        ]) {
            let results = results(request);
            assert_eq!(results.len(), texts.len());
            for (result, text) in results.iter().zip(texts) {
                assert!(result.contains(text), "{result}");
            }
        }
    }
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_from_a_home_folder_runs_as_a_neutral_copy() {
    let home = Scratch::new();
    let path = home.0.join("ann-lee-opencode");
    fs::copy(installed(), &path).unwrap();
    let look = "sha256sum < /tools/agent; grep ' /tools/agent ' /proc/self/mountinfo";
    let script = [shell(look), says("ok")];
    let plan = plan(MODEL, 60);
    let agent = Installed::opencode(&path, plan.expected(), MODEL, WINDOW).unwrap();
    let same = str::to_owned;
    let (trial, seen) = run_with(agent, &plan, &same, &NEVER, &mut |n| script[n].clone());
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    // The worker sees the tested build, but not where it is installed.
    let [text] = results(&seen[1])[..] else {
        panic!("{seen:?}")
    };
    assert!(text.starts_with(BUILD), "{text}");
    assert!(text.contains("/modernflowbench-"), "{text}");
    assert!(!text.contains("ann-lee"), "{text}");
}

#[test]
#[ignore = "requires OpenCode 2.6.7, installed Rust and the dedicated Linux lab for trials"]
fn opencode_builds_and_tests_with_the_prepared_packages() {
    let root = toolchain();
    let (mut project, mut request) = (Fixture::load(), request());
    tests::portable(&mut project);
    request.expected.model_id = Some(model_id(MODEL).unwrap());
    request.expected.effort = Some("high".to_owned().try_into().unwrap());
    let plan = library(&root, archives(), project, request);
    let script = [
        shell("cargo build && cargo test && cargo clippy && echo all three"),
        shell("cargo add gamma"),
        calls(&[(
            "edit",
            json!({"path":"src/lib.rs","oldString":"    beta::double(n)\n",
                   "newString":"    beta::double(n + 1) - 2\n"}),
        )]),
        shell("cargo test && echo still"),
        says("ok"),
    ];
    let room = |limits| Limits {
        memory_bytes: 1536 << 20,
        project_bytes: 128 << 20,
        scratch_bytes: 128 << 20,
        tasks: 192,
        ..room(limits)
    };
    let (_, tools) = rust::library(&root, "units").unwrap();
    let (own, same) = ((agent(&plan), tools), str::to_owned);
    let (trial, seen, _) = run_on(own, &plan, room, &same, &NEVER, &mut |n| script[n].clone());
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    let edit = trial.edit().unwrap().patch();
    assert_eq!(edit.paths().collect::<Vec<_>>(), ["src/lib.rs"]);
    // Cargo names what nobody prepared at once.
    for (request, texts) in seen[1..].iter().zip([
        &["Compiling beta v2.0.0", "test outside ... ok", "all three"][..],
        &["the crate `gamma` could not be found", "Exit code: 101"],
        &["src/lib.rs"],
        &["test outside ... ok", "still"],
    ]) {
        let [text] = results(request)[..] else {
            panic!("{request}")
        };
        for expected in texts {
            assert!(text.contains(expected), "{expected}: {text}");
        }
    }
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_survives_calls_that_nobody_offered() {
    let remove = |path: &str| {
        let input = json!({"directory":path,"force":true});
        ("opencode_worktree_remove", input)
    };
    let script = [
        calls(&[
            ("bash", json!({"command":"echo ran"})),
            ("functions.read", json!({"path":"/work/README.md"})),
            ("webfetch", json!({"url":"http://127.0.0.1/"})),
            ("shell", json!("{\"command\":")),
            ("shell", json!({"cmd":"ls"})),
        ]),
        calls(&[remove("/work"), remove("/work/src"), remove("/tmp")]),
        shell("ls -d /work/src/rates.def /tmp"),
        says("ok"),
    ];
    let plan = plan(MODEL, 60);
    let same = str::to_owned;
    let reply = &mut |n: usize| script[n].clone();
    let (trial, seen, activity) = record(agent(&plan), &plan, &same, &NEVER, reply);
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(seen.len(), 4);
    // Only one of the first five did anything. No rule knows the next three.
    let commands = activity.commands().unwrap().iter();
    let ran: Vec<_> = commands
        .map(|c| (c.programs[0].as_deref(), c.status))
        .collect();
    let refused = (None, Status::Failed);
    let (echo, ls) = ((Some("echo"), Status::Passed), (Some("ls"), Status::Passed));
    assert_eq!(ran, [echo, refused, refused, refused, ls]);
    // OpenCode repairs one name, cleans another and reports the rest.
    let names = names(&seen[1]);
    assert_eq!(
        names,
        ["bash", "functions_read", "webfetch", "shell", "shell"]
    );
    let texts = results(&seen[1]);
    assert!(texts[0].ends_with("\nran\n"), "{texts:?}");
    for text in &texts[1..] {
        assert!(text.starts_with("{\"error\":"), "{text}");
    }
    let texts = results(&seen[2]);
    assert_eq!(texts.len(), 3);
    for text in texts {
        assert!(
            text.contains("it is not a worktree of this project"),
            "{text}"
        );
    }
    assert_eq!(results(&seen[3]), ["/tmp\n/work/src/rates.def\n"]);
}

/// A check is repeated only if it runs in the same folder. OpenCode takes that
/// from more fields than it says, and its events do not tell which one it was.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_repairs_arguments_like_the_relay() {
    let text = |given: Value| json!(json!(given.to_string()).to_string());
    let forms = [
        ("shell", json!({"command":"pwd"})),
        ("shell", json!({"command":"pwd","cwd":"src"})),
        ("bash", json!({"command":"pwd","workdir":"/work/src"})),
        ("Bash", json!({"command":"pwd","cwd":"/work/src/"})),
        ("shell", json!({"command":"pwd","cwd":"src","workdir":""})),
        ("shell", json!({"command":"pwd","cwd":"src","workdir":null})),
        ("shell", text(json!({"command":"pwd","workdir":"src"}))),
        ("shell", text(json!({"command":"pwd","cwd":"src"}))),
    ];
    let mut script: Vec<_> = forms.iter().map(|form| calls(from_ref(form))).collect();
    script.push(says("ok"));
    let plan = plan(MODEL, 60);
    let same = str::to_owned;
    let reply = &mut |n: usize| script[n].clone();
    let (trial, seen, activity) = record(agent(&plan), &plan, &same, &NEVER, reply);
    assert_eq!(trial.report().end, End::Collected);
    let folder = |request| results(request)[0].lines().last().unwrap().to_owned();
    let folders: Vec<_> = seen[1..].iter().map(folder).collect();
    let (root, src) = ("/work", "/work/src");
    assert_eq!(folders, [root, src, src, src, root, root, src, root]);
    let commands = activity.commands().unwrap();
    let invocations: Vec<_> = commands.iter().map(|c| c.invocation).collect();
    assert_eq!(invocations, [1, 2, 2, 2, 1, 1, 2, 1]);
    assert!(commands.iter().all(|c| c.status == Status::Passed));
}

/// Holds a connection to the relay for two seconds without a request.
const IDLE: &str = r#"python3 -c '
import socket, time
for line in open("/proc/net/tcp").readlines()[1:]:
    place, state = line.split()[1], line.split()[3]
    if state == "0A":
        held = socket.create_connection(("127.0.0.1", int(place.split(":")[1], 16)))
        print("held", flush=True)
time.sleep(2)' &
sleep 0.5"#;

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_leaves_background_work_behind() {
    // The first holds the output of OpenCode's shell. The last moves to the
    // background after its limit, and OpenCode waits for it.
    let late = json!({"command":"sleep 1; echo late","timeout":200});
    let script = [
        shell("sleep 50 & echo started"),
        shell(IDLE),
        calls(&[("shell", late)]),
        says("waiting"),
        says("done"),
    ];
    let plan = plan(MODEL, 40);
    let (trial, seen) = run(&plan, &NEVER, &mut |n| script[n].clone());
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(report.answer.as_deref(), Some("done"));
    assert_eq!(seen.len(), 5);
    assert_eq!(results(&seen[1]), ["started\n"]);
    assert!(results(&seen[2])[0].starts_with("held\n"));
    assert!(results(&seen[3])[0].starts_with("Command moved to the background"));
    let last = seen[4]["messages"].as_array().unwrap().last().unwrap();
    assert!(last["content"].as_str().unwrap().contains("late"), "{last}");
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_answers_although_a_process_stays_connected() {
    // It connects during the last call and never sends anything. OpenCode ends
    // a process together with its shell, unless that is on its own.
    let hold = IDLE
        .replace("python3", "setsid python3")
        .replace("for line", "time.sleep(1)\nfor line")
        .replace("sleep(2)' &", "sleep(50)' >/dev/null 2>&1 &");
    // The relay's own second would be hard to tell from a busy computer.
    let patient = |relay: &str| {
        let long = relay.replace("\ngrace = 1 ", "\ngrace = 30 ");
        assert_ne!(long, relay);
        long
    };
    let mut replied = Instant::now();
    let plan = plan(MODEL, 60);
    let (trial, seen) = run_with(agent(&plan), &plan, &patient, &NEVER, &mut |n| {
        if n == 0 {
            return shell(&hold);
        }
        sleep(Duration::from_secs(3));
        replied = Instant::now();
        says("done")
    });
    let after = replied.elapsed();
    let report = trial.report();
    eprintln!("ended {after:?} after the last reply");
    assert!(after < Duration::from_secs(20), "{after:?}");
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(report.answer.as_deref(), Some("done"));
    assert_eq!(seen.len(), 2);
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_ends_during_an_open_call() {
    let plan = plan(MODEL, 60);
    for (signal, code) in [("KILL", 137), ("TERM", 143), ("INT", 130)] {
        let command = format!("(sleep 1; pkill -{signal} -f ^/tools/agent) >/dev/null 2>&1 &");
        let (trial, seen) = run(&plan, &NEVER, &mut |n| {
            if n == 0 {
                return shell(&command);
            }
            sleep(Duration::from_secs(3));
            says("nobody reads this")
        });
        let report = trial.report();
        let end = (report.end, report.exit_code);
        assert_eq!(end, (End::Interrupted, Some(code)), "{report:?}");
        assert_eq!(report.detail.as_deref(), Some("ended by a signal"));
        assert!(report.answer.is_none() && trial.edit().is_none());
        assert_eq!(seen.len(), 2);
    }
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_stops_at_the_deadline_or_when_cancelled() {
    for (seconds, end) in [(4, End::Timeout), (60, End::Cancelled)] {
        let cancel = AtomicBool::new(false);
        let plan = plan(MODEL, seconds);
        let (trial, seen) = run(&plan, &cancel, &mut |n| {
            if n == 0 {
                return shell("echo note >> README.md");
            }
            if end == End::Cancelled {
                cancel.store(true, Ordering::Relaxed);
            } else {
                sleep(Duration::from_secs(5));
            }
            says("too late")
        });
        let report = trial.report();
        assert_eq!(report.end, end, "{report:?}");
        assert!(report.answer.is_none() && trial.edit().is_none());
        assert_eq!(seen.len(), 2);
    }
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_asks_again_after_a_reply_that_it_cannot_use() {
    // The end of the failed step is the last event.
    let odd = json!({"message":{"role":"assistant","content":"part"},"finish_reason":"odd"});
    for first in [odd, says("")] {
        let plan = plan(MODEL, 60);
        let script = [first, says("done")];
        let (trial, seen) = run(&plan, &NEVER, &mut |n| script[n].clone());
        let report = trial.report();
        assert_eq!(report.end, End::Collected, "{report:?}");
        assert_eq!(report.answer.as_deref(), Some("done"));
        assert_eq!(seen.len(), 2);
    }
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_gives_up_after_replies_without_an_answer() {
    let cut = json!({"message":{"role":"assistant","content":"cut"},"finish_reason":"length"});
    for reply in [says(""), cut] {
        let plan = plan(MODEL, 60);
        let (trial, seen) = run(&plan, &NEVER, &mut |_| reply.clone());
        let report = trial.report();
        let end = (report.end, report.exit_code);
        assert_eq!(end, (End::Exited, Some(1)), "{report:?}");
        assert_eq!(seen.len(), 3);
    }
}

/// Without a fixed title OpenCode asks for one, and that call starts first. The
/// relay takes one connection at a time, so here the title waits until the
/// answer has arrived, or until OpenCode is gone. The coordinator does not
/// approve it, so a copy of the main request takes its place. The files show
/// what the relay had of it.
const TITLE: &str = r#"
class Held(Provider):
    title = main = None

    def get_request(self):
        if self.title is None:
            self.title = super().get_request()
        return super().get_request()

    def busy(self):
        return bool(self.title) or super().busy()

    def service_actions(self):
        if self.title and (ended() if LATE else self.main):
            (peer, address), self.reading, self.title = self.title, True, ()
            try:
                self.finish_request(peer, address)
            except Exception:
                self.handle_error(peer, address)
            peer.close()

    def copy(self, text):
        if self.main:
            open("/work/title", "w").write(text)
        self.main = self.main or text
        return self.main


server = Held(("#;

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_ends_while_it_still_asks_for_a_title() {
    let plan = plan(MODEL, 60);
    let prompt = plan.prompt(&plan.schedule()[0].task_id).unwrap();
    // Sent in full and passed on, sent in full but too late, and cut off.
    for (late, more) in [(false, 0), (true, 0), (true, 200_000)] {
        let change = |relay: &str| {
            let mut relay = relay.to_owned();
            for (from, to) in [
                ("*start[\"args\"]", "*start[\"args\"][:-2]"),
                (
                    "task[\"prompt\"].encode()",
                    "(task[\"prompt\"] + \" x\" * MORE).encode()",
                ),
                (
                    "input=kept[start:].decode(errors=errors)",
                    "input=server.copy(kept[start:].decode(errors=errors))",
                ),
                (
                    "    last(line(**fields))\n",
                    "    open(\"/work/left\", \"w\").write(fields.get(\"dropped\", \"\"))\n    last(line(**fields))\n",
                ),
                ("\nserver = Provider((", TITLE),
                ("LATE", if late { "True" } else { "False" }),
                ("MORE", &more.to_string()),
            ] {
                assert_eq!(relay.matches(from).count(), 1, "{from}");
                relay = relay.replace(from, to);
            }
            relay
        };
        let began = Instant::now();
        let (trial, seen) = run_with(agent(&plan), &plan, &change, &NEVER, &mut |n| {
            if n == 1 {
                // OpenCode does not wait for this.
                sleep(Duration::from_secs(2));
            }
            says(["done", "A title"][n])
        });
        let report = trial.report();
        assert_eq!(report.end, End::Collected, "{report:?}");
        assert_eq!(report.answer.as_deref(), Some("done"));
        assert_eq!(seen.len(), if late { 1 } else { 2 });
        assert!(began.elapsed() < Duration::from_secs(20));
        let files = trial.result().unwrap().files();
        let text = |path: &str| {
            let file = files.get(path)?;
            Some(String::from_utf8(file.bytes().to_vec()).unwrap())
        };
        // Only a complete request reaches the point where it could be sent.
        let (left, title) = (text("left").unwrap(), text("title"));
        println!("{late}, {more}: {} bytes left", left.len());
        assert_eq!(title.is_some(), more == 0);
        let title = title.unwrap_or(left.clone());
        assert!(title.contains(prompt.lines().next().unwrap()));
        assert!(!title.contains("\"tools\""));
        assert_eq!(serde_json::from_str::<Value>(&title).is_ok(), more == 0);
        assert_eq!(left.is_empty(), !late);
    }
}

/// OpenCode has nothing left to do then, not even in the background.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_ends_after_a_reply_without_the_call_it_stopped_for() {
    let none = |text: &str| {
        let mut reply = says(text);
        reply["finish_reason"] = json!("tool_calls");
        reply
    };
    let mut listed = none("That is all.");
    listed["message"]["tool_calls"] = json!([]);
    let edit = "echo 'UPTO(30, \"15\")' >> src/rates.def";
    let slow = json!({"command":format!("sleep 3; {edit}"),"timeout":1000});
    let edit = || shell(edit);
    let answered = (End::Collected, Some("That is all."));
    for (script, end) in [
        (vec![edit(), none("That is all.")], answered),
        (vec![edit(), listed], answered),
        (vec![edit(), none("")], (End::Protocol, None)),
        // It waits for its command, and the model hears of the result.
        (
            vec![
                calls(&[("shell", slow)]),
                none("Wait."),
                none("That is all."),
            ],
            answered,
        ),
    ] {
        let plan = plan(MODEL, 60);
        let (trial, seen) = run(&plan, &NEVER, &mut |n| script[n].clone());
        let report = trial.report();
        assert_eq!((report.end, report.answer.as_deref()), end, "{report:?}");
        assert_eq!(seen.len(), script.len());
        if end == answered {
            let edit = trial.edit().unwrap().patch();
            assert_eq!(edit.paths().collect::<Vec<_>>(), ["src/rates.def"]);
        }
    }
}

/// With a declared subscription for this program.
fn subscribed_plan() -> Locked {
    tests::plan(MODEL, |fixture, request| {
        tests::portable(fixture);
        let expected = request.expected.clone();
        *request = subscription_request();
        request.config.timeout_seconds = 60;
        let agent = program(&expected, MODEL);
        let terms = request.config.subscription.as_mut().unwrap();
        terms.settings_digest = agent.settings_digest().clone();
        terms.harness_build_digest = agent.build_digest().clone();
        request.expected = expected;
    })
}

/// The rehearsal of a trial with a live model. Another coordinator reads what
/// the provider reported, and nothing else, from the stored run.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_leaves_a_record_of_its_model_tokens_and_calls() {
    use crate::trial::tests::subscriptions::{accepted, next, pause, quota, signed_in, told};
    let plan = subscribed_plan();
    // Input, cached input, output and reasoning of each reply. The provider
    // has another name for its model, and refuses one call.
    let edit = "echo 'UPTO(30, \"15\")' >> src/rates.def";
    let script = [
        Some((shell(edit), [5210, 0, 84, 31])),
        None,
        Some((shell("tail -1 src/rates.def"), [5380, 5120, 40, 12])),
        Some((says("Parcels up to 30 kg cost 15."), [5460, 5376, 9, 0])),
    ];
    let reply = |choice: &Value, [input, cached, output, reasoning]: [u64; 4]| {
        json!({"id":"1","object":"chat.completion","created":1,"model":"deepseek-flash",
            "choices":[choice],
            "usage":{"prompt_tokens":input,"prompt_tokens_details":{"cached_tokens":cached},
                "prompt_cache_hit_tokens":cached,"prompt_cache_miss_tokens":input - cached,
                "completion_tokens":output,"total_tokens":input + output,
                "completion_tokens_details":{"reasoning_tokens":reasoning}}})
    };
    let scratch = Scratch::new();
    let dir = scratch.0.join("run");
    let (stamp, none) = (setup().stamp, Installation::default());
    let agent = agent(&plan);
    let limits = room(quota(&plan));
    let runner = Runner::create_installed(&dir, &plan, stamp, agent, none, limits).unwrap();
    let (mut runner, _ledger, broker, _) = signed_in(runner);
    let mut seen = Vec::new();
    let trial = next(&mut runner, &broker, |input| {
        seen.push(input.to_owned());
        match &script[seen.len() - 1] {
            Some((choice, tokens)) => {
                let (demand, _) = accepted(u8::try_from(seen.len()).unwrap());
                (demand, reply(choice, *tokens).to_string())
            }
            None => pause(),
        }
    });
    let report = trial.unwrap().report().clone();
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(seen.len(), script.len());
    assert_eq!(seen[1], seen[2], "OpenCode never hears of a refusal");
    drop(runner);

    let (agent, none) = (self::agent(&plan), Installation::default());
    let runner = Runner::open_installed(&dir, &plan, agent, none).unwrap();
    let receipts = runner.receipts().unwrap();
    assert_eq!(receipts.len(), 1);
    let trial = runner.trial(&receipts[0]).unwrap();
    assert_eq!(trial.report(), &report);
    let answer = report.answer.as_deref();
    assert_eq!(answer, Some("Parcels up to 30 kg cost 15."));
    let edit = trial.edit().unwrap().patch();
    assert_eq!(edit.paths().collect::<Vec<_>>(), ["src/rates.def"]);

    let provider = trial.provider().unwrap();
    let calls: Vec<_> = provider.calls.iter().map(told).collect();
    let refused = json!(vec!["not_applicable"; 5]);
    let expected = script.iter().map(|step| match step {
        Some((_, [a, b, c, d])) => json!(["deepseek-flash", a, b, c, d]),
        None => refused.clone(),
    });
    assert_eq!(calls, expected.collect::<Vec<_>>());
    let record = trial.objects().get(trial.attempt()).unwrap();
    let record: Value = serde_json::from_slice(record).unwrap();
    let total = |n: usize| script.iter().flatten().map(|(_, t)| t[n]).sum::<u64>();
    for (n, key) in ["input", "cached_input", "output", "reasoning"]
        .iter()
        .enumerate()
    {
        let sum = json!({"value":total(n),"reason":null});
        assert_eq!(record["usage"][format!("{key}_tokens")], sum, "{key}");
    }
    assert_eq!(record["observed"]["effort"], "high");
    assert!(record["observed"]["model_id"].is_null());
    let terms = plan.subscription().unwrap();
    let digest = &*terms.settings_digest;
    assert_eq!(record["observed_controls_digest"], digest);
    let build = provider.observed.harness_build_digest.value();
    assert_eq!(build, Some(&terms.harness_build_digest));
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_never_hears_of_a_reply_that_broke_off() {
    use crate::broker::{Call, Outcome, Provider};
    use crate::trial::tests::subscriptions::{principal, quota, signed_in};
    use modernflowbench_core::suite::CallOutcome::{Accepted, Broken};
    struct Breaking(Vec<Option<Value>>, Vec<String>);
    impl Provider for Breaking {
        fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
            self.1.push(input.into());
            match &self.0[self.1.len() - 1] {
                Some(choice) => Outcome::Accepted {
                    provider_key: call.operation(),
                    units: None,
                    reply: json!({"choices":[choice]}).to_string(),
                },
                None => Outcome::Broken {
                    retry_at_boot_ms: None,
                },
            }
        }
    }
    let plan = subscribed_plan();
    let (stamp, none) = (setup().stamp, Installation::default());
    let (scratch, agent) = (Scratch::new(), agent(&plan));
    let dir = scratch.0.join("run");
    let limits = room(quota(&plan));
    let runner = Runner::create_installed(&dir, &plan, stamp, agent, none, limits).unwrap();
    let (mut runner, _ledger, broker, _) = signed_in(runner);
    let edit = shell("echo 'UPTO(30, \"15\")' >> src/rates.def");
    let script = vec![Some(edit), None, None, Some(says("Done."))];
    let mut provider = Breaking(script, vec![]);
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner
        .run_subscription(turn, &broker, principal(), &mut provider, &NEVER, |_| ())
        .unwrap();
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(report.answer.as_deref(), Some("Done."));
    let edit = trial.edit().unwrap().patch();
    assert_eq!(edit.paths().collect::<Vec<_>>(), ["src/rates.def"]);
    let calls = trial.provider().unwrap().calls.iter();
    let outcomes: Vec<_> = calls.map(|call| call.outcome).collect();
    assert_eq!(outcomes, [Accepted, Broken, Broken, Accepted]);
    let seen = provider.1;
    assert_eq!(seen.len(), 4);
    assert!(seen[1] == seen[2] && seen[2] == seen[3] && seen[0] != seen[1]);
}

/// Capitals, a dot, a slash and a colon. OpenCode chooses the tools by the name
/// and has no effort of its own.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_asks_for_exactly_the_model_and_effort_of_the_plan() {
    let script = [shell("echo one"), says("ok")];
    for (name, effort) in [
        (MODEL, None),
        (MODEL, Some("low")),
        ("vendor/GPT-5.1", None),
        ("vendor/Name_2.1:free", Some("high")),
    ] {
        let plan = tests::plan(name, |fixture, request| {
            tests::portable(fixture);
            request.config.timeout_seconds = 60;
            request.expected.effort = effort.map(|level| level.to_owned().try_into().unwrap());
        });
        let agent = program(plan.expected(), name);
        let same = str::to_owned;
        let (trial, seen) = run_with(agent, &plan, &same, &NEVER, &mut |n| script[n].clone());
        let report = trial.report();
        assert_eq!(report.end, End::Collected, "{name}: {report:?}");
        assert_eq!(seen.len(), 2);
        for request in &seen {
            assert_eq!(request["model"], name);
            let sent = request.get("reasoning_effort").and_then(Value::as_str);
            assert_eq!(sent, effort);
        }
    }
}

/// Tests of the project that a file written by OpenCode decides.
const CHECK: &str = "PYTHONDONTWRITEBYTECODE=1 python3 -m unittest";

fn tests(body: &str) -> Value {
    let text = format!(
        "import time, unittest\n\nclass Rates(unittest.TestCase):\n    def test_rates(self):\n        {body}\n"
    );
    calls(&[(
        "write",
        json!({"path":"/work/test_rates.py","content":text}),
    )])
}

/// Long enough for a look at the files during every call.
fn slowly(script: &[Value], n: usize) -> Value {
    sleep(Duration::from_millis(300));
    script[n].clone()
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_shows_where_its_time_goes() {
    let script = [
        calls(&[
            ("read", json!({"path":"/work/src/rates.def"})),
            ("glob", json!({"pattern":"**/*.def"})),
        ]),
        tests("time.sleep(0.4); self.fail()"),
        shell(CHECK),
        tests("time.sleep(0.4)"),
        shell(CHECK),
        shell(CHECK),
        says("ok"),
    ];
    let plan = plan(MODEL, 60);
    let same = str::to_owned;
    let reply = &mut |n| slowly(&script, n);
    let (trial, _, activity) = record(agent(&plan), &plan, &same, &NEVER, reply);
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    let groups: Vec<_> = activity
        .commands()
        .unwrap()
        .iter()
        .map(|c| c.group)
        .collect();
    let summary = activity.summary();
    let (split, checks) = (summary.split.get().unwrap(), summary.checks.get().unwrap());
    println!("{}", json!(summary));
    assert_eq!(groups.len(), 7);
    assert_eq!((checks.passed, checks.failed), (2, 1));
    assert_eq!((checks.unfinished, checks.unknown_outcome), (0, 0));
    assert!((1200..6000).contains(&split.checks_ms), "{split:?}");
    assert!((2100..4000).contains(&split.model_ms), "{split:?}");
    assert!((1..3000).contains(&split.other_tools_ms), "{split:?}");
    assert_eq!((split.unknown_ms, split.mixed_ms), (0, 0));
    // The third run had nothing new to find.
    assert_eq!(checks.repeats.get().unwrap().count, 1);
    assert_eq!(json!(checks.final_version)["value"], "passed");
    // Between a reply and the next request, almost all of the time has a name.
    let between = *summary.between_calls_ms.get().unwrap();
    let named = split.checks_ms + split.other_tools_ms;
    assert!(
        named <= between && between - named < 1500,
        "{between} {split:?}"
    );
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_shows_a_check_that_moved_to_the_background() {
    let late = json!({"command":CHECK,"timeout":200});
    let script = [
        // These words mean nothing. OpenCode writes them about a killed command.
        tests("time.sleep(1.5); print('\\n\\nCommand was killed', end='', flush=True)"),
        calls(&[("shell", late)]),
        says("waiting"),
        says("ok"),
    ];
    let plan = plan(MODEL, 60);
    let same = str::to_owned;
    let reply = &mut |n| slowly(&script, n);
    let (trial, _, activity) = record(agent(&plan), &plan, &same, &NEVER, reply);
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    let summary = activity.summary();
    println!("{}", json!(summary));
    let checks = summary.checks.get().unwrap();
    assert_eq!(activity.missing_end_from_ms(), None);
    if !kernel_tells() {
        assert_eq!((checks.passed, checks.failed), (0, 0));
        return;
    }
    assert_eq!((checks.passed, checks.failed, checks.unfinished), (1, 0, 0));
    assert!((1500..5000).contains(&summary.split.get().unwrap().checks_ms));
    assert_eq!(json!(checks.final_version)["value"], "passed");
}

/// A check in the background that ends while the model thinks. Returns how many
/// passed, failed and came to no result, and what the model was told.
fn in_background(first: &[Value], call: &Value) -> ([u64; 3], String) {
    let mut script = first.to_vec();
    script.extend([
        calls(&[("shell", call.clone())]),
        says("waiting"),
        says("ok"),
    ]);
    let plan = plan(MODEL, 60);
    let same = str::to_owned;
    let last = script.len() - 1;
    let reply = &mut |n: usize| {
        // Long enough for the check, so that it never overlaps the next request.
        let long = if n == last - 1 { 5000 } else { 300 };
        sleep(Duration::from_millis(long));
        script[n.min(last)].clone()
    };
    let (_, requests, activity) = record(agent(&plan), &plan, &same, &NEVER, reply);
    let summary = activity.summary();
    println!("{}", json!(summary));
    let checks = summary.checks.get().unwrap();
    if checks.passed == 0 {
        assert!(checks.final_version.get().is_err() || checks.failed > 0);
    }
    let counts = [checks.passed, checks.failed, checks.unfinished].map(|n| n as u64);
    (counts, json!(requests).to_string())
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_never_passes_a_check_whose_daemon_stopped() {
    let body = "time.sleep(1); import subprocess; subprocess.run(['/usr/bin/pkill','-KILL','-x','opencode-pty']); time.sleep(1); self.fail()";
    let (counts, told) = in_background(&[tests(body)], &json!({"command":CHECK,"timeout":200}));
    // It says nothing about the outcome, but the kernel does.
    assert!(told.contains("Command was killed: the process daemon stopped"));
    assert_eq!(counts, [0, u64::from(kernel_tells()), 0]);
}

/// OpenCode then starts the check itself, and its message does not tell that a
/// signal ended it.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_never_passes_a_check_that_ran_without_its_daemon() {
    let block = r#"p=$(pgrep -x opencode-pty)
d=$(tr '\0' '\n' < /proc/$p/cmdline | grep -A1 -x -e --runtime-dir | tail -1)
[ -d "$d" ] && kill -9 $p && mv "$d" "$d.old" && touch "$d""#;
    let body = "import os; time.sleep(1); os.kill(os.getpid(), 34)";
    let first = [tests(body), shell(block)];
    let (counts, told) = in_background(&first, &json!({"command":CHECK,"timeout":200}));
    assert!(told.contains("background-result"));
    assert_eq!(counts, [0, 0, u64::from(kernel_tells())]);
}

/// It sends a signal at the limit, and the kernel only knows the answer to it.
#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_never_passes_a_check_that_it_stopped() {
    let body =
        "import os, signal; signal.signal(signal.SIGTERM, lambda *_: os._exit(0)); time.sleep(30)";
    let limited = json!({"command":CHECK,"background":true,"timeout":1500});
    let (counts, told) = in_background(&[tests(body)], &limited);
    assert!(told.contains("Command timed out after 1.5 seconds"));
    assert_eq!(counts, [0, 0, 0]);
}

#[test]
#[ignore = "requires OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn opencode_shows_a_check_that_the_deadline_cut_off() {
    let script = [tests("time.sleep(60)"), shell(CHECK)];
    let plan = plan(MODEL, 8);
    let same = str::to_owned;
    let reply = &mut |n| slowly(&script, n);
    let (trial, _, activity) = record(agent(&plan), &plan, &same, &NEVER, reply);
    let report = trial.report();
    assert_eq!(report.end, End::Timeout, "{report:?}");
    let summary = activity.summary();
    println!("{}", json!(summary));
    let checks = summary.checks.get().unwrap();
    assert_eq!((checks.passed, checks.failed, checks.unfinished), (0, 0, 1));
    assert!(summary.split.get().unwrap().checks_ms > 2000);
    assert_eq!(checks.final_version.get().unwrap_err(), Reason::Unfinished);
}
