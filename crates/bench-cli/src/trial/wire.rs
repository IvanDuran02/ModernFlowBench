//! Private executable protocols. Scripts use v2 and installed agents use v3.
//! Each line from the worker is an untrusted JSON object.
use serde::{Deserialize, Deserializer, Serialize};

/// Longest line. A prompt of 64 KiB fits even if JSON escapes all of it.
pub(super) const MAX_FRAME: usize = 512 << 10;
pub(super) const MAX_REQUEST: usize = 2 << 20;
/// What is read of a queue: at least one more request and an answer.
pub(super) const MAX_QUEUED: usize = MAX_REQUEST + MAX_FRAME;
pub(super) const SCRIPT: u8 = 2;
pub(super) const INSTALLED: u8 = 3;

#[derive(Serialize)]
struct Task<'a> {
    version: u8,
    session: &'a str,
    model: Option<&'a str>,
    prompt: &'a str,
}

#[derive(Serialize)]
struct Reply<'a> {
    version: u8,
    session: &'a str,
    output: Output<'a>,
}
#[derive(Serialize)]
struct Output<'a> {
    id: u64,
    text: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    version: u8,
    session: String,
    #[serde(default, deserialize_with = "present")]
    infer: Option<Infer>,
    #[serde(default, deserialize_with = "present")]
    answer: Option<String>,
    #[serde(default, deserialize_with = "present")]
    error: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Infer {
    id: u64,
    input: String,
}

/// A field that is there has a value. `null` would be a second way to omit it.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message {
    /// The only thing that a worker may ask for.
    Infer {
        id: u64,
        input: String,
    },
    /// The worker is done. Nothing after this is read.
    Answer(String),
    TooLarge,
    BrokenExchange,
}

fn text(text: &str) -> bool {
    !text.is_empty() && !text.contains('\0')
}

fn line(frame: impl Serialize) -> Option<Vec<u8>> {
    let mut line = serde_json::to_vec(&frame).ok()?;
    line.push(b'\n');
    (line.len() <= MAX_FRAME).then_some(line)
}

/// The first message to a worker.
pub(super) fn task(
    version: u8,
    session: &str,
    model: Option<&str>,
    prompt: &str,
) -> Option<Vec<u8>> {
    let task = Task {
        version,
        session,
        model,
        prompt,
    };
    text(prompt).then(|| line(task))?
}

/// The result of one inference request.
pub(super) fn output(version: u8, session: &str, id: u64, answer: &str) -> Option<Vec<u8>> {
    let reply = Reply {
        version,
        session,
        output: Output { id, text: answer },
    };
    text(answer).then(|| line(reply))?
}

/// Read one line without its line feed. `None` if it breaks the protocol.
pub(super) fn message(version: u8, session: &str, line: &[u8]) -> Option<Message> {
    // Derived structs also accept arrays. Look at the shape first, then decode
    // the original bytes, so that repeated fields are still there.
    let shape: serde_json::Value = serde_json::from_slice(line).ok()?;
    let objects = shape.is_object() && shape.get("infer").is_none_or(|infer| infer.is_object());
    let frame: Frame = objects.then(|| serde_json::from_slice(line).ok())??;
    if frame.version != version || frame.session != session {
        return None;
    }
    match (frame.infer, frame.answer, frame.error.as_deref()) {
        (None, None, Some(error)) if version == INSTALLED => match error {
            "request_too_large" => Some(Message::TooLarge),
            "broken_exchange" => Some(Message::BrokenExchange),
            _ => None,
        },
        (Some(Infer { id, input }), None, None) if text(&input) => {
            Some(Message::Infer { id, input })
        }
        (None, Some(answer), None) if text(&answer) && line.len() < MAX_FRAME => {
            Some(Message::Answer(answer))
        }
        _ => None,
    }
}

#[test]
fn executable_v2_is_closed() {
    const SESSION: &str = "00000000000000000000000000000001";
    let mut examples = include_str!("fixtures/session.jsonl").split_inclusive('\n');
    let [first, second, third, fourth] = std::array::from_fn(|_| examples.next().unwrap());
    assert_eq!(examples.next(), None);
    let bytes = |line: &str| Some(line.as_bytes().to_vec());
    let prompt = "Return one line.\nStay offline.";
    assert_eq!(task(SCRIPT, SESSION, Some("example"), prompt), bytes(first));
    let input = "What is left?".to_owned();
    let read = |line: &str| message(SCRIPT, SESSION, line.trim_end().as_bytes());
    assert_eq!(read(second), Some(Message::Infer { id: 1, input }));
    assert_eq!(output(SCRIPT, SESSION, 1, "Nothing."), bytes(third));
    assert_eq!(read(fourth), Some(Message::Answer("done".into())));

    let invalid = include_bytes!("fixtures/invalid.json");
    let invalid: Vec<serde_json::Value> = serde_json::from_slice(invalid).unwrap();
    for value in invalid {
        assert_eq!(
            message(SCRIPT, SESSION, value.to_string().as_bytes()),
            None,
            "{value}"
        );
    }
    // The schema cannot see any of these.
    for line in [
        fourth.replacen('{', "{\"version\":2,", 1),
        second.replacen("\"id\":1", "\"id\":1,\"id\":1", 1),
        second.replacen("\"id\":1", "\"id\":1.0", 1),
        format!("{fourth}{fourth}"),
        fourth.replace("0001", "0002"),
        String::new(),
    ] {
        assert_eq!(read(&line), None, "{line}");
    }
    // Nothing is wrong with this one except for a single byte.
    let (before, after) = fourth.trim_end().split_once("done").unwrap();
    for (byte, valid) in [(b'x', true), (b'\xff', false)] {
        let line = [before.as_bytes(), &[byte], after.as_bytes()].concat();
        assert_eq!(message(SCRIPT, SESSION, &line).is_some(), valid);
    }

    for wrong in ["", "a\0b"] {
        assert_eq!(task(SCRIPT, SESSION, None, wrong), None);
        assert_eq!(output(SCRIPT, SESSION, 1, wrong), None);
    }
    // The longest prompt always fits. An answer may not.
    let longest = "\u{1}".repeat(65_536);
    assert!(task(SCRIPT, SESSION, None, &longest).is_some());
    assert_eq!(output(SCRIPT, SESSION, 1, &longest.repeat(2)), None);
}

#[test]
fn installed_version_has_no_implicit_upgrade() {
    const SESSION: &str = "00000000000000000000000000000001";
    let mut messages = include_str!("fixtures/installed.jsonl").lines();
    let [task_line, infer, reply, answer, error, broken] =
        std::array::from_fn(|_| messages.next().unwrap());
    let read = |s: &str| message(INSTALLED, SESSION, s.as_bytes());
    let bytes = |s: &str| Some(format!("{s}\n").into_bytes());
    assert_eq!(
        task(INSTALLED, SESSION, Some("gpt-5"), "Return one line."),
        bytes(task_line)
    );
    let text = r#"{"choices":[{"message":{"role":"assistant","content":"Done."},"finish_reason":"stop"}]}"#;
    assert_eq!(output(INSTALLED, SESSION, 1, text), bytes(reply));
    assert!(matches!(read(infer), Some(Message::Infer { id: 1, .. })));
    assert_eq!(read(answer), Some(Message::Answer("Done.".into())));
    assert_eq!(read(error), Some(Message::TooLarge));
    assert_eq!(read(broken), Some(Message::BrokenExchange));
    assert_eq!(messages.next(), None);
    assert_eq!(read(&error.replace("request_too_large", "other")), None);
    assert_eq!(read(&answer.replace("Done.", &"x".repeat(MAX_FRAME))), None);
    for s in [infer, answer, error, broken] {
        assert_eq!(message(SCRIPT, SESSION, s.as_bytes()), None);
        assert_eq!(read(&s.replace(":3,", ":2,")), None);
        assert_eq!(read(&s.replace(":3,", ":4,")), None);
    }
    for s in [error, broken] {
        assert_eq!(
            message(SCRIPT, SESSION, s.replace(":3,", ":2,").as_bytes()),
            None
        );
        assert_eq!(
            read(&s.replace("\"error\"", "\"answer\":\"mixed\",\"error\"")),
            None
        );
    }
}
