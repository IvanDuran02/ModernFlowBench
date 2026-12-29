//! Private details of the outermost directories left out of one capture.
use super::{GeneratedDirs, Omitted, folders};
use crate::suite::{strict::SAFE, tree::valid_path};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_PATHS: usize = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub files: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folders {
    /// Names that can plausibly hold source, in project-relative order.
    pub paths: BTreeMap<String, Counts>,
    /// Tool directories share one row per name, regardless of depth.
    pub caches: BTreeMap<String, Counts>,
    /// Roots represented in neither map. Their files still count.
    pub unlisted: u64,
}

fn list_path(name: &str) -> bool {
    matches!(name, "build" | "dist" | "target" | "venv" | "node_modules")
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

impl Default for Omitted {
    fn default() -> Self {
        Self {
            files: 0,
            bytes: 0,
            folders: Some(Folders::default()),
        }
    }
}

impl Omitted {
    /// Start a capture. Plans made with the first list only record totals.
    #[must_use]
    pub fn for_policy(policy: Option<&GeneratedDirs>) -> Self {
        Self {
            folders: policy.filter(|p| p.detailed()).map(|_| Folders::default()),
            ..Self::default()
        }
    }

    pub(super) fn consistent(&self, policy: &GeneratedDirs) -> bool {
        let Some(rows) = &self.folders else {
            return !policy.detailed();
        };
        if !policy.detailed()
            || rows.paths.len() > MAX_PATHS
            || rows.unlisted > SAFE
            || rows.paths.keys().any(|p| {
                !valid_path(p)
                    || !list_path(basename(p))
                    || !policy.matches(p)
                    || folders(p).any(|parent| policy.matches(parent))
            })
            || rows
                .caches
                .keys()
                .any(|name| name.contains('/') || list_path(name) || !policy.named(name))
        {
            return false;
        }
        let (mut files, mut bytes) = (self.files, self.bytes);
        for row in rows.paths.values().chain(rows.caches.values()) {
            if row.files > files || row.bytes > bytes || (row.files == 0 && row.bytes != 0) {
                return false;
            }
            files -= row.files;
            bytes -= row.bytes;
        }
        (files == 0 && bytes == 0) || (rows.unlisted > 0 && files > 0)
    }
}

/// Candidates for the private path rows of one capture. Keep at most
/// MAX_PATHS per name until we know how common each of the five names is.
#[derive(Default)]
pub struct OutputRoots {
    by_name: BTreeMap<String, Candidates>,
}

#[derive(Default)]
struct Candidates {
    seen: u64,
    paths: BTreeMap<(bool, String), Counts>,
}

impl OutputRoots {
    /// Count one outermost directory and its entire subtree once.
    pub fn finish_root(&mut self, omitted: &mut Omitted, path: &str, before: (u64, u64)) {
        let Some(rows) = &mut omitted.folders else {
            return;
        };
        let files = omitted.files - before.0;
        let bytes = omitted.bytes - before.1;
        let name = basename(path);
        if !list_path(name) {
            let total = rows.caches.entry(name.to_owned()).or_default();
            total.files += files;
            total.bytes += bytes;
            return;
        }
        // Even an unrepresentable path counts towards its name's frequency.
        let group = self.by_name.entry(name.to_owned()).or_default();
        group.seen += 1;
        rows.unlisted += 1;
        if valid_path(path) {
            group
                .paths
                .insert((files == 0, path.to_owned()), Counts { files, bytes });
            if group.paths.len() > MAX_PATHS {
                group.paths.pop_last();
            }
        }
    }

    /// Prefer roots containing files, then rarer names, then earlier paths.
    #[must_use]
    pub fn finish(self, mut omitted: Omitted) -> Omitted {
        if let Some(rows) = &mut omitted.folders {
            let mut ranked = BTreeMap::new();
            for group in self.by_name.into_values() {
                for ((empty, path), counts) in group.paths {
                    ranked.insert((empty, group.seen, path), counts);
                }
            }
            for ((_, _, path), counts) in ranked.into_iter().take(MAX_PATHS) {
                rows.paths.insert(path, counts);
                rows.unlisted -= 1;
            }
        }
        omitted
    }
}

#[test]
fn bounded_candidates_still_count_every_root_for_rarity() {
    let mut roots = OutputRoots::default();
    let mut total = Omitted::default();
    for n in 0..17 {
        roots.finish_root(&mut total, &format!("a/{n}/target"), (0, 0));
        roots.finish_root(&mut total, &format!("z/{n}/build"), (0, 0));
    }
    assert_eq!(roots.by_name["target"].paths.len(), 16);
    roots.finish_root(&mut total, "bad\nname/target", (0, 0));
    let rows = roots.finish(total).folders.unwrap();
    assert_eq!(rows.unlisted, 19);
    assert_eq!(rows.paths.len(), 16);
    assert!(rows.paths.keys().all(|path| path.ends_with("/build")));
}
