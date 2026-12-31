//! Assign invocation numbers before discarding command text and directories.
mod shell;
use super::{Observed, Reason, Refusal, strict};
use crate::inventory::digest;
use serde::{Deserialize, Serialize};
use serde_json::json;
use shell::Step;
use std::{collections::BTreeMap, sync::LazyLock};

pub const MAX_REPORT_BYTES: usize = 1 << 20;
const MAX_COMMANDS: usize = 4096;
const MAX_STEPS: usize = 16;

#[derive(Deserialize, Serialize)]
pub(in crate::suite) struct Rules {
    format: String,
    reader: String,
    filters: Vec<String>,
    checks: Vec<String>,
    other_tools: Vec<String>,
}

/// Every revision with its digest, the newest one last. Older plans need theirs
/// for ever, so a change to a list or a reader is a new revision.
static REVISIONS: LazyLock<[(String, Rules); 2]> = LazyLock::new(|| {
    [include_str!("rules.json"), include_str!("rules-2.json")].map(|text| {
        let rules: Rules = serde_json::from_str(text).expect("bundled command rules");
        (digest(&json!(rules)), rules)
    })
});

/// The rules of new plans.
pub fn rules_digest() -> String {
    REVISIONS[1].0.clone()
}

#[cfg(test)]
pub(in crate::suite) fn original_digest() -> String {
    REVISIONS[0].0.clone()
}

impl Rules {
    /// Only a compiled-in rules document can select a reader.
    pub(in crate::suite) fn pinned(id: &str) -> super::Result<&'static Self> {
        let known = REVISIONS.iter().find(|(digest, _)| digest == id);
        Ok(&known.ok_or(Refusal::Mismatch)?.1)
    }

    /// Whether `a && b` with status 0 proves that `a` passed.
    fn follows_chains(&self) -> bool {
        self.reader == "literal-shell-2"
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Checks,
    Mixed,
    OtherTools,
    Unknown,
}

/// The first rule with these words. `...` in it stands for any other arguments.
fn recognize(rules: &Rules, argv: &[String]) -> Option<String> {
    let matches = |rule: &&String| {
        let (mut args, mut gap) = (argv.iter(), false);
        rule.split(' ').all(|word| {
            let same = |arg: &String| arg == word;
            match std::mem::replace(&mut gap, word == "...") {
                _ if gap => true,
                true => args.any(same),
                false => args.next().is_some_and(same),
            }
        })
    };
    let mut programs = rules.checks.iter().chain(&rules.other_tools);
    programs.find(matches).cloned()
}

fn classify(rules: &Rules, programs: &[Option<String>]) -> Option<Group> {
    let mut checks = 0;
    let mut tools = 0;
    for program in programs.iter().flatten() {
        if rules.checks.contains(program) {
            checks += 1;
        } else if rules.other_tools.contains(program) {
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
    Unknown,
}

#[derive(Serialize, Deserialize)]
struct Input {
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    commands: Vec<Raw>,
    final_state: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct Raw {
    start_ms: u64,
    end_ms: Option<u64>,
    steps: Vec<Step>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_end_from_ms: Option<u64>,
    pub commands: Vec<Command>,
    pub final_state: Option<u64>,
}

impl Report {
    pub(super) fn read(
        bytes: &[u8],
        seen: &Observed,
        rules: &Rules,
        launch: Option<u64>,
    ) -> Result<Self, Reason> {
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
        if raw.format.as_deref() != launch.map(|_| "activity-report-1") {
            return Err(Reason::InvalidReport);
        }
        let offset = |at: u64| {
            at.checked_sub(launch.unwrap_or_default())
                .ok_or(Reason::InvalidReport)
        };
        let mut missing_end_from_ms = None;
        let mut previous = 0;
        let mut invocations = BTreeMap::new();
        let mut commands = Vec::new();
        for row in raw.commands {
            if row.steps.len() > MAX_STEPS {
                return Err(Reason::Limit);
            }
            let start_ms = offset(row.start_ms)?;
            if start_ms < previous
                || start_ms > seen.cutoff_ms.unwrap_or(seen.duration_ms)
                || row.steps.is_empty()
            {
                return Err(Reason::InvalidReport);
            }
            previous = start_ms;
            if !row.cwd.starts_with('/')
                || row.cwd.contains('\0')
                || row.steps.iter().any(Step::invalid)
            {
                return Err(Reason::InvalidReport);
            }
            let (end_ms, status) = match (row.end_ms.map(offset).transpose()?, row.status.as_str())
            {
                (Some(end), "passed") => (end, Status::Passed),
                (Some(end), "failed") => (end, Status::Failed),
                (Some(end), "unfinished") => (end, Status::Unfinished),
                (None, "running" | "background") if row.end_state.is_none() => {
                    // A background start is not evidence it was still running.
                    let Some(stop) = seen.cutoff_ms.filter(|_| row.status == "running") else {
                        missing_end_from_ms.get_or_insert(start_ms);
                        continue;
                    };
                    (stop, Status::Unfinished)
                }
                (None, _) => return Err(Reason::MissingEnd),
                _ => return Err(Reason::InvalidReport),
            };
            let (programs, status) = shell::read(rules, &row.steps, status);
            let next = invocations.len() + 1;
            let invocation = *invocations.entry((row.steps, row.cwd)).or_insert(next);
            commands.push(Command {
                start_ms,
                end_ms,
                group: classify(rules, &programs).ok_or(Reason::InvalidReport)?,
                programs,
                invocation,
                status,
                start_state: row.start_state,
                end_state: row.end_state,
            });
        }
        if missing_end_from_ms.is_some() && commands.is_empty() {
            return Err(Reason::MissingEnd);
        }
        let report = Self {
            missing_end_from_ms,
            commands,
            final_state: raw.final_state,
        };
        report
            .valid(seen, rules)
            .then_some(report)
            .ok_or(Reason::InvalidReport)
    }

    pub(super) fn valid(&self, seen: &Observed, rules: &Rules) -> bool {
        // Distinct invocations can overlap. A single start-ordered stream
        // determines the numbering and makes repeat comparisons reproducible.
        let mut invocations = Vec::new();
        let limit = seen.cutoff_ms.unwrap_or(seen.duration_ms);
        self.missing_end_from_ms.is_none_or(|at| {
            at <= limit && !self.commands.is_empty() && self.commands.len() < MAX_COMMANDS
        }) && self.commands.len() <= MAX_COMMANDS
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
                    && classify(rules, &cmd.programs) == Some(cmd.group)
                    && (cmd.status != Status::Unknown
                        || matches!(cmd.group, Group::Checks | Group::Mixed))
                    && cmd
                        .invocation
                        .checked_sub(1)
                        .and_then(|i| invocations.get(i))
                        == Some(&&cmd.programs)
            })
    }
}
