//! The real curl and a fake provider in a sandbox without a way out. The name
//! of the real provider leads to the fake one there, and the certificates that
//! the system trusts are replaced by one made for this test.
use super::{reply::still_writing, tests::planted, *};
use crate::broker::{Id, Left, tests::Scratch};
use rustix::{
    fs::OFlags,
    process::{Pid, Signal, kill_process},
};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{BufRead, BufReader, Read},
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread::{scope, sleep},
    time::{Duration, Instant},
};

const NAME: &str = "remote::lab::real_curl_against_a_fake_provider";
const ROLE: &str = "MFB_TEST_REMOTE";
const FOLDER: &str = "MFB_TEST_REMOTE_FOLDER";
const GO: &str = "https://opencode.ai:8443/inference/go";
const CURL: &str = "/usr/bin/curl";

fn why(sent: &Sent) -> Option<Reason> {
    match sent {
        Sent::Unknown(reason, _) => Some(*reason),
        _ => None,
    }
}

#[test]
#[ignore = "lab only, requires Bubblewrap, openssl and unprivileged Linux namespaces"]
fn real_curl_against_a_fake_provider() {
    if let Some(role) = env::var_os(ROLE) {
        // Never let a test key near the real provider.
        let devices = fs::read_to_string("/proc/net/dev").unwrap();
        let devices: Vec<_> = devices.lines().skip(2).collect();
        assert!(matches!(devices[..], [only] if only.trim_start().starts_with("lo:")));
        let folder = PathBuf::from(env::var_os(FOLDER).unwrap());
        return match role.to_str().unwrap() {
            "provider" => Lab::new(&folder).run(),
            "no-name" => assert_eq!(
                sender().send(&Ask::Usage, &mut || Some(seconds(5, 5))),
                Sent::Unsent(Reason::Curl(Some(6)))
            ),
            "killed-before" => {
                let mut asked = 0;
                park(&folder, move || {
                    asked += 1;
                    asked == 2
                });
            }
            "killed-after" => park(&folder, || false),
            _ => unreachable!(),
        };
    }
    let scratch = Scratch::new();
    let folder = &scratch.0;
    certificates(folder);
    fs::write(
        folder.join("hosts"),
        "127.0.0.1 opencode.ai\n127.0.0.1 elsewhere.test\n",
    )
    .unwrap();
    fs::write(folder.join("nobody"), "127.0.0.1 localhost\n").unwrap();
    fs::write(folder.join("server.py"), include_str!("lab/server.py")).unwrap();
    // What a user may have set up. None of it may have an effect.
    let home = folder.join("home");
    fs::create_dir(&home).unwrap();
    let trace = folder.join("trace");
    let settings = format!("trace-ascii = {trace:?}\nproxy = \"http://127.0.0.1:9\"\n");
    fs::write(home.join(".curlrc"), settings).unwrap();
    for (role, hosts) in [("provider", "hosts"), ("no-name", "nobody")] {
        let trusted = fs::canonicalize("/etc/ssl/certs/ca-certificates.crt").unwrap();
        let output = Command::new("/usr/bin/timeout")
            .args(["150s", "/usr/bin/bwrap", "--die-with-parent"])
            .args(["--new-session", "--unshare-all"])
            .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
            // Without the system's resolver, which has a way out.
            .args(["--tmpfs", "/run", "--tmpfs", "/tmp"])
            .arg("--bind")
            .args([folder, folder])
            .arg("--ro-bind")
            .args([folder.join("ca.pem"), trusted])
            .arg("--ro-bind")
            .args([folder.join(hosts), "/etc/hosts".into()])
            .arg("--")
            .arg(env::current_exe().unwrap())
            .args(["--ignored", "--exact", NAME, "--nocapture"])
            .env_clear()
            .envs([(ROLE, role), ("HTTPS_PROXY", "http://127.0.0.1:9")])
            .env(FOLDER, folder)
            .env("HOME", &home)
            .env("CURL_HOME", &home)
            .env("SSLKEYLOGFILE", folder.join("secrets"))
            .output()
            .unwrap();
        let [out, err] = [&output.stdout, &output.stderr].map(|b| String::from_utf8_lossy(b));
        assert!(output.status.success(), "{out}\n{err}");
        assert!(out.contains("1 passed"), "{out}");
        assert!(!format!("{out}{err}").contains(&planted()));
    }
    assert!(!trace.exists() && !folder.join("secrets").exists());
    assert_eq!(containing(folder), BTreeSet::new());
}

fn certificates(folder: &Path) {
    let make = |name: &str, host: &str, issuer: Option<&str>| {
        let mut openssl = Command::new("/usr/bin/openssl");
        openssl
            .current_dir(folder)
            .args(["req", "-x509", "-nodes", "-days", "2", "-newkey", "ec"])
            .args(["-pkeyopt", "ec_paramgen_curve:prime256v1"])
            .args(["-subj", &format!("/CN={host}")])
            .args(["-addext", &format!("subjectAltName=DNS:{host}")])
            .args(["-keyout", &format!("{name}.key")])
            .args(["-out", &format!("{name}.pem")]);
        let kind = if issuer.is_some() { "FALSE" } else { "TRUE" };
        openssl.args(["-addext", &format!("basicConstraints=critical,CA:{kind}")]);
        if let Some(issuer) = issuer {
            let [file, key] = ["pem", "key"].map(|end| format!("{issuer}.{end}"));
            openssl.args(["-CA", &file, "-CAkey", &key]);
        }
        let output = openssl.output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    make("ca", "authority.test", None);
    make("other", "authority.test", None);
    make("good", "opencode.ai", Some("ca"));
    make("wrong-name", "elsewhere.test", Some("ca"));
    make("unknown-issuer", "opencode.ai", Some("other"));
}

fn seconds(send: u64, reply: u64) -> Left {
    Left {
        send: Duration::from_secs(send),
        reply: Duration::from_secs(reply),
    }
}

fn sender() -> Sender {
    Sender::with(Path::new(CURL), GO, Key::new(&planted()).unwrap()).unwrap()
}

fn chat(body: &str) -> Ask<'_> {
    let session = Id::of(b"attempt");
    Ask::Chat { session, body }
}

/// A coordinator that somebody else kills, during `wait` or during the call.
fn park(folder: &Path, mut wait: impl FnMut() -> bool) {
    sender().send(&chat("{}"), &mut || {
        if wait() {
            fs::write(folder.join("parked"), "").unwrap();
            sleep(Duration::from_secs(60));
        }
        Some(seconds(60, 60))
    });
}

type Check = fn(&Sent) -> bool;

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

/// Stop the watcher after a failed check as well.
struct End<'a>(&'a AtomicBool);
impl Drop for End<'_> {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
}

struct Lab<'a> {
    folder: &'a Path,
    sender: Sender,
}

impl<'a> Lab<'a> {
    fn new(folder: &'a Path) -> Self {
        let sender = sender();
        Self { folder, sender }
    }

    fn serve(&self, mode: &str) -> Server {
        let digest = Id::of(planted().as_bytes()).hex();
        let mut child = Command::new("/usr/bin/python3")
            .arg("-I")
            .arg(self.folder.join("server.py"))
            .arg(self.folder)
            .args([mode, &digest])
            .env_clear()
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        output.read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n");
        Server(child)
    }

    /// What the server saw, then start over.
    fn seen(&self, mode: &str) -> Vec<String> {
        let log = self.folder.join(format!("{mode}.log"));
        let lines = fs::read_to_string(&log).unwrap_or_default();
        // The server keeps writing at the end of the same file.
        let _ = fs::write(log, "");
        lines.lines().map(str::to_owned).collect()
    }

    fn run(&mut self) {
        self.settings_would_work();
        let done = AtomicBool::new(false);
        let (rounds, found) = scope(|threads| {
            let watcher = threads.spawn(|| watch(&done));
            let end = End(&done);
            self.replies();
            self.nothing_left();
            self.broken_connections();
            self.pieces();
            self.sleep();
            self.crash();
            self.killed_coordinator();
            drop(end);
            watcher.join().unwrap()
        });
        assert_eq!(found, BTreeSet::new());
        println!("Looked at all processes {rounds} times while curl ran");
        assert!(rounds > 20);
        assert_eq!(containing(self.folder), BTreeSet::new());
        assert_eq!(containing(Path::new("/tmp")), BTreeSet::new());
    }

    /// The same environment does change a curl that is started as usual.
    fn settings_would_work(&self) {
        let _server = self.serve("settings");
        let [trace, secrets] = ["trace", "secrets"].map(|name| self.folder.join(name));
        let curl = |args: &[&str]| {
            let url = "https://opencode.ai:8443/";
            Command::new(CURL).args(args).arg(url).output().unwrap()
        };
        assert_eq!(curl(&[]).status.code(), Some(7));
        assert!(trace.exists());
        curl(&["--disable", "--noproxy", "*", "--max-time", "1"]);
        assert!(secrets.exists());
        fs::remove_file(trace).unwrap();
        fs::remove_file(secrets).unwrap();
    }

    fn replies(&mut self) {
        // More than curl's own limit for a second look at the size.
        let large = format!("{{\"text\":\"{}\"}}", "\\\"\u{e9}".repeat(MAX_BODY / 4 - 5));
        // The worst that fits: every character needs a backslash, or a line of
        // the configuration could start with an @.
        let fill = |text: &str| format!("{{{}", text.repeat(MAX_BODY))[..MAX_BODY].to_owned();
        let (quotes, files) = (fill("\\\""), fill("@"));
        let small = "{\"text\":\"a \\\"quote\\\"\",\n\r\t\"x\":\"@\"}";
        for (mode, body, status, retry_after, size) in [
            ("good", small, 200, None, 15),
            ("good", &large, 200, None, 15),
            ("good", &quotes, 200, None, 15),
            ("good", &files, 200, None, 15),
            ("redirect", small, 307, None, 0),
            ("417", small, 417, None, 0),
            ("417", &large, 417, None, 0),
            ("429", small, 429, Some(120), 38),
        ] {
            let _server = self.serve(mode);
            let sent = self.sender.send(&chat(body), &mut || Some(seconds(9, 9)));
            let Sent::Reply {
                status: seen,
                retry_after: retry,
                body: reply,
            } = sent
            else {
                panic!("{mode}: {sent:?}")
            };
            assert_eq!((seen, retry, reply.len()), (status, retry_after, size));
            let log = self.seen(mode);
            assert_eq!(log.len(), 3, "{mode}: {log:?}");
            let request = log[2].strip_prefix("request ").unwrap();
            let request: serde_json::Value = serde_json::from_str(request).unwrap();
            let session = Id::of(b"attempt").hex();
            assert_eq!(
                request,
                serde_json::json!({
                    "first": "POST /inference/go/openai/v1/chat/completions HTTP/1.1",
                    "headers": {
                        "host": "opencode.ai:8443",
                        "user-agent": concat!("modernflowbench/", env!("CARGO_PKG_VERSION")),
                        "accept": "*/*",
                        "content-type": "application/json",
                        "x-opencode-session": format!("ses_{session}"),
                        "content-length": body.len().to_string(),
                    },
                    "body": Id::of(body.as_bytes()).hex(),
                    "key": true,
                })
            );
        }
        for (mode, size) in [
            ("good", Some(15)),
            ("largest", Some(MAX_REPLY)),
            ("too-large", None),
            ("endless", None),
        ] {
            let _server = self.serve(mode);
            let sent = self.sender.send(&Ask::Usage, &mut || Some(seconds(9, 9)));
            match (size, sent) {
                (Some(size), Sent::Reply { body, .. }) => assert_eq!(body.len(), size),
                (None, sent) => assert_eq!(why(&sent), Some(Reason::TooLarge)),
                (_, sent) => panic!("{mode}: {sent:?}"),
            }
            let log = self.seen(mode);
            assert!(log[2].contains("GET /inference/go/v1/usage HTTP/1.1"));
        }
    }

    fn nothing_left(&mut self) {
        let mut send = |left| self.sender.send(&chat("{}"), &mut || Some(left));
        assert_eq!(send(seconds(5, 5)), Sent::Unsent(Reason::Curl(Some(7))));
        let curl = |code| Reason::Curl(Some(code));
        for (mode, time, reason) in [
            ("no-tls", 1, curl(35)),
            // Only a server that had all of the usual 15 seconds is not there.
            ("silent", 1, Reason::NoTime),
            ("silent", 20, curl(28)),
            ("wrong-name", 1, curl(60)),
            ("unknown-issuer", 1, curl(60)),
        ] {
            let _server = self.serve(mode);
            let sent = self
                .sender
                .send(&chat("{}"), &mut || Some(seconds(time, 30)));
            assert_eq!(sent, Sent::Unsent(reason), "{mode} {time}");
            let log = self.seen(mode);
            assert!(!log.iter().any(|line| line.starts_with("request")));
        }
    }

    /// From a complete connection on, a request may have left.
    fn broken_connections(&mut self) {
        let large = format!("{{\"text\":\"{}\"}}", "x".repeat(MAX_BODY - 11));
        for (mode, body, reason) in [
            ("reset-0", "{}", None),
            ("reset-0", &large, None),
            ("reset-1", "{}", None),
            ("reset-1", &large, None),
            ("reset-20000", &large, None),
            ("asks-for-certificate", "{}", None),
            ("closes", "{}", None),
            ("half", "{}", None),
            ("never-reads", &large, Some(Reason::Stopped)),
            ("slow", "{}", Some(Reason::Stopped)),
            ("drips", "{}", Some(Reason::Stopped)),
            ("echo", "{}", Some(Reason::Key)),
        ] {
            let _server = self.serve(mode);
            for _ in 0..if mode.starts_with("reset") { 10 } else { 1 } {
                let began = Instant::now();
                let mut left = || (began.elapsed() < Duration::from_secs(1)).then(|| seconds(9, 9));
                let sent = self.sender.send(&chat(body), &mut left);
                match reason {
                    Some(reason) => assert_eq!(why(&sent), Some(reason), "{mode}"),
                    None => assert!(
                        matches!(why(&sent), Some(Reason::Curl(Some(_)))),
                        "{mode}: {sent:?}"
                    ),
                }
                let log = self.seen(mode);
                let connections = log.iter().filter(|line| *line == "connection");
                assert_eq!(connections.count(), 1, "{mode}: {log:?}");
            }
        }
    }

    /// Replies in pieces. The deadline comes after four seconds, and nobody
    /// waits after eight. But one of them waits until the kernel has noticed
    /// that the provider is gone.
    fn pieces(&self) {
        let _server = self.serve("stream");
        // Three of them say something until the end, but only one is a model.
        let writing =
            |sent: &Sent| matches!(sent, Sent::Late { body, came } if still_writing(body, came));
        let silent =
            |sent: &Sent| matches!(sent, Sent::Late { body, came } if !still_writing(body, came));
        // What came before it broke can say who paid.
        let broken = |sent: &Sent| matches!(sent, Sent::Unknown(Reason::Curl(Some(18 | 56)), body) if *body == b"data: {}\n\n".repeat(3));
        let cases: [(&str, u64, Check); 8] = [
            ("writing", 8, writing),
            ("alive", 8, silent),
            ("endless", 8, silent),
            ("silent", 8, silent),
            ("gone", 45, broken),
            ("cut", 8, broken),
            ("no end", 8, broken),
            (
                "complete",
                8,
                |sent| matches!(sent, Sent::Reply { status: 200, body, .. } if *body == b"data: {}\n\n".repeat(3)),
            ),
        ];
        scope(|threads| {
            for (what, end, expected) in cases {
                threads.spawn(move || {
                    let body = format!("{{\"do\":\"{what}\"}}");
                    let began = Instant::now();
                    let sent = sender().send(&chat(&body), &mut || {
                        let left = Duration::from_secs(end).checked_sub(began.elapsed());
                        let send = Duration::from_secs(4).saturating_sub(began.elapsed());
                        left.map(|reply| Left { send, reply })
                    });
                    assert!(expected(&sent), "{what}: {sent:?}");
                });
            }
        });
        let log = self.seen("stream");
        let connections = log.iter().filter(|line| *line == "connection");
        assert_eq!(connections.count(), cases.len());
    }

    /// The deadline passes in a sleep, while curl waits for the encrypted
    /// connection. Its own clock would still leave it several seconds.
    fn sleep(&mut self) {
        for mode in ["silent", "hesitates"] {
            let _server = self.serve(mode);
            let began = Instant::now();
            let sent = self.sender.send(&chat("{}"), &mut || {
                let awake = began.elapsed() < Duration::from_millis(500);
                let left = seconds(if awake { 9 } else { 0 }, 9);
                (began.elapsed() < Duration::from_secs(8)).then_some(left)
            });
            assert_eq!(why(&sent), Some(Reason::Slept), "{mode}");
            // Time for a request that should not exist.
            sleep(Duration::from_secs(1));
            let log = self.seen(mode);
            assert_eq!(log.iter().filter(|line| *line == "connection").count(), 1);
            assert!(!log.iter().any(|line| line.starts_with("request")));
        }
    }

    fn crash(&mut self) {
        let _server = self.serve("slow");
        let folder = self.folder;
        let mut crashed = false;
        let sent = self.sender.send(&chat("{}"), &mut || {
            if !crashed && requests(folder) == 1 {
                let curl = running("curl");
                assert_eq!(curl.len(), 1);
                let limits = fs::read_to_string(format!("/proc/{}/limits", curl[0])).unwrap();
                let core = limits.lines().find(|line| line.contains("core file"));
                let core: Vec<_> = core.unwrap().split_whitespace().collect();
                assert_eq!(core[4..6], ["0", "0"]);
                let filter = format!("/proc/{}/coredump_filter", curl[0]);
                assert_eq!(fs::read_to_string(filter).unwrap(), "00000000\n");
                kill_process(Pid::from_raw(curl[0]).unwrap(), Signal::SEGV).unwrap();
                crashed = true;
            }
            Some(seconds(9, 9))
        });
        assert_eq!(why(&sent), Some(Reason::Report));
        self.seen("slow");
    }

    fn killed_coordinator(&mut self) {
        let _server = self.serve("slow");
        for (role, expected) in [("killed-before", 0), ("killed-after", 1)] {
            let mut coordinator = Command::new(env::current_exe().unwrap())
                .args(["--ignored", "--exact", NAME])
                .env(ROLE, role)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let parked = || self.folder.join("parked").exists();
            until(|| parked() || requests(self.folder) == 1);
            assert_eq!(running("curl").len(), 1);
            coordinator.kill().unwrap();
            coordinator.wait().unwrap();
            until(|| running("curl").is_empty());
            // Time for a request that should not exist.
            sleep(Duration::from_millis(300));
            assert_eq!(requests(self.folder), expected, "{role}");
            let _ = fs::remove_file(self.folder.join("parked"));
            self.seen("slow");
        }
    }
}

fn requests(folder: &Path) -> usize {
    let log = fs::read_to_string(folder.join("slow.log")).unwrap_or_default();
    log.lines()
        .filter(|line| line.starts_with("request"))
        .count()
}

fn until(mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(10), "took too long");
        sleep(Duration::from_millis(5));
    }
}

fn processes() -> impl Iterator<Item = i32> {
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_str()?.parse().ok())
}

fn running(name: &str) -> Vec<i32> {
    processes()
        .filter(|pid| {
            // An ended process has no command line, even before its parent
            // has asked for its status.
            let program = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            program.split(|b| *b == 0).next() == Some(format!("/usr/bin/{name}").as_bytes())
        })
        .collect()
}

fn holds_key(path: &Path) -> bool {
    let mut bytes = Vec::new();
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32);
    let read = options.open(path).and_then(|file| {
        // Look at what is really open now. Its number can belong to a pipe by
        // then, and reading that would take its content away.
        if !file.metadata()?.is_file() {
            return Ok(0);
        }
        file.take(64 << 20).read_to_end(&mut bytes)
    });
    let key = planted();
    read.is_ok() && bytes.windows(key.len()).any(|part| part == key.as_bytes())
}

/// Look at every process again and again: arguments, environment, open files.
fn watch(done: &AtomicBool) -> (usize, BTreeSet<PathBuf>) {
    let (mut rounds, mut found) = (0, BTreeSet::new());
    while !done.load(SeqCst) {
        rounds += usize::from(!running("curl").is_empty());
        for pid in processes() {
            let process = PathBuf::from(format!("/proc/{pid}"));
            let mut paths = vec![process.join("cmdline"), process.join("environ")];
            let open = fs::read_dir(process.join("fd")).into_iter().flatten();
            paths.extend(open.flatten().map(|entry| entry.path()));
            found.extend(paths.into_iter().filter(|path| holds_key(path)));
        }
    }
    (rounds, found)
}

fn containing(folder: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            found.extend(containing(&entry.path()));
        } else if !kind.is_fifo() && holds_key(&entry.path()) {
            found.insert(entry.path());
        }
    }
    found
}
