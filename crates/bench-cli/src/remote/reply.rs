//! Puts the pieces of a streamed reply together and reads who paid for it.
//! Every format here comes from the provider's public documentation and from
//! the code of its own client. Real complete replies looked like this too.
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
    /// This field is missing or unknown, or has an unknown form.
    Unreadable(String),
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
/// Besides [`TEXTS`]. The details repeat the thoughts in another form.
const DELTA: [&str; 3] = ["role", "tool_calls", "reasoning_details"];
/// The last three only say in other words why the reply ended.
const CHOICE: [&str; 7] = [
    "index",
    "delta",
    "finish_reason",
    "logprobs",
    "native_finish_reason",
    "stop_reason",
    "matched_stop",
];
const FAILED: [&str; 4] = [
    "error",
    "network_error",
    "insufficient_system_resource",
    "aborted",
];

/// What a reply shows about who paid, in whatever form it came and wherever it
/// ended.
#[derive(Debug, PartialEq)]
pub(super) enum Trace {
    /// Something else than the subscription. One sign is enough: the most
    /// millionths of a dollar that it names, and the field that says so.
    Outside(u64, &'static str),
    /// This field of a bill is there, but the bill can't be read.
    Unclear(&'static str),
    Nothing,
}

pub(super) fn trace(bytes: &[u8]) -> Trace {
    let (text, _) = decoded(bytes);
    let (mut most, mut unclear) = (None, None);
    let mut look = |text: &str| {
        let value: Value = serde_json::from_str(text).unwrap_or_default();
        match bill(&value["usage"]) {
            Bill::Outside(cost, field) => most = most.max(Some((cost, field))),
            Bill::Unclear(_) => {
                let names = [(SOURCE, "\"billing_source\""), (COST, "\"cost\"")];
                let named = names.iter().find(|(_, name)| has_field(text, name));
                unclear = unclear.or(named.map(|(field, _)| *field));
            }
            Bill::Included(_) => {}
        }
    };
    // One object, or one in each line, may come instead of a stream.
    let lines = text.lines();
    lines.for_each(|line| look(line.strip_prefix(DATA).unwrap_or(line)));
    let long = pieces(&text).filter(|piece| is_long(piece));
    long.for_each(|piece| look(&piece));
    if !is_stream(&text) {
        look(&text);
    }
    match (most, unclear) {
        (Some((cost, field)), _) => Trace::Outside(cost, field),
        (None, Some(field)) => Trace::Unclear(field),
        (None, None) => Trace::Nothing,
    }
}

/// How long a model that is still writing may be silent. One that streams its
/// reply says something several times a second.
const GAP_MS: i64 = 5_000;
/// What came during a sleep, or waited in a pipe, is here long before that.
const LATE_MS: i64 = 2_000;

/// Whether the model was provably still writing when the time ran out. It wrote
/// shortly before the deadline and again some time after it, without a longer
/// pause in between. So neither the connection nor the provider was gone.
/// `came` says when how many bytes were here, with the deadline at zero.
pub(super) fn still_writing(bytes: &[u8], came: &[(i64, usize)]) -> bool {
    let mut last = None;
    for end in written(bytes) {
        let at = came.partition_point(|(_, size)| *size < end);
        let Some((now, _)) = came.get(at) else {
            return false;
        };
        if *now >= 0 {
            if last.is_none_or(|last| now - last > GAP_MS) {
                return false;
            }
            if *now >= LATE_MS {
                return true;
            }
        }
        last = Some(*now);
    }
    false
}

/// Where the data ends of each complete event that adds to the answer: a text, a
/// thought or a part of a call. Everything else can also come from a server in
/// between, although the model is gone. Even the empty line after the data can
/// be the end of its comment.
fn written(bytes: &[u8]) -> impl Iterator<Item = usize> {
    let (mut read, mut end, mut event) = (0, 0, String::new());
    let mut joined = Joined::default();
    bytes
        .split_inclusive(|b| matches!(b, b'\n' | b'\r'))
        .filter_map(move |line| {
            // The second half of one line end.
            let half = line == b"\n" && read > 0 && bytes[read - 1] == b'\r';
            let (text, _) = decoded(line);
            if text.starts_with(DATA) {
                end = read + line.trim_ascii_end().len();
            }
            read += line.len();
            if half {
                return None;
            }
            event += &text;
            if text != "\n" {
                return None;
            }
            let before = joined.size();
            pieces(&std::mem::take(&mut event)).for_each(|piece| _ = joined.add(&piece));
            (joined.size() > before).then_some(end)
        })
}

/// Whether what came contains the key, also split over its pieces.
pub(super) fn contains(bytes: &[u8], key: &Key) -> bool {
    let (text, _) = decoded(bytes);
    let mut joined = Joined::default();
    pieces(&text).for_each(|piece| _ = joined.add(&piece));
    key.is_in(bytes) || joined.has(key) || key.is_in(joined.whole("").as_bytes())
}

/// Whether this name with its quotes is there, even at the very end. A quote in
/// a text of the model has an escape, unless the whole text is this word.
fn has_field(text: &str, name: &str) -> bool {
    let is_value = |at: usize| {
        let field = text[..at].trim_end().strip_suffix(':');
        field.is_some_and(|field| field.trim_end().ends_with('"'))
    };
    let mut places = text.match_indices(name);
    places.any(|(at, _)| !is_value(at))
}

/// What a reply with status 200 says. Look for a [`trace`] first. Only the form
/// that is documented counts. Whatever else came would be lost without a word,
/// and the agent would get an empty or changed answer.
pub(super) fn read(bytes: &[u8], key: &Key) -> Told {
    let (text, valid) = decoded(bytes);
    let mut joined = Joined::default();
    let (mut odd, mut last) = (None, None);
    for piece in pieces(&text) {
        // Go on, because a later piece can say that the provider failed.
        odd = odd.or(last.take());
        last = joined.add(&piece).err();
        if is_long(&piece) {
            odd = odd.or(last.take()).or(Some("data".into()));
        }
    }
    // Only the last event can be the beginning of one, if no empty line ends it.
    let rest = text.rsplit("\n\n").next().unwrap_or_default();
    if pieces(rest).next().is_none() {
        odd = odd.or(last.take());
    }
    if !is_stream(&text) {
        odd = odd.or(Some("data".into()));
    }
    let units = joined.bill();
    // An unknown form would come again, so never call it broken.
    if odd.is_none() {
        if joined.failed {
            return Told::Failed;
        }
        if !joined.done && (joined.end.is_none() || units.is_err()) {
            return Told::CutOff;
        }
    }
    let rest = [(valid, "UTF-8"), (joined.done, "[DONE]")];
    let rest = rest.into_iter().find(|(fine, _)| !fine);
    let odd = odd.or(last).or(rest.map(|(_, name)| name.into()));
    if let Some(field) = odd {
        return match key.is_in(field.as_bytes()) {
            true => Told::Key,
            false => Told::Unreadable(field),
        };
    }
    let Some(end) = joined.end.take() else {
        return unreadable("finish_reason");
    };
    if end == "tool_calls" && joined.calls.is_empty() {
        return unreadable("tool_calls");
    }
    if let Some(field) = joined.calls.iter().find_map(Call::lacks) {
        return unreadable(field);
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

/// An event with several lines of data, which the documentation never shows.
fn is_long(piece: &str) -> bool {
    piece.contains('\n')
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
    /// The provider says that it failed on the way.
    failed: bool,
}

impl Joined {
    /// Fails with the name of the field that is unknown or has another form.
    fn add(&mut self, piece: &str) -> Result<(), String> {
        if piece == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let mut piece: Value = serde_json::from_str(piece).map_err(|_| "data")?;
        if piece.is_null() {
            return Ok(()); // A sign of life.
        }
        if !piece.is_object() {
            return Err("data".into());
        }
        let paid = !piece["usage"].is_null();
        if paid {
            self.usage.push(piece["usage"].take());
        }
        if !piece["error"].is_null() {
            self.failed = true;
            return Ok(());
        }
        if self.model.is_null() {
            self.model = piece["model"].take();
        }
        let choice = match &piece["choices"] {
            Value::Null if paid => return Ok(()),
            Value::Array(list) => match &list[..] {
                [] => return Ok(()),
                [only @ Value::Object(_)] => only,
                _ => return Err("choices".into()),
            },
            _ => return Err("choices".into()),
        };
        known(choice, "choices", &CHOICE)?;
        // Nobody asks for a second answer, and it is no part of the first one.
        if !matches!(choice["index"].as_u64(), Some(0)) && !choice["index"].is_null() {
            return Err("choices.index".into());
        }
        let delta = &choice["delta"];
        known(delta, "delta", &[&TEXTS[..], &DELTA[..]].concat())?;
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
                    self.call(part)?;
                }
            }
            _ => return Err("tool_calls".into()),
        }
        let end = text(&choice["finish_reason"], "finish_reason")?;
        if FAILED.contains(&end) {
            self.failed = true;
            return Ok(());
        }
        if !end.is_empty() && self.end.replace(end.into()).is_some_and(|old| old != end) {
            return Err("finish_reason".into());
        }
        Ok(())
    }

    /// The parts of one call share its index. Some servers leave it out or
    /// use one index for all calls, and then a new ID begins a new call.
    fn call(&mut self, part: &Value) -> Result<(), String> {
        let function = &part["function"];
        known(part, "tool_calls", &["index", "id", "type", "function"])?;
        known(function, "tool_calls.function", &["name", "arguments"])?;
        let index = part["index"].as_u64();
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
            return Err("tool_calls".into());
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
            } else if !text.is_empty() && *place != text {
                return Err("tool_calls.function.name".into());
            }
        }
        call.arguments += arguments;
        Ok(())
    }

    /// It grows with everything that the model writes.
    fn size(&self) -> usize {
        let texts = self.texts.values().map(String::len);
        let parts = |call: &Call| call.id.len() + call.name.len() + call.arguments.len();
        texts.chain(self.calls.iter().map(parts)).sum()
    }

    /// What counts towards the allowance, or the name of what is missing.
    fn bill(&self) -> Result<Option<u64>, &'static str> {
        let mut told = Err("usage");
        for usage in &self.usage {
            let only_counts = usage["cost"].is_null() && usage["opencode"].is_null();
            match bill(usage) {
                Bill::Included(units) => told = Ok(units),
                Bill::Unclear(field) if only_counts => told = told.or(Err(field)),
                // Not even next to a good one.
                Bill::Unclear(field) | Bill::Outside(_, field) => return Err(field),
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

fn unreadable(field: &str) -> Told {
    Told::Unreadable(field.into())
}

/// Nothing, or an object in which only these fields say something. The name of
/// another one is shown if it looks like the name of a field.
fn known(value: &Value, place: &str, names: &[&str]) -> Result<(), String> {
    let fields = match value {
        Value::Null => return Ok(()),
        Value::Object(fields) => fields,
        _ => return Err(place.into()),
    };
    let empty = |value: &Value| match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    };
    let other = |(name, value): &(&String, &Value)| !names.contains(&&name[..]) && !empty(value);
    let Some((name, _)) = fields.iter().find(other) else {
        return Ok(());
    };
    let plain = name.len() <= 32 && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let name = if plain { name } else { "?" };
    Err(format!("{place}.{name}"))
}

/// A text or nothing.
fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    match value {
        Value::Null => Ok(""),
        Value::String(text) => Ok(text),
        _ => Err(field.into()),
    }
}
