//! OpenCode with settings that only the controller chooses. `docs/opencode.md`
//! compares each of them with an ordinary start.
#[cfg(test)]
use super::Locked;
use super::{AGENT, Installed, Policy, Refusal, Result, Start, tools};
use crate::trial::Error;
use modernflowbench_core::suite::{Identity, Sha};
use serde_json::{Value, json};
use std::path::Path;

#[cfg(test)]
mod activity;
#[cfg(test)]
mod lab;
#[cfg(test)]
mod tests;

const VERSION: &str = "2.6.7";
/// The standalone Linux x86-64 program of this version. No other build has
/// passed the offline lab.
const BUILD: &str = "cff1806e924875ca92d97f15c9c50d3a61c85a8d7d5a6a5f1d5ab3e82ccab9f1";
/// Its search tools start this and would otherwise try to download it.
const SEARCH: &str = "/usr/bin/rg";

impl Installed {
    /// The tested OpenCode build, with the model as in [`Self::inspect`].
    pub fn opencode(
        path: &Path,
        identity: &Identity,
        model: &str,
        output: Option<u32>,
    ) -> Result<Self> {
        let policy = Policy::new(identity, model, output)?;
        let tools = tools(path)?;
        if *tools.pins()[AGENT].sha256 != *BUILD {
            return Err(Error::Sandbox("needs OpenCode 2.6.7 for Linux x86-64"));
        }
        needs_search(Path::new(SEARCH))?;
        let start = start(&policy);
        Ok(Self::pinned(tools, policy, Some(start)))
    }
}

/// The version of an approved build. Its checksum is enough to know it, so no
/// run has to report one.
pub(crate) fn approved_version(build: &Sha) -> Option<&'static str> {
    (**build == *BUILD).then_some(VERSION)
}

fn needs_search(program: &Path) -> Result<()> {
    if program.is_file() {
        return Ok(());
    }
    Err(Error::Sandbox("needs ripgrep in /usr/bin"))
}

/// How to start it. The relay adds its own address and the instructions.
pub(super) fn start(policy: &Policy) -> Value {
    let allowed = [
        "read",
        "glob",
        "grep",
        "shell",
        "edit",
        "external_directory",
    ];
    let rule = |action: &str, effect: &str| json!({"action":action,"resource":"*","effect":effect});
    let mut permissions = vec![rule("*", "deny")];
    permissions.extend(allowed.map(|action| rule(action, "allow")));
    let mut model = json!({
        "capabilities": {"tools":true,"input":["text"],"output":["text"]},
        "compatibility": {"maxTokensField":policy.max_tokens_field},
        "limit": {"context":1_000_000,"output":policy.output},
    });
    if let Some(effort) = &policy.effort {
        model["settings"] = json!({"reasoningEffort":effort});
    }
    json!({
        // Without a title it asks the model for one, during the first call.
        "args": ["run", "--standalone", "--format", "json", "--title", "trial"],
        "env": {"OPENCODE_DISABLE_PROJECT_CONFIG":"1", "OPENCODE_DISABLE_MODELS_FETCH":"1"},
        "config": {
            "model": format!("bench/{}", policy.model),
            "providers": {"bench": {
                "package": "@opencode/ai/providers/openai-compatible",
                "settings": {"headerTimeout":policy.header_timeout,"chunkTimeout":policy.chunk_timeout},
                "models": {&policy.model: model},
            }},
            "permissions": permissions,
            "compaction": {"auto":false},
            "update": "disable", "share": "disabled", "snapshots": false, "automations": false,
            "warming": false, "formatter": false, "lsp": false,
            "plugins": [], "skills": [], "mcp": {},
        },
    })
}

/// Whether an ordinary start could take settings, agents, commands, plugins or
/// skills from this file. This route would ignore some of them.
fn configures(path: &str, home: bool) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    let pair = |folder| parts.windows(2).any(|two| two == [folder, "skills"]);
    let own = |folder| {
        path.strip_prefix(folder)
            .is_some_and(|rest| rest != "AGENTS.md")
    };
    parts.contains(&".opencode")
        || matches!(parts.last(), Some(&("opencode.json" | "opencode.jsonc")))
        || pair(".claude")
        || pair(".agents")
        || (home && (own(".config/opencode/") || own(".local/share/opencode/")))
}

/// An arm that loses such a file without a word would not be what it claims.
pub(super) fn check_arms<'a>(arms: impl Iterator<Item = &'a Start>) -> Result<()> {
    for start in arms {
        for (tree, home) in [(&start.source, false), (&start.home, true)] {
            if tree.files().keys().any(|path| configures(path, home)) {
                return Err(Refusal::Config("OpenCode settings or skills in an arm").into());
            }
        }
    }
    Ok(())
}
