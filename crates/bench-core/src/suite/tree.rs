//! Immutable source trees and the edits between them. Trees stay in memory,
//! so the limits below are lower than those of discovery.
use super::{Refusal, Result, Sha, hash, inventory::digest, links};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, OnceLock},
};

pub const MAX_FILE: usize = 16 << 20;
pub const MAX_FILES: usize = 20_000;
pub const MAX_BYTES: usize = 96 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Plain,
    Executable,
    Link,
}

/// A regular file or a symbolic link. Copies share immutable bytes only.
#[derive(Clone)]
pub struct File {
    mode: Mode,
    bytes: Arc<[u8]>,
    digest: Arc<str>,
}

impl File {
    #[must_use]
    pub fn new(exec: bool, bytes: &[u8]) -> Self {
        Self::with_mode(if exec { Mode::Executable } else { Mode::Plain }, bytes)
    }
    /// The exact UTF-8 target. Tree construction validates it in context.
    #[must_use]
    pub fn link(target: &str) -> Self {
        Self::with_mode(Mode::Link, target.as_bytes())
    }
    fn with_mode(mode: Mode, bytes: &[u8]) -> Self {
        Self {
            mode,
            bytes: bytes.into(),
            digest: hash(bytes).into(),
        }
    }
    #[must_use]
    pub fn exec(&self) -> bool {
        self.mode == Mode::Executable
    }
    #[must_use]
    pub fn target(&self) -> Option<&str> {
        (self.mode == Mode::Link).then(|| std::str::from_utf8(&self.bytes).expect("link from str"))
    }
    /// Regular contents or the target text itself. Never dereference a link.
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
}

/// The digest of a tree of plain files that nobody has read yet.
pub(super) fn expected<'a>(files: impl Iterator<Item = (String, &'a Sha)>) -> String {
    let row = |(path, sha): (String, &Sha)| (hash(path.as_bytes()), format!("0 {}", &**sha));
    digest(&links::snapshot(files.map(row).collect()))
}

/// The entry format of the discovery snapshot.
pub(super) fn entry(file: &File) -> String {
    let kind = match file.mode {
        Mode::Plain => "0",
        Mode::Executable => "1",
        Mode::Link => "link",
    };
    format!("{kind} {}", file.digest)
}

impl PartialEq for File {
    fn eq(&self, other: &Self) -> bool {
        (self.mode, &self.digest) == (other.mode, &other.digest)
    }
}
impl Eq for File {}

// Private contents must not reach a panic message.
impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&entry(self))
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

/// Whether a project-relative path can be represented in a source tree.
#[must_use]
pub fn valid_path(path: &str) -> bool {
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
/// Whether something at this path would change what a rule covers. A new file
/// above it would leave no room for it.
pub(super) fn collides(rule: &str, path: &str) -> bool {
    covers(rule, path) || covers(path, rule)
}
pub(super) fn valid_rule(rule: &str) -> bool {
    valid_path(rule.strip_suffix('/').unwrap_or(rule))
}

fn blocks(files: &BTreeMap<String, File>, path: &str) -> bool {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.match_indices('/')
        .any(|(end, _)| files.contains_key(&path[..end]))
}

/// Relative paths and files, checked for escapes, collisions and size.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    files: BTreeMap<String, File>,
    /// Direct edges. The entry itself keeps the original spelling.
    pub(super) links: BTreeMap<String, String>,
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
    /// The first project limit exceeded by this selection. Discovery can
    /// still save a larger inventory and explain how to narrow the scope.
    #[must_use]
    pub fn size_limit(entries: usize, bytes: u64) -> Option<&'static str> {
        if entries > MAX_FILES {
            Some("A suite accepts at most 20,000 files and links. Select a smaller project root.")
        } else if bytes > MAX_BYTES as u64 {
            Some(
                "A suite accepts at most 96 MiB of project files and link text. Select a smaller project root.",
            )
        } else {
            None
        }
    }
    // Size, names and file/folder collisions apply even to private evidence.
    // Only entries that will form a tree need link resolution.
    pub(super) fn check_entries(files: &BTreeMap<String, File>) -> Result<()> {
        if files.values().any(|f| f.bytes.len() > MAX_FILE) {
            return Err(Refusal::Limit(
                "A project file exceeds 16 MiB. Split the file or select a smaller root.",
            ));
        }
        let bytes = files.values().map(|f| f.bytes.len() as u64).sum();
        if let Some(reason) = Self::size_limit(files.len(), bytes) {
            return Err(Refusal::Limit(reason));
        }
        let wrong = |path: &&String| !valid_path(path) || blocks(files, path);
        if let Some(path) = files.keys().find(wrong) {
            return Err(Refusal::Path(path.clone()));
        }
        Ok(())
    }
    pub fn new(files: BTreeMap<String, File>) -> Result<Self> {
        Self::checked(
            files,
            "Select the missing link target or remove the link before building a suite.",
        )
    }
    pub(super) fn checked(
        files: BTreeMap<String, File>,
        missing_target: &'static str,
    ) -> Result<Self> {
        Self::check_entries(&files)?;
        let edges = links::inspect(&files, File::target, |_| false)
            .map_err(|(path, reason)| Refusal::Link(path.into(), reason))?;
        let mut links = BTreeMap::new();
        for (path, dest) in edges {
            let name = dest.ok_or_else(|| Refusal::Link(path.into(), missing_target))?;
            links.insert(path.into(), name.into());
        }
        Ok(Self {
            files,
            links,
            digest: OnceLock::new(),
        })
    }
    #[must_use]
    pub fn has_links(&self) -> bool {
        !self.links.is_empty()
    }
    #[must_use]
    pub fn is_link(&self, path: &str) -> bool {
        self.links.contains_key(path)
    }
    /// Whether nothing can be at this path, because a file is in the place of a
    /// folder above it. A path that ends with `/` means the same without it.
    pub(super) fn blocks(&self, path: &str) -> bool {
        blocks(&self.files, path)
    }
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, File> {
        &self.files
    }
    /// Same value as the discovery snapshot digest for these files.
    #[must_use]
    pub fn digest(&self) -> &str {
        self.digest.get_or_init(|| digest(&self.snapshot()))
    }
    pub(super) fn snapshot(&self) -> Value {
        let entry = |(path, file): (&String, &File)| (hash(path.as_bytes()), entry(file));
        links::snapshot(self.files.iter().map(entry).collect())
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
    pub(super) fn format(&self) -> &'static str {
        if self
            .0
            .values()
            .flatten()
            .any(|file| file.target().is_some())
        {
            "edit-2"
        } else {
            "edit-1"
        }
    }
    /// Read an edit whose rows have the format of [`entry`].
    pub(super) fn load(
        format: &str,
        rows: &BTreeMap<String, Option<String>>,
        blob: &mut impl FnMut(&str) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let mut file = |row: &String| -> Result<File> {
            let (mode, id) = row.split_once(' ').ok_or(Refusal::Format("edit"))?;
            match mode {
                "0" | "1" => Ok(File::new(mode == "1", &blob(id)?)),
                "link" => Ok(File::link(
                    std::str::from_utf8(&blob(id)?).map_err(|_| Refusal::Format("link"))?,
                )),
                _ => Err(Refusal::Format("edit")),
            }
        };
        let row = |(path, row): (&String, &Option<String>)| {
            Ok((path.clone(), row.as_ref().map(&mut file).transpose()?))
        };
        let patch = Self(rows.iter().map(row).collect::<Result<_>>()?);
        if patch.format() != format {
            return Err(Refusal::Format("edit"));
        }
        Ok(patch)
    }
    /// Capture an edit relative to the tree the worker actually started from.
    /// Files a profile removed beforehand are not part of the edit.
    #[must_use]
    pub fn between(start: &Tree, end: &Tree) -> Self {
        Self::from_files(start, &end.files)
    }
    pub(super) fn from_files(start: &Tree, end: &BTreeMap<String, File>) -> Self {
        let start = &start.files;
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
        Tree::new(self.apply_files(base))
    }
    pub(super) fn apply_files(&self, base: &Tree) -> BTreeMap<String, File> {
        let mut files = base.files.clone();
        for (path, file) in &self.0 {
            match file {
                Some(file) => files.insert(path.clone(), file.clone()),
                None => files.remove(path),
            };
        }
        files
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
    /// The new state of each path, or `None` for a deleted file.
    pub fn files(&self) -> impl Iterator<Item = (&str, Option<&File>)> {
        let files = self.0.iter();
        files.map(|(path, file)| (path.as_str(), file.as_ref()))
    }
    /// Leave out these paths, which have to be sorted.
    pub(super) fn without(&self, paths: &[String]) -> Self {
        let mut files = self.0.clone();
        files.retain(|path, _| paths.binary_search(path).is_err());
        Self(files)
    }
}
