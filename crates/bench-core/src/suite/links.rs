//! Inspect the selected names and target text only. Neither the checkout nor
//! the worker's filesystem participates in deciding where a link points.
use super::tree::valid_path;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MAX_TARGET: usize = 2048;
const INVALID: &str = "Use a relative file target inside the project. Put any .. components first.";
const DIRECTORY: &str =
    "Directory links are unsupported. Select the real directory or link individual files.";
const CHAIN: &str = "Remove the symbolic link loop or shorten the chain to at most 40 links.";

/// A parent step after a named component could undo a link instead of a
/// directory. Accept parent steps only while still in the link's own ancestry.
pub(super) fn destination(path: &str, target: &str) -> Result<String, &'static str> {
    if target.is_empty() || target.len() > MAX_TARGET || target.starts_with('/') {
        return Err(INVALID);
    }
    let mut parts: Vec<_> = path.split('/').collect();
    parts.pop();
    let mut descending = false;
    for part in target.split('/') {
        match part {
            "" | "." => (),
            ".." if !descending => {
                parts.pop().ok_or(INVALID)?;
            }
            ".." => return Err(INVALID),
            _ => {
                parts.push(part);
                descending = true;
            }
        }
    }
    if !descending || target.ends_with('/') || target.ends_with("/.") {
        return Err(DIRECTORY);
    }
    let name = parts.join("/");
    valid_path(&name).then_some(name).ok_or(INVALID)
}

/// Direct edges between selected entries. A chain ending outside the selection
/// has no destination for any of its links. Discovery reports those names and
/// a suite requires a complete graph. Discovery may also know about empty
/// or excluded directories that have no file rows.
pub fn inspect<T>(
    files: &BTreeMap<String, T>,
    target: impl Fn(&T) -> Option<&str>,
    directory: impl Fn(&str) -> bool,
) -> Result<BTreeMap<&str, Option<&str>>, (&str, &'static str)> {
    let mut edges = BTreeMap::new();
    for (path, file) in files {
        let Some(text) = target(file) else { continue };
        let path = path.as_str();
        let name = destination(path, text).map_err(|reason| (path, reason))?;
        let dest = files.get_key_value(&name).map(|(key, _)| key.as_str());
        if dest.is_none() {
            let prefix = format!("{name}/");
            if directory(&name)
                || files
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(key, _)| key.starts_with(&prefix))
                || name
                    .match_indices('/')
                    .any(|(i, _)| files.contains_key(&name[..i]))
            {
                return Err((path, DIRECTORY));
            }
        }
        edges.insert(path, dest);
    }
    let mut missing = Vec::new();
    for &path in edges.keys() {
        let mut at = path;
        let mut hops = 0;
        while let Some(next) = edges.get(at) {
            hops += 1;
            if hops > 40 {
                return Err((path, CHAIN));
            }
            let Some(next) = next else {
                missing.push(path);
                break;
            };
            at = next;
        }
    }
    for path in missing {
        edges.insert(path, None);
    }
    Ok(edges)
}

/// Legacy snapshots of regular files retain their original bytes.
#[must_use]
pub fn snapshot(files: BTreeMap<String, String>) -> Value {
    if files.values().any(|row| row.starts_with("link ")) {
        json!({"format":"tree-2","files":files})
    } else {
        json!(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_checked_against_selected_names_only() {
        let mut files = BTreeMap::from([
            ("file".into(), None),
            ("src/name".into(), Some(".././file")),
            ("alias".into(), Some("src//name")),
        ]);
        let check = |files: &BTreeMap<String, Option<&str>>| {
            inspect(files, |v| *v, |_| false)
                .map(|_| ())
                .map_err(|(_, reason)| reason)
        };
        assert_eq!(check(&files), Ok(()));
        for (text, reason) in [
            ("/file", INVALID),
            ("../file", INVALID),
            ("src/../../file", INVALID),
            ("src/name/../file", INVALID),
            ("", INVALID),
            ("a\0b", INVALID),
            (".git/HEAD", INVALID),
            ("src", DIRECTORY),
            ("src/name/file", DIRECTORY),
            (".", DIRECTORY),
            ("file/", DIRECTORY),
            ("file/.", DIRECTORY),
            ("alias", CHAIN),
        ] {
            files.insert("alias".into(), Some(text));
            assert_eq!(check(&files), Err(reason), "{text}");
        }
        let long = "./".repeat(MAX_TARGET / 2) + "file";
        files.insert("alias".into(), Some(&long));
        assert_eq!(check(&files), Err(INVALID));
        files.insert("alias".into(), Some("src/name"));
        files.insert("src/name".into(), Some("../alias"));
        assert_eq!(check(&files), Err(CHAIN));
        files.insert("src/name".into(), Some("../missing"));
        assert_eq!(
            inspect(&files, |v| *v, |_| false).unwrap(),
            BTreeMap::from([("alias", None), ("src/name", None)])
        );
        let mut chain = BTreeMap::from([("0".to_string(), String::new())]);
        for i in 1..=41 {
            chain.insert(i.to_string(), (i - 1).to_string());
            assert_eq!(
                inspect(&chain, |v| (!v.is_empty()).then_some(v.as_str()), |_| false).is_ok(),
                i <= 40
            );
        }
    }
}
