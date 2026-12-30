use super::*;
use modernflowbench_core::{context, suite::Tree};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};
pub(super) const CONTENT: Problem = Problem(
    "unsupported",
    "File or total content byte limit exceeded. Select a smaller root.",
);
pub const FILE_MAX: u64 = 16 << 20;
pub const TOTAL: u64 = 512 << 20;
pub const COUNT: usize = 120_000;

use policy::{Finding, Limits, Policy};

struct Row {
    entry: String,
    target: Option<String>,
}

pub struct Scan {
    policy: Policy,
    scope: String,
    matches: BTreeSet<Finding>,
    limits: Limits,
    start: Instant,
    seen: usize,
    path_bytes: usize,
    subdirectory: Option<String>,
    bytes: u64,
    files: BTreeMap<String, Row>,
    pub(super) retained: Option<BTreeMap<String, modernflowbench_core::suite::File>>,
    directories: BTreeSet<String>,
    context: BTreeSet<String>,
    pub(super) excluded: BTreeSet<String>,
    stack: BTreeSet<&'static str>,
    signals: BTreeMap<&'static str, usize>,
    examples: BTreeMap<&'static str, String>,
    roots: BTreeMap<String, BTreeSet<&'static str>>,
}
impl Scan {
    pub fn new(policy: Policy, scope: String) -> Self {
        Self {
            limits: policy.limits,
            policy,
            scope,
            matches: BTreeSet::new(),
            start: Instant::now(),
            seen: 0,
            path_bytes: 0,
            subdirectory: None,
            bytes: 0,
            files: BTreeMap::new(),
            retained: None,
            directories: BTreeSet::new(),
            context: BTreeSet::new(),
            excluded: BTreeSet::new(),
            stack: BTreeSet::new(),
            signals: BTreeMap::new(),
            examples: BTreeMap::new(),
            roots: BTreeMap::new(),
        }
    }
}
type Blobs = Vec<(&'static str, String)>;

fn stack(name: &str) -> Option<&'static str> {
    Some(match name {
        "Cargo.toml" => "rust",
        "go.mod" => "go",
        "package.json" => "node",
        "pyproject.toml" | "requirements.txt" | "setup.py" => "python",
        "pubspec.yaml" => "dart",
        "pom.xml" => "maven",
        "build.gradle" | "build.gradle.kts" => "gradle",
        "Gemfile" => "ruby",
        "composer.json" => "php",
        "Package.swift" => "swift",
        "CMakeLists.txt" => "cmake",
        "Makefile" => "make",
        "Dockerfile" => "docker",
        "compose.yaml" | "compose.yml" | "docker-compose.yml" | "docker-compose.yaml" => "compose",
        _ if name.ends_with(".csproj") => "dotnet",
        _ => return None,
    })
}

impl Scan {
    pub fn remaining(&self) -> Result<u64> {
        checkpoint()?;
        self.limits
            .seconds
            .checked_sub(self.start.elapsed().as_secs())
            .filter(|n| *n > 0)
            .ok_or(Problem(
                "unsupported",
                "Scan time limit exceeded. Select a smaller root.",
            ))
    }
    pub fn step(&mut self) -> Result<()> {
        self.seen += 1;
        if self.seen > self.limits.entries {
            return Err(Problem(
                "unsupported",
                "Scan entry limit exceeded. Select a smaller root.",
            ));
        }
        self.remaining().map(|_| ())
    }
    pub fn account_path(&mut self, path: &str, directory: bool) -> Result<()> {
        if directory {
            self.directories.insert(path.to_owned());
        }
        if self.subdirectory.is_none()
            && let Some((first, _)) = path.split_once('/')
        {
            self.subdirectory = Some(first.to_owned());
        }
        self.path_bytes += path.len();
        if path.len() > 2048 || path.matches('/').count() > 64 || self.path_bytes > 24 << 20 {
            return Err(LIMIT);
        }
        Ok(())
    }
    fn signal(&mut self, id: &str, key: &'static str) {
        // Keep one deterministic source per hint, regardless of scan order.
        let sample = self.examples.entry(key).or_insert_with(|| id.into());
        if id < sample.as_str() {
            id.clone_into(sample);
        }
        *self.signals.entry(key).or_default() += 1
    }
    pub fn report_stop(&self, cause: &Problem) {
        let l = self.limits;
        let _ = writeln!(
            io::stderr(),
            "Incomplete inventory. Scanned {} files, {} bytes, {} entries visited, {} exclusions. Remaining scope unverified. No inventory saved.",
            self.files.len(),
            self.bytes,
            self.seen,
            self.excluded.len()
        );
        let _ = writeln!(
            io::stderr(),
            "Limits {} entries, {} bytes, {} seconds.",
            l.entries,
            l.bytes,
            l.seconds
        );
        if cause.0 == "unsupported"
            && let Some(first) = &self.subdirectory
        {
            if SHOW_PATHS.load(Ordering::Relaxed) {
                let _ = writeln!(
                    io::stderr(),
                    "For a narrower scope, review subdirectory {first:?} and use --working-tree."
                );
            } else {
                let _ = writeln!(
                    io::stderr(),
                    "Example narrower root (relative path SHA-256) {}. Review scope before using --working-tree.",
                    hash(first.as_bytes())
                );
            }
        }
    }
    pub fn available_bytes(&self) -> u64 {
        self.limits.bytes.saturating_sub(self.bytes)
    }
    pub fn add(&mut self, path: &str, exec: bool, data: &[u8]) -> Result<()> {
        self.record(path, exec, data, None)
    }
    pub fn add_link(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let target = std::str::from_utf8(data)
            .map_err(|_| link_error(path, "Use a UTF-8 symbolic link target."))?;
        self.path_bytes += data.len();
        if self.path_bytes > 24 << 20 || data.len() > links::MAX_TARGET {
            return Err(LIMIT);
        }
        self.record(path, false, data, Some(target.to_owned()))
    }
    fn record(
        &mut self,
        path: &str,
        exec: bool,
        data: &[u8],
        target: Option<String>,
    ) -> Result<()> {
        self.bytes += data.len() as u64;
        if self.bytes > self.limits.bytes || data.len() as u64 > FILE_MAX {
            return Err(LIMIT);
        }
        let id = hash(path.as_bytes());
        let content = if let Some(files) = &mut self.retained {
            use modernflowbench_core::suite::File;
            if let Some(reason) = Tree::size_limit(files.len() + 1, self.bytes) {
                return Err(Problem("project_too_large", reason));
            }
            let file = target
                .as_deref()
                .map_or_else(|| File::new(exec, data), File::link);
            let content = file.digest().to_owned();
            files.insert(path.to_owned(), file);
            content
        } else {
            hash(data)
        };
        let kind = if target.is_some() {
            "link"
        } else if exec {
            "1"
        } else {
            "0"
        };
        let row = Row {
            entry: format!("{kind} {content}"),
            target,
        };
        if self.files.insert(path.to_owned(), row).is_some() {
            return Err(SCOPE);
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if let Some(s) = stack(name) {
            self.stack.insert(s);
            self.roots
                .entry(hash(parent.as_bytes()))
                .or_default()
                .insert(s);
            if name == "pubspec.yaml"
                && data
                    .split(|b| *b == b'\n')
                    .any(|l| l.trim_ascii() == b"sdk: flutter")
            {
                self.signal(&id, "flutter_sdk");
                self.stack.insert("flutter");
            }
        }
        if context::classify(path).is_some() {
            self.context.insert(id.clone());
        }
        // Inspect literal markers only. Never expand build or service files.
        let has_line = |marker: &[u8]| {
            data.split(|b| *b == b'\n')
                .any(|l| l.trim_ascii() == marker)
        };
        if matches!(name, "go.work" | "pnpm-workspace.yaml" | "lerna.json")
            || name == "Cargo.toml" && has_line(b"[workspace]")
        {
            self.signal(&id, "workspaces");
        }
        if matches!(
            name,
            "rust-toolchain"
                | "rust-toolchain.toml"
                | ".nvmrc"
                | ".tool-versions"
                | ".python-version"
                | ".fvmrc"
        ) {
            self.signal(&id, "runtime_pins");
        }
        if name == "Makefile"
            && data.split(|b| *b == b'\n').any(|line| {
                let Some(end) = line.iter().position(|b| *b == b':') else {
                    return false;
                };
                end > 0
                    && line.get(end + 1) != Some(&b'=')
                    && line[..end]
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(b))
            })
        {
            self.signal(&id, "make_targets");
        }
        if stack(name) == Some("compose") && has_line(b"services:") {
            self.signal(&id, "service_declarations");
        }
        if path.split('/').any(|p| p == "migrations") {
            self.signal(&id, "migrations");
        }
        if name.ends_with(".lock")
            || matches!(name, "package-lock.json" | "go.sum" | "pnpm-lock.yaml")
        {
            self.signal(&id, "locks")
        }
        if path.contains(".github/workflows/") || name == ".gitlab-ci.yml" {
            self.signal(&id, "ci")
        }
        if path
            .split('/')
            .any(|p| matches!(p, "tests" | "test" | "test_driver" | "integration_test"))
            || name.ends_with("_test.go")
        {
            self.signal(&id, "tests")
        }
        if data.starts_with(b"version https://git-lfs.github.com/spec/") {
            self.signal(&id, "lfs_pointers")
        }
        if name == ".gitmodules" {
            self.signal(&id, "submodules")
        }
        let sensitive_name = context::sensitive_name(name);
        let private_key = context::private_key_header(data);
        if sensitive_name || private_key {
            self.signal(&id, "sensitive_candidates");
        }
        for (rule, found) in [
            ("sensitive_name", sensitive_name),
            ("private_key", private_key),
        ] {
            if !found {
                continue;
            }
            if self.matches.len() >= 4096 {
                return Err(Problem(
                    "unsupported",
                    "Sensitive finding limit exceeded (4096). Review a smaller root with --working-tree.",
                ));
            }
            self.matches.insert(Finding {
                scope: self.scope.clone(),
                path: id.clone(),
                content: content.clone(),
                rule: rule.to_owned(),
            });
        }
        Ok(())
    }
    pub fn working(&mut self, root: &source::Root) -> Result<()> {
        let mut stamps = BTreeMap::new();
        root.walk("", &mut |p, handle, m| {
            let dir = m.is_dir();
            self.step()?;
            self.account_path(p, dir)?;
            let name = p.rsplit('/').next().ok_or(SCOPE)?;
            if name == ".git"
                || dir
                    && matches!(
                        name,
                        "node_modules"
                            | "target"
                            | ".venv"
                            | ".dart_tool"
                            | "__pycache__"
                            | ".handoff"
                    )
            {
                self.excluded.insert(hash(p.as_bytes()));
                return Ok(false);
            }
            stamps.insert(p.to_owned(), (m.ino(), m.ctime(), m.ctime_nsec()));
            if !dir {
                if m.len() > self.available_bytes() || m.len() > FILE_MAX {
                    return Err(CONTENT);
                }
                if m.is_symlink() {
                    if m.nlink() != 1 {
                        return Err(SCOPE);
                    }
                    let target = rustix::fs::readlinkat(handle, "", Vec::new())?;
                    self.add_link(p, target.to_bytes())?;
                } else {
                    let bytes = root.read(p, FILE_MAX.min(self.available_bytes()))?;
                    self.add(p, m.mode() & 0o111 != 0, &bytes)?;
                }
            }
            Ok(true)
        })?;
        for (p, stamp) in stamps {
            self.remaining()?;
            let m = root.meta(&p)?;
            if stamp != (m.ino(), m.ctime(), m.ctime_nsec()) {
                return Err(SCOPE);
            }
        }
        Ok(())
    }
    pub fn producer(&self) -> &'static str {
        if self.files.values().any(|row| row.target.is_some()) {
            "preflight_4"
        } else {
            "preflight_3"
        }
    }
    pub fn finish(self, meta: &Value, git: bool) -> Result<(Value, Blobs, String)> {
        self.remaining()?;
        let edges = links::inspect(
            &self.files,
            |row| row.target.as_deref(),
            |name| self.directories.contains(name),
        )
        .map_err(|(path, reason)| link_error(path, reason))?;
        let mut links = BTreeMap::new();
        let mut rows = BTreeMap::new();
        for (path, row) in &self.files {
            let id = hash(path.as_bytes());
            if let Some(target) = &row.target {
                links.insert(
                    id.clone(),
                    json!({"target":target,"missing":edges[path.as_str()].is_none()}),
                );
            }
            if rows.insert(id, row.entry.clone()).is_some() {
                return Err(SCOPE);
            }
        }
        let snapshot = links::snapshot(rows).to_string();
        let excluded = serde_json::to_string(&self.excluded).map_err(|_| STATE)?;
        let context = serde_json::to_string(&self.context).map_err(|_| STATE)?;
        let inv = json!({"schema_version":"1.0","kind":"inventory","source":meta["source"],"history":meta["history"],
            "vcs":if git{"git"}else{"plain"},"stack":self.stack,"snapshot_digest":hash(snapshot.as_bytes()),
            "context_index_digest":hash(context.as_bytes()),"exclusions_digest":hash(excluded.as_bytes())});
        let (reviewed, open): (Vec<_>, Vec<_>) = self
            .matches
            .iter()
            .partition(|m| self.policy.false_positives.contains(m));
        let mut detail = json!({"version":2,"policy_digest":self.policy.digest,"limits":self.limits,"scope":self.scope,
            "sensitive_review":{"open":open,"false_positives":reviewed},"selection":meta,"files":self.files.len(),"bytes":self.bytes,
            "indicators":self.signals,"indicator_examples":self.examples,"confidence":"heuristic","manifest_roots":self.roots,"eligible_for_execution":false});
        if !links.is_empty() {
            detail["version"] = json!(3);
            detail["links"] = json!(links);
        }
        let source = if meta["source"] == "commit" {
            "Git commit only. Local edits and untracked files excluded."
        } else {
            "Working tree including ignored files except documented exclusions."
        };
        let mut guidance = String::new();
        if let Some(reason) = Tree::size_limit(self.files.len(), self.bytes) {
            guidance.push('\n');
            guidance.push_str(reason);
        }
        if edges.values().any(Option::is_none) {
            guidance.push_str("\nSome link targets are missing. Check links in private discovery.json before building a suite.");
        }
        if self.roots.len() > 1 {
            guidance.push_str(
                "\nMultiple manifest roots. Review entry points and shared dependencies.",
            );
        }
        if !open.is_empty() {
            guidance.push_str(
                "\nReview sensitive matches in private discovery.json before sharing any input.",
            );
        }
        if self.signals.contains_key("lfs_pointers") || self.signals.contains_key("submodules") {
            guidance
                .push_str("\nExternal inputs may be missing. Check assets and submodule scope.");
        }
        let summary = format!(
            "{source}\n{} files   {} bytes   {} excluded entries   {} context candidates\nStack   {}\nManifest roots   {}   Indicators   {}\nSensitive matches   {} open   {} reviewed as false positives.{guidance}\nHeuristics only. No execution or disclosure authorized.",
            self.files.len(),
            self.bytes,
            self.excluded.len(),
            self.context.len(),
            if self.stack.is_empty() {
                "unknown".into()
            } else {
                self.stack.iter().copied().collect::<Vec<_>>().join(", ")
            },
            self.roots.len(),
            detail["indicators"],
            open.len(),
            reviewed.len()
        );
        let blobs = vec![
            ("snapshot.json", snapshot),
            ("exclusions.json", excluded),
            ("context.json", context),
            ("discovery.json", detail.to_string()),
        ];
        self.remaining()?;
        if blobs.iter().any(|(_, b)| b.len() > 32 << 20) {
            return Err(LIMIT);
        }
        Ok((inv, blobs, summary))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_limits_stop_before_publication() {
        let mut count = Scan::new(Policy::load(None).unwrap(), "test".into());
        count.limits.entries = 10_000;
        for _ in 0..10_000 {
            count.step().unwrap();
        }
        assert!(count.step().is_err());
        let mut bytes = Scan::new(Policy::load(None).unwrap(), "test".into());
        bytes.limits.bytes = 8 << 20;
        bytes.add("first", false, &vec![0; 8 << 20]).unwrap();
        assert!(bytes.add("next", false, b"x").is_err());
        let mut keep = Scan::new(Policy::load(None).unwrap(), "test".into());
        keep.retained = Some(BTreeMap::new());
        keep.bytes = 96 << 20;
        assert_eq!(
            keep.add("extra", false, b"x").unwrap_err().0,
            "project_too_large"
        );
        assert!(keep.retained.unwrap().is_empty());
        let mut paths = Scan::new(Policy::load(None).unwrap(), "test".into());
        paths.path_bytes = (24 << 20) - 2;
        paths.account_path("a", false).unwrap();
        paths.add_link("a", b"b").unwrap();
        assert!(paths.add_link("b", b"c").is_err());
        let mut clock = Scan::new(Policy::load(None).unwrap(), "test".into());
        clock.limits.seconds = 1;
        clock.start -= std::time::Duration::from_secs(2);
        assert!(clock.remaining().is_err());
        assert!(clock.step().is_err());
    }
}
