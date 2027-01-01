//! What an answer of OpenCode Go means for a call and for the whole run. The
//! statuses and names come from its public documentation and client. In doubt
//! a call counts as used and nothing more is sent.
use super::{
    Ask, Key, Reason, Sender, Sent,
    reply::{self, Told, Trace},
};
use crate::broker::{self, Call, Id, Left, Outcome, Refusal, boot_ms};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt};

/// How a call ended, in our own words. Nobody ever sees the provider's text,
/// except for a plain name of an error.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct End {
    pub case: Case,
    /// What helps to find the cause: the status with the kind of the error,
    /// curl's exit code, or the name of a field that is missing or unknown.
    /// Often empty.
    pub detail: String,
}

impl From<Case> for End {
    fn from(case: Case) -> Self {
        let detail = String::new();
        Self { case, detail }
    }
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.case.text())?;
        match &self.detail[..] {
            "" => Ok(()),
            detail => write!(f, " ({detail})"),
        }
    }
}

/// The order counts. The first four are certain. After those up to `Slow` the
/// call may have been paid, and the next one can still go well. After the rest
/// this connection sends nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Case {
    Answered,
    UsedUp,
    Unconnected,
    TooLate,
    RateLimit,
    Overloaded,
    Closed,
    CutOff,
    Failed,
    StillWriting,
    Slow,
    PaidOutside,
    NoBill,
    Unreadable,
    KeyRefused,
    NotAllowed,
    NoModel,
    BadRequest,
    KeyReturned,
    TooLarge,
    Unexpected,
    Program,
}

impl Case {
    fn text(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::UsedUp => "refused, because the allowance is used up",
            Self::Unconnected => "not sent, because there was no connection",
            Self::TooLate => "not sent, because the wait was over first",
            Self::RateLimit => "stopped by a limit on requests in a short time",
            Self::Overloaded => "not answered, because the provider had an error or too much load",
            Self::Closed => "connection closed before the reply was complete",
            Self::CutOff => "reply ended in the middle",
            Self::Failed => "provider reported an error in the middle of the reply",
            Self::StillWriting => "not complete in time, the model was still writing",
            Self::Slow => "no complete reply until the wait was over",
            Self::PaidOutside => "paid by something other than the subscription",
            Self::NoBill => "reply did not say clearly who paid",
            Self::Unreadable => "answered in an unknown form",
            Self::KeyRefused => "refused, because the key is not valid",
            Self::NotAllowed => {
                "refused, because the subscription does not cover this key, model or region"
            }
            Self::NoModel => "refused, because the provider does not have this model",
            Self::BadRequest => "refused, because the provider does not accept the request",
            Self::KeyReturned => "reply contained the key and was dropped",
            Self::TooLarge => "reply was too large and was dropped",
            Self::Unexpected => "answered with something unexpected",
            Self::Program => "curl or setpriv failed or has changed",
        }
    }

    /// Whether the next call would most likely end in the same way, or could
    /// cost money.
    fn stops(self) -> bool {
        self >= Self::PaidOutside
    }
}

/// The connection to OpenCode Go with one key.
pub struct OpenCodeGo {
    sender: Sender,
    seen: BTreeMap<End, u32>,
    stop: Option<End>,
}

impl broker::Provider for OpenCodeGo {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        if self.stop.is_some() {
            return Outcome::Unsent;
        }
        let Some(body) = streamed(input) else {
            return self.end(Case::BadRequest.into(), Outcome::Unsent);
        };
        let session = Id::bind(("opencode-go-session-1", call.attempt()));
        let ask = Ask::Chat {
            session,
            body: &body,
        };
        let sent = self.sender.send(&ask, &mut || call.left());
        let (end, outcome) = judge(sent, self.sender.key(), call.operation(), boot_ms());
        self.end(end, outcome)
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

    fn end(&mut self, end: End, outcome: Outcome) -> Outcome {
        if end.case.stops() {
            self.stop = Some(end.clone());
        }
        *self.seen.entry(end).or_default() += 1;
        outcome
    }

    /// Whether the allowance is used up, and how much of it. This is not a model
    /// call.
    pub fn window(
        &mut self,
        left: &mut dyn FnMut() -> Option<Left>,
    ) -> Result<(Window, Used), End> {
        let sent = self.sender.send(&Ask::Usage, left);
        window(sent, self.sender.key())
    }

    /// Why nothing more may be sent on this connection.
    #[must_use]
    pub fn stopped(&self) -> Option<&End> {
        self.stop.as_ref()
    }

    /// How the calls since the last question ended.
    pub fn seen(&mut self) -> Vec<String> {
        std::mem::take(&mut self.seen)
            .into_iter()
            .map(|(end, count)| format!("Calls: {count} {end}"))
            .collect()
    }
}

/// The approved request, but with the reply in pieces. A connection that stays
/// silent for minutes may be closed on the way. The bill comes with the last
/// piece.
pub(super) fn streamed(input: &str) -> Option<String> {
    let mut body: Value = serde_json::from_str(input).ok()?;
    let fields = body.as_object_mut()?;
    fields.insert("stream".into(), json!(true));
    fields.insert("stream_options".into(), json!({"include_usage":true}));
    Some(body.to_string())
}

pub(super) fn judge(sent: Sent, key: &Key, operation: Id, now: i64) -> (End, Outcome) {
    let provider_key = Id::bind(("opencode-go-1", operation));
    let came = match &sent {
        Sent::Reply { body, .. } | Sent::Unknown(_, body) | Sent::Late { body, .. } => &body[..],
        Sent::Unsent(_) => &[],
    };
    let trace = reply::trace(came);
    let leaked = reply::contains(came, key);
    // Whatever else is wrong with the reply, this has to be known.
    if let Trace::Outside(usd_micros, field) = trace {
        let detail = field.into();
        let outcome = Outcome::Billed {
            provider_key,
            usd_micros,
            reply: String::new(),
        };
        let case = Case::PaidOutside;
        return (End { case, detail }, outcome);
    }
    let (end, outcome) = meaning(sent, key, provider_key, now);
    let goes_on = (Case::RateLimit..=Case::Slow).contains(&end.case);
    match trace {
        _ if goes_on && leaked => (Case::KeyReturned.into(), uncertain()),
        // Never go on past a bill that nobody can read.
        Trace::Unclear(field) if goes_on => {
            let (case, detail) = (Case::NoBill, field.into());
            (End { case, detail }, uncertain())
        }
        _ => (end, outcome),
    }
}

/// The same without a look at who paid, except for a complete reply.
fn meaning(sent: Sent, key: &Key, provider_key: Id, now: i64) -> (End, Outcome) {
    let code = |reason| match reason {
        Reason::Curl(Some(code)) => format!("curl {code}"),
        _ => String::new(),
    };
    let (status, retry_after, body) = match sent {
        Sent::Reply {
            status,
            retry_after,
            body,
        } => (status, retry_after, body),
        Sent::Unsent(reason) => {
            let case = match reason {
                Reason::Request => Case::BadRequest,
                Reason::Tool | Reason::Start => Case::Program,
                Reason::Stopped | Reason::NoTime => Case::TooLate,
                _ => Case::Unconnected,
            };
            let outcome = match reason {
                Reason::NoTime => Outcome::NoTime,
                _ => Outcome::Unsent,
            };
            let detail = code(reason);
            return (End { case, detail }, outcome);
        }
        Sent::Unknown(reason, _) => {
            let (case, outcome) = match reason {
                Reason::Curl(Some(16 | 18 | 52 | 55 | 56 | 92)) => (Case::Closed, broken(None)),
                Reason::Curl(Some(28)) | Reason::Stopped | Reason::Slept => {
                    (Case::Slow, uncertain())
                }
                Reason::Key => (Case::KeyReturned, uncertain()),
                Reason::TooLarge => (Case::TooLarge, uncertain()),
                _ => (Case::Program, uncertain()),
            };
            let detail = code(reason);
            return (End { case, detail }, outcome);
        }
        // Only the beginning of a proper stream can be the work of the model.
        Sent::Late { body, came } => {
            let proper = reply::read(&body, key) == Told::CutOff;
            return match proper && reply::still_writing(&body, &came) {
                true => (Case::StillWriting.into(), Outcome::Late),
                false => (Case::Slow.into(), uncertain()),
            };
        }
    };
    if status == 200 {
        let (case, detail, outcome) = match reply::read(&body, key) {
            Told::Complete { text, units } => {
                let outcome = Outcome::Accepted {
                    provider_key,
                    units,
                    reply: text,
                };
                (Case::Answered, String::new(), outcome)
            }
            Told::CutOff => (Case::CutOff, String::new(), broken(None)),
            Told::Failed => (Case::Failed, String::new(), broken(None)),
            Told::NoBill(field) => (Case::NoBill, field.into(), uncertain()),
            Told::Unreadable(field) => (Case::Unreadable, field, uncertain()),
            Told::Key => (Case::KeyReturned, String::new(), uncertain()),
        };
        return (End { case, detail }, outcome);
    }
    let later = retry_after.map(|seconds| now.saturating_add(i64::from(seconds) * 1000));
    let error: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (case, outcome) = match (status, error["error"]["type"].as_str()) {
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
    };
    let detail = refused(status, &error, key);
    (End { case, detail }, outcome)
}

/// The status and the kind of the error, if that is a plain name. The text next
/// to it can quote the request or the account, so nobody ever sees that.
fn refused(status: u16, error: &Value, key: &Key) -> String {
    let plain = |name: &&str| {
        (1..=32).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
            && !key.is_in(name.as_bytes())
    };
    match error["error"]["type"].as_str().filter(plain) {
        Some(name) => format!("status {status}, {name}"),
        None => format!("status {status}"),
    }
}

fn uncertain() -> Outcome {
    Outcome::Uncertain {
        retry_at_boot_ms: None,
    }
}

/// No complete reply can come any more, but the call may have been paid.
fn broken(retry_at_boot_ms: Option<i64>) -> Outcome {
    Outcome::Broken { retry_at_boot_ms }
}

/// One of the three limits of a subscription.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Window {
    /// Nothing is used up.
    Open,
    /// With the latest time at which one of them resets, in UTC.
    UsedUp(String),
}

/// How much of each limit is used in percent, if the page says so. Only a person
/// reads it, so an odd number stops nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Used(pub [Option<u64>; 3]);

/// The limits as the page names them, and in our own words.
const LIMITS: [(&str, &str); 3] = [
    ("rolling", "5-hour"),
    ("weekly", "weekly"),
    ("monthly", "monthly"),
];

impl Used {
    /// One line for each limit.
    #[must_use]
    pub fn lines(self) -> Vec<String> {
        let rows = LIMITS.iter().zip(self.0);
        rows.map(|((_, name), percent)| match percent {
            Some(percent) => format!("The {name} limit of OpenCode Go: {percent} % used."),
            None => format!("The {name} limit of OpenCode Go: not known how much is used."),
        })
        .collect()
    }
}

/// What the usage page says. Anything but a clear answer stops.
pub(super) fn window(sent: Sent, key: &Key) -> Result<(Window, Used), End> {
    let (status, body) = match sent {
        Sent::Reply { status, body, .. } => (status, body),
        Sent::Unsent(Reason::Tool | Reason::Start) => return Err(Case::Program.into()),
        Sent::Unknown(Reason::Key, _) => return Err(Case::KeyReturned.into()),
        _ => return Err(Case::Unconnected.into()),
    };
    let case = match status {
        200 => None,
        401 => Some(Case::KeyRefused),
        403 => Some(Case::NotAllowed),
        429 | 500..=599 => Some(Case::Overloaded),
        _ => Some(Case::Unexpected),
    };
    if let Some(case) = case {
        let error: Value = serde_json::from_slice(&body).unwrap_or_default();
        let detail = refused(status, &error, key);
        return Err(End { case, detail });
    }
    let unreadable = |field: String| End {
        case: Case::Unreadable,
        detail: field,
    };
    let page: Value = serde_json::from_slice(&body).map_err(|_| unreadable("JSON".into()))?;
    let (mut latest, mut used) = (None, Used::default());
    for ((name, _), used) in LIMITS.iter().zip(&mut used.0) {
        let limit = &page["usage"][name];
        *used = limit["percent"].as_u64().filter(|percent| *percent <= 100);
        match limit["status"].as_str() {
            Some("ok") => {}
            Some("rate-limited") => {
                let at = limit["resetsAt"].as_str().and_then(minute);
                let at = at.ok_or_else(|| unreadable(format!("usage.{name}.resetsAt")))?;
                latest = latest.max(Some(at));
            }
            _ => return Err(unreadable(format!("usage.{name}.status"))),
        }
    }
    Ok((latest.map_or(Window::Open, Window::UsedUp), used))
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
