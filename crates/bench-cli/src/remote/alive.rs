//! Does the other side of curl's connection still answer? curl never says so,
//! and that it still runs proves nothing. The kernel's list of connections
//! shows it. While nothing else happens, the kernel asks the other side every
//! `EVERY` seconds and counts the questions without an answer.
use std::{
    fs,
    time::{Duration, Instant},
};

/// curl's `keepalive-time`. It gives up after nine questions without an answer.
pub(super) const EVERY: u64 = 3;
/// Longer than one question takes. A good sign is never older than this.
const SETTLED: Duration = Duration::from_secs(EVERY + 2);
const PAUSE: Duration = Duration::from_millis(100);

/// What was seen after the deadline. These clocks stop while the computer
/// sleeps, because it asks nothing then either.
pub(super) struct Alive {
    since: Instant,
    looked: Instant,
    good: u32,
    sign: Option<Instant>,
}

impl Alive {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            looked: now,
            good: 0,
            sign: None,
        }
    }

    pub fn look(&mut self, now: Instant, answers: impl FnOnce() -> bool) {
        if now - self.looked < PAUSE {
            return;
        }
        self.looked = now;
        self.good = if answers() { self.good + 1 } else { 0 };
        // Two in a row, because a slow request can look complete for a moment
        // between two of its parts.
        if self.good > 1 && now - self.since > SETTLED {
            self.sign = Some(now);
        }
    }

    /// The other side has the whole request and has answered after the deadline.
    pub fn proven(&self, now: Instant) -> bool {
        self.sign.is_some_and(|sign| now - sign < SETTLED)
    }
}

pub(super) fn answers(process: u32) -> bool {
    let folder = format!("/proc/{process}");
    let sockets: Vec<_> = fs::read_dir(format!("{folder}/fd"))
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let target = fs::read_link(file.ok()?.path()).ok()?;
            let socket = target.to_str()?.strip_prefix("socket:[")?;
            Some(socket.strip_suffix(']')?.to_owned())
        })
        .collect();
    let list = |name| fs::read_to_string(format!("{folder}/net/{name}")).unwrap_or_default();
    healthy(&(list("tcp") + &list("tcp6")), &sockets)
}

/// Exactly one connection: open, everything we sent is confirmed, and the
/// kernel only waits to ask again and has an answer to every question so far.
pub(super) fn healthy(list: &str, sockets: &[String]) -> bool {
    let mut ours = list
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|row| row.len() > 9 && sockets.iter().any(|socket| socket == row[9]));
    let (Some(row), None) = (ours.next(), ours.next()) else {
        return false;
    };
    let confirmed = row[4].starts_with("00000000:");
    let asks = row[5].starts_with("02:");
    row[3] == "01" && confirmed && asks && row[8] == "0"
}
