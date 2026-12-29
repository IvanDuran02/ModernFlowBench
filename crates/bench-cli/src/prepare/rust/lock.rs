//! Only the generated v3/v4 Cargo.lock layout. Refuse unknown syntax
//! rather than guessing which entries belong to a registry.
use super::super::{Error, Package, Proposal, Result};
use std::collections::BTreeSet;

const LOCK: Error = Error::Unsupported("generated Cargo.lock v3 or v4");
const REGISTRY: &str = r#"source = "registry+https://github.com/rust-lang/crates.io-index""#;

fn field<'a>(line: Option<&'a str>, prefix: &str) -> Result<&'a str> {
    line.and_then(|s| s.strip_prefix(prefix))
        .and_then(|s| s.strip_suffix('"'))
        .filter(|s| !s.is_empty() && s.len() <= 100)
        .filter(|s| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
        })
        .ok_or(LOCK)
}

pub(in crate::prepare) fn packages(proposal: &Proposal) -> Result<Vec<Package>> {
    let record = proposal.review();
    if record.recipe.services_digest.is_some() {
        return Err(Error::Unsupported("Cargo archives with Python services"));
    }
    if record.recipe.packages_digest.is_some() {
        return Err(Error::Unsupported("packages already attached"));
    }
    let [path] = record.lockfiles.keys().collect::<Vec<_>>()[..] else {
        return Err(LOCK);
    };
    let file = &proposal.start.source.files()[path];
    if path.rsplit('/').next() != Some("Cargo.lock") {
        return Err(LOCK);
    }
    let packages = parse(file)?;
    if packages.is_empty() {
        return Err(Error::Unsupported("no registry dependencies"));
    }
    Ok(packages)
}

pub(in crate::prepare) fn parse(file: &modernflowbench_core::suite::File) -> Result<Vec<Package>> {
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
                return Err(Error::Unsupported("crates.io packages only"));
            }
            let checksum = field(lines.next(), "checksum = \"")?;
            let package = Package {
                name: name.into(),
                version: version.into(),
                sha256: checksum.to_owned().try_into().map_err(|_| LOCK)?,
                bytes: 0,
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
