use super::Key;
use crate::{
    broker::{Id, Left, boot_ms},
    prepare::{Error, Installation, Tools},
    trial::MAX_REQUEST,
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_setfl},
    io::ioctl_fionread,
};
use std::{
    io::{ErrorKind, Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub(super) const GO: &str = "https://opencode.ai/inference/go";
/// The provider asks every client for a name of its own.
pub(super) const AGENT: &str = concat!("modernflowbench/", env!("CARGO_PKG_VERSION"));
const CURL: &str = "/usr/bin/curl";
const SETPRIV: &str = "/usr/bin/setpriv";
/// The first release whose `max-filesize` also stops a reply of unknown length.
const OLDEST: (u32, u32) = (8, 4);
/// A worker's largest request, with room for what `go::streamed` adds.
pub const MAX_BODY: usize = MAX_REQUEST + 128;
/// A line of curl's configuration can have 10 MiB, and the characters that need
/// a backslash can double a body. So it gets one in several lines.
const PIECE: usize = 1 << 20;
pub const MAX_REPLY: usize = 512 << 10;
/// A streamed reply repeats several hundred bytes around every few letters.
pub const MAX_STREAM: usize = 64 << 20;
const CONNECT: Duration = Duration::from_secs(15);
/// curl stops connecting this long before the deadline, because the request
/// leaves only a moment after that.
const EARLY: Duration = Duration::from_millis(20);
/// Linux never splits a write of this size to a pipe.
const ONE_PIECE: usize = 4096;
/// The start of the line that curl writes at the end.
const REPORT: &str = "mfb-1 ";

/// Everything that can be sent.
pub enum Ask<'a> {
    /// One model call. `body` is the approved JSON object. The reply may come
    /// in pieces.
    Chat { session: Id, body: &'a str },
    /// How much of the allowance is used. Not a model call.
    Usage,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// A reply that ended normally. Its status can be an error. If it did not
    /// say its length, it can still be cut off, so look at the content too.
    Reply {
        status: u16,
        retry_after: Option<u32>,
        body: Vec<u8>,
    },
    /// Proof that no part of the request left this computer.
    Unsent(Reason),
    /// The provider may have worked on it, so nothing here sends it again.
    /// These are the bytes that came. They can end anywhere and contain the
    /// key, so they are only good for finding out who paid.
    Unknown(Reason, Vec<u8>),
    /// The same, because nobody waits any more after the deadline.
    Late {
        body: Vec<u8>,
        /// When how many of these bytes were here, in milliseconds after the
        /// deadline. Before that it is negative. The clock goes on while the
        /// computer sleeps.
        came: Vec<(i64, usize)>,
    },
}

/// Our own names. The provider's text and curl's messages are never shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Not a JSON object, or too large.
    Request,
    /// curl or setpriv is not the file that was checked at the start.
    Tool,
    /// The program did not start or did not take its configuration.
    Start,
    /// Nobody waits any more.
    Stopped,
    /// The deadline came before the connection, which had less than the usual
    /// time for that.
    NoTime,
    /// The deadline passed while the computer slept, and curl may still have
    /// been connecting.
    Slept,
    TooLarge,
    /// The reply contains the key.
    Key,
    /// curl did not end with the expected line.
    Report,
    /// Its exit code, or none after a signal.
    Curl(Option<i32>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotReady {
    /// This program is missing or not usable.
    Tool(String),
    /// curl is older than 8.4.0 or can't use HTTPS.
    Version,
}

pub struct Sender {
    tools: Tools,
    curl: PathBuf,
    /// Tests use another port.
    go: &'static str,
    key: Key,
}

impl Sender {
    pub fn new(key: Key) -> Result<Self, NotReady> {
        Self::with(Path::new(CURL), GO, key)
    }

    pub(super) fn with(curl: &Path, go: &'static str, key: Key) -> Result<Self, NotReady> {
        let both = [("curl", curl), ("setpriv", Path::new(SETPRIV))];
        let tools = Installation::programs("curl", both).map_err(|error| match error {
            Error::Tool(name) => NotReady::Tool(name),
            _ => NotReady::Tool("curl".into()),
        })?;
        let version = command(curl)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .map_err(|_| NotReady::Tool("setpriv".into()))?;
        if !version.status.success() || !usable(&version.stdout) {
            return Err(NotReady::Version);
        }
        Ok(Self {
            tools,
            curl: curl.into(),
            go,
            key,
        })
    }

    pub(super) fn key(&self) -> &Key {
        &self.key
    }

    /// Try once, with one request at most. `left` is asked several times a
    /// second. `None` ends the call at once.
    pub fn send(&mut self, ask: &Ask<'_>, left: &mut dyn FnMut() -> Option<Left>) -> Sent {
        let Some((head, path, most)) = request(ask) else {
            return Sent::Unsent(Reason::Request);
        };
        if self.tools.refresh().is_err() {
            return Sent::Unsent(Reason::Tool);
        }
        let started = command(&self.curl)
            .args(["--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let Ok(child) = started else {
            return Sent::Unsent(Reason::Start);
        };
        self.exchange(Running(child), &head, path, most, left)
    }

    fn exchange(
        &self,
        mut curl: Running,
        mut head: &[u8],
        path: &str,
        most: usize,
        left: &mut dyn FnMut() -> Option<Left>,
    ) -> Sent {
        let mut config = curl.0.stdin.take();
        let mut reply = Stream::new(curl.0.stdout.take().expect("piped"), most);
        // It repeats one line of the provider, which curl limits to 100 KiB.
        let mut report = Stream::new(curl.0.stderr.take().expect("piped"), 128 << 10);
        let whole = config.as_ref().is_some_and(free);
        if !whole || !free(&reply.pipe) || !free(&report.pipe) {
            return Sent::Unsent(Reason::Start);
        }
        // True as soon as curl can have the address. From then on it connects
        // until `connects` at most, and only then a request can still start.
        let mut handed = false;
        let (mut connects, mut shortened) = (Instant::now(), false);
        let (mut came, mut deadline, mut passed) = (Vec::new(), i64::MIN, false);
        loop {
            let before = reply.bytes.len();
            let open = reply.read() | report.read();
            if reply.bytes.len() > before {
                came.push((boot_ms(), reply.bytes.len()));
            }
            if reply.over || report.over {
                let reason = if reply.over {
                    Reason::TooLarge
                } else {
                    Reason::Report
                };
                return ended(handed, reason, reply.bytes);
            }
            if !open && let Ok(Some(status)) = curl.0.try_wait() {
                if !handed {
                    return Sent::Unsent(Reason::Start);
                }
                return match self.judge(status, &report.bytes, reply.bytes) {
                    Sent::Unsent(Reason::Curl(Some(28))) if shortened => {
                        Sent::Unsent(Reason::NoTime)
                    }
                    sent => sent,
                };
            }
            let (asked, asked_ms) = (Instant::now(), boot_ms());
            let Some(now) = left().filter(|now| !now.reply.is_zero()) else {
                if !passed {
                    return ended(handed, Reason::Stopped, reply.bytes);
                }
                came.iter_mut().for_each(|(at, _)| *at -= deadline);
                return Sent::Late {
                    body: reply.bytes,
                    came,
                };
            };
            if now.send.is_zero() {
                passed = true;
            } else {
                // Not when we notice that it has passed. Until then something
                // can come, and it would look like it came before.
                let send = now.send.as_millis().try_into().unwrap_or(i64::MAX);
                deadline = deadline.max(asked_ms.saturating_add(send));
            }
            if now.send.is_zero() && handed && reply.bytes.is_empty() && Instant::now() < connects {
                // curl's clock stands still while the computer sleeps. It would
                // go on connecting and send the request after the deadline.
                return Sent::Unknown(Reason::Slept, reply.bytes);
            }
            if let Some(pipe) = &mut config {
                let connect = now.send.saturating_sub(EARLY).min(CONNECT);
                // curl reads a time of zero as its own default.
                if connect.as_millis() == 0 {
                    return Sent::Unsent(Reason::NoTime);
                }
                if !head.is_empty() {
                    match pipe.write(head) {
                        Ok(size) => head = &head[size..],
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => return Sent::Unsent(Reason::Start),
                    }
                } else if ioctl_fionread(&*pipe) == Ok(0) {
                    // curl runs and has read everything before the address, so
                    // it also ends with us. The kernel passes on these few
                    // bytes in one piece or not at all.
                    match pipe.write(self.tail(path, connect, now.reply).as_bytes()) {
                        Ok(_) => {
                            handed = true;
                            (connects, shortened) = (asked + connect, connect < CONNECT);
                            config = None;
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => return Sent::Unsent(Reason::Start),
                    }
                }
            }
            let mut wait = Vec::with_capacity(3);
            wait.extend(reply.open.then(|| PollFd::new(&reply.pipe, PollFlags::IN)));
            wait.extend(
                report
                    .open
                    .then(|| PollFd::new(&report.pipe, PollFlags::IN)),
            );
            if let Some(pipe) = config.as_ref().filter(|_| !head.is_empty()) {
                wait.push(PollFd::new(pipe, PollFlags::OUT));
            }
            let tick = if !handed || !open {
                2
            } else if reply.bytes.is_empty() && asked < connects {
                10 // After a sleep, stop curl before it gets an answer.
            } else {
                100
            };
            let tick = Duration::from_millis(tick).min(now.reply);
            let _ = poll(&mut wait, Timespec::try_from(tick).ok().as_ref());
        }
    }

    /// The last lines. Without them curl has no address and sends nothing.
    fn tail(&self, path: &str, connect: Duration, reply: Duration) -> String {
        let seconds = |time: Duration| format!("{}.{:03}", time.as_secs(), time.subsec_millis());
        let text = format!(
            "header = \"Authorization: Bearer {}\"\nconnect-timeout = {}\nmax-time = {}\nurl = \"{}{path}\"\n",
            self.key.text(),
            seconds(connect),
            // Only for a curl that nobody watches any more.
            seconds(reply + Duration::from_secs(1)),
            self.go,
        );
        assert!(text.len() <= ONE_PIECE);
        text
    }

    fn judge(&self, status: ExitStatus, report: &[u8], body: Vec<u8>) -> Sent {
        let code = status.code();
        let Some(report) = Report::read(report) else {
            return Sent::Unknown(Reason::Report, body);
        };
        match code {
            Some(0) if self.key.is_in(&body) => Sent::Unknown(Reason::Key, body),
            Some(0) if (200..=599).contains(&report.status) => Sent::Reply {
                status: report.status,
                retry_after: report.retry_after,
                body,
            },
            // No address, no connection, too slow, no TLS, wrong certificate.
            // The number of bytes alone proves nothing: curl also reports zero
            // when a complete connection breaks during the first write.
            Some(6 | 7 | 28 | 35 | 60) if !report.secured && report.sent == 0 => {
                Sent::Unsent(Reason::Curl(code))
            }
            Some(63) => Sent::Unknown(Reason::TooLarge, body),
            _ => Sent::Unknown(Reason::Curl(code), body),
        }
    }
}

fn ended(handed: bool, reason: Reason, bytes: Vec<u8>) -> Sent {
    if handed {
        Sent::Unknown(reason, bytes)
    } else {
        Sent::Unsent(reason)
    }
}

/// curl without the user's settings. The kernel kills it when we end. Ctrl+C in
/// the terminal reaches only us, and then we decide what happens to the call.
fn command(curl: &Path) -> Command {
    let mut command = Command::new(SETPRIV);
    command
        .args(["--pdeathsig", "KILL", "--"])
        .arg(curl)
        .arg("--disable")
        .env_clear()
        .process_group(0)
        .current_dir("/");
    command
}

/// Everything but the key, the times and the address, then the path and the
/// largest reply.
fn request(ask: &Ask<'_>) -> Option<(Vec<u8>, &'static str, usize)> {
    let mut head = format!(
        r#"silent
proto = "=https"
http1.1
tlsv1.2
noproxy = "*"
globoff
no-buffer
keepalive-time = 3
user-agent = "{AGENT}"
header = "Expect:"
write-out = "%{{stderr}}{REPORT}%{{http_code}} %{{size_request}} %{{time_appconnect}} %header{{retry-after}}\n"
"#
    )
    .into_bytes();
    let (path, most) = match ask {
        Ask::Chat { session, body } => {
            // curl would read a body that starts with @ from a file.
            if !body.starts_with('{') || body.len() > MAX_BODY || body.contains('\0') {
                return None;
            }
            let session = session.hex();
            head.extend(
                format!(
                    "header = \"Content-Type: application/json\"\nheader = \"x-opencode-session: ses_{session}\"\nheader = \"Accept: */*\"\njson = \""
                )
                .bytes(),
            );
            let mut size = 0;
            for byte in body.bytes() {
                // curl joins them, but one that starts with @ would name a file.
                if size >= PIECE && byte != b'@' {
                    head.extend(b"\"\njson = \"");
                    size = 0;
                }
                size += 1;
                match byte {
                    b'\\' | b'"' => head.extend([b'\\', byte]),
                    b'\n' => head.extend(b"\\n"),
                    b'\r' => head.extend(b"\\r"),
                    _ => head.push(byte),
                }
            }
            head.extend(b"\"\n");
            ("/openai/v1/chat/completions", MAX_STREAM)
        }
        Ask::Usage => ("/v1/usage", MAX_REPLY),
    };
    head.extend(format!("max-filesize = {most}\n").bytes());
    Some((head, path, most))
}

/// `curl 8.24.0 (…)`, and the protocols two lines below.
pub(super) fn usable(version: &[u8]) -> bool {
    let text = String::from_utf8_lossy(version);
    let mut numbers = text
        .strip_prefix("curl ")
        .unwrap_or_default()
        .split('.')
        .map_while(|part| part.parse::<u32>().ok());
    let known = numbers.next().zip(numbers.next());
    let https = text
        .lines()
        .filter_map(|line| line.strip_prefix("Protocols: "))
        .any(|line| line.split(' ').any(|name| name == "https"));
    known.is_some_and(|version| version >= OLDEST) && https
}

struct Report {
    status: u16,
    sent: u64,
    /// The TLS connection was complete, so a request could leave.
    secured: bool,
    retry_after: Option<u32>,
}

impl Report {
    fn read(bytes: &[u8]) -> Option<Self> {
        let line = String::from_utf8_lossy(bytes);
        let line = line.strip_prefix(REPORT)?.strip_suffix('\n')?;
        if line.contains('\n') {
            return None;
        }
        let mut parts = line.splitn(4, ' ');
        let mut part = || parts.next();
        let (status, sent, time, retry) = (part()?, part()?, part()?, part()?);
        Some(Self {
            status: status.parse().ok()?,
            sent: sent.parse().ok()?,
            secured: time.parse::<f64>().ok()? != 0.0,
            // A date or any other text counts as no time.
            retry_after: retry.parse().ok(),
        })
    }
}

/// No way out of a call leaves curl behind.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Only our end. curl keeps waiting for its input as usual.
fn free(pipe: &impl AsFd) -> bool {
    fcntl_setfl(pipe, OFlags::NONBLOCK).is_ok()
}

struct Stream<T> {
    pipe: T,
    limit: usize,
    bytes: Vec<u8>,
    open: bool,
    over: bool,
}

impl<T: Read> Stream<T> {
    fn new(pipe: T, limit: usize) -> Self {
        Self {
            pipe,
            limit,
            bytes: Vec::new(),
            open: true,
            over: false,
        }
    }

    /// Take what is there. False after the end.
    fn read(&mut self) -> bool {
        let mut block = [0; 16 << 10];
        while self.open && !self.over {
            match self.pipe.read(&mut block) {
                Ok(0) => self.open = false,
                Ok(size) => {
                    self.over = self.bytes.len() + size > self.limit;
                    if !self.over {
                        self.bytes.extend(&block[..size]);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // Never take a part for the whole.
                Err(_) => self.over = true,
            }
        }
        self.open
    }
}
