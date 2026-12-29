//! Strict input decoding. By default serde_json keeps the last duplicate key,
//! and derived types also accept positional arrays and numeric variant tags.
use super::{Refusal, Result};
use serde::{
    Serialize,
    de::{DeserializeOwned, DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{cell::Cell, fmt};

const DEPTH: usize = 32;
/// Largest integer that every JSON reader represents exactly.
pub(super) const SAFE: u64 = (1 << 53) - 1;
/// Largest document that can be read.
pub const MAX_JSON: usize = 32 << 20;
/// Most values in an imported document. An object with one field needs eight
/// bytes of JSON, but about 700 in memory.
const MAX_VALUES: usize = 250_000;

#[derive(Clone, Copy)]
struct Strict<'a> {
    /// Remaining levels of nesting.
    depth: usize,
    /// Values so far, and how many are allowed.
    seen: &'a Cell<usize>,
    max: usize,
}

impl Strict<'_> {
    fn nested<E: Error>(self) -> std::result::Result<Self, E> {
        let depth = self.depth.checked_sub(1).ok_or(E::custom("nesting"))?;
        Ok(Self { depth, ..self })
    }
}

impl<'de> DeserializeSeed<'de> for Strict<'_> {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, input: D) -> std::result::Result<Value, D::Error> {
        self.seen.set(self.seen.get() + 1);
        if self.seen.get() > self.max {
            return Err(D::Error::custom("values"));
        }
        input.deserialize_any(self)
    }
}

// Fractions and exponents arrive as floats. No visitor accepts them.
impl<'de> Visitor<'de> for Strict<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique keys and safe integers")
    }
    fn visit_unit<E: Error>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E: Error>(self, value: bool) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_str<E: Error>(self, value: &str) -> std::result::Result<Value, E> {
        Ok(value.into())
    }
    fn visit_u64<E: Error>(self, value: u64) -> std::result::Result<Value, E> {
        if value > SAFE {
            return Err(E::custom("unsafe integer"));
        }
        Ok(value.into())
    }
    fn visit_i64<E: Error>(self, value: i64) -> std::result::Result<Value, E> {
        if value.unsigned_abs() > SAFE {
            return Err(E::custom("unsafe integer"));
        }
        Ok(value.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Value, A::Error> {
        let next = self.nested()?;
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(next)? {
            items.push(item);
        }
        Ok(items.into())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Value, A::Error> {
        let next = self.nested()?;
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(next)?;
            if fields.insert(key, value).is_some() {
                return Err(A::Error::custom("duplicate key"));
            }
        }
        Ok(fields.into())
    }
}

/// Read a document that this library wrote. Its digest is known already.
pub(super) fn parse(bytes: &[u8]) -> Result<Value> {
    read(bytes, usize::MAX)
}

/// Read a document from someone else.
pub(super) fn import(bytes: &[u8]) -> Result<Value> {
    read(bytes, MAX_VALUES)
}

fn read(bytes: &[u8], max: usize) -> Result<Value> {
    if bytes.len() > MAX_JSON {
        return Err(Refusal::Limit("json"));
    }
    let mut input = serde_json::Deserializer::from_slice(bytes);
    let (depth, seen) = (DEPTH, &Cell::new(0));
    let value = Strict { depth, seen, max }
        .deserialize(&mut input)
        .map_err(|_| match seen.get() > max {
            true => Refusal::Limit("values"),
            false => Refusal::Format("json"),
        })?;
    input.end().map_err(|_| Refusal::Format("json"))?;
    Ok(value)
}

/// Decode a typed document. Encoding it again must reproduce every field, so
/// omitted fields, positional arrays and numeric tags are refused.
pub(super) fn typed<T: Serialize + DeserializeOwned>(
    value: &Value,
    what: &'static str,
) -> Result<T> {
    let typed = T::deserialize(value).map_err(|_| Refusal::Format(what))?;
    match serde_json::to_value(&typed) {
        Ok(again) if again == *value => Ok(typed),
        _ => Err(Refusal::Format(what)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[test]
    fn only_strict_json_is_accepted() {
        let deep = |n| format!("{}{}", "[".repeat(n), "]".repeat(n));
        let good =
            r#" {"a":[1,-9007199254740991,9007199254740991,true,null,"\u00e9\ud83d\ude00"]} "#;
        assert_eq!(
            parse(good.as_bytes()).unwrap(),
            json!({"a":[1,-9007199254740991_i64,9007199254740991_u64,true,null,"é😀"]})
        );
        assert!(parse(deep(32).as_bytes()).is_ok());
        for bad in [
            r#"{"a":1,"a":1}"#,
            r#"[{"b":{"a":1,"\u0061":2}}]"#,
            "1.0",
            "1e2",
            "-0",
            "NaN",
            "9007199254740992",
            "-9007199254740992",
            "18446744073709551616",
            r#""\ud800""#,
            "[1] []",
            "[1,]",
            "",
            "\u{feff}[]",
            &deep(33),
        ] {
            assert_eq!(parse(bad.as_bytes()), Err(Refusal::Format("json")), "{bad}");
        }
        assert!(parse(b"\"\xff\"").is_err());
        assert_eq!(
            parse(&vec![b' '; MAX_JSON + 1]),
            Err(Refusal::Limit("json"))
        );
    }

    #[test]
    fn imported_documents_have_a_limited_number_of_values() {
        // The list itself is a value too, and so is everything inside others.
        for (item, count) in [("0", 1), (r#"{"a":[]}"#, 2)] {
            let list = |n| format!("[{}{item}]", format!("{item},").repeat(n - 1));
            let fits = (MAX_VALUES - 1) / count;
            assert!(import(list(fits).as_bytes()).is_ok());
            let more = list(fits + 1);
            assert_eq!(import(more.as_bytes()), Err(Refusal::Limit("values")));
            assert!(parse(more.as_bytes()).is_ok());
        }
        assert_eq!(import(b"[0,]"), Err(Refusal::Format("json")));
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Tag {
        On,
    }
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Row {
        tag: Tag,
        note: Option<String>,
    }

    #[test]
    fn typed_documents_have_exactly_one_shape() {
        let row = Row {
            tag: Tag::On,
            note: None,
        };
        assert_eq!(typed(&json!({"tag":"on","note":null}), "row"), Ok(row));
        for bad in [
            json!(["on", null]),
            json!({"tag":"on"}),
            json!({"tag":{"on":null},"note":null}),
            json!({"tag":0,"note":null}),
            json!({"tag":"on","note":null,"extra":1}),
        ] {
            assert_eq!(typed::<Row>(&bad, "row"), Err(Refusal::Format("row")));
        }
    }
}
