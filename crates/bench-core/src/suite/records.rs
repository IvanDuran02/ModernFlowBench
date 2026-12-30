//! Checked identifiers and the content-addressed records built from them.
use super::{
    Refusal, Result, hash,
    strict::{self, MAX_JSON, SAFE},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Strings that are valid by construction, including when decoded.
macro_rules! checked {
    ($(#[$doc:meta])* $name:ident, $valid:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);
        impl TryFrom<String> for $name {
            type Error = &'static str;
            fn try_from(text: String) -> std::result::Result<Self, Self::Error> {
                let valid: fn(&str) -> bool = $valid;
                valid(&text).then_some(Self(text)).ok_or(stringify!($name))
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl std::ops::Deref for $name {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }
    };
}

pub(super) fn hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

checked!(
    /// A local identifier. It names a record and carries no permission.
    Id,
    |s| s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
);
checked!(
    /// Lowercase SHA-256.
    Sha,
    |s| s.len() == 64 && hex(s)
);
checked!(
    /// 32 lowercase hex digits, random outside tests and never reused.
    Namespace,
    |s| s.len() == 32 && hex(s)
);

/// Names a family of records and dates their manifests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub namespace: Namespace,
    /// Unix epoch milliseconds.
    pub created_ms: u64,
}

impl Stamp {
    pub(super) fn check(&self) -> Result<()> {
        if self.created_ms > SAFE {
            return Err(Refusal::Limit("created_ms"));
        }
        Ok(())
    }
    pub(super) fn id(&self, kind: &str) -> String {
        format!("{kind}_{}", &*self.namespace)
    }
}

/// Immutable bytes by SHA-256: records, manifests, private documents, project
/// files and grader files. Contents are private.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Objects(BTreeMap<String, Arc<[u8]>>);

impl Objects {
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&[u8]> {
        self.0.get(id).map(|bytes| &**bytes)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.0.iter().map(|(id, bytes)| (id.as_str(), &**bytes))
    }
    /// Add bytes of the caller, such as a program that a record names.
    #[must_use]
    pub fn with_blob(mut self, bytes: &[u8]) -> Self {
        self.add(bytes.into());
        self
    }
    pub(super) fn add(&mut self, bytes: Arc<[u8]>) -> String {
        let id = hash(&bytes);
        self.0.insert(id.clone(), bytes);
        id
    }
    /// Keep a private document as canonical JSON.
    pub(super) fn keep(&mut self, value: &Value) -> String {
        self.add(value.to_string().into_bytes().into())
    }
    /// Keep a record and a manifest with its direct parents and inputs.
    pub(super) fn record(
        &mut self,
        stamp: &Stamp,
        mut record: Value,
        inputs: &[&str],
        blobs: &[&str],
    ) -> String {
        if record.get("schema_version").is_none() {
            record["schema_version"] = json!("1.0");
        }
        let id = self.keep(&record);
        self.keep(
            &json!({"schema_version":"1.0","kind":"manifest","producer":"authored_1",
            "created_ms":stamp.created_ms,"artifact_kind":record["kind"],"artifact_digest":id,
            "inputs":inputs,"blobs":blobs}),
        );
        id
    }
    pub(super) fn with(mut self, other: &Self) -> Self {
        let other = other.0.iter().map(|(id, b)| (id.clone(), b.clone()));
        self.0.extend(other);
        self
    }
    /// Require that a store still has every record, including those that can
    /// be derived again.
    pub(super) fn stored(&self, object: &mut impl FnMut(&str) -> Option<Vec<u8>>) -> Result<()> {
        for (id, bytes) in self.iter() {
            if object(id).as_deref() != Some(bytes) {
                return Err(Refusal::Blob(id.into()));
            }
        }
        Ok(())
    }
    /// Nothing may be frozen that could not be read back.
    pub(super) fn readable(&self) -> Result<()> {
        if self.0.values().any(|bytes| bytes.len() > MAX_JSON) {
            return Err(Refusal::Limit("record"));
        }
        Ok(())
    }
}

/// Read a stored document. Only its digest is trusted.
pub(super) fn fetch(id: &str, object: &mut impl FnMut(&str) -> Option<Vec<u8>>) -> Result<Value> {
    let bytes = object(id).filter(|bytes| hash(bytes) == id);
    strict::parse(&bytes.ok_or_else(|| Refusal::Blob(id.into()))?)
}

/// A text field of a stored document, or an empty text.
pub(super) fn field<'a>(document: &'a Value, name: &str) -> &'a str {
    document[name].as_str().unwrap_or_default()
}
