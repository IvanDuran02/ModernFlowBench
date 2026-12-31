//! The literal-shell readers. No expansion, filesystem access or execution.
//! Reject the whole line on syntax we cannot account for, including a bad suffix.
use super::{MAX_STEPS, Rules, Status, recognize};
use serde::{Deserialize, Serialize};

const MAX_LINE: usize = 8192;

#[derive(Deserialize, Serialize, PartialOrd, Ord, PartialEq, Eq)]
#[serde(untagged)]
pub(super) enum Step {
    Argv(Vec<String>),
    Line(String),
}

impl Step {
    pub(super) fn invalid(&self) -> bool {
        match self {
            Self::Line(line) => line.contains('\0'),
            Self::Argv(step) => {
                step.first().is_none_or(String::is_empty)
                    || step.iter().any(|arg| arg.contains('\0'))
            }
        }
    }
}

#[derive(Default)]
struct Parsed {
    labels: Vec<String>,
    masked: bool,
}

impl Parsed {
    fn checks(&self, rules: &Rules) -> bool {
        self.labels.iter().any(|p| rules.checks.contains(p))
    }
}

pub(super) fn read(rules: &Rules, steps: &[Step], status: Status) -> (Vec<Option<String>>, Status) {
    let mut labels = Vec::new();
    let mut masked = false;
    for (i, step) in steps.iter().enumerate() {
        let parsed = match step {
            Step::Argv(argv) => program(rules, argv, true, status),
            Step::Line(line) => parse(rules, line, Shell::Unspecified, status),
        };
        if let Some(parsed) = parsed {
            masked |= parsed.masked || (parsed.checks(rules) && i + 1 < steps.len());
            labels.extend(parsed.labels.into_iter().map(Some));
        } else {
            labels.push(None);
        }
        if labels.len() > MAX_STEPS {
            return (vec![None], status);
        }
    }
    let status = if masked && status != Status::Unfinished {
        Status::Unknown
    } else {
        status
    };
    (labels, status)
}

fn program(
    rules: &Rules,
    mut argv: &[String],
    allow_shell: bool,
    status: Status,
) -> Option<Parsed> {
    let timeout = argv.first()? == "timeout";
    if timeout {
        let duration = argv.get(1)?;
        let number = duration
            .strip_suffix(['s', 'm', 'h', 'd'])
            .unwrap_or(duration);
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        argv = &argv[2..];
    }
    let name = argv.first()?.as_str();
    let mut parsed = match name {
        "sh" | "bash" | "/bin/sh" | "/bin/bash" | "/usr/bin/sh" | "/usr/bin/bash" => {
            if !allow_shell || argv.len() != 3 || !matches!(argv[1].as_str(), "-c" | "-lc") {
                return None;
            }
            let shell = if name.ends_with("bash") {
                Shell::Bash
            } else {
                Shell::Sh
            };
            parse(rules, &argv[2], shell, status)?
        }
        // find can run a command for each match. It need not run it at all.
        "find"
            if argv
                .iter()
                .any(|arg| matches!(arg.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")) =>
        {
            return None;
        }
        _ => Parsed {
            labels: vec![recognize(rules, argv)?],
            masked: false,
        },
    };
    // A failing wrapper may have timed out without a status from the check.
    parsed.masked |= timeout && status == Status::Failed && parsed.checks(rules);
    Some(parsed)
}

enum Shell {
    Unspecified,
    Sh,
    Bash,
}

fn parse(rules: &Rules, mut line: &str, shell: Shell, status: Status) -> Option<Parsed> {
    if line.len() > MAX_LINE {
        return None;
    }
    line = line.trim_end_matches([' ', '\t', '\n']);
    line = line.strip_suffix(';').unwrap_or(line);
    if line.contains(['\n', '\r']) {
        return None;
    }
    let mut result = Parsed::default();
    let mut before = "";
    let mut pipeline = false;
    let mut trailer = false;
    let mut skipped = false;
    // A check before `&&`. If the line passes, so did this check, unless `||`
    // or `;` lets the line go on after a failure.
    let mut chained = false;
    for _ in 0..MAX_STEPS {
        let (words, file_redirect) = command(&mut line, matches!(shell, Shell::Bash))?;
        let after = ["&&", "||", ";", "|"]
            .into_iter()
            .find(|op| line.starts_with(op));
        if after.is_none() && !line.is_empty() {
            return None;
        }
        let item = program(rules, &words, matches!(shell, Shell::Unspecified), status)?;
        let name = words[0].as_str();
        let cd =
            name == "cd" && words.len() == 2 && !file_redirect && matches!(after, Some("&&" | ";"));
        // A filter sees the pipeline's output. Its exit status says nothing
        // about the check. An output redirect on echo may instead be an edit.
        let filter = before == "|" && pipeline && rules.filters.contains(&words[0]);
        // Further messages are harmless too, but a pipe after echo carries
        // the message, not the check output. Keep its consumers visible.
        trailer = (pipeline || trailer)
            && !file_redirect
            && matches!(before, "||" | ";" | "&&")
            && matches!(name, "true" | "echo");
        pipeline = filter || item.checks(rules);
        // A conditional gates the whole pipeline. A failed redirect can
        // also mean the shell never started the check.
        if before != "|" {
            skipped = matches!(
                (before, status),
                ("&&", Status::Failed) | ("||", Status::Passed)
            );
        }
        let proven = rules.follows_chains() && status == Status::Passed && after == Some("&&");
        let hidden =
            (after.is_some() && !proven) || skipped || (file_redirect && status == Status::Failed);
        result.masked |= item.masked || (item.checks(rules) && hidden);
        chained |= item.checks(rules) && proven;
        result.masked |= chained && matches!(after, Some("||" | ";"));
        if !cd && !filter && !trailer {
            result.labels.extend(item.labels);
        }
        let Some(op) = after else {
            return Some(result);
        };
        before = op;
        line = &line[op.len()..];
    }
    None
}

fn command(line: &mut &str, bash: bool) -> Option<(Vec<String>, bool)> {
    let mut words = Vec::new();
    let mut file_redirect = false;
    loop {
        *line = line.trim_start_matches([' ', '\t']);
        if let Some(rest) = ["2>&1", "1>&2", ">&2"]
            .iter()
            .find_map(|op| line.strip_prefix(op))
        {
            if !rest.is_empty() && !rest.starts_with([' ', '\t', ';', '&', '|', '>', '<']) {
                return None;
            }
            // Joining the worker's open streams needs no file.
            *line = rest;
            continue;
        }
        // Other shells can read &> as a background command followed by a
        // redirect. Only use Bash's interpretation for an explicit Bash.
        if let Some(rest) = ["2>>", "1>>", ">>", "2>", "1>", "0<", ">", "<", "&>>", "&>"]
            .iter()
            .filter(|op| bash || !op.starts_with('&'))
            .find_map(|op| line.strip_prefix(op))
        {
            *line = rest.trim_start_matches([' ', '\t']);
            // The sandbox provides /dev/null. A different path can fail
            // to open, even if a later redirect replaces it.
            file_redirect |= word(line)? != "/dev/null";
            continue;
        }
        if line.is_empty() || line.starts_with([';', '&', '|']) {
            return (!words.is_empty()).then_some((words, file_redirect));
        }
        let raw = *line;
        let arg = word(line)?;
        if words.is_empty() && assignment(&raw[..raw.len() - line.len()]) {
            continue;
        }
        words.push(arg);
    }
}

// Test the original spelling. A quoted or escaped name is not an assignment.
fn assignment(raw: &str) -> bool {
    raw.split_once('=').is_some_and(|(key, _)| {
        !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
    })
}

fn word(line: &mut &str) -> Option<String> {
    let original = *line;
    let mut word = String::new();
    while let Some(c) = line.chars().next() {
        match c {
            ' ' | '\t' | ';' | '&' | '|' | '>' | '<' => break,
            '\'' | '"' => {
                let (text, rest) = line[1..].split_once(c)?;
                if c == '"' && text.contains(['$', '`', '\\']) {
                    return None;
                }
                word.push_str(text);
                *line = rest;
            }
            c if c.is_ascii_alphanumeric() || "_-./=:+,@%".contains(c) => {
                word.push(c);
                *line = &line[1..];
            }
            _ => return None,
        }
    }
    // Unquoted digits touching a redirect belong to that redirect. They
    // cannot be the target of a previous redirect or a command argument.
    let raw = &original[..original.len() - line.len()];
    if line.starts_with(['<', '>']) && raw.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    (!raw.is_empty()).then_some(word)
}
