//! Only the generated v3/v4 Cargo.lock layout. Refuse unknown syntax
//! rather than guessing which entries belong to a registry.
use super::super::tree::expected;
use super::{File, Sha};
use std::collections::BTreeSet;

const LOCK: &str = "generated Cargo.lock v3 or v4";
const REGISTRY: &str = r#"source = "registry+https://github.com/rust-lang/crates.io-index""#;

/// A registry package that Cargo.lock names, and the digest of its archive.
pub struct Locked {
    pub name: String,
    pub version: String,
    pub sha256: Sha,
}

impl Locked {
    #[must_use]
    pub fn filename(&self) -> String {
        format!("{}-{}.crate", self.name, self.version)
    }
}

/// The digest of the tree with exactly these archives. It is known before
/// anybody has read one of them.
#[must_use]
pub fn digest(packages: &[Locked]) -> Sha {
    let rows = packages.iter().map(|row| (row.filename(), &row.sha256));
    expected(rows).try_into().expect("sha256")
}

fn field<'a>(line: Option<&'a str>, prefix: &str) -> Result<&'a str, &'static str> {
    line.and_then(|s| s.strip_prefix(prefix))
        .and_then(|s| s.strip_suffix('"'))
        .filter(|s| !s.is_empty() && s.len() <= 100)
        .filter(|s| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
        })
        .ok_or(LOCK)
}

/// All registry packages, or the name of what is not supported.
pub fn packages(file: &File) -> Result<Vec<Locked>, &'static str> {
    if file.target().is_some() || file.bytes().len() > 1 << 20 {
        return Err(LOCK);
    }
    let text = std::str::from_utf8(file.bytes()).map_err(|_| LOCK)?;
    let mut lines = text
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .peekable();
    if !matches!(lines.next(), Some("version = 3" | "version = 4")) {
        return Err(LOCK);
    }
    let mut names = BTreeSet::new();
    let mut packages = Vec::new();
    while let Some(line) = lines.next() {
        if line != "[[package]]" {
            return Err(LOCK);
        }
        let name = field(lines.next(), "name = \"")?;
        let version = field(lines.next(), "version = \"")?;
        if lines.peek().is_some_and(|s| s.starts_with("source")) {
            if lines.next() != Some(REGISTRY) {
                return Err("crates.io packages only");
            }
            let checksum = field(lines.next(), "checksum = \"")?;
            let package = Locked {
                name: name.into(),
                version: version.into(),
                sha256: checksum.to_owned().try_into().map_err(|_| LOCK)?,
            };
            if !names.insert(package.filename()) || names.len() > 1024 {
                return Err(LOCK);
            }
            packages.push(package);
        }
        if lines.next_if_eq(&"dependencies = [").is_some() {
            loop {
                match lines.next() {
                    Some("]") => break,
                    Some(dep) if dep.starts_with(" \"") && dep.ends_with("\",") => (),
                    _ => return Err(LOCK),
                }
            }
        }
    }
    Ok(packages)
}
