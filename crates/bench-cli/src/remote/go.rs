//! What an answer of OpenCode Go means for a call and for the whole run. The
//! statuses and names come from its public documentation and client. In doubt
//! a call counts as used and nothing more is sent.
use super::{
    Ask, Key, Reason, Sender, Sent,
    reply::{self, Told},
};
use crate::broker::{self, Call, Id, Left, Outcome, Refusal, boot_ms};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How a call ended, in our own words. Nobody ever sees the provider's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Case {
    Answered,
    UsedUp,
    Unconnected,
    RateLimit,
    Overloaded,
    Closed,
    CutOff,
    Failed,
    Slow,
    Silent,
    Unknown,
    PaidOutside,
    NoBill,
    Unreadable,
    KeyRefused,
    NotAllowed,
    NoModel,
    BadRequest,
    KeyReturned,
    Unexpected,
    Program,
}

impl Case {
    /// Goes on after "Calls: ".
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::UsedUp => "refused, because the allowance is used up",
            Self::Unconnected => "not sent, because there was no connection",
            Self::RateLimit => "stopped by a limit on requests in a short time",
            Self::Overloaded => "not answered, because the provider had an error or too much load",
            Self::Closed => "connection closed before the reply was complete",
            Self::CutOff => "reply ended in the middle",
            Self::Failed => "provider reported an error in the middle of the reply",
            Self::Slow => "reply not complete in time, although it had begun",
            Self::Silent => "no reply in time, although the connection was open",
            Self::Unknown => "no reply in time, and nothing shows whether the connection was open",
            Self::PaidOutside => "paid by something other than the subscription",
            Self::NoBill => "answered without saying who paid",
            Self::Unreadable => "answered in an unknown form",
            Self::KeyRefused => "refused, because the key is not valid",
            Self::NotAllowed => {
                "refused, because the subscription does not cover this key, model or region"
            }
            Self::NoModel => "refused, because the provider does not have this model",
            Self::BadRequest => "refused, because the provider does not accept the request",
            Self::KeyReturned => "reply contained the key and was dropped",
            Self::Unexpected => "answered with something unexpected",
            Self::Program => "curl or setpriv failed or has changed",
        }
    }

    /// Whether the next call would most likely end in the same way, or could
    /// cost money.
    pub(super) fn stops(self) -> bool {
        self >= Self::PaidOutside
    }
}

/// The connection to OpenCode Go with one key.
pub struct OpenCodeGo {
    sender: Sender,
    seen: BTreeMap<Case, u32>,
    stop: Option<Case>,
}

impl broker::Provider for OpenCodeGo {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        let Some(body) = streamed(input) else {
            return self.end(Case::BadRequest, Outcome::Unsent);
        };
        let session = Id::bind(("opencode-go-session-1", call.attempt()));
        let ask = Ask::Chat {
            session,
            body: &body,
        };
        let sent = self.sender.send(&ask, &mut || call.left());
        let (case, outcome) = judge(sent, self.sender.key(), call.operation(), boot_ms());
        self.end(case, outcome)
    }
}

impl OpenCodeGo {
    #[must_use]
    pub fn new(sender: Sender) -> Self {
        Self {
            sender,
            seen: BTreeMap::new(),
            stop: None,
        }
    }

    fn end(&mut self, case: Case, outcome: Outcome) -> Outcome {
        *self.seen.entry(case).or_default() += 1;
        if case.stops() {
            self.stop.get_or_insert(case);
        }
        outcome
    }

    /// Whether the allowance is used up. This is not a model call.
    pub fn window(&mut self, left: &mut dyn FnMut() -> Option<Left>) -> Result<Window, Case> {
        window(self.sender.send(&Ask::Usage, left))
    }

    /// Why nothing more may be sent on this connection.
    #[must_use]
    pub fn stopped(&self) -> Option<Case> {
        self.stop
    }

    /// How the calls since the last question ended.
    pub fn seen(&mut self) -> Vec<String> {
        std::mem::take(&mut self.seen)
            .into_iter()
            .map(|(case, count)| format!("Calls: {count} {}", case.text()))
            .collect()
    }
}

/// The approved request, but with the reply in pieces, so that a slow model
/// can be told from a dead connection. The bill comes with the last piece.
pub(super) fn streamed(input: &str) -> Option<String> {
    let mut body: Value = serde_json::from_str(input).ok()?;
    let fields = body.as_object_mut()?;
    fields.insert("stream".into(), json!(true));
    fields.insert("stream_options".into(), json!({"include_usage":true}));
    Some(body.to_string())
}

pub(super) fn judge(sent: Sent, key: &Key, operation: Id, now: i64) -> (Case, Outcome) {
    let provider_key = Id::bind(("opencode-go-1", operation));
    let uncertain = || Outcome::Uncertain {
        retry_at_boot_ms: None,
    };
    let (status, retry_after, body) = match sent {
        Sent::Reply {
            status,
            retry_after,
            body,
        } => (status, retry_after, body),
        Sent::Late(bytes) => {
            let answering = reply::has_begun(&bytes);
            let case = [Case::Silent, Case::Slow][usize::from(answering)];
            return (case, Outcome::Late { answering });
        }
        Sent::Unsent(reason) => {
            let case = match reason {
                Reason::Request => Case::BadRequest,
                Reason::Tool | Reason::Start => Case::Program,
                _ => Case::Unconnected,
            };
            return (case, Outcome::Unsent);
        }
        Sent::Unknown(reason) => {
            return match reason {
                Reason::Curl(Some(16 | 18 | 52 | 55 | 56 | 92)) => (Case::Closed, broken(None)),
                Reason::Curl(Some(28)) | Reason::Stopped | Reason::Slept => {
                    (Case::Unknown, uncertain())
                }
                Reason::Key => (Case::KeyReturned, uncertain()),
                Reason::TooLarge => (Case::Unexpected, uncertain()),
                _ => (Case::Program, uncertain()),
            };
        }
    };
    let later = retry_after.map(|seconds| now.saturating_add(i64::from(seconds) * 1000));
    let error: Value = serde_json::from_slice(&body).unwrap_or_default();
    match (status, error["error"]["type"].as_str()) {
        (200, _) => match reply::read(&body, key) {
            Told::Complete { text, units } => (
                Case::Answered,
                Outcome::Accepted {
                    provider_key,
                    units,
                    reply: text,
                },
            ),
            Told::Outside(usd_micros) => (
                Case::PaidOutside,
                Outcome::Billed {
                    provider_key,
                    usd_micros,
                    reply: String::new(),
                },
            ),
            Told::CutOff => (Case::CutOff, broken(None)),
            Told::Failed => (Case::Failed, broken(None)),
            Told::NoBill => (Case::NoBill, uncertain()),
            Told::Unreadable => (Case::Unreadable, uncertain()),
            Told::Key => (Case::KeyReturned, uncertain()),
        },
        // Only these say that a limit declined the call before any work.
        (429, Some("GoUsageLimitError" | "BudgetLimitError"))
        | (402, Some("CreditLimitExceeded")) => {
            let refusal = Refusal::Allowance {
                reset_boot_ms: later,
            };
            (Case::UsedUp, Outcome::Refused(refusal))
        }
        (429, _) => (Case::RateLimit, broken(later)),
        (500..=599, _) => (Case::Overloaded, broken(later)),
        (401, _) => (Case::KeyRefused, uncertain()),
        (402 | 403, _) => (Case::NotAllowed, uncertain()),
        (404 | 410, _) => (Case::NoModel, uncertain()),
        (400 | 413 | 422, _) => (Case::BadRequest, uncertain()),
        _ => (Case::Unexpected, uncertain()),
    }
}

/// No complete reply can come any more, but the call may have been paid.
fn broken(retry_at_boot_ms: Option<i64>) -> Outcome {
    Outcome::Uncertain { retry_at_boot_ms }
}

/// One of the three limits of a subscription.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Window {
    /// Nothing is used up.
    Open,
    /// With the latest time at which one of them resets, in UTC.
    UsedUp(String),
}

/// What the usage page says. Anything but a clear answer stops.
pub(super) fn window(sent: Sent) -> Result<Window, Case> {
    let (status, body) = match sent {
        Sent::Reply { status, body, .. } => (status, body),
        Sent::Unsent(Reason::Tool | Reason::Start) => return Err(Case::Program),
        Sent::Unknown(Reason::Key) => return Err(Case::KeyReturned),
        _ => return Err(Case::Unconnected),
    };
    match status {
        200 => {}
        401 => return Err(Case::KeyRefused),
        403 => return Err(Case::NotAllowed),
        429 | 500..=599 => return Err(Case::Overloaded),
        _ => return Err(Case::Unexpected),
    }
    let page: Value = serde_json::from_slice(&body).map_err(|_| Case::Unreadable)?;
    let mut latest = None;
    for name in ["rolling", "weekly", "monthly"] {
        let limit = &page["usage"][name];
        match limit["status"].as_str() {
            Some("ok") => {}
            Some("rate-limited") => {
                let at = limit["resetsAt"].as_str().and_then(minute);
                latest = latest.max(Some(at.ok_or(Case::Unreadable)?));
            }
            _ => return Err(Case::Unreadable),
        }
    }
    Ok(latest.map_or(Window::Open, Window::UsedUp))
}

/// `2026-11-23T00:00:00.000Z` as `2026-11-23 00:00`, and nothing else.
fn minute(text: &str) -> Option<String> {
    let shape = b"0000-00-00T00:00:00";
    let fits = |(byte, model): (&u8, &u8)| match model {
        b'0' => byte.is_ascii_digit(),
        _ => byte == model,
    };
    let bytes = text.as_bytes();
    let whole = bytes.len() >= shape.len() && bytes.last() == Some(&b'Z');
    (whole && bytes.iter().zip(shape).all(fits))
        .then(|| format!("{} {}", &text[..10], &text[11..16]))
}
