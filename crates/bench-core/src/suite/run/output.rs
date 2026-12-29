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

    /// Finish one outermost directory. Its entire subtree contributes once.
    pub fn finish_root(&mut self, path: &str, before: (u64, u64)) {
        let Some(rows) = &mut self.folders else {
            return;
        };
        let files = self.files - before.0;
        let bytes = self.bytes - before.1;
        let name = basename(path);
        if !list_path(name) {
            let total = rows.caches.entry(name.to_owned()).or_default();
            total.files += files;
            total.bytes += bytes;
        } else if valid_path(path) {
            // Independent of directory iteration order, even at the limit.
            rows.paths.insert(path.to_owned(), Counts { files, bytes });
            if rows.paths.len() > MAX_PATHS {
                rows.paths.pop_last();
                rows.unlisted += 1;
            }
        } else {
            rows.unlisted += 1;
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
