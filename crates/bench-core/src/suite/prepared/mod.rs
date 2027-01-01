//! Private inputs of a prepared environment. This document describes the
//! approved build. It cannot authorize a launch or name a host installation.
pub mod lock;
mod preparation;

use super::{File, Refusal, Result, Sha, Tree, hash, strict, tree::valid_path};
pub use preparation::Preparation;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const FORMAT: &str = "prepared-environment-1";
const MAX_RECORD: usize = 1 << 20;

/// A template supplies defaults. Review edits to the exact argument vector
/// before building. The root is project-relative and the artifact is relative to `/tmp/out`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub root: String,
    pub argv: Vec<String>,
    pub artifact: String,
    /// Digests of separately approved inputs, absent for a standalone build.
    pub packages_digest: Option<Sha>,
    pub services_digest: Option<Sha>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub sha256: Sha,
    pub bytes: u64,
    pub executable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub memory_bytes: u64,
    pub scratch_bytes: u64,
    pub tasks: u64,
    pub cpu_percent: u64,
    pub timeout_seconds: u64,
}

/// The most processes and threads at the same time, for preparation and grading.
/// It is also the default. The example for `bench plan` gives an agent no more,
/// so an edit has as much room in its grade as when the agent tried it.
pub const TASKS: u64 = 1024;

impl Limits {
    #[must_use]
    pub fn valid(&self) -> bool {
        (64 << 20..=64 << 30).contains(&self.memory_bytes)
            && self.memory_bytes.is_multiple_of(4096)
            && (1 << 20..=self.memory_bytes).contains(&self.scratch_bytes)
            && self.scratch_bytes.is_multiple_of(4096)
            && (8..=TASKS).contains(&self.tasks)
            && (100..=6400).contains(&self.cpu_percent)
            && (1..=3600).contains(&self.timeout_seconds)
    }
}

pub const LIMITS: Limits = Limits {
    memory_bytes: 512 << 20,
    scratch_bytes: 256 << 20,
    tasks: TASKS,
    cpu_percent: 100,
    timeout_seconds: 30,
};

/// Key tools by their *sandbox* paths. The same bytes at the same mount
/// point can come from another installation after a system update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    format: String,
    pub manifest_digest: Sha,
    pub snapshot_digest: Sha,
    pub lockfiles: BTreeMap<String, Sha>,
    pub recipe: Recipe,
    pub platform: String,
    pub tools: BTreeMap<String, Tool>,
    pub unpinned: Vec<String>,
    pub driver_digest: Sha,
    pub limits: Limits,
}

impl Record {
    pub fn new(
        manifest_digest: Sha,
        tree: &Tree,
        locks: &[String],
        recipe: Recipe,
        tools: BTreeMap<String, Tool>,
        driver_digest: Sha,
    ) -> Result<Self> {
        let mut lockfiles = BTreeMap::new();
        for path in locks {
            let file = tree
                .files()
                .get(path)
                .ok_or_else(|| Refusal::Blob(path.clone()))?;
            lockfiles.insert(path.clone(), file.digest().to_owned().try_into()?);
        }
        let record = Self {
            format: FORMAT.into(),
            manifest_digest,
            snapshot_digest: tree.digest().to_owned().try_into()?,
            lockfiles,
            recipe,
            platform: "linux-x86_64".into(),
            tools,
            unpinned: vec!["/usr".into()],
            driver_digest,
            limits: LIMITS,
        };
        record.check()?;
        Ok(record)
    }

    pub fn with_limits(mut self, limits: Limits) -> Result<Self> {
        self.limits = limits;
        self.check()?;
        Ok(self)
    }

    fn check(&self) -> Result<()> {
        if self.format != FORMAT
            || self.platform != "linux-x86_64"
            || self.unpinned != ["/usr"]
            || !self.limits.valid()
        {
            return Err(Refusal::Format("prepared environment"));
        }
        let recipe = &self.recipe;
        for path in self.lockfiles.keys().chain([&recipe.artifact]) {
            if !valid_path(path) {
                return Err(Refusal::Path(path.clone()));
            }
        }
        if !recipe.root.is_empty() && !valid_path(&recipe.root) {
            return Err(Refusal::Path(recipe.root.clone()));
        }
        if self.tools.len() > 4096 || self.lockfiles.len() > 1024 || self.bytes().len() > MAX_RECORD
        {
            return Err(Refusal::Limit("prepared environment"));
        }
        for (path, tool) in &self.tools {
            if !(path.starts_with("/tools/") || path.starts_with("/usr/"))
                || !valid_path(&path[1..])
                || !(1..=strict::SAFE).contains(&tool.bytes)
            {
                return Err(Refusal::Path(path.clone()));
            }
        }
        let args = &recipe.argv;
        if args.len() > 128
            || args.iter().any(|a| a.len() > 4096 || a.contains('\0'))
            || !args
                .first()
                .and_then(|path| self.tools.get(path))
                .is_some_and(|t| t.executable)
        {
            return Err(Refusal::Config("build argv"));
        }
        Ok(())
    }

    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        json!(self).to_string().into_bytes()
    }

    #[must_use]
    pub fn digest(&self) -> String {
        hash(&self.bytes())
    }

    /// Reopen data only. The controller must acquire and check the actual
    /// files and obtain permission separately before any execution.
    pub fn read(bytes: &[u8], expected: &str) -> Result<Self> {
        if bytes.len() > MAX_RECORD {
            return Err(Refusal::Limit("prepared environment"));
        }
        let record: Self = strict::typed(&strict::import(bytes)?, "prepared environment")?;
        record.check()?;
        if record.bytes() != bytes || hash(bytes) != expected {
            return Err(Refusal::Mismatch);
        }
        Ok(record)
    }
}

#[cfg(test)]
mod tests;
