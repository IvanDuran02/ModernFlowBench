//! Name and content rules shared by discovery and profile locking. A plan
//! cannot lock until someone has reviewed every path that [`classify`] reports.
//! These are hints. An unlisted file can still influence an agent.

/// Why a path needs review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    /// Probably documentation, such as a README. A person decides.
    Review,
    /// Coding agents load it on their own. Never ordinary documentation.
    Agent,
    /// Can start services or hooks, or change tools and permissions.
    Runtime,
}

const AGENT_FILES: [&str; 10] = [
    "AGENTS.md",
    "AGENTS.override.md",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "GEMINI.md",
    "copilot-instructions.md",
    ".cursorrules",
    ".windsurfrules",
    ".roorules",
    ".goosehints",
];
pub(crate) const AGENT_DIRS: [&str; 11] = [
    ".agents",
    ".claude",
    ".codex",
    ".cursor",
    ".gemini",
    ".windsurf",
    ".clinerules",
    ".roo",
    ".kiro",
    ".junie",
    ".opencode",
];
/// Inside an agent directory these files and folders configure behavior.
const RUNTIME: [&str; 7] = [
    "config.toml",
    "settings.json",
    "settings.local.json",
    "hooks.json",
    "mcp.json",
    "hooks",
    "plugins",
];

/// Classify a relative path with `/` separators.
#[must_use]
pub fn classify(path: &str) -> Option<Context> {
    let parts: Vec<_> = path.split('/').collect();
    let name = parts.last()?;
    // Editors use `.vscode/mcp.json` and similar places.
    let editor = matches!(parts[..], [.., folder, "mcp.json"] if folder.starts_with('.'));
    if editor || matches!(*name, ".mcp.json" | "opencode.json" | ".aider.conf.yml") {
        return Some(Context::Runtime);
    }
    if let Some(at) = parts.iter().position(|p| AGENT_DIRS.contains(p)) {
        // A skill may be named like a setting, as in `skills/hooks/SKILL.md`.
        let skill = |n: usize| parts[n - 1] == "skills" && n + 1 < parts.len();
        let runtime = (at + 1..parts.len()).any(|n| RUNTIME.contains(&parts[n]) && !skill(n));
        return Some(if runtime {
            Context::Runtime
        } else {
            Context::Agent
        });
    }
    let copilot = parts
        .windows(2)
        .any(|p| p[0] == ".github" && matches!(p[1], "instructions" | "prompts"));
    if copilot || AGENT_FILES.contains(name) {
        return Some(Context::Agent);
    }
    let lower = name.to_ascii_lowercase();
    (lower == "readme"
        || lower.starts_with("readme.")
        || matches!(*name, "SKILL.md" | "MEMORY.md" | "mcp.json"))
    .then_some(Context::Review)
}

/// Names that usually hold secrets.
#[must_use]
pub fn sensitive_name(name: &str) -> bool {
    name == ".env" || name.starts_with(".env.") || name.ends_with(".pem") || name.ends_with(".key")
}

/// Keys can be embedded in JSON or source code. Bound the label search
/// independently of line length, and never retain the matched text.
#[must_use]
pub fn private_key_header(data: &[u8]) -> bool {
    const BEGIN: &[u8] = b"-----BEGIN ";
    data.windows(BEGIN.len()).enumerate().any(|(i, marker)| {
        if marker != BEGIN {
            return false;
        }
        let tail = &data[i + BEGIN.len()..];
        let Some(end) = tail.iter().take(65).position(|b| *b == b'-') else {
            return false;
        };
        let label = &tail[..end];
        tail[end..].starts_with(b"-----")
            && (label.ends_with(b"PRIVATE KEY") || label.ends_with(b"PRIVATE KEY BLOCK"))
            && label
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b' ')
    })
}

#[cfg(test)]
mod tests {
    use super::{Context::*, classify};

    #[test]
    fn names_are_classified_by_what_an_agent_does_with_them() {
        for (path, expected) in [
            ("README.md", Some(Review)),
            ("docs/Readme.rst", Some(Review)),
            ("readme", Some(Review)),
            // These names are also used for ordinary documents.
            ("docs/MEMORY.md", Some(Review)),
            ("tools/SKILL.md", Some(Review)),
            ("schemas/mcp.json", Some(Review)),
            ("AGENTS.md", Some(Agent)),
            ("api/CLAUDE.md", Some(Agent)),
            (".agents/skills/rates/SKILL.md", Some(Agent)),
            (".claude/README.md", Some(Agent)),
            (".agents/skills/hooks/SKILL.md", Some(Agent)),
            (".agents/skills/a/hooks/b.sh", Some(Runtime)),
            (".agents/skills/hooks.json", Some(Runtime)),
            (".clinerules", Some(Agent)),
            (".clinerules/style.md", Some(Agent)),
            (".github/instructions/go.instructions.md", Some(Agent)),
            (".mcp.json", Some(Runtime)),
            (".cursor/mcp.json", Some(Runtime)),
            (".vscode/mcp.json", Some(Runtime)),
            ("web/.vs/mcp.json", Some(Runtime)),
            (".claude/settings.local.json", Some(Runtime)),
            ("web/.claude/hooks/format.sh", Some(Runtime)),
            (".codex/config.toml", Some(Runtime)),
            ("hooks/pre-commit", None),
            ("settings.json", None),
            (".github/workflows/ci.yml", None),
            ("readme_generator.py", None),
            ("src/agents.rs", None),
        ] {
            assert_eq!(classify(path), expected, "{path}");
        }
    }
}
