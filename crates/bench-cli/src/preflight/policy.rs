//! Advisory private inputs. No executable paths, credentials or grants.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt::Write;

const CONFIG: Problem = Problem(
    "config",
    "Invalid private preflight.json. Check owner, permissions, version, allowed fields and limits.",
);
const FILE: &str = "preflight.json";

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub entries: usize,
    pub bytes: u64,
    pub seconds: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: scan::COUNT,
            bytes: scan::TOTAL,
            seconds: 120,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declaration {
    provider: String,
    harness: String,
    model: String,
    effort: Option<String>,
    tier: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    tool: String,
    source: String,
    version: String,
    sha256: String,
    bytes: u64,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Clone)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub scope: String,
    pub path: String,
    pub content: String,
    pub rule: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    version: u8,
    #[serde(default)]
    selections: Vec<Declaration>,
    #[serde(default)]
    packages: Vec<Package>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub false_positives: Vec<Finding>,
    #[serde(skip)]
    pub digest: String,
}

const OPTIONAL: &[&str] = &[
    "docker",
    "qemu-system-x86_64",
    "bwrap",
    "mkfs.xfs",
    "mkfs.ext4",
];
fn label(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}
fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Policy {
    pub fn load(state: Option<&Path>) -> Result<Self> {
        let bytes = if let Some(path) = state {
            let dir = source::Root::open(path)?;
            if dir.exists(FILE).map_err(|_| CONFIG)? {
                let m = dir.meta(FILE).map_err(|_| CONFIG)?;
                if m.uid() != rustix::process::geteuid().as_raw() || m.mode() & 0o077 != 0 {
                    return Err(CONFIG);
                }
                let data = dir.read(FILE, 65536).map_err(|_| CONFIG)?;
                let after = dir.meta(FILE).map_err(|_| CONFIG)?;
                if (m.ino(), m.ctime(), m.ctime_nsec())
                    != (after.ino(), after.ctime(), after.ctime_nsec())
                {
                    return Err(CONFIG);
                }
                Some(data)
            } else {
                None
            }
        } else {
            None
        };
        let bytes = bytes.as_deref().unwrap_or(br#"{"version":1}"#);
        // Serde also accepts positional structs. Require named fields and
        // then decode from the original bytes to catch duplicate keys.
        let value: Value = serde_json::from_slice(bytes).map_err(|_| CONFIG)?;
        if !value.is_object()
            || value.get("limits").is_some_and(|v| !v.is_object())
            || ["packages", "selections", "false_positives"]
                .iter()
                .any(|k| {
                    value.get(k).is_some_and(|v| {
                        v.as_array()
                            .is_none_or(|a| a.iter().any(|v| !v.is_object()))
                    })
                })
        {
            return Err(CONFIG);
        }
        let mut policy: Self = serde_json::from_slice(bytes).map_err(|_| CONFIG)?;
        policy.validate()?;
        policy.digest = hash(bytes);
        Ok(policy)
    }
    fn validate(&self) -> Result<()> {
        let max = Limits::default();
        if self.version != 1
            || !(1..=max.entries).contains(&self.limits.entries)
            || !(1..=max.bytes).contains(&self.limits.bytes)
            || !(1..=max.seconds).contains(&self.limits.seconds)
            || self.selections.len() > 16
            || self.false_positives.len() > 128
        {
            return Err(CONFIG);
        }
        for s in &self.selections {
            if ![&s.provider, &s.harness, &s.model]
                .into_iter()
                .all(|v| label(v))
                || s.effort.as_deref().is_some_and(|v| !label(v))
                || s.tier.as_deref().is_some_and(|v| !label(v))
            {
                return Err(CONFIG);
            }
        }
        let mut tools = BTreeSet::new();
        for p in &self.packages {
            if !tools.insert(&p.tool)
                || !label(&p.version)
                || !label(&p.source)
                || !hex(&p.sha256)
                || !(1..=9_007_199_254_740_991).contains(&p.bytes)
                || !(OPTIONAL.contains(&p.tool.as_str())
                    || git::TOOLS
                        .iter()
                        .any(|t| t.strip_prefix("/usr/bin/") == Some(p.tool.as_str())))
            {
                return Err(CONFIG);
            }
        }
        let mut seen = BTreeSet::new();
        for f in &self.false_positives {
            if !seen.insert(f)
                || !hex(&f.scope)
                || !hex(&f.path)
                || !hex(&f.content)
                || !matches!(f.rule.as_str(), "sensitive_name" | "private_key")
            {
                return Err(CONFIG);
            }
        }
        Ok(())
    }
    pub fn selection(&self, private: bool) -> String {
        match self.selections.as_slice() {
            [] => "unknown. Supply a declaration in private preflight.json.".into(),
            [s] if private => format!(
                "declared only   {} / {} / {}   effort {}   tier {}",
                s.provider,
                s.harness,
                s.model,
                s.effort.as_deref().unwrap_or("unknown"),
                s.tier.as_deref().unwrap_or("unknown")
            ),
            [_] => "declared only. No verified launcher or account.".into(),
            _ => "ambiguous. Keep one declaration to preview it. None selected.".into(),
        }
    }
    pub fn tools(&self, private: bool) -> String {
        self.describe_tools(private, |path| {
            fs::metadata(path).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })
    }
    fn describe_tools(&self, private: bool, present: impl Fn(&str) -> bool) -> String {
        let mut text = String::new();
        for (purpose, names) in [
            ("Git discovery", git::TOOLS.as_slice()),
            ("Optional lab", OPTIONAL),
        ] {
            for path in names {
                let name = path.strip_prefix("/usr/bin/").unwrap_or(path);
                let formatter = matches!(name, "mkfs.ext4" | "mkfs.xfs");
                let destination = if formatter { "/usr/sbin" } else { "/usr/bin" };
                if present(&format!("/usr/bin/{name}"))
                    || formatter && present(&format!("/usr/sbin/{name}"))
                {
                    writeln!(text, "{purpose}   {name}   detected, version unverified").unwrap();
                    continue;
                }
                let locations = if formatter {
                    "/usr/bin and /usr/sbin"
                } else {
                    "/usr/bin"
                };
                writeln!(text, "{purpose}   {name}   missing from {locations}").unwrap();
                if let Some(p) = self.packages.iter().find(|p| p.tool == name) {
                    if private {
                        writeln!(
                            text,
                            "  Proposed only   {name} {} from {}   {} bytes   SHA-256 {}",
                            p.version, p.source, p.bytes, p.sha256
                        )
                        .unwrap();
                        writeln!(text, "  Destination {destination}/{name}   administrator provisioning   undo via package manager").unwrap();
                    } else {
                        text.push_str(
                            "  Review the private package proposal in an interactive terminal.\n",
                        );
                    }
                } else {
                    text.push_str("  No pinned package. Supply a reviewed catalog entry or use a provisioned runner.\n");
                }
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_tools_use_only_declared_pins_in_private_mode() {
        let mut policy = Policy::load(None).unwrap();
        policy.packages.push(Package {
            tool: "git".into(),
            version: "2.0".into(),
            source: "test.catalog".into(),
            sha256: "a".repeat(64),
            bytes: 345,
        });
        policy.validate().unwrap();
        let text = policy.describe_tools(true, |_| false);
        for part in [
            "git 2.0 from test.catalog",
            "345 bytes",
            &"a".repeat(64),
            "/usr/bin/git",
            "administrator",
            "undo",
            "No pinned package",
        ] {
            assert!(text.contains(part));
        }
        assert!(
            !policy
                .describe_tools(false, |_| false)
                .contains("test.catalog")
        );
        assert!(
            !policy
                .describe_tools(true, |_| true)
                .contains("test.catalog")
        );
        let sbin = policy.describe_tools(true, |path| path.starts_with("/usr/sbin/"));
        assert!(sbin.contains("mkfs.ext4   detected") && sbin.contains("mkfs.xfs   detected"));
        assert!(sbin.contains("git   missing"));
        policy.packages[0].tool = "other-tool".into();
        assert!(policy.validate().is_err());
    }
}
