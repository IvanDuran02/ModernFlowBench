//! A disposable place for one worker: a transient systemd service with
//! Bubblewrap in it. Its files stay in memory. It has no network, and the only
//! handle that leads out is the socket to the coordinator.
use super::{
    Error, Result,
    files::{entries, path},
    wire::ARGUMENT,
};
use crate::{broker::boot_ms, suite::write};
use modernflowbench_core::{
    inventory::digest,
    suite::{Limits, Proof, Start, Tree},
};
use rustix::{
    fs::{MemfdFlags, memfd_create},
    io::Errno,
};
use serde_json::json;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            fs::{FileExt, MetadataExt},
            net::UnixStream,
        },
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// How often anything that waits looks again.
pub(super) const TICK: Duration = Duration::from_millis(50);
/// How long a sandbox may take to start, and also to stop.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long processes that have closed their handles may take to end.
const LINGER: Duration = Duration::from_secs(5);

pub(super) struct Spec<'a> {
    /// Names the service. Never used for anything else.
    pub name: &'a str,
    /// An executable file.
    pub worker: &'a [u8],
    pub start: &'a Start,
    pub limits: &'a Limits,
    /// The worker cannot run longer, even if the coordinator is gone.
    pub seconds: u64,
}

/// Whatever confines workers. Tests replace it.
pub(super) trait Host {
    /// Fails if this computer lacks something that every sandbox needs.
    fn ready(&self) -> Result<()>;
    /// Changes with everything that a worker could notice, except for limits.
    fn digest(&self) -> String;
    /// Prepare a sandbox. The worker does not run before it gets a line. An
    /// error can leave something behind for [`Host::clear`].
    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>>;
    /// End whatever still runs under this name. A sandbox that starts even
    /// later finds that nobody holds its socket, and ends without its worker.
    fn clear(&self, name: &str) -> Result<Proof>;
}

/// One sandbox. Dropping it ends everything in it.
pub(super) trait Room {
    /// Leads to standard input and output of the worker.
    fn stream(&self) -> &UnixStream;
    /// Whether nothing in it runs any more. After the stream has ended this
    /// waits a while, because processes close their handles before they end.
    fn ended(&self) -> bool;
    /// End everything in it. Only this gives access to the files, so nobody can
    /// read them while something could still write.
    fn stop(self: Box<Self>) -> Result<Stopped>;
}

pub(super) struct Stopped {
    pub proof: Proof,
    /// When nothing ran any more, in milliseconds since the computer started.
    pub at: i64,
    /// Status of the worker, if it ended on its own.
    pub exit_code: Option<u64>,
    /// How often the kernel killed something in it for lack of memory.
    pub oom_kills: Option<u64>,
    /// The folder of the project. Its files are gone once this is closed.
    pub project: File,
}

/// Pass the status of Bubblewrap through standard error, and the worker through
/// a handle. The environment of the service manager can hold secrets, and
/// everything in the sandbox could read that of Bubblewrap. If the worker ends
/// on its own, add what the kernel has counted before the socket closes.
const START: &str = "cd / && exec 3>&2 2>/dev/null 4<\"$1\" && shift && /usr/bin/env -i \"$@\"
IFS=: read -r _ _ group </proc/self/cgroup && exec /usr/bin/cat \"/sys/fs/cgroup$group/memory.events\" >&3";
/// The worker takes the place of this shell when the first line arrives.
const WAIT: &str = "echo ready && read -r _ && exec \"$@\"";

/// Space that the contents of these files take in a folder in memory.
fn space(tree: &Tree) -> u64 {
    let page = rustix::param::page_size() as u64;
    let files = tree.files().values();
    files
        .map(|file| (file.bytes().len() as u64).next_multiple_of(page))
        .sum()
}

/// The limit for the kernel. The coordinator writes the files of the arm, so
/// the kernel does not count them towards the sandbox. `None` if they do not
/// fit into the limits.
pub(super) fn memory(start: &Start, limits: &Limits) -> Option<u64> {
    let (project, home) = (space(&start.source), space(&start.home));
    let entries = entries(&start.source) + entries(&start.home);
    // Every file and folder needs about this much on its own.
    let files = project + home + 1024 * entries as u64;
    let fits = project <= limits.project_bytes && home <= limits.home_bytes;
    let left = limits.memory_bytes.checked_sub(files);
    left.filter(|left| fits && *left > 0)
}

fn arguments(name: &str, worker: &str, limits: &Limits, seconds: u64) -> Vec<String> {
    let text = |rows: &[&str]| rows.iter().map(|row| (*row).to_owned()).collect::<Vec<_>>();
    let mut args = text(&["--user", "--pipe", "--wait", "--collect", "--quiet"]);
    args.extend(text(&["--expand-environment=no", "--unit", name]));
    for property in [
        &*format!("MemoryMax={}", limits.memory_bytes),
        "MemorySwapMax=0",
        &format!("TasksMax={}", limits.tasks),
        &format!("CPUQuota={}%", limits.cpu_percent),
        &format!("RuntimeMaxSec={seconds}"),
        "TimeoutStopSec=1",
        "KillMode=control-group",
        // One process that needs too much memory does not end the others.
        "OOMPolicy=continue",
        "LimitCORE=0",
        // Keys of the user belong to the kernel and not to any file.
        "KeyringMode=private",
        "SystemCallFilter=~@keyring",
        "SystemCallErrorNumber=EPERM",
        "SystemCallArchitectures=native",
    ] {
        args.extend(text(&["-p", property]));
    }
    args.extend(text(&["/usr/bin/sh", "-c", START, "sh", worker]));
    args.extend(text(&["/usr/bin/bwrap", "--json-status-fd", "3"]));
    args.extend(text(&["--die-with-parent", "--new-session"]));
    args.extend(text(&[
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
    ]));
    args.extend(text(&[
        "--uid",
        "1000",
        "--gid",
        "1000",
        "--hostname",
        "sandbox",
    ]));
    args.extend(text(&["--clearenv", "--setenv", "PATH", "/usr/bin"]));
    args.extend(text(&[
        "--setenv", "HOME", "/home", "--setenv", "LANG", "C.UTF-8",
    ]));
    args.extend(text(&["--ro-bind", "/usr", "/usr"]));
    for (target, link) in [
        ("usr/bin", "/bin"),
        ("usr/bin", "/sbin"),
        ("usr/lib", "/lib"),
        ("usr/lib64", "/lib64"),
    ] {
        args.extend(text(&["--symlink", target, link]));
    }
    // Names of keys are private too.
    args.extend(text(&[
        "--proc",
        "/proc",
        "--ro-bind",
        "/dev/null",
        "/proc/keys",
    ]));
    args.extend(text(&["--dev", "/dev"]));
    for (size, place) in [
        (limits.project_bytes, "/work"),
        (limits.home_bytes, "/home"),
        (limits.scratch_bytes, "/tmp"),
        (limits.scratch_bytes, "/dev/shm"),
    ] {
        args.extend(text(&["--size", &size.to_string(), "--tmpfs", place]));
    }
    args.extend(text(&[
        "--perms",
        "0555",
        "--ro-bind-data",
        "4",
        "/adapter",
    ]));
    args.extend(text(&["--remount-ro", "/dev", "--remount-ro", "/"]));
    args.extend(text(&["--chdir", "/work"]));
    args.extend(text(&[
        "/usr/bin/sh",
        "-c",
        WAIT,
        "sh",
        "/adapter",
        ARGUMENT,
    ]));
    args
}

pub(super) struct Systemd;

impl Systemd {
    fn command(program: &str) -> Command {
        let mut command = Command::new(program);
        command.env_clear().current_dir("/");
        if let Some(folder) = std::env::var_os("XDG_RUNTIME_DIR") {
            command.env("XDG_RUNTIME_DIR", folder);
        }
        command
    }
}

impl Host for Systemd {
    fn ready(&self) -> Result<()> {
        let missing = |what| Err(Error::Sandbox(what));
        let show = ["--user", "show", "-p", "Version", "--value"];
        let shown = Self::command("/usr/bin/systemctl").args(show).output();
        let Ok(shown) = shown else {
            return missing("needs systemd");
        };
        if !shown.status.success() {
            return missing("needs a user session");
        }
        let version = String::from_utf8_lossy(&shown.stdout);
        let version = version.split(|c: char| !c.is_ascii_digit()).next();
        if version.and_then(|v| v.parse().ok()).unwrap_or(0) < 254 {
            return missing("needs systemd 254");
        }
        // Every group but the first has this file if the kernel knows it.
        let group = fs::read_to_string("/proc/self/cgroup")?;
        let group = group.trim_end().strip_prefix("0::/").unwrap_or("none");
        let group = Path::new("/sys/fs/cgroup").join(group);
        if !group.join("cgroup.kill").exists() {
            return missing("needs cgroup v2 and Linux 5.14");
        }
        if !Path::new("/usr/bin/bwrap").exists() {
            return missing("needs Bubblewrap");
        }
        Ok(())
    }

    fn digest(&self) -> String {
        // The setup of a run lists the limits on their own.
        let limits = Limits {
            memory_bytes: 0,
            project_bytes: 0,
            home_bytes: 0,
            scratch_bytes: 0,
            cpu_percent: 0,
            tasks: 0,
        };
        digest(&json!(["sandbox-1", arguments("", "", &limits, 0)]))
    }

    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>> {
        let mut worker =
            File::from(memfd_create("worker", MemfdFlags::CLOEXEC).map_err(std::io::Error::from)?);
        worker.write_all(spec.worker)?;
        worker.rewind()?;
        let handle = format!("/proc/{}/fd/{}", std::process::id(), worker.as_raw_fd());
        let (stream, inside) = UnixStream::pair()?;
        let (status, report) = UnixStream::pair()?;
        let mut limits = spec.limits.clone();
        let memory = memory(spec.start, spec.limits);
        limits.memory_bytes = memory.ok_or(Error::Sandbox("is too small for the files"))?;
        for socket in [&stream, &status] {
            socket.set_read_timeout(Some(TICK))?;
            socket.set_write_timeout(Some(TICK))?;
        }
        let client = Self::command("/usr/bin/systemd-run")
            .args(arguments(spec.name, &handle, &limits, spec.seconds))
            .stdin(Stdio::from(OwnedFd::from(inside.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(inside)))
            .stderr(Stdio::from(OwnedFd::from(report)))
            .spawn();
        let client = Client(client.map_err(|_| Error::Sandbox("needs systemd"))?);
        let (group, project) = enter(spec, &stream, &status)?;
        Ok(Box::new(Unit {
            name: spec.name.to_owned(),
            stream,
            group,
            project: Some(project),
            client,
            status,
        }))
    }

    fn clear(&self, name: &str) -> Result<Proof> {
        let end = Instant::now() + PATIENCE;
        let mut proof = Proof::Absent;
        while Instant::now() < end {
            let show = ["--user", "show", "-p", "LoadState,ControlGroup", name];
            let shown = Self::command("/usr/bin/systemctl").args(show).output();
            let shown = shown.map_err(|_| Error::Sandbox("needs systemd"))?;
            if !shown.status.success() {
                return Err(Error::Sandbox("needs a user session"));
            }
            let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
            let field = |key| shown.lines().find_map(|line| line.strip_prefix(key));
            match (field("LoadState="), field("ControlGroup=")) {
                (Some("not-found"), _) => return Ok(proof),
                (Some(_), Some(path)) if path.ends_with(&format!("/{name}")) => {
                    // It can be gone by now.
                    if let Ok(group) = Group::open(path) {
                        group.end(end);
                        proof = Proof::Emptied;
                    }
                }
                _ => (),
            }
            sleep(TICK);
        }
        Err(Error::Stuck(name.to_owned()))
    }
}

/// Wait until the sandbox is ready, then give it its files.
fn enter(spec: &Spec<'_>, stream: &UnixStream, status: &UnixStream) -> Result<(Group, File)> {
    let end = Instant::now() + PATIENCE;
    let report = line(status, end).ok_or(Error::Sandbox("did not start"))?;
    let report: serde_json::Value =
        serde_json::from_slice(&report).map_err(|_| Error::Sandbox("gave no report"))?;
    if line(stream, end).as_deref() != Some(b"ready") {
        return Err(Error::Sandbox("did not become ready"));
    }
    let pid = report["child-pid"].as_u64();
    let process = format!("/proc/{}", pid.ok_or(Error::Sandbox("gave no process"))?);
    let group = fs::read_to_string(format!("{process}/cgroup"))?;
    let group = group.trim_end().strip_prefix("0::").unwrap_or_default();
    let folder = |name| File::open(format!("{process}/root/{name}"));
    let (project, home) = (folder("work")?, folder("home")?);
    let opened = Group::open(group)?;
    // The process was still the one from the report when all of these were
    // opened, because nothing else can be in the same namespace and group.
    let namespace = fs::metadata(format!("{process}/ns/mnt"))?.ino();
    if Some(namespace) != report["mnt-namespace"].as_u64()
        || Path::new(group).file_name() != Some(spec.name.as_ref())
    {
        return Err(Error::Sandbox("is not the one that started"));
    }
    for (folder, files) in [(&project, &spec.start.source), (&home, &spec.start.home)] {
        write(&path(folder), files).map_err(|_| Error::Sandbox("did not take the files"))?;
    }
    Ok((opened, project))
}

/// One short line, read byte by byte so that nothing after it gets lost.
fn line(mut stream: &UnixStream, end: Instant) -> Option<Vec<u8>> {
    let (mut line, mut byte) = (Vec::new(), [0]);
    while line.len() < 4096 && Instant::now() < end {
        match stream.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) if byte == *b"\n" => return Some(line),
            Ok(_) => line.push(byte[0]),
            Err(error) if super::again(&error) => (),
            Err(_) => return None,
        }
    }
    None
}

/// The control group of a service. No process can leave it.
struct Group {
    kill: File,
    events: File,
    memory: File,
}

impl Group {
    fn open(path: &str) -> std::io::Result<Self> {
        let folder = Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'));
        let mut writable = OpenOptions::new();
        Ok(Self {
            kill: writable.write(true).open(folder.join("cgroup.kill"))?,
            events: File::open(folder.join("cgroup.events"))?,
            memory: File::open(folder.join("memory.events"))?,
        })
    }
    /// The service manager removes the group as soon as it is empty.
    fn gone(error: &std::io::Error) -> bool {
        error.raw_os_error() == Some(Errno::NODEV.raw_os_error())
    }
    /// Whether it is empty or gone, now or before the end of this time.
    fn empty(&self, end: Instant) -> bool {
        loop {
            let mut text = [0; 256];
            match self.events.read_at(&mut text, 0) {
                Ok(n) if count(&text[..n], "populated") == Some(0) => return true,
                Err(error) if Self::gone(&error) => return true,
                _ if Instant::now() >= end => return false,
                _ => sleep(Duration::from_millis(5)),
            }
        }
    }
    /// Kill everything in it at once, including processes that are just being
    /// made. Returns whether it is empty or gone.
    fn end(&self, end: Instant) -> bool {
        match self.kill.write_all_at(b"1", 0) {
            Err(error) if Self::gone(&error) => true,
            Err(_) => false,
            Ok(()) => self.empty(end),
        }
    }
}

/// The number behind a name in a file like `cgroup.events`.
fn count(text: &[u8], name: &str) -> Option<u64> {
    let text = String::from_utf8_lossy(text);
    let mut rows = text.lines().filter_map(|line| line.split_once(' '));
    rows.find(|(key, _)| *key == name)?.1.parse().ok()
}

/// `systemd-run` ends together with its service.
struct Client(Child);

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Unit {
    name: String,
    stream: UnixStream,
    group: Group,
    /// Taken when it was stopped.
    project: Option<File>,
    client: Client,
    /// Gets a report when the worker ends.
    status: UnixStream,
}

impl Unit {
    /// Read the report after everything has stopped. `None` for whatever did
    /// not happen, because something ended the sandbox first.
    fn report(&mut self) -> (Option<u64>, Option<u64>) {
        let mut text = Vec::new();
        // Nobody holds the other end any more, so this never waits.
        let _ = (&self.status).take(1 << 14).read_to_end(&mut text);
        let status = text.split(|b| *b == b'\n');
        let status = status.filter_map(|line| serde_json::from_slice(line).ok());
        let mut code = status.filter_map(|line: serde_json::Value| line["exit-code"].as_u64());
        (code.next_back(), count(&text, "oom_kill"))
    }
}

impl Room for Unit {
    fn stream(&self) -> &UnixStream {
        &self.stream
    }
    fn ended(&self) -> bool {
        self.group.empty(Instant::now() + LINGER)
    }
    fn stop(mut self: Box<Self>) -> Result<Stopped> {
        let end = Instant::now() + PATIENCE;
        let name = self.name.clone();
        let stuck = || Error::Stuck(name.clone());
        let mut events = [0; 1 << 10];
        let events = self
            .group
            .memory
            .read_at(&mut events, 0)
            .map(|n| events[..n].to_vec());
        if !self.group.end(end) {
            return Err(stuck());
        }
        let at = boot_ms();
        // The service manager has seen it as well when this ends.
        while self.client.0.try_wait()?.is_none() {
            if Instant::now() >= end {
                return Err(stuck());
            }
            sleep(Duration::from_millis(5));
        }
        let project = self.project.take().ok_or_else(stuck)?;
        let (exit_code, reported) = self.report();
        let seen = events.ok().and_then(|text| count(&text, "oom_kill"));
        Ok(Stopped {
            proof: Proof::Emptied,
            at,
            exit_code,
            oom_kills: reported.or(seen),
            project,
        })
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        if self.project.is_some() {
            self.group.end(Instant::now() + PATIENCE);
        }
    }
}
