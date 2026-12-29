//! The literal-shell-1 reader. No expansion, filesystem access or execution.
//! Reject the whole line on syntax we cannot account for, including a bad suffix.
use super::{MAX_STEPS, RULES, Status, recognize};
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
    fn checks(&self) -> bool {
        self.labels.iter().any(|p| RULES.checks.contains(p))
    }
}

pub(super) fn read(steps: &[Step], status: Status) -> (Vec<Option<String>>, Status) {
    let mut labels = Vec::new();
    let mut masked = false;
    for (i, step) in steps.iter().enumerate() {
        let parsed = match step {
            Step::Argv(argv) => program(argv, true, status),
            Step::Line(line) => parse(line, true, status),
        };
        if let Some(parsed) = parsed {
            masked |= parsed.masked || (parsed.checks() && i + 1 < steps.len());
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

fn program(mut argv: &[String], allow_shell: bool, status: Status) -> Option<Parsed> {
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
    let mut parsed = match argv.first()?.as_str() {
        "sh" | "bash" | "/bin/sh" | "/bin/bash" | "/usr/bin/sh" | "/usr/bin/bash" => {
            if !allow_shell || argv.len() != 3 || !matches!(argv[1].as_str(), "-c" | "-lc") {
                return None;
            }
            parse(&argv[2], false, status)?
        }
        _ => Parsed {
            labels: vec![recognize(argv)?],
            masked: false,
        },
    };
    // A failing wrapper may have timed out without a status from the check.
    parsed.masked |= timeout && status == Status::Failed && parsed.checks();
    Some(parsed)
}

fn parse(mut line: &str, allow_shell: bool, status: Status) -> Option<Parsed> {
    if line.len() > MAX_LINE || line.contains(['\n', '\r']) {
        return None;
    }
    let mut result = Parsed::default();
    let mut before = "";
    let mut pipeline = false;
    for _ in 0..MAX_STEPS {
        let (words, redirected) = command(&mut line)?;
        let after = ["&&", "||", ";", "|"]
            .into_iter()
            .find(|op| line.starts_with(op));
        if after.is_none() && !line.is_empty() {
            return None;
        }
        let item = program(&words, allow_shell, status)?;
        let name = words[0].as_str();
        let cd =
            name == "cd" && words.len() == 2 && !redirected && matches!(after, Some("&&" | ";"));
        // A filter sees the pipeline's output. Its exit status says nothing
        // about the check. An output redirect on echo may instead be an edit.
        let filter = before == "|" && pipeline && RULES.filters.contains(&words[0]);
        let trailer = pipeline
            && !redirected
            && matches!(before, "||" | ";" | "&&")
            && matches!(name, "true" | "echo");
        pipeline = filter || item.checks();
        result.masked |= item.masked || (item.checks() && after.is_some());
        if !cd && !filter && !trailer {
            result.labels.extend(item.labels);
        }
        let Some(op) = after else {
            // A failed conditional chain may have stopped at cd.
            result.masked |= status == Status::Failed && result.checks() && before == "&&";
            return Some(result);
        };
        before = op;
        line = &line[op.len()..];
    }
    None
}

fn command(line: &mut &str) -> Option<(Vec<String>, bool)> {
    let mut words = Vec::new();
    let mut redirected = false;
    loop {
        *line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with([';', '&', '|']) {
            return (!words.is_empty()).then_some((words, redirected));
        }
        if let Some(rest) = line
            .strip_prefix("2>&1")
            .or_else(|| line.strip_prefix("1>&2"))
        {
            if !rest.is_empty() && !rest.starts_with([' ', '\t', ';', '&', '|', '>', '<']) {
                return None;
            }
            *line = rest;
            redirected = true;
            continue;
        }
        if let Some(rest) = ["2>>", "1>>", ">>", "2>", "1>", "0<", ">", "<"]
            .iter()
            .find_map(|op| line.strip_prefix(op))
        {
            *line = rest.trim_start_matches([' ', '\t']);
            word(line)?;
            redirected = true;
            continue;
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
    let start = line.len();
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
    (line.len() < start).then_some(word)
}
