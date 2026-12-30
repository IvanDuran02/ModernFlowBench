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
    /// Paid by something else, complete or not, in millionths of a dollar. The
    /// field with this name says so.
    Outside(u64, &'static str),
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

pub(super) fn read(bytes: &[u8], key: &Key) -> Told {
    let text = String::from_utf8_lossy(bytes);
    let mut joined = Joined::default();
    let mut bad = Vec::new();
    for piece in pieces(&text) {
        // Go on, because a later piece can say who paid.
        bad.extend(joined.add(&piece).err());
    }
    let units = match joined.bill() {
        Ok(Bill::Outside(cost, field)) => return Told::Outside(cost, field),
        Ok(Bill::Included(units)) => Ok(units),
        Err(field) => Err(field),
    };
    if bad.contains(&Told::Failed) {
        return Told::Failed;
    }
    if !joined.done && (joined.end.is_none() || units.is_err()) {
        return Told::CutOff;
    }
    // It would come in the same form again, so never call it cut off.
    if matches!(text, Cow::Owned(_)) {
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
        data.extend(
            line.strip_prefix("data:")
                .map(|text| text.trim().to_owned()),
        );
        None
    })
}

enum Bill {
    Included(Option<u64>),
    Outside(u64, &'static str),
}

#[derive(Default)]
struct Call {
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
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
                [only] => only,
                _ => return Err(Told::Unreadable("choices")),
            },
            _ => return Err(Told::Unreadable("choices")),
        };
        let delta = &choice["delta"];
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
        let function = &part["function"];
        let id = text(&part["id"], "tool_calls.id")?;
        let name = text(&function["name"], "tool_calls.function.name")?;
        let arguments = text(&function["arguments"], "tool_calls.function.arguments")?;
        let ours = |call: &Call| {
            (index.is_none() || call.index == index)
                && (id.is_empty() || call.id.is_empty() || call.id == id)
        };
        let place = self.calls.iter().rposition(ours).unwrap_or_else(|| {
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

    /// One sign that something else paid is enough. Without any bill, the name
    /// of what is missing.
    fn bill(&self) -> Result<Bill, &'static str> {
        let millionths = |dollars: &Value| {
            let dollars = dollars.as_f64().filter(|d| *d >= 0.0)?;
            // At least one, unless it is exactly nothing.
            Some(((dollars * 1e6).round() as u64).max(u64::from(dollars > 0.0)))
        };
        let mut bill = Err("usage");
        for usage in &self.usage {
            let told = &usage["opencode"];
            let cost = millionths(&usage["cost"]);
            match (told["billing_source"].as_str(), cost) {
                (_, Some(cost @ 1..)) => return Ok(Bill::Outside(cost, COST)),
                (Some("go" | "go-plus"), Some(0)) => {
                    bill = Ok(Bill::Included(millionths(&told["allowance"])));
                }
                (Some("go" | "go-plus"), None) => bill = bill.or(Err(COST)),
                (None, _) => bill = bill.or(Err(SOURCE)),
                (Some(_), _) => return Ok(Bill::Outside(0, SOURCE)),
            }
        }
        bill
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

/// A text or nothing.
fn text<'a>(value: &'a Value, field: &'static str) -> Result<&'a str, Told> {
    match value {
        Value::Null => Ok(""),
        Value::String(text) => Ok(text),
        _ => Err(Told::Unreadable(field)),
    }
}
