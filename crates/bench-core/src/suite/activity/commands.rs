//! This is the only place raw argument vectors and working directories enter.
//! A step is an argv, never a piece of shell text to parse or run.
use super::{Observed, Reason, Refusal, strict};
use crate::inventory::digest;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::LazyLock};

pub const MAX_REPORT_BYTES: usize = 1 << 20;
const MAX_COMMANDS: usize = 4096;
const MAX_STEPS: usize = 16;

#[derive(Deserialize, Serialize)]
struct Rules {
    format: String,
    checks: Vec<String>,
    other_tools: Vec<String>,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("rules.json")).expect("bundled command rules")
});

pub fn rules_digest() -> String {
    digest(&json!(*RULES))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Checks,
    Mixed,
    OtherTools,
    Unknown,
}

fn recognize(argv: &[String]) -> Option<String> {
    RULES
        .checks
        .iter()
        .chain(&RULES.other_tools)
        .find(|program| {
            program
                .split(' ')
                .enumerate()
                .all(|(i, word)| argv.get(i).is_some_and(|arg| arg == word))
        })
        .cloned()
}

fn classify(programs: &[Option<String>]) -> Option<Group> {
    let mut checks = 0;
    let mut tools = 0;
    for program in programs.iter().flatten() {
        if RULES.checks.contains(program) {
            checks += 1;
        } else if RULES.other_tools.contains(program) {
            tools += 1;
        } else {
            return None;
        }
    }
    Some(match (checks, tools) {
        (0, 0) => Group::Unknown,
        (0, _) => Group::OtherTools,
        (n, _) if n == programs.len() => Group::Checks,
        _ => Group::Mixed,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Passed,
    Failed,
    Unfinished,
}

#[derive(Serialize, Deserialize)]
struct Input {
    commands: Vec<Raw>,
    final_state: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Raw {
    start_ms: u64,
    end_ms: Option<u64>,
    steps: Vec<Vec<String>>,
    cwd: String,
    status: String,
    start_state: Option<u64>,
    end_state: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub start_ms: u64,
    pub end_ms: u64,
    pub group: Group,
    pub programs: Vec<Option<String>>,
    pub invocation: usize,
    pub status: Status,
    pub start_state: Option<u64>,
    pub end_state: Option<u64>,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Report {
    pub commands: Vec<Command>,
    pub final_state: Option<u64>,
}

impl Report {
    pub(super) fn read(bytes: &[u8], seen: &Observed) -> Result<Self, Reason> {
        if bytes.len() > MAX_REPORT_BYTES {
            return Err(Reason::Limit);
        }
        let raw: Input = strict::import(bytes)
            .and_then(|value| strict::typed(&value, "commands"))
            .map_err(|e| match e {
                Refusal::Limit(_) => Reason::Limit,
                _ => Reason::InvalidReport,
            })?;
        if raw.commands.len() > MAX_COMMANDS {
            return Err(Reason::Limit);
        }
        let mut invocations = BTreeMap::new();
        let mut commands = Vec::new();
        for row in raw.commands {
            if row.steps.len() > MAX_STEPS {
                return Err(Reason::Limit);
            }
            if !row.cwd.starts_with('/')
                || row.cwd.contains('\0')
                || row.steps.iter().any(|step| {
                    step.first().is_none_or(String::is_empty)
                        || step.iter().any(|arg| arg.contains('\0'))
                })
            {
                return Err(Reason::InvalidReport);
            }
            let (end_ms, status) = match (row.end_ms, row.status.as_str()) {
                (Some(end), "passed") => (end, Status::Passed),
                (Some(end), "failed") => (end, Status::Failed),
                (Some(end), "unfinished") => (end, Status::Unfinished),
                (None, "running") if row.end_state.is_none() => (
                    seen.cutoff_ms.ok_or(Reason::MissingEnd)?,
                    Status::Unfinished,
                ),
                (None, _) => return Err(Reason::MissingEnd),
                _ => return Err(Reason::InvalidReport),
            };
            let programs: Vec<_> = row.steps.iter().map(|step| recognize(step)).collect();
            let next = invocations.len() + 1;
            let invocation = *invocations.entry((row.steps, row.cwd)).or_insert(next);
            commands.push(Command {
                start_ms: row.start_ms,
                end_ms,
                group: classify(&programs).ok_or(Reason::InvalidReport)?,
                programs,
                invocation,
                status,
                start_state: row.start_state,
                end_state: row.end_state,
            });
        }
        let report = Self {
            commands,
            final_state: raw.final_state,
        };
        report
            .valid(seen)
            .then_some(report)
            .ok_or(Reason::InvalidReport)
    }

    pub(super) fn valid(&self, seen: &Observed) -> bool {
        // Distinct invocations can overlap. A single start-ordered stream
        // determines the numbering and makes repeat comparisons reproducible.
        let mut invocations = Vec::new();
        let limit = seen.cutoff_ms.unwrap_or(seen.duration_ms);
        self.commands.len() <= MAX_COMMANDS
            && self
                .commands
                .windows(2)
                .all(|w| w[0].start_ms <= w[1].start_ms)
            && self.commands.iter().all(|cmd| {
                if cmd.invocation == invocations.len() + 1 {
                    invocations.push(&cmd.programs);
                }
                cmd.start_ms <= cmd.end_ms
                    && cmd.end_ms <= limit
                    && (1..=MAX_STEPS).contains(&cmd.programs.len())
                    && classify(&cmd.programs) == Some(cmd.group)
                    && cmd
                        .invocation
                        .checked_sub(1)
                        .and_then(|i| invocations.get(i))
                        == Some(&&cmd.programs)
            })
    }
}
