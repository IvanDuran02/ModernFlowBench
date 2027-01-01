//! What a person allowed in a terminal, for exactly one digest. Nothing else in
//! private state gives a permission, not even an intact stage or its ID.
use crate::{
    render::moves,
    stages::{self, Error, Stored, load, lock, publish},
};
use modernflowbench_core::suite::{Namespace, Sha};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    process::{Signal, kill_current_process_group},
    termios::{
        LocalModes, OptionalActions, QueueSelector, SpecialCodeIndex, Termios, tcflush, tcgetattr,
        tcgetwinsize, tcsetattr,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, IsTerminal, Read, Write},
    os::fd::AsFd,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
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

/// Only [`obtain`] and [`renew`] can make one.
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
    derive: impl FnMut() -> Result<Subject<T>, E>,
) -> Result<Allowed<T>, Refused<E>> {
    settle(state, operation, None, ask, derive)
}

/// Ask in any case, also after a yes to the same subject. That one may have
/// been used up. Then the person reads `known` first, which belongs neither to
/// the digest nor to the screen that is compared after the answer.
pub fn renew<T, E>(
    state: &Path,
    operation: Operation,
    known: &str,
    ask: Option<Ask>,
    derive: impl FnMut() -> Result<Subject<T>, E>,
) -> Result<Allowed<T>, Refused<E>> {
    settle(state, operation, Some(known), ask, derive)
}

fn settle<T, E>(
    state: &Path,
    operation: Operation,
    known: Option<&str>,
    ask: Option<Ask>,
    mut derive: impl FnMut() -> Result<Subject<T>, E>,
) -> Result<Allowed<T>, Refused<E>> {
    let Subject {
        digest,
        screen,
        value,
    } = derive().map_err(Refused::Subject)?;
    let before = granted(state, operation, &digest).map_err(Refused::Storage)?;
    if before && known.is_none() {
        return Ok(Allowed { digest, value });
    }
    drop(value);
    let ask = ask.ok_or(Refused::Unattended)?;
    let shown = match known.filter(|_| before) {
        Some(known) => format!("{known}\n\n{screen}"),
        None => screen.clone(),
    };
    if !ask(&shown) {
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

/// Whether what a command prints reaches only the person who could answer.
/// The output can go to a file or another program, even in a terminal.
#[must_use]
pub fn private() -> bool {
    attended() && io::stdout().is_terminal()
}

/// Ask in the terminal. Nothing in the screen or the question can hide or
/// replace a line. The question itself follows only after a second without any
/// key. What was typed or pasted before is not an answer to it.
pub fn terminal(screen: &str, question: &str) -> bool {
    let Ok(input) = io::stdin().as_fd().try_clone_to_owned() else {
        return false;
    };
    let input = File::from(input);
    let Ok(held) = Held::new(&input) else {
        return false;
    };
    let forget = move || {
        let keys = quiet(|| held.next());
        let released = held.release();
        if keys == Keys::Stop {
            let _ = kill_current_process_group(Signal::INT);
        }
        released && keys == Keys::None
    };
    // The shared reader of `stdin` would keep the rest of a long line for the
    // next question. This one ends with its own question.
    let answer = BufReader::new(&input);
    let columns = tcgetwinsize(io::stderr()).map_or(0, |size| size.ws_col);
    dialog(answer, io::stderr(), forget, columns, screen, question)
}

/// Ask for something that nobody may see, such as a key. It is never shown.
/// `None` if the person ends the question, the terminal is gone or somebody
/// sets `stop`. The caller decides whether that ends the command, because
/// Ctrl+C only ends the question here.
#[must_use]
pub fn secret(question: &str, stop: &AtomicBool) -> Option<String> {
    let input = io::stdin().as_fd().try_clone_to_owned().ok()?;
    hidden(&File::from(input), io::stderr(), question, stop)
}

fn hidden(
    input: &File,
    mut output: impl Write,
    question: &str,
    stop: &AtomicBool,
) -> Option<String> {
    let held = Held::new(input).ok()?;
    // What was typed before the question is not an answer to it.
    let asked = tcflush(input, QueueSelector::IFlush).is_ok()
        && write!(output, "{question} ").is_ok()
        && output.flush().is_ok();
    let line = if asked { held.line(stop) } else { None };
    let released = held.release();
    // Enter was not shown either.
    let _ = writeln!(output);
    line.filter(|_| released)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    None,
    Some,
    /// Ctrl+C.
    Stop,
    /// The terminal is gone.
    Lost,
}

/// A terminal that reports each key at once and shows none. In its usual mode
/// it says nothing before Enter, so half a word would look like silence.
struct Held<'a> {
    input: &'a File,
    before: Termios,
    mode: Termios,
}

impl<'a> Held<'a> {
    fn new(input: &'a File) -> io::Result<Self> {
        let before = tcgetattr(input)?;
        let mut mode = before.clone();
        // Ctrl+C becomes a key as well, so that it cannot end the command
        // before `release`.
        mode.local_modes -= LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG;
        mode.special_codes[SpecialCodeIndex::VMIN] = 0;
        mode.special_codes[SpecialCodeIndex::VTIME] = 0;
        tcsetattr(input, OptionalActions::Now, &mode)?;
        Ok(Self {
            input,
            before,
            mode,
        })
    }

    /// Show no key, also after somebody has stopped this program and a shell has
    /// gone on with it. The shell has put its own mode back by then.
    fn again(&self) -> bool {
        tcgetattr(self.input).is_ok_and(|now| {
            now.local_modes == self.mode.local_modes
                || tcsetattr(self.input, OptionalActions::Now, &self.mode).is_ok()
        })
    }

    /// Throw away what arrives within the next second. People and slow
    /// connections leave shorter gaps in one word or paste.
    fn next(&self) -> Keys {
        let moment = Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        };
        let mut wait = [PollFd::new(self.input, PollFlags::IN)];
        match poll(&mut wait, Some(&moment)) {
            Ok(0) => return Keys::None,
            Ok(_) if wait[0].revents().contains(PollFlags::IN) => {}
            _ => return Keys::Lost,
        }
        let mut keys = [0; 4096];
        let mut input = self.input;
        match input.read(&mut keys) {
            Ok(size @ 1..) if self.stops(&keys[..size]) => Keys::Stop,
            Ok(1..) => Keys::Some,
            _ => Keys::Lost,
        }
    }

    /// Everything up to Enter, with the usual keys to correct it.
    fn line(&self, stop: &AtomicBool) -> Option<String> {
        let moment = Timespec {
            tv_sec: 0,
            tv_nsec: 100_000_000,
        };
        let code = |index| self.before.special_codes[index];
        let mut input = self.input;
        let mut line = Vec::new();
        while !stop.load(Ordering::Relaxed) && self.again() {
            let mut wait = [PollFd::new(self.input, PollFlags::IN)];
            match poll(&mut wait, Some(&moment)) {
                Ok(0) | Err(Errno::INTR) => continue,
                Ok(_) if wait[0].revents().contains(PollFlags::IN) => {}
                _ => return None,
            }
            let mut key = [0];
            if !matches!(input.read(&mut key), Ok(1)) || self.stops(&key) {
                return None;
            }
            match key[0] {
                b'\n' | b'\r' => return Some(String::from_utf8_lossy(&line).into()),
                key if key == code(SpecialCodeIndex::VEOF) => return None,
                key if key == code(SpecialCodeIndex::VKILL) => line.clear(),
                8 | 127 => drop(line.pop()),
                key if line.len() < 4096 => line.push(key),
                _ => {}
            }
        }
        None
    }

    /// Whether Ctrl+C is among the keys. Zero means that no key does that.
    fn stops(&self, keys: &[u8]) -> bool {
        let stop = self.before.special_codes[SpecialCodeIndex::VINTR];
        self.before.local_modes.contains(LocalModes::ISIG) && stop != 0 && keys.contains(&stop)
    }

    /// The change back turns a key from the last instant into a line. Clear
    /// the input once more afterwards.
    fn release(&self) -> bool {
        tcsetattr(self.input, OptionalActions::Flush, &self.before).is_ok()
            && tcflush(self.input, QueueSelector::IFlush).is_ok()
    }
}

/// Wait until no key arrives. If they never stop, nobody is asked.
fn quiet(mut next: impl FnMut() -> Keys) -> Keys {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match next() {
            Keys::Some if Instant::now() < end => {}
            last => return last,
        }
    }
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

/// One line of text from a file, without anything that could change how the
/// terminal shows it.
#[must_use]
pub fn line(text: &str, most: usize) -> String {
    let mut short: String = text.chars().take(most).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    visible(&short.replace('\n', " "), u16::MAX)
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
