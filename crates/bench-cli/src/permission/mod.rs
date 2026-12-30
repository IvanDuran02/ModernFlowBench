//! What a person allowed in a terminal, for exactly one digest. Nothing else in
//! private state gives a permission, not even an intact stage or its ID.
use crate::{
    render::moves,
    stages::{self, Error, Stored, load, lock, publish},
};
use modernflowbench_core::suite::{Namespace, Sha};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    termios::{QueueSelector, tcflush, tcgetwinsize},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, IsTerminal, Write},
    os::fd::AsFd,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// Build this source with these tools.
    Build,
    /// Run these example edits and tests.
    Check,
    /// Start this plan's worker and check its edits.
    Run,
    /// Grade saved edits again with another verifier.
    Verify,
}

/// Never changed after it was written. A file `withdrawn_<id>.json` next to it
/// ends it, whatever that file contains.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    format: String,
    id: String,
    operation: Operation,
    subject: Sha,
    user: u32,
    granted_ms: u64,
}

impl Stored for Grant {
    const FORMAT: &'static str = "grant-1";
}

fn user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Everything one question is about.
///
/// A stored permission skips the screen. So `digest` has to cover every input
/// that has an effect, even one that only the screen would show. What it does
/// not cover may change later without a new question. The screen is compared
/// as well, but only between the question and its answer.
///
/// `screen` can hold names from a project. [`terminal`] makes them harmless
/// except for `\n`, which separates the lines of the screen. Escape a line
/// break inside a name before you build the screen.
pub struct Subject<T> {
    pub digest: Sha,
    pub screen: String,
    pub value: T,
}

/// Only [`obtain`] can make one.
#[derive(Debug)]
pub struct Allowed<T> {
    digest: Sha,
    pub value: T,
}

impl<T> Allowed<T> {
    #[must_use]
    pub fn digest(&self) -> &Sha {
        &self.digest
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused<E> {
    /// Nobody can answer, and nothing was allowed before.
    Unattended,
    Declined,
    /// Something is no longer what the person saw.
    Changed,
    Storage(Error),
    Subject(E),
}

/// Show the screen, ask the question and wait. True only for a clear yes.
pub type Ask<'a> = &'a mut dyn FnMut(&str) -> bool;

/// Use a stored permission or ask for one. No lock is held during the question.
/// The source, a tool or a setting can change in that time, so the subject is
/// derived again after a yes. Only that second one is stored and returned.
pub fn obtain<T, E>(
    state: &Path,
    operation: Operation,
    ask: Option<Ask>,
    mut derive: impl FnMut() -> Result<Subject<T>, E>,
) -> Result<Allowed<T>, Refused<E>> {
    let Subject {
        digest,
        screen,
        value,
    } = derive().map_err(Refused::Subject)?;
    if granted(state, operation, &digest).map_err(Refused::Storage)? {
        return Ok(Allowed { digest, value });
    }
    drop(value);
    let ask = ask.ok_or(Refused::Unattended)?;
    if !ask(&screen) {
        return Err(Refused::Declined);
    }
    let now = derive().map_err(Refused::Subject)?;
    if now.digest != digest || now.screen != screen {
        return Err(Refused::Changed);
    }
    stages::patient(|| grant(state, operation, &digest)).map_err(Refused::Storage)?;
    Ok(Allowed {
        digest,
        value: now.value,
    })
}

fn grant(state: &Path, operation: Operation, subject: &Sha) -> Result<(), Error> {
    let namespace = stages::random()?;
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let grant = Grant {
        format: Grant::FORMAT.into(),
        id: format!("grant_{namespace}"),
        operation,
        subject: subject.clone(),
        user: user(),
        granted_ms: since.map_err(|_| Error::Storage)?.as_millis() as u64,
    };
    publish(&lock(state)?, &format!("{}.json", grant.id), &grant)
}

/// A file that cannot be read or fully understood allows nothing. It does not
/// hide another, intact one.
fn granted(state: &Path, operation: Operation, subject: &Sha) -> Result<bool, Error> {
    let lock = lock(state)?;
    for entry in fs::read_dir(lock.path())? {
        let file = entry?.file_name();
        let Some(namespace) = file
            .to_str()
            .and_then(|name| name.strip_prefix("grant_")?.strip_suffix(".json"))
            .and_then(|text| Namespace::try_from(text.to_owned()).ok())
        else {
            continue;
        };
        let id = format!("grant_{}", &*namespace);
        let valid = load::<Grant>(&lock, &format!("{id}.json")).is_ok_and(|grant| {
            grant.id == id
                && grant.operation == operation
                && grant.subject == *subject
                && grant.user == user()
        });
        if valid && !withdrawn(&lock.path(), &id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Even a damaged file or a broken link ends the permission.
fn withdrawn(state: &Path, id: &str) -> io::Result<bool> {
    match fs::symlink_metadata(state.join(format!("withdrawn_{id}.json"))) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        found => found.map(|_| true),
    }
}

/// Whether somebody can read a question and answer it.
#[must_use]
pub fn attended() -> bool {
    std::env::var("CI").as_deref() != Ok("true")
        && io::stdin().is_terminal()
        && io::stderr().is_terminal()
}

/// Ask in the terminal. Nothing in the screen or the question can hide or
/// replace a line. Keys pressed before the question was visible, pasted with
/// the command or left over from an earlier answer are not an answer to it.
pub fn terminal(screen: &str, question: &str) -> bool {
    let Ok(input) = io::stdin().as_fd().try_clone_to_owned() else {
        return false;
    };
    let input = File::from(input);
    let clear = || tcflush(&input, QueueSelector::IFlush).is_ok();
    let forget = || quiet(clear, || arrives(&input));
    // The shared reader of `stdin` would keep the rest of a long line for the
    // next question. This one ends with its own question.
    let answer = BufReader::new(&input);
    let columns = tcgetwinsize(io::stderr()).map_or(0, |size| size.ws_col);
    dialog(answer, io::stderr(), forget, columns, screen, question)
}

/// The terminal program sends a long paste in parts, whenever there is room.
/// Throw keys away until no more arrive. If they never stop, nobody is asked.
fn quiet(mut clear: impl FnMut() -> bool, mut more: impl FnMut() -> Option<bool>) -> bool {
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        if !clear() {
            return false;
        }
        match more() {
            Some(true) => {}
            // The last part may have no line end yet. The system does not
            // report it, and an Enter would complete it.
            Some(false) => return clear(),
            None => return false,
        }
    }
    false
}

/// Whether a line arrives within the next moment. A slow connection can leave
/// gaps in a paste. A person does not notice this pause before the question.
fn arrives(input: &File) -> Option<bool> {
    let moment = Timespec {
        tv_sec: 0,
        tv_nsec: 200_000_000,
    };
    let mut wait = [PollFd::new(input, PollFlags::IN)];
    let count = poll(&mut wait, Some(&moment)).ok()?;
    (count == 0 || wait[0].revents().contains(PollFlags::IN)).then_some(count > 0)
}

fn dialog(
    input: impl BufRead,
    mut output: impl Write,
    forget: impl FnOnce() -> bool,
    columns: u16,
    screen: &str,
    question: &str,
) -> bool {
    writeln!(output, "{}\n", visible(screen, columns)).is_ok()
        && forget()
        && confirm(input, output, &visible(question, columns))
}

/// Show characters as `\u{…}` that could move the cursor, turn the text or
/// stay unseen. The terminal would continue a long line at its left edge,
/// where the end of a name could pass for a line of its own. Break the line
/// here instead, with a mark that no name can remove.
fn visible(text: &str, columns: u16) -> String {
    const MARK: &str = "  > ";
    // Some terminals do not know their size. A tiny one cannot show this.
    let columns = if columns == 0 { 80 } else { columns.max(20) };
    let mut shown = String::with_capacity(text.len());
    let mut used = 0;
    for c in text.chars() {
        if c == '\n' {
            shown.push(c);
            used = 0;
            continue;
        }
        let part = if moves(c) || hides(c) {
            c.escape_unicode().to_string()
        } else {
            c.into()
        };
        // Outside ASCII a character can take two columns.
        let width = if part.is_ascii() { part.len() } else { 2 };
        if used + width > usize::from(columns) {
            shown.push('\n');
            shown.push_str(MARK);
            used = MARK.len();
        }
        shown.push_str(&part);
        used += width;
    }
    shown
}

/// Takes no place, or looks like a space without being one. Mostly the
/// characters that Unicode allows a program to ignore.
fn hides(c: char) -> bool {
    (c.is_whitespace() && c != ' ')
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        )
        || matches!(c, '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}')
        || matches!(c, '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}')
        || matches!(c, '\u{e0000}'..='\u{e0fff}')
}

/// Only a complete line with `y` or `yes` is a yes.
fn confirm(input: impl BufRead, mut output: impl Write, question: &str) -> bool {
    let mut line = String::new();
    write!(output, "{question} [y/N] ")
        .and_then(|()| output.flush())
        .and_then(|()| input.take(64).read_line(&mut line))
        .is_ok()
        && matches!(line.as_str(), "y\n" | "yes\n")
}

#[cfg(test)]
mod tests;
