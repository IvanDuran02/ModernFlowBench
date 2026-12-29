//! Immutable source trees and the edits between them. Trees stay in memory,
//! so the limits below are lower than those of discovery.
use super::{Refusal, Result, hash, inventory::digest};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, OnceLock},
};

pub const MAX_FILE: usize = 16 << 20;
const MAX_FILES: usize = 10_000;
const MAX_BYTES: usize = 64 << 20;

/// File contents with the executable bit. Copies share immutable bytes only.
#[derive(Clone)]
pub struct File {
    exec: bool,
    bytes: Arc<[u8]>,
    digest: Arc<str>,
}

impl File {
    #[must_use]
    pub fn new(exec: bool, bytes: &[u8]) -> Self {
        Self {
            exec,
            bytes: bytes.into(),
            digest: hash(bytes).into(),
        }
    }
    #[must_use]
    pub fn exec(&self) -> bool {
        self.exec
    }
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// SHA-256 of the exact bytes.
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub(super) fn shared(&self) -> Arc<[u8]> {
        self.bytes.clone()
    }
    /// The entry format of the discovery snapshot.
    fn entry(&self) -> String {
        format!("{} {}", u8::from(self.exec), self.digest)
    }
}

impl PartialEq for File {
    fn eq(&self, other: &Self) -> bool {
        (self.exec, &self.digest) == (other.exec, &other.digest)
    }
}
impl Eq for File {}

// Private contents must not reach a panic message.
impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.entry())
    }
}

/// A file as it appears in an authored document.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Content {
    exec: bool,
    encoding: Encoding,
    data: String,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Encoding {
    Utf8,
    Hex,
}

impl Content {
    pub(super) fn decode(&self) -> Result<File> {
        let bytes = match self.encoding {
            Encoding::Utf8 => return Ok(File::new(self.exec, self.data.as_bytes())),
            Encoding::Hex => unhex(&self.data).ok_or(Refusal::Format("hex"))?,
        };
        Ok(File::new(self.exec, &bytes))
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    let bytes = pairs
        .iter()
        .map(|[a, b]| Some(nibble(*a)? << 4 | nibble(*b)?));
    rest.is_empty().then(|| bytes.collect())?
}

pub(super) fn valid_path(path: &str) -> bool {
    path.len() <= 2048
        && path.matches('/').count() <= 64
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part.len() <= 255
                && !part.eq_ignore_ascii_case(".git")
        })
}

/// A rule names a file, or a folder with everything below it. Folders may end
/// with `/`. Both spellings mean the same, so that neither covers nothing.
pub(super) fn covers(rule: &str, path: &str) -> bool {
    let rest = path.strip_prefix(rule.strip_suffix('/').unwrap_or(rule));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
pub(super) fn valid_rule(rule: &str) -> bool {
    valid_path(rule.strip_suffix('/').unwrap_or(rule))
}

/// Relative paths and files, checked for escapes, collisions and size.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    files: BTreeMap<String, File>,
    /// Every driver call needs it, and large trees take milliseconds to hash.
    digest: OnceLock<String>,
}

impl PartialEq for Tree {
    fn eq(&self, other: &Self) -> bool {
        self.files == other.files
    }
}
impl Eq for Tree {}

impl Tree {
    pub fn new(files: BTreeMap<String, File>) -> Result<Self> {
        if files.len() > MAX_FILES
            || files.values().any(|f| f.bytes.len() > MAX_FILE)
            || files.values().map(|f| f.bytes.len()).sum::<usize>() > MAX_BYTES
        {
            return Err(Refusal::Limit("tree"));
        }
        let digest = OnceLock::new();
        let tree = Self { files, digest };
        let wrong = |path: &&String| !valid_path(path) || tree.blocks(path);
        if let Some(path) = tree.files.keys().find(wrong) {
            return Err(Refusal::Path(path.clone()));
        }
        Ok(tree)
    }
    /// Whether nothing can be at this path, because a file is in the place of a
    /// folder above it. A path that ends with `/` means the same without it.
    pub(super) fn blocks(&self, path: &str) -> bool {
        let path = path.strip_suffix('/').unwrap_or(path);
        path.match_indices('/')
            .any(|(end, _)| self.files.contains_key(&path[..end]))
    }
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, File> {
        &self.files
    }
    /// Same value as the discovery snapshot digest for these files.
    #[must_use]
    pub fn digest(&self) -> &str {
        self.digest.get_or_init(|| digest(&json!(self.snapshot())))
    }
    pub(super) fn snapshot(&self) -> BTreeMap<String, String> {
        let entry = |(path, file): (&String, &File)| (hash(path.as_bytes()), file.entry());
        self.files.iter().map(entry).collect()
    }
}

/// Added, changed and deleted files, with complete contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch(BTreeMap<String, Option<File>>);

impl Patch {
    pub(super) fn decode(files: &BTreeMap<String, Option<Content>>) -> Result<Self> {
        let file = |(path, content): (&String, &Option<Content>)| {
            let file = content.as_ref().map(Content::decode).transpose()?;
            Ok((path.clone(), file))
        };
        files.iter().map(file).collect::<Result<_>>().map(Self)
    }
    /// Capture an edit relative to the tree the worker actually started from.
    /// Files a profile removed beforehand are not part of the edit.
    #[must_use]
    pub fn between(start: &Tree, end: &Tree) -> Self {
        let (start, end) = (&start.files, &end.files);
        let deleted = start.keys().filter(|path| !end.contains_key(*path));
        let changed = end
            .iter()
            .filter(|(path, file)| start.get(*path) != Some(file));
        Self(
            deleted
                .map(|path| (path.clone(), None))
                .chain(changed.map(|(path, file)| (path.clone(), Some(file.clone()))))
                .collect(),
        )
    }
    pub fn apply(&self, base: &Tree) -> Result<Tree> {
        let mut files = base.files.clone();
        for (path, file) in &self.0 {
            match file {
                Some(file) => files.insert(path.clone(), file.clone()),
                None => files.remove(path),
            };
        }
        Tree::new(files)
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}
