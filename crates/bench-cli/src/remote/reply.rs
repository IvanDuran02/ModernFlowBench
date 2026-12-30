//! Puts the pieces of a streamed reply together and reads who paid for it.
//! Every format here comes from the provider's public documentation and from
//! the code of its own client. No real reply has been seen yet.
use super::Key;
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap};

/// What a reply with status 200 says.
#[derive(Debug, PartialEq)]
pub(super) enum Told {
    /// Complete and paid by the subscription.
    Complete {
        /// The reply in one piece, as a worker expects it.
        text: String,
        /// Millionths of a dollar that count towards the allowance.
        units: Option<u64>,
    },
    /// Without its proper end, so something is missing.
    CutOff,
    /// The provider says that it failed on the way.
    Failed,
    /// Complete, but it does not say who paid. This field is missing or has an
    /// unknown form.
    NoBill(&'static str),
    /// Complete, but this field is missing or has an unknown form.
    Unreadable(&'static str),
    /// It contains the key.
    Key,
}

const DATA: &str = "data:";
const MOST_CALLS: usize = 256;
const SOURCE: &str = "usage.opencode.billing_source";
const COST: &str = "usage.cost";
/// The provider's client reads thoughts under each of these names.
const TEXTS: [&str; 5] = [
    "content",
    "refusal",
    "reasoning_content",
    "reasoning",
    "reasoning_text",
];
const FAILED: [&str; 4] = [
    "error",
    "network_error",
    "insufficient_system_resource",
    "aborted",
];

/// Whether something else than the subscription has paid, in whatever form the
/// reply came and wherever it ended. One sign is enough: the most millionths of
/// a dollar that it names, and the field that says so.
pub(super) fn outside(bytes: &[u8]) -> Option<(u64, &'static str)> {
    let (text, _) = decoded(bytes);
    let mut most = None;
    let mut look = |text: &str| {
        let value: Value = serde_json::from_str(text).unwrap_or_default();
        if let Bill::Outside(cost, field) = bill(&value["usage"]) {
            most = most.max(Some((cost, field)));
        }
    };
    pieces(&text).for_each(|piece| look(&piece));
    // One object, or one in each line, instead of the stream that we asked for.
    let lines = text.lines().filter(|line| !line.starts_with(DATA));
    lines.for_each(&mut look);
    look(&text);
    most
}

/// What a reply with status 200 says. Ask [`outside`] first.
pub(super) fn read(bytes: &[u8], key: &Key) -> Told {
    let (text, valid) = decoded(bytes);
    let mut joined = Joined::default();
    let mut bad = Vec::new();
    for piece in pieces(&text) {
        // Go on, because a later piece can say that the provider failed.
        bad.extend(joined.add(&piece).err());
    }
    let units = joined.bill();
    if bad.contains(&Told::Failed) {
        return Told::Failed;
    }
    if !is_stream(&text) {
        return Told::Unreadable("data");
    }
    if !joined.done && (joined.end.is_none() || units.is_err()) {
        return Told::CutOff;
    }
    // It would come in the same form again, so never call it cut off.
    if !valid {
        bad.push(Told::Unreadable("UTF-8"));
    }
    if !joined.done {
        bad.push(Told::Unreadable("[DONE]"));
    }
    if let Some(first) = bad.into_iter().next() {
        return first;
    }
    let Some(end) = joined.end.take() else {
        return Told::Unreadable("finish_reason");
    };
    if let Some(field) = joined.calls.iter().find_map(Call::lacks) {
        return Told::Unreadable(field);
    }
    let units = match units {
        Ok(units) => units,
        Err(field) => return Told::NoBill(field),
    };
    if joined.has(key) {
        return Told::Key;
    }
    let text = joined.whole(&end);
    if key.is_in(text.as_bytes()) {
        return Told::Key;
    }
    Told::Complete { text, units }
}

/// The text with one kind of line end, and whether all of it was text.
fn decoded(bytes: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    let valid = matches!(text, Cow::Borrowed(_));
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    (text.replace("\r\n", "\n").replace('\r', "\n"), valid)
}

/// False for a page or an object instead of a stream. The beginning of a stream
/// is one too, even in the middle of its first word.
fn is_stream(text: &str) -> bool {
    let fields = [":", DATA, "event:", "id:", "retry:"];
    let known = |line: &str| {
        let mut fields = fields.iter();
        line.is_empty() || fields.any(|name| line.starts_with(name) || name.starts_with(line))
    };
    text.lines().any(|line| line.starts_with(DATA)) || text.lines().all(known)
}

/// What each event says, without comments and signs of life.
fn pieces(text: &str) -> impl Iterator<Item = String> {
    let mut data = Vec::new();
    // An empty line ends an event. The last one may lack it.
    text.lines().chain([""]).filter_map(move |line| {
        if line.is_empty() {
            let event = std::mem::take(&mut data).join("\n");
            let silent = event.is_empty() || event.starts_with(':');
            return (!silent).then_some(event);
        }
        data.extend(line.strip_prefix(DATA).map(|text| text.trim().to_owned()));
        None
    })
}

enum Bill {
    Included(Option<u64>),
    Outside(u64, &'static str),
    /// This field is missing or has an unknown form.
    Unclear(&'static str),
}

/// Who paid, if this is the usage of a reply.
fn bill(usage: &Value) -> Bill {
    let millionths = |dollars: &Value| {
        let dollars = dollars.as_f64().filter(|d| *d >= 0.0)?;
        // At least one, unless it is exactly nothing.
        Some(((dollars * 1e6).round() as u64).max(u64::from(dollars > 0.0)))
    };
    let told = &usage["opencode"];
    let cost = millionths(&usage["cost"]);
    match (told["billing_source"].as_str(), cost) {
        (_, Some(cost @ 1..)) => Bill::Outside(cost, COST),
        (Some("go" | "go-plus"), Some(0)) => Bill::Included(millionths(&told["allowance"])),
        (Some("go" | "go-plus"), None) => Bill::Unclear(COST),
        (None, _) => Bill::Unclear(SOURCE),
        (Some(_), _) => Bill::Outside(0, SOURCE),
    }
}

#[derive(Default)]
struct Call {
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
}

impl Call {
    fn lacks(&self) -> Option<&'static str> {
        match self {
            Self { id, .. } if id.is_empty() => Some("tool_calls.id"),
            Self { name, .. } if name.is_empty() => Some("tool_calls.function.name"),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Joined {
    model: Value,
    texts: BTreeMap<&'static str, String>,
    calls: Vec<Call>,
    end: Option<String>,
    usage: Vec<Value>,
    done: bool,
}

impl Joined {
    fn add(&mut self, piece: &str) -> Result<(), Told> {
        if piece == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let mut piece: Value = serde_json::from_str(piece).map_err(|_| Told::Unreadable("data"))?;
        // Some servers send `null` as a sign of life.
        object(&piece, "data")?;
        if !piece["usage"].is_null() {
            self.usage.push(piece["usage"].take());
        }
        if !piece["error"].is_null() {
            return Err(Told::Failed);
        }
        if self.model.is_null() {
            self.model = piece["model"].take();
        }
        let choice = match &piece["choices"] {
            Value::Null => return Ok(()),
            Value::Array(list) => match &list[..] {
                [] => return Ok(()),
                [only @ Value::Object(_)] => only,
                _ => return Err(Told::Unreadable("choices")),
            },
            _ => return Err(Told::Unreadable("choices")),
        };
        let delta = object(&choice["delta"], "delta")?;
        // Other forms of a reply. Without them it would look empty.
        let whole = |name: &&str| delta.is_null() && !choice[*name].is_null();
        if let Some(name) = ["message", "text"].into_iter().find(whole) {
            return Err(Told::Unreadable(name));
        }
        if !delta["function_call"].is_null() {
            return Err(Told::Unreadable("function_call"));
        }
        for name in TEXTS {
            let more = text(&delta[name], name)?;
            if !more.is_empty() {
                *self.texts.entry(name).or_default() += more;
            }
        }
        match &delta["tool_calls"] {
            Value::Null => {}
            Value::Array(parts) if parts.is_empty() || self.end.is_none() => {
                for part in parts {
                    if !part.is_object() {
                        return Err(Told::Unreadable("tool_calls"));
                    }
                    self.call(part)?;
                }
            }
            _ => return Err(Told::Unreadable("tool_calls")),
        }
        let end = text(&choice["finish_reason"], "finish_reason")?;
        if FAILED.contains(&end) {
            return Err(Told::Failed);
        }
        if !end.is_empty() && self.end.replace(end.into()).is_some_and(|old| old != end) {
            return Err(Told::Unreadable("finish_reason"));
        }
        Ok(())
    }

    /// The parts of one call share its index. Some servers leave it out or
    /// use one index for all calls, and then a new ID begins a new call.
    fn call(&mut self, part: &Value) -> Result<(), Told> {
        let index = part["index"].as_u64();
        let function = object(&part["function"], "tool_calls.function")?;
        let id = text(&part["id"], "tool_calls.id")?;
        let name = text(&function["name"], "tool_calls.function.name")?;
        let arguments = text(&function["arguments"], "tool_calls.function.arguments")?;
        let ours = |call: &Call| {
            (index.is_none() || call.index == index)
                && (id.is_empty() || call.id.is_empty() || call.id == id)
        };
        let place = self.calls.iter().rposition(ours);
        // Each part looks through all of them.
        if place.is_none() && self.calls.len() == MOST_CALLS {
            return Err(Told::Unreadable("tool_calls"));
        }
        let place = place.unwrap_or_else(|| {
            self.calls.push(Call {
                index,
                ..Call::default()
            });
            self.calls.len() - 1
        });
        let call = &mut self.calls[place];
        // Both come once, but a server may repeat them.
        for (place, text) in [(&mut call.id, id), (&mut call.name, name)] {
            if place.is_empty() {
                *place = text.into();
            }
        }
        call.arguments += arguments;
        Ok(())
    }

    /// What counts towards the allowance, or the name of what is missing.
    fn bill(&self) -> Result<Option<u64>, &'static str> {
        let mut told = Err("usage");
        for usage in &self.usage {
            match bill(usage) {
                Bill::Included(units) => told = Ok(units),
                Bill::Unclear(field) => told = told.or(Err(field)),
                Bill::Outside(_, field) => return Err(field),
            }
        }
        told
    }

    /// The key can be split over two pieces or written with an escape. The
    /// arguments of a call are JSON in a text, so they can hide it once more.
    fn has(&self, key: &Key) -> bool {
        self.calls.iter().any(|call| {
            serde_json::from_str::<Value>(&call.arguments)
                .is_ok_and(|value| key.is_in(value.to_string().as_bytes()))
        })
    }

    fn whole(self, end: &str) -> String {
        let mut message = json!({"role":"assistant","content":null});
        for (name, text) in self.texts {
            message[name] = text.into();
        }
        if !self.calls.is_empty() {
            let call = |call: Call| {
                json!({"id":call.id,"type":"function",
                    "function":{"name":call.name,"arguments":call.arguments}})
            };
            message["tool_calls"] = self.calls.into_iter().map(call).collect();
        }
        let mut reply = json!({"object":"chat.completion","model":self.model,
            "choices":[{"index":0,"message":message,"finish_reason":end}]});
        // Who paid is none of the worker's business.
        let counts = |usage: &Value| usage["prompt_tokens"].is_u64();
        if let Some(mut usage) = self.usage.into_iter().rfind(counts) {
            for name in ["cost", "opencode"] {
                usage.as_object_mut().map(|usage| usage.remove(name));
            }
            reply["usage"] = usage;
        }
        reply.to_string()
    }
}

/// An object or nothing.
fn object<'a>(value: &'a Value, field: &'static str) -> Result<&'a Value, Told> {
    match value {
        Value::Null | Value::Object(_) => Ok(value),
        _ => Err(Told::Unreadable(field)),
    }
}

/// A text or nothing.
fn text<'a>(value: &'a Value, field: &'static str) -> Result<&'a str, Told> {
    match value {
        Value::Null => Ok(""),
        Value::String(text) => Ok(text),
        _ => Err(Told::Unreadable(field)),
    }
}
