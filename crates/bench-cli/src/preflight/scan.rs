use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
pub const FILE_MAX: u64 = 16 << 20;
pub const TOTAL: u64 = 512 << 20;
pub const COUNT: usize = 120_000;

struct Limits {
    entries: usize,
    bytes: u64,
    seconds: u64,
}

pub struct Scan {
    limits: Limits,
    start: Instant,
    seen: usize,
    path_bytes: usize,
    bytes: u64,
    files: BTreeMap<String, String>,
    context: BTreeSet<String>,
    excluded: BTreeSet<String>,
    stack: BTreeSet<&'static str>,
    signals: BTreeMap<&'static str, usize>,
    roots: BTreeMap<String, BTreeSet<&'static str>>,
}
impl Default for Scan {
    fn default() -> Self {
        Self {
            limits: Limits {
                entries: COUNT,
                bytes: TOTAL,
                seconds: 120,
            },
            start: Instant::now(),
            seen: 0,
            path_bytes: 0,
            bytes: 0,
            files: BTreeMap::new(),
            context: BTreeSet::new(),
            excluded: BTreeSet::new(),
            stack: BTreeSet::new(),
            signals: BTreeMap::new(),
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
            .ok_or(LIMIT)
    }
    pub fn step(&mut self) -> Result<()> {
        checkpoint()?;
        self.seen += 1;
        if self.seen > self.limits.entries
            || self.start.elapsed() >= Duration::from_secs(self.limits.seconds)
        {
            return Err(LIMIT);
        }
        Ok(())
    }
    pub fn account_path(&mut self, path: &str) -> Result<()> {
        self.path_bytes += path.len();
        if path.len() > 2048 || path.matches('/').count() > 64 || self.path_bytes > 24 << 20 {
            return Err(LIMIT);
        }
        Ok(())
    }
    fn signal(&mut self, key: &'static str) {
        *self.signals.entry(key).or_default() += 1
    }
    pub fn counts(&self) -> (usize, u64) {
        (self.files.len(), self.bytes)
    }
    pub fn add(&mut self, path: &str, exec: bool, data: &[u8]) -> Result<()> {
        self.bytes += data.len() as u64;
        if self.bytes > self.limits.bytes || data.len() as u64 > FILE_MAX {
            return Err(LIMIT);
        }
        let id = hash(path.as_bytes());
        if self
            .files
            .insert(id.clone(), format!("{} {}", u8::from(exec), hash(data)))
            .is_some()
        {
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
                self.stack.insert("flutter");
            }
        }
        if matches!(
            name,
            "AGENTS.md"
                | "CLAUDE.md"
                | "GEMINI.md"
                | "SKILL.md"
                | "MEMORY.md"
                | "copilot-instructions.md"
                | "README.md"
                | ".cursorrules"
        ) || path
            .split('/')
            .any(|p| matches!(p, ".cursor" | ".claude" | ".codex" | ".agents"))
        {
            self.context.insert(id);
        }
        if name.ends_with(".lock")
            || matches!(name, "package-lock.json" | "go.sum" | "pnpm-lock.yaml")
        {
            self.signal("locks")
        }
        if path.contains(".github/workflows/") || name == ".gitlab-ci.yml" {
            self.signal("ci")
        }
        if path
            .split('/')
            .any(|p| matches!(p, "tests" | "test" | "test_driver" | "integration_test"))
            || name.ends_with("_test.go")
        {
            self.signal("tests")
        }
        if data.starts_with(b"version https://git-lfs.github.com/spec/") {
            self.signal("lfs_pointers")
        }
        if name == ".gitmodules" {
            self.signal("submodules")
        }
        if name == ".env"
            || name.starts_with(".env.")
            || name.ends_with(".pem")
            || name.ends_with(".key")
            || data
                .split(|b| *b == b'\n')
                .any(|line| line.starts_with(b"-----BEGIN ") && line.ends_with(b"PRIVATE KEY-----"))
        {
            self.signal("sensitive_candidates");
        }
        Ok(())
    }
    pub fn working(&mut self, root: &source::Root) -> Result<()> {
        let mut stamps = BTreeMap::new();
        root.walk("", &mut |p, dir| {
            self.step()?;
            self.account_path(p)?;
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
            let m = root.meta(p)?;
            if m.is_dir() != dir {
                return Err(SCOPE);
            }
            stamps.insert(p.to_owned(), (m.ino(), m.ctime(), m.ctime_nsec()));
            if !dir {
                let bytes = root.read(p, FILE_MAX.min(self.limits.bytes - self.bytes))?;
                self.add(p, m.mode() & 0o111 != 0, &bytes)?;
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
    pub fn finish(self, meta: &Value, git: bool) -> Result<(Value, Blobs, String)> {
        self.remaining()?;
        let snapshot = serde_json::to_string(&self.files).map_err(|_| STATE)?;
        let excluded = serde_json::to_string(&self.excluded).map_err(|_| STATE)?;
        let context = serde_json::to_string(&self.context).map_err(|_| STATE)?;
        let inv = json!({"schema_version":"1.0","kind":"inventory","source":meta["source"],"history":meta["history"],
            "vcs":if git{"git"}else{"plain"},"stack":self.stack,"snapshot_digest":hash(snapshot.as_bytes()),
            "context_index_digest":hash(context.as_bytes()),"exclusions_digest":hash(excluded.as_bytes())});
        let detail = json!({"version":1,"selection":meta,"files":self.files.len(),"bytes":self.bytes,
            "indicators":self.signals,"manifest_roots":self.roots,"eligible_for_execution":false});
        let source = if meta["source"] == "commit" {
            "Git commit only. Local edits and untracked files excluded."
        } else {
            "Working tree including ignored files except documented exclusions."
        };
        let summary = format!(
            "{source}\n{} files   {} bytes   {} excluded entries   {} context candidates\nStack   {}\nManifest roots   {}   Indicators   {}\nHeuristics only. No execution or disclosure authorized.",
            self.files.len(),
            self.bytes,
            self.excluded.len(),
            self.context.len(),
            if self.stack.is_empty() {
                "unknown".into()
            } else {
                self.stack.into_iter().collect::<Vec<_>>().join(", ")
            },
            self.roots.len(),
            detail["indicators"]
        );
        let blobs = vec![
            ("snapshot.json", snapshot),
            ("exclusions.json", excluded),
            ("context.json", context),
            ("discovery.json", detail.to_string()),
        ];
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
        let mut count = Scan::default();
        count.limits.entries = 10_000;
        for _ in 0..10_000 {
            count.step().unwrap();
        }
        assert!(count.step().is_err());
        let mut bytes = Scan::default();
        bytes.limits.bytes = 8 << 20;
        bytes.add("first", false, &vec![0; 8 << 20]).unwrap();
        assert!(bytes.add("next", false, b"x").is_err());
        let mut clock = Scan::default();
        clock.limits.seconds = 1;
        clock.start -= Duration::from_secs(2);
        assert!(clock.remaining().is_err());
        assert!(clock.step().is_err());
    }
}
