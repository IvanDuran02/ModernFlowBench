//! Every rule of the sender with a script in place of curl. The real curl runs
//! against a fake provider in `lab`.
use super::*;
use crate::broker::{Id, Left, tests::Scratch};
use rustix::process::{Resource, getrlimit};
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpListener,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod go;
mod reply;

const HOUR: Left = Left {
    send: Duration::from_secs(3600),
    reply: Duration::from_secs(3600),
};

/// curl's own time for connecting, unless a test is about that.
const BRIEF: Duration = Duration::from_millis(100);

/// In two parts, so that no file of this test contains it.
pub(super) fn planted() -> String {
    ["oc_sk_planted", "0123456789abcdef"].join("_")
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/remote/tests/curl.py")
}

fn sender(curl: &Path) -> Sender {
    let key = Key::new(&planted()).unwrap();
    Sender::with(curl, super::curl::GO, key).unwrap()
}

fn chat(body: &str) -> Ask<'_> {
    let session = Id::of(b"attempt");
    Ask::Chat { session, body }
}

fn send(todo: &Value) -> Sent {
    sender(&script()).send(&chat(&todo.to_string()), &mut || Some(HOUR))
}

fn reply(sent: Sent) -> Value {
    let Sent::Reply { body, .. } = sent else {
        panic!("{sent:?}")
    };
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn remote_config_is_complete_and_hides_the_key() {
    let left = Left {
        send: Duration::from_millis(14_250),
        reply: Duration::from_millis(300_500),
    };
    let body = "{\"text\":\"a \\\"quote\\\", \\\\n, \u{e9}\",\n\r\t\"x\":\"@/etc/passwd\"}";
    let seen = reply(sender(&script()).send(&chat(body), &mut || Some(left)));
    assert_eq!(seen["arguments"], json!(["--disable", "--config", "-"]));
    // The interpreter of the script adds this one.
    let environment = seen["environment"].as_array().unwrap();
    assert!(environment.iter().all(|name| name == "LC_CTYPE"));
    assert_eq!(seen["found"], json!([]));
    assert_eq!(seen["limits"], json!(["0", "0"]));
    assert_eq!(seen["memory_in_crashes"], 0);
    assert_eq!(seen["ends_with_us"], 9);
    assert_eq!(seen["own_group"], true);
    assert_eq!(seen["body"], body);
    let session = Id::of(b"attempt").hex();
    let version = env!("CARGO_PKG_VERSION");
    let expected = format!(
        r#"silent
proto = "=https"
http1.1
tlsv1.2
noproxy = "*"
globoff
no-buffer
keepalive-time = 3
user-agent = "modernflowbench/{version}"
header = "Expect:"
write-out = "%{{stderr}}mfb-1 %{{http_code}} %{{size_request}} %{{time_appconnect}} %header{{retry-after}}\n"
header = "Content-Type: application/json"
header = "x-opencode-session: ses_{session}"
max-filesize = 67108864
header = "Authorization: Bearer <key>"
connect-timeout = 14.250
max-time = 301.500
url = "https://opencode.ai/inference/go/openai/v1/chat/completions"
"#
    );
    let config: Vec<_> = seen["config"].as_array().unwrap().iter().collect();
    let expected: Vec<_> = expected.split_inclusive('\n').collect();
    assert_eq!(config, expected);

    let seen = reply(sender(&script()).send(&Ask::Usage, &mut || Some(HOUR)));
    assert_eq!(seen["body"], Value::Null);
    let config = seen["config"].as_array().unwrap();
    assert!(
        !config
            .iter()
            .any(|line| line.as_str().unwrap().contains("ses_"))
    );
    assert_eq!(config[config.len() - 5], "max-filesize = 524288\n");
    assert_eq!(config[config.len() - 3], "connect-timeout = 15.000\n");
    assert_eq!(
        config[config.len() - 1],
        "url = \"https://opencode.ai/inference/go/v1/usage\"\n"
    );
}

#[test]
fn remote_unsent_needs_every_sign() {
    let secured = "0.000900";
    let unsecured = "0.000000";
    for code in [6, 7, 28, 35, 60] {
        for (sent, time, proof) in [
            (0, unsecured, true),
            // Reported by the real curl for a connection that broke later.
            (0, secured, false),
            (1, unsecured, false),
            (300, secured, false),
        ] {
            let report = format!("mfb-1 000 {sent} {time} \n");
            let reason = Reason::Curl(Some(code));
            let expected = if proof {
                Sent::Unsent(reason)
            } else {
                Sent::Unknown(reason)
            };
            assert_eq!(send(&json!({"exit":code,"report":report})), expected);
        }
    }
    let report = format!("mfb-1 000 0 {unsecured} \n");
    for code in [1, 2, 16, 18, 23, 52, 55, 56, 92] {
        assert_eq!(
            send(&json!({"exit":code,"report":report})),
            Sent::Unknown(Reason::Curl(Some(code)))
        );
    }
    assert_eq!(
        send(&json!({"exit":63,"report":report})),
        Sent::Unknown(Reason::TooLarge)
    );
    // Without a readable report nothing is certain.
    for report in [
        "",
        "mfb-1 000 0 0.000000",
        "mfb-1 000 0 0.000000 \nmore\n",
        "Warning\nmfb-1 000 0 0.000000 \n",
        "mfb-1 000 0  \n",
        "mfb-1 000 0 0.0.0 \n",
        "mfb-1 000 -1 0.000000 \n",
        "mfb-2 000 0 0.000000 \n",
    ] {
        assert_eq!(
            send(&json!({"exit":7,"report":report})),
            Sent::Unknown(Reason::Report),
            "{report:?}"
        );
    }
    for signal in [9, 11] {
        assert_eq!(
            send(&json!({"signal":signal})),
            Sent::Unknown(Reason::Report)
        );
    }
}

#[test]
fn remote_reply_is_complete_and_never_contains_the_key() {
    for (line, status, retry_after) in [
        ("200 300 0.001 ", 200, None),
        ("429 300 0.001 120", 429, Some(120)),
        ("429 300 0.001 0", 429, Some(0)),
        ("429 300 0.001 99999999999", 429, None),
        ("503 300 0.001 Wed, 30 Dec 2026 10:00:00 GMT", 503, None),
        ("307 300 0.001 -1", 307, None),
        ("599 300 0.001 1.5", 599, None),
        // Not UTF-8, and longer than any number.
        ("429 300 0.001 \u{ff}", 429, None),
        (&format!("429 300 0.001 {}", "9".repeat(100_000)), 429, None),
    ] {
        let sent = send(&json!({"size":3,"report":format!("mfb-1 {line}\n")}));
        let body = b"xxx".to_vec();
        assert_eq!(
            sent,
            Sent::Reply {
                status,
                retry_after,
                body
            }
        );
    }
    for status in ["000", "100", "600"] {
        let report = format!("mfb-1 {status} 300 0.001 \n");
        assert_eq!(
            send(&json!({"report":report})),
            Sent::Unknown(Reason::Curl(Some(0)))
        );
    }
    let Sent::Reply { body, .. } = send(&json!({"size":MAX_STREAM})) else {
        panic!("largest reply")
    };
    assert_eq!(body.len(), MAX_STREAM);
    assert_eq!(
        send(&json!({"size":MAX_STREAM + 1})),
        Sent::Unknown(Reason::TooLarge)
    );
    assert_eq!(
        send(&json!({"report":"x".repeat(200_000)})),
        Sent::Unknown(Reason::Report)
    );
    assert_eq!(send(&json!({"echo":1})), Sent::Unknown(Reason::Key));
}

#[test]
fn remote_stops_when_nobody_waits() {
    let dir = Scratch::new();
    let mut sender = sender(&script());
    // Before curl has the address, nothing can have left.
    let none = Duration::ZERO;
    let brief = Duration::from_micros(999);
    for left in [
        None,
        Some(Left { send: none, ..HOUR }),
        Some(Left {
            send: brief,
            ..HOUR
        }),
        Some(Left {
            reply: none,
            ..HOUR
        }),
    ] {
        let mark = dir.0.join("never");
        let body = json!({"mark":mark}).to_string();
        assert_eq!(
            sender.send(&chat(&body), &mut || left),
            Sent::Unsent(Reason::Stopped)
        );
        assert!(!mark.exists());
    }
    // A program that stops reading does not hold up the end. It never gets the
    // address, even if there is room for it.
    let began = Instant::now();
    for size in [30_000, MAX_BODY] {
        let large = json!({"text":"x".repeat(size - 100)}).to_string();
        let stuck = Ask::Chat {
            session: Id([0xff; 32]),
            body: &large,
        };
        let start = Instant::now();
        let mut until = || (start.elapsed() < Duration::from_millis(500)).then_some(HOUR);
        assert_eq!(
            sender.send(&stuck, &mut until),
            Sent::Unsent(Reason::Stopped)
        );
    }
    // Afterwards the provider may already work on it.
    let mark = dir.0.join("sent");
    let body = json!({"mark":mark,"wait":20}).to_string();
    let mut until = || (!mark.exists()).then_some(HOUR);
    assert_eq!(
        sender.send(&chat(&body), &mut until),
        Sent::Unknown(Reason::Stopped)
    );
    // A reply that was already there still counts.
    let mark = dir.0.join("answered");
    let body = json!({"mark":mark}).to_string();
    let mut waiting = true;
    let mut last = || {
        if mark.exists() && std::mem::take(&mut waiting) {
            std::thread::sleep(Duration::from_millis(500));
            return Some(HOUR);
        }
        waiting.then_some(HOUR)
    };
    assert!(matches!(
        sender.send(&chat(&body), &mut last),
        Sent::Reply { status: 200, .. }
    ));
    // The time to send no longer matters then, only the time to wait.
    let mark = dir.0.join("late");
    let body = json!({"mark":mark,"wait":0.3}).to_string();
    let mut late = || {
        if mark.exists() {
            std::thread::sleep(BRIEF);
            return Some(Left { send: none, ..HOUR });
        }
        Some(Left {
            send: BRIEF,
            ..HOUR
        })
    };
    assert!(matches!(
        sender.send(&chat(&body), &mut late),
        Sent::Reply { status: 200, .. }
    ));
    assert!(began.elapsed() < Duration::from_secs(15));
}

/// One call, with the seconds from its start to the deadline and until nobody
/// waits any more.
fn past_the_deadline(todo: &Value, deadline: f64, end: f64) -> Sent {
    let dir = Scratch::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mark = dir.0.join("connected");
    let mut todo = todo.clone();
    todo["mark"] = json!(mark);
    if todo["port"] == json!(true) {
        todo["port"] = json!(listener.local_addr().unwrap().port());
    }
    let mut began = None;
    sender(&script()).send(&chat(&todo.to_string()), &mut || {
        if !mark.exists() {
            return Some(Left {
                send: BRIEF,
                ..HOUR
            });
        }
        let start = *began.get_or_insert_with(|| Instant::now() + BRIEF);
        let left = |end| {
            let end = start + Duration::from_secs_f64(end);
            end.checked_duration_since(Instant::now())
        };
        if left(end).is_none() {
            // Whatever ends now ends before the last look.
            std::thread::sleep(Duration::from_millis(300));
        }
        Some(Left {
            send: left(deadline).unwrap_or_default(),
            reply: left(end)?,
        })
    })
}

/// The deadline passes long before curl's own time for connecting ends. Only a
/// sleep does that, because curl's clock stands still then.
#[test]
fn remote_never_connects_after_a_sleep() {
    let dir = Scratch::new();
    let slept = |todo: Value, awake: u32| {
        let mark = dir.0.join(format!("{awake}"));
        let mut todo = todo;
        todo["mark"] = json!(mark);
        let mut asked = 0;
        let sent = sender(&script()).send(&chat(&todo.to_string()), &mut || {
            asked += u32::from(mark.exists());
            let send = if asked > awake {
                Duration::ZERO
            } else {
                HOUR.send
            };
            Some(Left { send, ..HOUR })
        });
        (sent, asked)
    };
    let stopped = Sent::Unknown(Reason::Slept);
    assert_eq!(slept(json!({"wait":30}), 0), (stopped, 1));
    // The reply has begun, so the request had already left.
    let (sent, _) = slept(json!({"early":"{","wait":1,"size":3}), 2);
    assert!(matches!(sent, Sent::Reply { body, .. } if body == b"{xxx"));
    // Until then it asks more often, to be faster than an answer.
    let (_, asked) = slept(json!({"wait":2}), 1_000_000);
    assert!(asked > 40, "{asked}");
}

#[test]
fn remote_late_needs_an_answer_after_the_deadline() {
    let stopped = || Sent::Unknown(Reason::Stopped);
    let broken = Sent::Unknown(Reason::Curl(Some(56)));
    let late = |text: &str| Sent::Late(text.into());
    let still = ": still here\n\n";
    let complete = Sent::Reply {
        status: 200,
        retry_after: None,
        body: vec![],
    };
    let cases = [
        // Silent, but it confirms every question of the kernel.
        (json!({"port":true,"wait":30}), 0.0, 6.5, late("")),
        (
            json!({"port":true,"early":"{","wait":30}),
            0.0,
            6.5,
            late("{"),
        ),
        (
            json!({"port":true,"pieces":30,"wait":30}),
            0.0,
            6.5,
            late(&still.repeat(30)),
        ),
        (
            json!({"port":true,"early":"<key>","wait":30}),
            0.0,
            6.5,
            Sent::Unknown(Reason::Key),
        ),
        // Alive for just as long, but not after the deadline.
        (json!({"port":true,"wait":30}), 3.0, 6.5, stopped()),
        // curl still runs in all of these.
        (json!({"port":true,"deaf":1,"wait":30}), 0.0, 6.5, stopped()),
        (
            json!({"port":true,"deaf":1,"unconfirmed":1,"wait":30}),
            0.0,
            6.5,
            stopped(),
        ),
        (
            json!({"port":true,"second":1,"wait":30}),
            0.0,
            6.5,
            stopped(),
        ),
        (json!({"wait":30}), 0.0, 6.5, stopped()),
        // It broke, after the proof as well.
        (json!({"port":true,"wait":6.5,"exit":56}), 0.0, 9.0, broken),
        (
            json!({"port":true,"wait":6.7,"exit":56}),
            0.0,
            6.5,
            stopped(),
        ),
        // A complete reply is always better.
        (json!({"port":true,"wait":6.0,"size":0}), 0.0, 9.0, complete),
    ];
    std::thread::scope(|threads| {
        for (todo, deadline, end, expected) in &cases {
            threads.spawn(move || {
                assert_eq!(
                    &past_the_deadline(todo, *deadline, *end),
                    expected,
                    "{todo}"
                );
            });
        }
    });
}

#[test]
fn remote_proof_is_repeated_and_fresh() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let proven = |looks: &[(u64, bool)], end| {
        let mut alive = alive::Alive::new(start);
        for (ms, good) in looks {
            alive.look(at(*ms), || *good);
        }
        alive.proven(at(end))
    };
    let twice = [(5_000, true), (5_100, true)];
    assert!(proven(&twice, 5_100));
    assert!(proven(&twice, 10_099));
    assert!(!proven(&twice, 10_100));
    assert!(!proven(&[(4_900, true), (5_000, true)], 5_100));
    assert!(!proven(&[(5_100, true)], 5_200));
    // The second look comes too soon and doesn't happen.
    assert!(!proven(&[(5_100, true), (5_199, true)], 5_200));
    assert!(!proven(
        &[(5_100, true), (5_200, false), (5_300, true)],
        5_300
    ));
    // An unanswered question at the end takes nothing back at once.
    assert!(proven(
        &[(5_100, true), (5_200, true), (5_300, false)],
        5_300
    ));
    assert!(!proven(&[], 60_000));
}

/// Lines of a real list, with short addresses.
#[test]
fn remote_connection_is_alive_only_with_every_sign() {
    let ours = ["77".to_owned()];
    let line = |state, sent, timer, unanswered, socket| {
        format!(
            "  4: 0100:C350 0100:20FB {state} {sent}:00000000 {timer} 00000000  1000        {unanswered} {socket} 2 000 22 4 1 10 -1\n"
        )
    };
    let good = line("01", "00000000", "02:0000003A", 0, 77);
    let other = line("0A", "00000000", "00:00000000", 0, 5);
    let title = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
    assert!(alive::healthy(&format!("{title}{other}{good}"), &ours));
    for bad in [
        String::new(),
        title.into(),
        other.clone(),
        line("08", "00000000", "02:0000003A", 0, 77),
        line("01", "001A48A6", "02:0000003A", 0, 77),
        line("01", "00000001", "01:00000026", 0, 77),
        line("01", "00000000", "00:00000000", 0, 77),
        line("01", "00000000", "02:0000003A", 1, 77),
        line("01", "00000000", "02:0000003A", 0, 777),
        format!("{good}{good}"),
    ] {
        assert!(!alive::healthy(&bad, &ours), "{bad}");
    }
    assert!(!alive::healthy(&good, &[]));
}

#[test]
fn remote_request_and_program_must_fit() {
    let mut sender = sender(&script());
    let large = |size: usize| format!("{{\"text\":\"x{}\"}}", "\\\\".repeat((size - 12) / 2));
    let seen = reply(sender.send(&chat(&large(MAX_BODY)), &mut || Some(HOUR)));
    assert_eq!(seen["body"], MAX_BODY);
    for body in [
        "",
        "@/etc/passwd",
        "[]",
        " {}",
        "{\0}",
        &large(MAX_BODY + 2),
    ] {
        assert_eq!(
            sender.send(&chat(body), &mut || Some(HOUR)),
            Sent::Unsent(Reason::Request)
        );
    }
    // It ended without reading all of its configuration.
    let ends = Ask::Chat {
        session: Id([0xee; 32]),
        body: &large(MAX_BODY),
    };
    assert_eq!(
        sender.send(&ends, &mut || Some(HOUR)),
        Sent::Unsent(Reason::Start)
    );

    let dir = Scratch::new();
    let link = dir.0.join("curl");
    symlink(script(), &link).unwrap();
    let mut linked = self::sender(&link);
    assert!(matches!(
        linked.send(&chat("{}"), &mut || Some(HOUR)),
        Sent::Reply { .. }
    ));
    fs::remove_file(&link).unwrap();
    symlink("/usr/bin/env", &link).unwrap();
    assert_eq!(
        linked.send(&chat("{}"), &mut || Some(HOUR)),
        Sent::Unsent(Reason::Tool)
    );
    let start = |path: &Path| Sender::with(path, curl::GO, Key::new(&planted()).unwrap()).err();
    assert_eq!(start(Path::new("/usr/bin/env")), Some(NotReady::Version));
    let tool = NotReady::Tool("curl".into());
    assert_eq!(start(&dir.0.join("missing")), Some(tool));
}

#[test]
fn remote_curl_must_be_new_enough() {
    let version = |number: &str, protocols: &str| {
        format!("curl {number} (x86_64)\nRelease-Date: x\nProtocols: {protocols}\n")
    };
    for (number, protocols, fits) in [
        ("8.24.0", "file http https", true),
        ("8.5.0", "https", true),
        ("8.4.0", "https", true),
        ("9.0.0", "https", true),
        ("8.3.0", "https", false),
        ("7.81.0", "https", false),
        ("8.24.0", "file http", false),
        ("8", "https", false),
        ("x.9.0", "https", false),
    ] {
        let text = version(number, protocols);
        assert_eq!(curl::usable(text.as_bytes()), fits, "{number} {protocols}");
    }
    assert!(!curl::usable(b""));
}

#[test]
fn remote_key_has_a_narrow_shape_and_never_reaches_a_crash_report() {
    for typed in ["oc_sk_1a2b3c", "12345678", &"k".repeat(512), "a-b._~+/=c"] {
        assert!(Key::new(typed).is_ok(), "{typed}");
    }
    let long = "k".repeat(513);
    for typed in [
        "",
        "1234567",
        &long,
        "with space",
        "quote\"key",
        "back\\slash",
        "line\nbreak",
        "kéy-long",
        " oc_sk_1a2b",
        "oc_sk_1a2b\r",
    ] {
        assert_eq!(Key::new(typed).err(), Some(NoKey::Shape), "{typed:?}");
    }
    let core = getrlimit(Resource::Core);
    assert_eq!((core.current, core.maximum), (Some(0), Some(0)));
    let filter = fs::read_to_string("/proc/self/coredump_filter").unwrap();
    assert_eq!(filter.trim(), "00000000");
    // The kernel refuses it.
    let missing = Path::new("/proc/self/missing/coredump_filter");
    assert_eq!(key::no_memory_in_crashes(missing), Err(NoKey::Memory));
}
