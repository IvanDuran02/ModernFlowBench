//! Private, single-turn protocols. Never forward raw frames to diagnostics.
use super::{Error, Result, selection::label};
use crate::broker::Id;
use serde::{Deserialize, Serialize};

pub(super) const MAX_FRAME: usize = 65_536;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_write_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_output_tokens: u64,
}

/// The answer is untrusted. Even valid output conveys no identity or spend authority.
pub struct Output {
    pub answer: String,
    pub usage: Option<Usage>,
    pub metadata_warning: bool,
    pub(super) thread: Option<Id>,
}

#[derive(Serialize)]
struct Input<'a> {
    version: u8,
    session: &'a str,
    model: &'a str,
    prompt: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    version: u8,
    session: String,
    answer: String,
}

pub(super) fn input(session: &str, model: &str, prompt: &str) -> Result<Vec<u8>> {
    if prompt.is_empty() || prompt.len() > MAX_FRAME || prompt.contains('\0') {
        return Err(Error::Protocol);
    }
    let mut frame = serde_json::to_vec(&Input {
        version: 1,
        session,
        model,
        prompt,
    })
    .map_err(|_| Error::Protocol)?;
    frame.push(b'\n');
    if frame.len() > MAX_FRAME {
        return Err(Error::Protocol);
    }
    Ok(frame)
}

fn decode<T: serde::de::DeserializeOwned>(frame: &[u8]) -> Result<T> {
    // Derived structs also accept positional arrays. Check shape first,
    // then decode the original bytes so duplicate keys remain visible.
    let value: serde_json::Value = serde_json::from_slice(frame).map_err(|_| Error::Protocol)?;
    if !value.is_object()
        || value.get("usage").is_some_and(|x| !x.is_object())
        // Buffered enum tags can also deserialize from a numeric variant index.
        || value.get("item").is_some_and(|item| !item.is_object() || !item["type"].is_string())
    {
        return Err(Error::Protocol);
    }
    serde_json::from_slice(frame).map_err(|_| Error::Protocol)
}

pub(super) fn generic(session: &str, frame: &[u8]) -> Result<Output> {
    let body = frame.strip_suffix(b"\n").ok_or(Error::Protocol)?;
    if frame.len() > MAX_FRAME || body.contains(&b'\n') || body.contains(&b'\r') {
        return Err(Error::Protocol);
    }
    let r: Reply = decode(body)?;
    if r.version != 1 || r.session != session || r.answer.is_empty() || r.answer.contains('\0') {
        return Err(Error::Protocol);
    }
    Ok(Output {
        answer: r.answer,
        usage: None,
        metadata_warning: false,
        thread: None,
    })
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Event {
    #[serde(rename = "thread.started")]
    Thread { thread_id: String },
    #[serde(rename = "turn.started")]
    Start {},
    #[serde(rename = "item.completed")]
    Item { item: Item },
    #[serde(rename = "turn.completed")]
    End { usage: Usage },
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Item {
    #[serde(rename = "agent_message")]
    Answer { id: String, text: String },
    #[serde(rename = "error")]
    Warning {
        id: String,
        severity: String,
        message: String,
    },
}

/// Accept only the pinned, no-tool subset. Check the entire transcript,
/// including after the terminal event. A warning can only downgrade evidence.
pub(super) fn codex(frame: &[u8]) -> Result<Output> {
    if frame.len() > MAX_FRAME {
        return Err(Error::Protocol);
    }
    let mut lines = frame
        .strip_suffix(b"\n")
        .ok_or(Error::Protocol)?
        .split(|c| *c == b'\n');
    let mut next = || decode::<Event>(lines.next().ok_or(Error::Protocol)?);
    let Event::Thread { thread_id } = next()? else {
        return Err(Error::Protocol);
    };
    if !label(&thread_id) {
        return Err(Error::Protocol);
    }
    let warning = match next()? {
        Event::Start {} => None,
        Event::Item {
            item:
                Item::Warning {
                    id,
                    severity,
                    message,
                },
        } if label(&id)
            && severity == "warning"
            && !message.is_empty()
            && matches!(next()?, Event::Start {}) =>
        {
            Some(id)
        }
        _ => return Err(Error::Protocol),
    };
    let Event::Item {
        item: Item::Answer { id, text },
    } = next()?
    else {
        return Err(Error::Protocol);
    };
    let Event::End { usage } = next()? else {
        return Err(Error::Protocol);
    };
    if lines.next().is_some()
        || !label(&id)
        || Some(&id) == warning.as_ref()
        || text.is_empty()
        || text.contains('\0')
        || usage.cached_input_tokens > usage.input_tokens
        || usage.cache_write_input_tokens > usage.input_tokens
        || usage.reasoning_output_tokens > usage.output_tokens
        || usage.input_tokens > i64::MAX as u64
        || usage.output_tokens > i64::MAX as u64
    {
        return Err(Error::Protocol);
    }
    Ok(Output {
        answer: text,
        usage: Some(usage),
        metadata_warning: warning.is_some(),
        thread: Some(Id::of(thread_id.as_bytes())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const SESSION: &str = "00000000000000000000000000000001";
    const REPLY: &[u8] = include_bytes!("fixtures/reply.json");
    const TRACE: &str = include_str!("fixtures/codex.jsonl");

    #[test]
    fn executable_v1_is_closed_and_cannot_upgrade_an_unversioned_reply() {
        assert_eq!(
            input(SESSION, "example", "Return one line.\nStay offline.").unwrap(),
            include_bytes!("fixtures/request.json")
        );
        let r = generic(SESSION, REPLY).unwrap();
        assert_eq!(r.answer, "done");
        assert!(r.usage.is_none());
        let invalid: Vec<serde_json::Value> =
            serde_json::from_slice(include_bytes!("fixtures/invalid.json")).unwrap();
        for value in invalid {
            assert!(generic(SESSION, format!("{value}\n").as_bytes()).is_err());
        }
        assert!(generic("other", REPLY).is_err());
        assert!(generic(SESSION, &[REPLY, REPLY].concat()).is_err());
        assert!(generic(SESSION, &REPLY[..REPLY.len() - 1]).is_err());
        assert!(
            generic(
                SESSION,
                &[b"{\"version\":1,".as_slice(), &REPLY[1..]].concat()
            )
            .is_err()
        );
        assert!(generic(SESSION, &[vec![b' '; MAX_FRAME], REPLY.to_vec()].concat()).is_err());
        assert!(input(SESSION, "example", &"\n".repeat(MAX_FRAME / 2)).is_err());
    }

    #[test]
    fn codex_requires_one_complete_turn_and_bounded_subsets() {
        let out = codex(TRACE.as_bytes()).unwrap();
        assert!(out.metadata_warning);
        assert_eq!(out.usage.unwrap().input_tokens, 8);
        assert_eq!(out.answer, "fixture complete");
        for bad in [
            TRACE.replace(
                TRACE.lines().next().unwrap(),
                r#"["thread.started","fixture-1"]"#,
            ),
            TRACE.replace(
                TRACE.lines().nth(3).unwrap(),
                r#"{"type":"item.completed","item":["agent_message","item_1","fixture complete"]}"#,
            ),
            TRACE.replace(
                TRACE.lines().last().unwrap(),
                r#"{"type":"turn.completed","usage":[8,2,1,4,1]}"#,
            ),
            TRACE.replace(r#""type":"agent_message""#, r#""type":0"#),
            TRACE.replace(r#""type":"error""#, r#""type":1"#),
            TRACE.replace("warning", "fatal"),
            TRACE.replace("turn.started", "turn.failed"),
            TRACE.replace("agent_message", "command_execution"),
            TRACE.replace("item_1", "item_0"),
            TRACE.replace("input_tokens\":8", "input_tokens\":1"),
            TRACE.replace("output_tokens\":4", "output_tokens\":0"),
            TRACE.replace("turn.started\"", "turn.started\",\"model\":\"fallback\""),
            TRACE.replace("thread_id\":", "thread_id\":\"dup\",\"thread_id\":"),
            TRACE.lines().take(4).map(|s| format!("{s}\n")).collect(),
            TRACE.repeat(2),
            "a".repeat(MAX_FRAME + 1),
        ] {
            assert!(codex(bad.as_bytes()).is_err(), "{bad:.200}");
        }
    }
}
