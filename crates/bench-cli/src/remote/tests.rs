//! Every rule of the sender with a script in place of curl. The real curl runs
//! against a fake provider in `lab`.
use super::*;
use crate::broker::{Id, Left, tests::Scratch};
use rustix::process::{Resource, getrlimit};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) mod connection;
mod go;
mod reply;

const HOUR: Left = Left {
    send: Duration::from_secs(3600),
    reply: Duration::from_secs(3600),
};

/// curl's own time for connecting, unless a test is about that.
const BRIEF: Duration = Duration::from_millis(100);

/// In two parts, so that no file of this test contains it.
pub(crate) fn planted() -> String {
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

/// Without the bytes that came, which only matter for the bill.
fn unknown(reason: Reason) -> Sent {
    Sent::Unknown(reason, vec![])
}

fn bare(sent: Sent) -> Sent {
    match sent {
        Sent::Unknown(reason, _) => unknown(reason),
        sent => sent,
    }
}

fn all(todo: &Value) -> Sent {
    sender(&script()).send(&chat(&todo.to_string()), &mut || Some(HOUR))
}

fn send(todo: &Value) -> Sent {
    bare(all(todo))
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
header = "Accept: */*"
max-filesize = 67108864
header = "Authorization: Bearer <key>"
connect-timeout = 14.230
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
                unknown(reason)
            };
            assert_eq!(send(&json!({"exit":code,"report":report})), expected);
        }
    }
    let report = format!("mfb-1 000 0 {unsecured} \n");
    // It gave up connecting early, because the time of the attempt was over.
    for (seconds, code, reason) in [
        (14, 28, Reason::NoTime),
        (14, 7, Reason::Curl(Some(7))),
        (16, 28, Reason::Curl(Some(28))),
    ] {
        let send = Duration::from_secs(seconds);
        let todo = json!({"exit":code,"report":report}).to_string();
        let sent = sender(&script()).send(&chat(&todo), &mut || Some(Left { send, ..HOUR }));
        assert_eq!(sent, Sent::Unsent(reason), "{seconds} {code}");
    }
    for code in [1, 2, 16, 18, 23, 52, 55, 56, 92] {
        assert_eq!(
            send(&json!({"exit":code,"report":report})),
            unknown(Reason::Curl(Some(code)))
        );
    }
    assert_eq!(
        send(&json!({"exit":63,"report":report})),
        unknown(Reason::TooLarge)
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
            unknown(Reason::Report),
            "{report:?}"
        );
    }
    for signal in [9, 11] {
        assert_eq!(send(&json!({"signal":signal})), unknown(Reason::Report));
    }
}

#[test]
fn remote_reply_that_broke_off_still_shows_what_came() {
    let report = "mfb-1 200 300 0.001 \n";
    for (code, reason) in [
        (18, Reason::Curl(Some(18))),
        (56, Reason::Curl(Some(56))),
        (63, Reason::TooLarge),
    ] {
        let sent = all(&json!({"exit":code,"report":report,"answer":"data: 1"}));
        assert_eq!(sent, Sent::Unknown(reason, b"data: 1".to_vec()));
    }
    let sent = all(&json!({"signal":9,"answer":"data: 1"}));
    assert_eq!(sent, Sent::Unknown(Reason::Report, b"data: 1".to_vec()));
    let sent = all(&json!({"echo":1}));
    assert!(matches!(sent, Sent::Unknown(Reason::Key, body) if !body.is_empty()));
    // Also if nobody waits for the rest.
    let dir = Scratch::new();
    let mark = dir.0.join("sent");
    let body = json!({"early":"data: 1","mark":mark,"wait":20}).to_string();
    let mut until = || (!mark.exists()).then_some(HOUR);
    let sent = sender(&script()).send(&chat(&body), &mut until);
    assert_eq!(sent, Sent::Unknown(Reason::Stopped, b"data: 1".to_vec()));
}

/// The time left, if the deadline comes `send` ms after this file and nobody
/// waits any more after `reply` ms.
fn until(mark: &Path, send: u64, reply: u64) -> Option<Left> {
    let file = fs::metadata(mark).ok();
    let since = file.map(|file| file.modified().unwrap().elapsed().unwrap());
    let left = |ms| Duration::from_millis(ms).saturating_sub(since.unwrap_or_default());
    let (send, reply) = (left(send), left(reply));
    (!reply.is_zero()).then_some(Left { send, reply })
}

#[test]
fn remote_reply_that_comes_too_late_shows_when_its_parts_came() {
    let dir = Scratch::new();
    let mark = dir.0.join("sent");
    let todo = json!({"early":"a","mark":mark,"pieces":[[1.0, "bc"]],"wait":20});
    // The deadline passes a moment after the first part.
    let mut left = || until(&mark, 300, 2_500);
    let sent = sender(&script()).send(&chat(&todo.to_string()), &mut left);
    let Sent::Late { body, came } = sent else {
        panic!("{sent:?}")
    };
    assert_eq!(body, b"abc");
    let [(first, 1), (second, 3)] = came[..] else {
        panic!("{came:?}")
    };
    assert!((-2_500..0).contains(&first) && (700..2_500).contains(&second));

    // If nothing more comes, it is just as late, and no broken reply.
    let mark = dir.0.join("silent");
    let todo = json!({"early":"a","mark":mark,"wait":20});
    let mut left = || until(&mark, 300, 600);
    let sent = sender(&script()).send(&chat(&todo.to_string()), &mut left);
    assert!(
        matches!(&sent, Sent::Late { body, came } if body == b"a" && matches!(came[..], [(-600..0, 1)])),
        "{sent:?}"
    );
}

#[test]
fn remote_part_that_comes_before_we_see_the_deadline_is_still_late() {
    let dir = Scratch::new();
    let [mark, came] = ["sent", "came"].map(|name| dir.0.join(name));
    let todo = json!({"mark":mark,"pieces":[[1.5, "a", came]],"wait":20});
    let mut left = || {
        let left = until(&mark, 1_000, 3_000);
        // This look is so slow that the deadline passes and the part comes.
        while mark.exists() && !came.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        left
    };
    let sent = sender(&script()).send(&chat(&todo.to_string()), &mut left);
    let Sent::Late { came, .. } = sent else {
        panic!("{sent:?}")
    };
    assert!(
        matches!(came[..], [(500..2_000, 1)]),
        "after the deadline: {came:?}"
    );
}

#[test]
fn remote_connection_that_breaks_after_the_deadline_is_not_only_late() {
    let dir = Scratch::new();
    let mark = dir.0.join("sent");
    // Enough of a proof, if the connection had not broken then.
    let pieces = json!([[2.4, "b"], [0.2, "c"]]);
    let todo = json!({"early":"a","mark":mark,"pieces":pieces,"answer":"","exit":56});
    let mut left = || until(&mark, 300, 6_000);
    let sent = sender(&script()).send(&chat(&todo.to_string()), &mut left);
    assert_eq!(sent, Sent::Unknown(Reason::Curl(Some(56)), b"abc".to_vec()));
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
            unknown(Reason::Curl(Some(0)))
        );
    }
    let Sent::Reply { body, .. } = send(&json!({"size":MAX_STREAM})) else {
        panic!("largest reply")
    };
    assert_eq!(body.len(), MAX_STREAM);
    let large = all(&json!({"size":MAX_STREAM + 1}));
    assert!(matches!(large, Sent::Unknown(Reason::TooLarge, body) if !body.is_empty()));
    assert_eq!(
        send(&json!({"report":"x".repeat(200_000)})),
        unknown(Reason::Report)
    );
    assert_eq!(send(&json!({"echo":1})), unknown(Reason::Key));
    // The usage page is much smaller.
    let dir = Scratch::new();
    for (size, fits) in [(MAX_REPLY, true), (MAX_REPLY + 1, false)] {
        let curl = dir.0.join(format!("curl-{size}"));
        symlink(script(), &curl).unwrap();
        match sender(&curl).send(&Ask::Usage, &mut || Some(HOUR)) {
            Sent::Reply { body, .. } => assert!(fits && body.len() == size),
            sent => assert!(!fits && bare(sent) == unknown(Reason::TooLarge)),
        }
    }
}

#[test]
fn remote_stops_when_nobody_waits() {
    let dir = Scratch::new();
    let mut sender = sender(&script());
    // Before curl has the address, nothing can have left. Only the deadline of
    // the attempt says that there was no time.
    let none = Duration::ZERO;
    let brief = Duration::from_micros(20_999);
    let (send, short, reply) = (
        Left { send: none, ..HOUR },
        Left {
            send: brief,
            ..HOUR
        },
        Left {
            reply: none,
            ..HOUR
        },
    );
    for (left, reason) in [
        (None, Reason::Stopped),
        (Some(send), Reason::NoTime),
        (Some(short), Reason::NoTime),
        (Some(reply), Reason::Stopped),
    ] {
        let mark = dir.0.join("never");
        let body = json!({"mark":mark}).to_string();
        assert_eq!(
            sender.send(&chat(&body), &mut || left),
            Sent::Unsent(reason)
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
        unknown(Reason::Stopped)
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
    let stopped = unknown(Reason::Slept);
    assert_eq!(slept(json!({"wait":30}), 0), (stopped, 1));
    // The reply has begun, so the request had already left.
    let (sent, _) = slept(json!({"early":"{","wait":1,"size":3}), 2);
    assert!(matches!(sent, Sent::Reply { body, .. } if body == b"{xxx"));
    // Until then it asks more often, to be faster than an answer.
    let (_, asked) = slept(json!({"wait":2}), 1_000_000);
    assert!(asked > 40, "{asked}");
}

#[test]
fn remote_request_and_program_must_fit() {
    let mut sender = sender(&script());
    let large = |size: usize| format!("{{\"text\":\"x{}\"}}", "\\\\".repeat((size - 12) / 2));
    let seen = reply(sender.send(&chat(&large(MAX_BODY)), &mut || Some(HOUR)));
    assert_eq!(seen["body"], MAX_BODY);
    // No line may start with the character that makes curl open a file.
    let files = format!("{{\"text\":\"{}\"}}", "@".repeat(MAX_BODY - 11));
    let seen = reply(sender.send(&chat(&files), &mut || Some(HOUR)));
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
