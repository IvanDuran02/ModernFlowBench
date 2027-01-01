//! A disposable place for one worker: a transient systemd service with
//! Bubblewrap in it. Its files stay in memory. It has no network, and the only
//! handle that leads out is the socket to the coordinator.
use super::{
    Error, Result, Watch,
    extra::Extra,
    files::{entries, path},
    journal::computer::Computer,
    wire,
};
use crate::{
    admission,
    broker::boot_ms,
    prepare::{self, Copies, Offline, Tools},
    suite::write,
};
use modernflowbench_core::{
    inventory::digest,
    suite::{Limits, Proof, Report, Start, Tree, prepared::Preparation},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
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
    sync::OnceLock,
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
    pub extra: &'a Extra,
    /// The protocol that this worker speaks.
    pub version: u8,
    pub start: &'a Start,
    pub limits: &'a Limits,
    /// What is left of the memory limit after the files of the largest arm.
    pub memory: u64,
    /// The worker cannot run longer, even if the coordinator is gone.
    pub seconds: u64,
}

/// Whatever confines workers. Tests replace it.
pub(super) trait Host {
    fn pool(&self) -> Option<&super::pooled::Pooled> {
        None
    }
    /// Fails if this computer lacks something that every sandbox needs.
    fn ready(&self) -> Result<()>;
    /// Changes with everything that a worker could notice, except for limits.
    fn digest(&self) -> String;
    /// Signs of a change that no digest covers.
    fn computer(&self) -> Result<Computer> {
        Computer::read()
    }
    /// Where tools from outside `/usr` get a path that names nobody.
    fn copies(&self) -> Copies {
        Copies::default()
    }
    /// Unpack the registry packages of a project next to these copies.
    fn unpack(&self, tools: &Tools, prepared: &Preparation) -> Result<Offline<'static>> {
        let copies = self.copies();
        let free = admission::free(&copies.folder().map_err(Error::Tools)?)?;
        let (record, archives) = (&prepared.record, &prepared.packages);
        Offline::open(&copies, tools, record, archives, prepare::room(free)).map_err(Error::Tools)
    }
    /// Prepare a sandbox. The worker does not run before it gets a line. An
    /// error can leave something behind for [`Host::clear`].
    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>>;
    /// End whatever still runs under this name. A sandbox that starts even
    /// later finds that nobody holds its socket, and ends without its worker.
    fn clear(&self, name: &str) -> Result<Proof>;
}

/// One sandbox. Dropping it ends everything in it.
pub(super) trait Room: Sync {
    /// A separate descriptor for read-only observations during model replies.
    fn sample_root(&self) -> Option<File>;
    /// Leads to standard input and output of the worker.
    fn stream(&self) -> &UnixStream;
    /// Whether nothing in it runs any more. After the stream has ended this
    /// waits a while, because processes close their handles before they end.
    fn ended(&self, watch: &Watch) -> bool;
    /// Stop everything in it, and say when nothing ran any more. Its files and
    /// its socket stay until [`Self::stop`], which keeps this time.
    fn halt(&self, watch: &Watch) -> Option<i64>;
    /// Only the stopped project can supply the edit.
    fn stop(self: Box<Self>, watch: Option<&Watch>) -> Result<Stopped>;
}

/// What the kernel has counted for a sandbox. `None` if nobody could read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// How often it killed something in it for lack of memory.
    pub oom_kills: Option<u64>,
    /// How often it refused another process or thread.
    pub refused_processes: Option<u64>,
}

impl Counts {
    pub fn note(self, report: &mut Report) {
        (report.oom_kills, report.refused_processes) = (self.oom_kills, self.refused_processes);
    }
}

pub(super) struct Stopped {
    pub proof: Proof,
    /// When nothing ran any more, in milliseconds since the computer started.
    pub at: i64,
    /// Status of the worker, if it ended on its own.
    pub exit_code: Option<u64>,
    pub counts: Counts,
    /// The folder of the project. Its files are gone once this is closed.
    pub project: File,
    pub scratch: Option<File>,
    /// Bytes already queued when the conversation ended.
    pub unread: Vec<u8>,
    /// Whether there were even more of them.
    pub more: bool,
}

/// Once the worker has stopped, nobody can refill the socket. Keep a fixed
/// bound even if the system allows very large socket buffers, and say whether
/// it was exceeded. The byte that shows this is kept, so nothing gets lost.
pub(super) fn unread(stream: impl Read) -> (Vec<u8>, bool) {
    let bound = super::wire::MAX_QUEUED;
    let mut bytes = Vec::new();
    let _ = stream.take(bound as u64 + 1).read_to_end(&mut bytes);
    let more = bytes.len() > bound;
    (bytes, more)
}

/// Read only what is there already. Zero bytes mean that nothing can come any
/// more.
pub(super) fn queued(mut stream: &UnixStream, part: &mut [u8]) -> std::io::Result<usize> {
    let mut ready = [PollFd::new(stream, PollFlags::IN)];
    match poll(&mut ready, Some(&Timespec::default()))? {
        0 => Err(std::io::ErrorKind::WouldBlock.into()),
        _ => stream.read(part),
    }
}

/// Write what fits now, without waiting for a slow reader. Once the kernel says
/// that there is room, much more than this fits into an ordinary socket.
pub(super) fn offered(mut stream: &UnixStream, bytes: &[u8]) -> std::io::Result<usize> {
    let mut ready = [PollFd::new(stream, PollFlags::OUT)];
    match poll(&mut ready, Some(&Timespec::default()))? {
        0 => Err(std::io::ErrorKind::WouldBlock.into()),
        _ => stream.write(&bytes[..bytes.len().min(1 << 16)]),
    }
}

/// Whether the worker reads nothing any more. It may still run, but no reply
/// could lead to an answer. Only a write can tell. An empty one sends nothing,
/// but fails like a reply.
pub(super) fn deaf(mut stream: &UnixStream) -> bool {
    stream.write(&[]).is_err_and(|error| !super::again(&error))
}

/// Pass the status of Bubblewrap through standard error, and the worker through
/// a handle. The environment of the service manager can hold secrets, and
/// everything in the sandbox could read that of Bubblewrap. If the worker ends
/// on its own, add what the kernel has counted before the socket closes. Each of
/// both files gets a heading, because both have a line for `max`.
/// Tests often start a server at `localhost`, a name that needs a file.
const START: &str = concat!(
    "cd / && exec 3>&2 2>/dev/null 4<\"$1\" 6<<'END' 7<<'CONF' 8<<'GAI' && shift && /usr/bin/env -i \"$@\"\n",
    names!(hosts),
    "END\n",
    names!(host_conf),
    "CONF\n",
    names!(gai_conf),
    "GAI\nIFS=: read -r _ _ group </proc/self/cgroup && cd \"/sys/fs/cgroup$group\" && exec /usr/bin/tail -n +1 memory.events pids.events >&3"
);
/// The worker takes the place of this shell when the first line arrives.
const WAIT: &str = "echo ready && read -r _ && exec \"$@\"";

/// What a worker can read in these folders of `/proc`. Builds, tests and
/// runtimes use it, and it has only numbers and names that the kernel itself
/// gives out.
///
/// Drivers can add anything else there, such as the names of devices, servers
/// and data sets. People often name those after themselves. They can also
/// choose some paths, such as the one for memory dumps in `core_pattern`.
pub(super) const KNOWN: [(&str, &[&str]); 4] = [
    (
        "",
        &[
            "cgroups",
            "cpuinfo",
            // Leads to `/sys`, which a worker does not have. Bubblewrap cannot
            // cover a link.
            "device-tree",
            "devices",
            "filesystems",
            "loadavg",
            "meminfo",
            "mounts",
            "net",
            "pressure",
            "self",
            "stat",
            "sys",
            "sysvipc",
            "thread-self",
            "tty",
            "uptime",
            "vmstat",
            "zoneinfo",
        ],
    ),
    ("sys/", &["crypto", "fs", "kernel", "net", "user", "vm"]),
    (
        "sys/fs/",
        &[
            "aio-max-nr",
            "aio-nr",
            "epoll",
            "file-max",
            "file-nr",
            "inotify",
            "mqueue",
            "nr_open",
            "pipe-max-size",
            "pipe-user-pages-hard",
            "pipe-user-pages-soft",
            "protected_hardlinks",
            "protected_symlinks",
        ],
    ),
    (
        "sys/kernel/",
        &[
            "cap_last_cap",
            "hostname",
            "io_uring_disabled",
            "msgmax",
            "msgmnb",
            "msgmni",
            "ngroups_max",
            "osrelease",
            "ostype",
            "overflowgid",
            "overflowuid",
            "perf_event_paranoid",
            "pid_max",
            "random",
            "randomize_va_space",
            "seccomp",
            "sem",
            "shmall",
            "shmmax",
            "shmmni",
            "threads-max",
            "version",
            "yama",
        ],
    ),
];

/// Everything else in these folders, and whether it is a folder. A worker gets
/// a new `/proc`, so this one has to show as much.
fn unknown(proc: &Path) -> Result<Vec<(String, bool)>> {
    if !proc.join("stat").exists() {
        return Err(Error::Sandbox("needs all of /proc, not only processes"));
    }
    let mut found = Vec::new();
    for (folder, known) in KNOWN {
        for entry in fs::read_dir(proc.join(folder))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let process = folder.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
            if !process && !known.contains(&&*name) {
                found.push((format!("/proc/{folder}{name}"), entry.file_type()?.is_dir()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The kernel only gives out memory in these.
pub(super) fn page() -> u64 {
    rustix::param::page_size() as u64
}

/// Space that the contents of these files take in a folder in memory.
fn space(tree: &Tree) -> u64 {
    let sizes = tree.files().values().map(|file| file.bytes().len() as u64);
    sizes.map(|size| size.next_multiple_of(page())).sum()
}

/// Memory that the files of an arm take. The coordinator writes them, so the
/// kernel does not count them towards the sandbox.
pub(super) fn memory(start: &Start) -> u64 {
    let entries = entries(&start.source) + entries(&start.home);
    // Every file and folder needs about this much on its own.
    let own = (1024 * entries as u64).next_multiple_of(page());
    space(&start.source) + space(&start.home) + own
}

/// What this computer lacks for any sandbox, if anything. `shown` is what the
/// service manager says about itself.
fn lacking(shown: &str, groups: &Path) -> Option<&'static str> {
    let field = |key| shown.lines().find_map(|line| line.strip_prefix(key));
    // Some systems write `v254` or `254.1-2`.
    let version = field("Version=").unwrap_or_default();
    let mut version = version.split(|c: char| !c.is_ascii_digit());
    let version = version.find_map(|part| part.parse::<u32>().ok());
    if version.is_none_or(|version| version < 254) {
        return Some("needs systemd 254");
    }
    let group = field("ControlGroup=").unwrap_or_default();
    let group = groups.join(group.trim_start_matches('/'));
    let Ok(controllers) = fs::read_to_string(group.join("cgroup.controllers")) else {
        return Some("needs cgroup v2");
    };
    if !group.join("cgroup.kill").exists() {
        return Some("needs Linux 5.14");
    }
    // Without one of these, a limit would have no effect.
    let has = |name| controllers.split_whitespace().any(|one| one == name);
    let all = ["cpu", "memory", "pids"].into_iter().all(has);
    (!all).then_some("needs the cpu, memory and pids controllers")
}

fn arguments(
    name: &str,
    worker: &str,
    limits: &Limits,
    seconds: u64,
    (extra, version): (&Extra, u8),
    hidden: &[(String, bool)],
) -> Vec<String> {
    let [env, files] = extra.arguments();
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
        // Some computers let everybody read the log of the kernel, which names
        // devices, or see which files all other programs run.
        // And io_uring opens sockets without the call that is limited below.
        "SystemCallFilter=~@keyring syslog perf_event_open \
         io_uring_setup io_uring_enter io_uring_register",
        "SystemCallErrorNumber=EPERM",
        "SystemCallArchitectures=native",
        // Others can lead out of an empty network, such as `AF_VSOCK` to the
        // host of a virtual machine.
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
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
    args.push("--clearenv".into());
    args.extend(env);
    args.extend(text(&[
        "--setenv", "HOME", "/home", "--setenv", "LANG", "C.UTF-8",
    ]));
    args.extend(text(&["--ro-bind", "/usr", "/usr"]));
    args.extend(files);
    for (file, place) in [
        ("6", "/etc/hosts"),
        ("7", "/etc/host.conf"),
        ("8", "/etc/gai.conf"),
    ] {
        args.extend(text(&["--perms", "0444", "--ro-bind-data", file, place]));
    }
    for (target, link) in [
        ("usr/bin", "/bin"),
        ("usr/bin", "/sbin"),
        ("usr/lib", "/lib"),
        ("usr/lib64", "/lib64"),
    ] {
        args.extend(text(&["--symlink", target, link]));
    }
    args.extend(text(&["--proc", "/proc"]));
    for (path, folder) in hidden {
        if *folder {
            args.extend(text(&["--perms", "0555", "--tmpfs", path]));
            args.extend(text(&["--remount-ro", path]));
        } else {
            args.extend(text(&["--ro-bind", "/dev/null", path]));
        }
    }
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
        &format!("--mfb-v{version}"),
    ]));
    args
}

/// Everything that a worker could notice, except for limits.
fn identity(hidden: &[(String, bool)], known: &[(&str, &[&str])]) -> String {
    // The setup of a run lists the limits on their own.
    let limits = Limits {
        memory_bytes: 0,
        project_bytes: 0,
        home_bytes: 0,
        scratch_bytes: 0,
        cpu_percent: 0,
        tasks: 0,
        inference: None,
    };
    // Neither do they contain what only some runs supply.
    let none = (&Extra::default(), wire::SCRIPT);
    let arguments = arguments("", "", &limits, 0, none, hidden);
    digest(&json!(["sandbox-1", arguments, known]))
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
        let show = ["--user", "show", "-p", "Version,ControlGroup"];
        let shown = Self::command("/usr/bin/systemctl").args(show).output();
        let Ok(shown) = shown else {
            return missing("needs systemd");
        };
        if !shown.status.success() {
            return missing("needs a user session");
        }
        let shown = String::from_utf8_lossy(&shown.stdout);
        if let Some(what) = lacking(&shown, Path::new("/sys/fs/cgroup")) {
            return missing(what);
        }
        if !Path::new("/usr/bin/bwrap").exists() {
            return missing("needs Bubblewrap");
        }
        Ok(())
    }

    fn digest(&self) -> String {
        // A computer can load a driver later, and no worker notices it. So the
        // rule counts, and not what it hides today.
        identity(&[(String::new(), false), (String::new(), true)], &KNOWN)
    }

    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn Room>> {
        Self::launch(spec, None).map(|(room, _, _)| room)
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
                        group.end(end, None);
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

// systemd inherits the staging lock on stdin. Keep it in the trusted
// shell only. Restore the conversation from the full duplex socket on fd 1.
pub(super) fn pinned_start() -> String {
    START
        .replace("exec 3>", "exec 5<&0 0<&1 3>")
        .replace("env -i", "env -i 5<&-")
}

impl Systemd {
    pub(super) fn launch(
        spec: &Spec<'_>,
        pin: Option<(File, &str)>,
    ) -> Result<(Box<dyn Room>, File, u64)> {
        let mut worker =
            File::from(memfd_create("worker", MemfdFlags::CLOEXEC).map_err(std::io::Error::from)?);
        worker.write_all(spec.worker)?;
        worker.rewind()?;
        let handle = format!("/proc/{}/fd/{}", std::process::id(), worker.as_raw_fd());
        let (stream, inside) = UnixStream::pair()?;
        let (status, report) = UnixStream::pair()?;
        let mut limits = spec.limits.clone();
        limits.memory_bytes = spec.memory;
        // Every arm gets the same free space, however many files it has.
        limits.project_bytes += space(&spec.start.source);
        limits.home_bytes += space(&spec.start.home);
        for socket in [&stream, &status] {
            socket.set_read_timeout(Some(TICK))?;
            socket.set_write_timeout(Some(TICK))?;
        }
        let kind = (spec.extra, spec.version);
        let hidden = unknown(Path::new("/proc"))?;
        let mut args = arguments(spec.name, &handle, &limits, spec.seconds, kind, &hidden);
        let stdin = match &pin {
            Some((file, _)) => {
                let start = args
                    .iter_mut()
                    .find(|arg| *arg == START)
                    .ok_or(Error::Version)?;
                *start = pinned_start();
                Stdio::from(file.try_clone()?)
            }
            None => Stdio::from(OwnedFd::from(inside.try_clone()?)),
        };
        let client = Self::command("/usr/bin/systemd-run")
            .args(args)
            .stdin(stdin)
            .stdout(Stdio::from(OwnedFd::from(inside)))
            .stderr(Stdio::from(OwnedFd::from(report)))
            .spawn();
        let client = Client(client.map_err(|_| Error::Sandbox("needs systemd"))?);
        let expected = pin.map(|(_, group)| group);
        let (group, project, scratch, allocated) = enter(spec, &stream, &status, expected)?;
        let room = Box::new(Unit {
            name: spec.name.to_owned(),
            stream,
            group,
            project: Some(project),
            scratch,
            client,
            status,
            halted: OnceLock::new(),
        });
        Ok((room, worker, allocated))
    }
}

/// Measure the blocks consumed by a completed write while the worker waits.
/// Both mounts are private, so no other writer can use their free space.
fn written(before: u64, after: &rustix::fs::StatVfs) -> Result<u64> {
    before
        .checked_sub(after.f_bfree)
        .and_then(|blocks| blocks.checked_mul(after.f_frsize))
        .ok_or(Error::Space)
}

#[test]
fn initial_pages_are_measured_in_whole_blocks() {
    let mut stat = rustix::fs::fstatvfs(File::open("/").unwrap()).unwrap();
    stat.f_frsize = 4096;
    stat.f_blocks = 100;
    stat.f_bfree = 70;
    assert_eq!(written(71, &stat), Ok(4096));
    assert_eq!(written(70, &stat), Ok(0));
    assert_eq!(written(69, &stat), Err(Error::Space));
    assert_eq!(written(u64::MAX, &stat), Err(Error::Space));
}

/// Wait until the sandbox is ready, then give it its files.
fn enter(
    spec: &Spec<'_>,
    stream: &UnixStream,
    status: &UnixStream,
    expected: Option<&str>,
) -> Result<(Group, File, Option<File>, u64)> {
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
    if let Some(expected) = expected {
        if group != expected {
            return Err(Error::Sandbox("unexpected pool group"));
        }
        crate::admission::worker::verify_limits(
            &Path::new("/sys/fs/cgroup").join(&group[1..]),
            spec.memory,
            spec.limits.tasks,
            spec.limits.cpu_percent,
        )?;
    }
    let folder = |name| File::open(format!("{process}/root/{name}"));
    let (project, home) = (folder("work")?, folder("home")?);
    let scratch = super::recording::enabled()
        .then(|| folder("tmp").ok())
        .flatten();
    let opened = Group::open(group)?;
    // The process was still the one from the report when all of these were
    // opened, because nothing else can be in the same namespace and group.
    let namespace = fs::metadata(format!("{process}/ns/mnt"))?.ino();
    if Some(namespace) != report["mnt-namespace"].as_u64()
        || Path::new(group).file_name() != Some(spec.name.as_ref())
    {
        return Err(Error::Sandbox("is not the one that started"));
    }
    let mut bytes = 0u64;
    for (folder, files) in [(&project, &spec.start.source), (&home, &spec.start.home)] {
        let stat = || rustix::fs::fstatvfs(folder).map_err(std::io::Error::from);
        let before = expected.map(|_| stat()).transpose()?;
        write(&path(folder), files).map_err(|_| Error::Sandbox("did not take the files"))?;
        if let Some(before) = before {
            bytes = bytes
                .checked_add(written(before.f_bfree, &stat()?)?)
                .ok_or(Error::Space)?;
        }
    }
    Ok((opened, project, scratch, bytes))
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

// The shell may move the inherited lock to a different descriptor while
// waiting for the sandbox. Handles can disappear during the scan.
fn holds_pin(handles: &Path, dev: u64, ino: u64) -> bool {
    fs::read_dir(handles).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| fs::metadata(entry.path()).is_ok_and(|m| (m.dev(), m.ino()) == (dev, ino)))
    })
}

#[test]
fn recovery_recognizes_a_pin_moved_by_the_shell() {
    use std::os::unix::fs::symlink;
    let dir = crate::broker::tests::Scratch::new();
    let handles = dir.0.join("fd");
    fs::create_dir(&handles).unwrap();
    let lock = dir.0.join("pin");
    let m = File::create(&lock).unwrap().metadata().unwrap();
    symlink(dir.0.join("gone"), handles.join("3")).unwrap();
    File::create(handles.join("5")).unwrap();
    assert!(!holds_pin(&handles, m.dev(), m.ino()));
    for fd in ["10", "41"] {
        symlink(&lock, handles.join(fd)).unwrap();
        assert!(holds_pin(&handles, m.dev(), m.ino()));
        assert!(!holds_pin(&handles, m.dev() ^ 1, m.ino()));
        fs::remove_file(handles.join(fd)).unwrap();
    }
}

/// The manager may already have reused a unit name. Pin the group before
/// checking for the private staging handle in its trusted waiting shell.
pub(super) fn clear_pinned(path: &str, pin: &File) -> Result<Proof> {
    clear_pinned_at(Path::new("/"), path, pin)
}

fn clear_pinned_at(root: &Path, path: &str, pin: &File) -> Result<Proof> {
    let m = pin.metadata()?;
    let (dev, ino) = (m.dev(), m.ino());
    let end = Instant::now() + Duration::from_secs(3);
    let folder = root.join("sys/fs/cgroup").join(&path[1..]);
    while Instant::now() < end {
        if !folder.try_exists()? {
            return Ok(Proof::Absent);
        }
        if let Ok(group) = Group::open_in(&folder) {
            if group.empty(Instant::now(), None) {
                return Ok(Proof::Absent);
            }
            if let Ok(pids) = fs::read_to_string(folder.join("cgroup.procs")) {
                for pid in pids.lines().filter_map(|p| p.parse::<u32>().ok()) {
                    let process = root.join(format!("proc/{pid}"));
                    if holds_pin(&process.join("fd"), dev, ino)
                        && fs::read_to_string(process.join("cgroup"))
                            .is_ok_and(|s| s.trim_end() == format!("0::{path}"))
                        && group.end(end, None)
                    {
                        return Ok(Proof::Emptied);
                    }
                }
            }
        }
        sleep(TICK);
    }
    Err(Error::Stuck(path.into()))
}

#[test]
fn recovery_empties_a_group_with_the_pin_on_descriptor_ten() {
    let dir = crate::broker::tests::Scratch::new();
    let folder = dir.0.join("sys/fs/cgroup/jobs/one");
    let process = dir.0.join("proc/42");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(process.join("fd")).unwrap();
    fs::write(process.join("cgroup"), "0::/jobs/one\n").unwrap();
    File::create(process.join("fd/5")).unwrap();
    let pin = File::create(process.join("fd/10")).unwrap();
    fs::write(folder.join("cgroup.procs"), "42\n").unwrap();
    File::create(folder.join("memory.events")).unwrap();
    let kill = folder.join("cgroup.kill");
    File::create(&kill).unwrap();
    let events = folder.join("cgroup.events");
    fs::write(&events, "populated 1\n").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let end = Instant::now() + Duration::from_secs(3);
            while fs::read(&kill).unwrap() != b"1" {
                assert!(Instant::now() < end, "group was never stopped");
                sleep(TICK);
            }
            fs::write(&events, "populated 0\n").unwrap();
        });
        assert_eq!(
            clear_pinned_at(&dir.0, "/jobs/one", &pin),
            Ok(Proof::Emptied)
        );
    });
}

/// The control group of a service. No process can leave it.
struct Group {
    kill: File,
    events: File,
    memory: File,
    /// Missing if this kernel does not count processes.
    processes: Option<File>,
}

impl Group {
    fn open(path: &str) -> std::io::Result<Self> {
        let folder = Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/'));
        Self::open_in(&folder)
    }
    fn open_in(folder: &Path) -> std::io::Result<Self> {
        let mut writable = OpenOptions::new();
        Ok(Self {
            kill: writable.write(true).open(folder.join("cgroup.kill"))?,
            events: File::open(folder.join("cgroup.events"))?,
            memory: File::open(folder.join("memory.events"))?,
            processes: File::open(folder.join("pids.events")).ok(),
        })
    }
    fn counts(&self) -> Counts {
        let read = |file: &File, name| {
            let mut text = [0; 1 << 10];
            let n = file.read_at(&mut text, 0).ok()?;
            count(&text[..n], name)
        };
        Counts {
            oom_kills: read(&self.memory, "oom_kill"),
            refused_processes: self.processes.as_ref().and_then(|file| read(file, "max")),
        }
    }
    /// The service manager removes the group as soon as it is empty.
    fn gone(error: &std::io::Error) -> bool {
        error.raw_os_error() == Some(Errno::NODEV.raw_os_error())
    }
    /// Whether it is empty or gone, now or before the end of this time.
    fn empty(&self, end: Instant, watch: Option<&Watch>) -> bool {
        loop {
            if let Some(watch) = watch {
                watch.look();
            }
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
    fn end(&self, end: Instant, watch: Option<&Watch>) -> bool {
        match self.kill.write_all_at(b"1", 0) {
            Err(error) if Self::gone(&error) => true,
            Err(_) => false,
            Ok(()) => self.empty(end, watch),
        }
    }
}

/// The number behind a name in a file like `cgroup.events`.
fn count(text: &[u8], name: &str) -> Option<u64> {
    let text = String::from_utf8_lossy(text);
    let mut rows = text.lines().filter_map(|line| line.split_once(' '));
    rows.find(|(key, _)| *key == name)?.1.parse().ok()
}

/// Both files as `tail` shows them, each below its name. The lines above are the
/// report of Bubblewrap.
fn headed(text: &[u8]) -> Counts {
    let text = String::from_utf8_lossy(text);
    let below = |file: &str, name| {
        let (_, rest) = text.split_once(&format!("==> {file} <==\n"))?;
        let own = rest.split("==> ").next().unwrap_or_default();
        count(own.as_bytes(), name)
    };
    Counts {
        oom_kills: below("memory.events", "oom_kill"),
        refused_processes: below("pids.events", "max"),
    }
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
    scratch: Option<File>,
    name: String,
    stream: UnixStream,
    group: Group,
    /// Taken when it was stopped.
    project: Option<File>,
    client: Client,
    /// Gets a report when the worker ends.
    status: UnixStream,
    halted: OnceLock<Halted>,
}

/// What is known from the moment when everything in a sandbox was stopped.
struct Halted {
    at: i64,
    /// The service manager can remove the group right after that.
    counts: Counts,
}

impl Unit {
    /// Only the first time counts. `None` if something still runs.
    fn end(&self, watch: Option<&Watch>) -> Option<&Halted> {
        if self.halted.get().is_none() {
            let counts = self.group.counts();
            if !self.group.end(Instant::now() + PATIENCE, watch) {
                return None;
            }
            let at = watch.map_or_else(boot_ms, Watch::look);
            let _ = self.halted.set(Halted { at, counts });
        }
        self.halted.get()
    }
    /// Read the report after everything has stopped. `None` for whatever did
    /// not happen, because something ended the sandbox first.
    fn report(&mut self) -> (Option<u64>, Counts) {
        let mut text = Vec::new();
        // Nobody holds the other end any more, so this never waits.
        let _ = (&self.status).take(1 << 14).read_to_end(&mut text);
        let status = text.split(|b| *b == b'\n');
        let status = status.filter_map(|line| serde_json::from_slice(line).ok());
        let mut code = status.filter_map(|line: serde_json::Value| line["exit-code"].as_u64());
        (code.next_back(), headed(&text))
    }
}

impl Room for Unit {
    fn sample_root(&self) -> Option<File> {
        self.project.as_ref()?.try_clone().ok()
    }
    fn stream(&self) -> &UnixStream {
        &self.stream
    }
    fn ended(&self, watch: &Watch) -> bool {
        self.group.empty(Instant::now() + LINGER, Some(watch))
    }
    fn halt(&self, watch: &Watch) -> Option<i64> {
        self.end(Some(watch)).map(|halted| halted.at)
    }
    fn stop(mut self: Box<Self>, watch: Option<&Watch>) -> Result<Stopped> {
        let end = Instant::now() + PATIENCE;
        let name = self.name.clone();
        let stuck = || Error::Stuck(name.clone());
        let halted = self.end(watch).ok_or_else(stuck)?;
        let (at, seen) = (halted.at, halted.counts);
        // The service manager has seen it as well when this ends.
        while self.client.0.try_wait()?.is_none() {
            if Instant::now() >= end {
                return Err(stuck());
            }
            sleep(Duration::from_millis(5));
        }
        let project = self.project.take().ok_or_else(stuck)?;
        let (exit_code, reported) = self.report();
        let (unread, more) = unread(&self.stream);
        Ok(Stopped {
            proof: Proof::Emptied,
            at,
            exit_code,
            counts: Counts {
                oom_kills: reported.oom_kills.or(seen.oom_kills),
                refused_processes: reported.refused_processes.or(seen.refused_processes),
            },
            unread,
            more,
            scratch: self.scratch.take(),
            project,
        })
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        if self.project.is_some() {
            self.group.end(Instant::now() + PATIENCE, None);
        }
    }
}

#[cfg(test)]
fn test_unit(folder: &Path, state: &str) -> Box<Unit> {
    let events = folder.join("cgroup.events");
    fs::write(&events, state).unwrap();
    let group = Group {
        events: File::open(&events).unwrap(),
        memory: File::open(&events).unwrap(),
        processes: File::open(folder.join("pids.events")).ok(),
        kill: File::create(folder.join("cgroup.kill")).unwrap(),
    };
    let (stream, _) = UnixStream::pair().unwrap();
    let (status, _) = UnixStream::pair().unwrap();
    Box::new(Unit {
        name: "test".into(),
        stream,
        status,
        group,
        project: Some(File::open(folder).unwrap()),
        scratch: None,
        client: Client(Command::new("/usr/bin/true").env_clear().spawn().unwrap()),
        halted: OnceLock::new(),
    })
}

#[test]
fn a_pause_after_the_last_poll_counts_until_the_stop() {
    let scratch = crate::broker::tests::Scratch::new();
    let unit = test_unit(&scratch.0, "populated 0\n");
    // One poll sees the empty group. The coordinator then stalls for 1.1 s.
    let watch = Watch::scripted(&[(5, 5), (1_105, 1_105)], super::TimeLimit::at(i64::MAX));
    let stopped = unit.stop(Some(&watch)).unwrap();
    assert_eq!(stopped.at, 1_105);
    assert_eq!(watch.paused_ms(stopped.at as u64), 1_100);
}

#[test]
fn a_sandbox_that_was_halted_keeps_its_time_and_its_counts() {
    let scratch = crate::broker::tests::Scratch::new();
    fs::write(scratch.0.join("pids.events"), "max 4\n").unwrap();
    let unit = test_unit(&scratch.0, "populated 1\noom_kill 1\n");
    // Something still runs in it, so nobody may say that it has ended.
    let begun = Watch::new(super::Reading::now(), super::TimeLimit::at(i64::MAX));
    let ended = std::thread::scope(|scope| {
        scope.spawn(|| {
            sleep(Duration::from_millis(300));
            let events = scratch.0.join("cgroup.events");
            fs::write(events, "populated 0\noom_kill 1\n").unwrap();
        });
        unit.halt(&begun).unwrap()
    });
    assert!(ended - begun.start_ms() >= 300);
    assert_eq!(unit.halt(&begun), Some(ended));
    // The service manager takes the group away, and then somebody waits.
    fs::write(scratch.0.join("cgroup.events"), "").unwrap();
    fs::write(scratch.0.join("pids.events"), "").unwrap();
    sleep(Duration::from_millis(50));
    let stopped = unit.stop(Some(&begun)).unwrap();
    assert_eq!((stopped.at, stopped.counts), (ended, counts(1, 4)));
}

#[cfg(test)]
fn counts(oom_kills: impl Into<Option<u64>>, refused: impl Into<Option<u64>>) -> Counts {
    Counts {
        oom_kills: oom_kills.into(),
        refused_processes: refused.into(),
    }
}

/// The real last line of the script, with other folders.
#[test]
fn both_counters_have_a_line_for_max_and_only_one_means_processes() {
    let scratch = crate::broker::tests::Scratch::new();
    let (own, root) = (scratch.0.join("own"), scratch.0.join("groups"));
    let folder = root.join("jobs/one");
    fs::create_dir_all(&folder).unwrap();
    fs::write(&own, "0::/jobs/one\n").unwrap();
    let (_, last) = START.rsplit_once("GAI\n").unwrap();
    assert!(last.contains("/proc/self/cgroup") && last.contains("/sys/fs/cgroup$group"));
    let last = last
        .replace("/proc/self/cgroup", own.to_str().unwrap())
        .replace("/sys/fs/cgroup", root.to_str().unwrap());
    let report = || {
        let script = format!("exec 3>&1; echo '{{\"exit-code\":0}}'; {last}");
        let shell = Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        headed(&shell.stdout)
    };
    let (memory, processes) = (folder.join("memory.events"), folder.join("pids.events"));
    for name in ["cgroup.kill", "cgroup.events"] {
        File::create(folder.join(name)).unwrap();
    }
    fs::write(
        &memory,
        "low 0\nhigh 0\nmax 7\noom 2\noom_kill 1\noom_group_kill 0\n",
    )
    .unwrap();
    assert_eq!(report(), counts(1, None));
    assert_eq!(Group::open_in(&folder).unwrap().counts(), counts(1, None));
    fs::write(&processes, "max 5\n").unwrap();
    assert_eq!(report(), counts(1, 5));
    assert_eq!(Group::open_in(&folder).unwrap().counts(), counts(1, 5));
    fs::write(&processes, "max 0\n").unwrap();
    assert_eq!(report(), counts(1, 0));
    fs::remove_file(&memory).unwrap();
    assert_eq!(report(), counts(None, 0));
    fs::remove_file(&processes).unwrap();
    assert_eq!(report(), counts(None, None));
}

#[test]
fn a_report_of_the_sandbox_comes_first_for_each_counter() {
    let (both, memory) = (
        "==> memory.events <==\noom_kill 2\n\n==> pids.events <==\nmax 6\n",
        "==> memory.events <==\nmax 9\noom_kill 2\n",
    );
    for (text, expected) in [
        (both, counts(2, 6)),
        (memory, counts(2, 4)),
        ("", counts(1, 4)),
    ] {
        let scratch = crate::broker::tests::Scratch::new();
        fs::write(scratch.0.join("pids.events"), "max 4\n").unwrap();
        let mut unit = test_unit(&scratch.0, "populated 0\noom_kill 1\n");
        let (status, mut own) = UnixStream::pair().unwrap();
        own.write_all(text.as_bytes()).unwrap();
        unit.status = status;
        drop(own);
        assert_eq!(unit.stop(None).unwrap().counts, expected, "{text}");
    }
}

#[test]
fn polling_a_live_group_is_not_a_pause() {
    let scratch = crate::broker::tests::Scratch::new();
    let events = scratch.0.join("cgroup.events");
    let unit = test_unit(&scratch.0, "populated 1\n");
    let start = super::Reading::now();
    let watch = Watch::new(start, super::TimeLimit::at(i64::MAX));
    // The worker closed its socket but the group is still populated.
    assert!(!unit.ended(&watch));
    // The group also takes time to empty after the final stop request.
    let stopping = watch.look();
    let stopped = std::thread::scope(|scope| {
        scope.spawn(|| {
            sleep(Duration::from_millis(1_100));
            fs::write(&events, "populated 0\n").unwrap();
        });
        unit.stop(Some(&watch)).unwrap()
    });
    assert!(stopped.at - stopping >= 1_000);
    let duration = stopped.at - start.ms();
    assert_eq!(watch.paused_ms(duration as u64), 0);
}

#[test]
fn whatever_is_missing_has_a_name() {
    let scratch = crate::broker::tests::Scratch::new();
    let group = scratch.0.join("user");
    fs::create_dir(&group).unwrap();
    let shown = |version: &str| format!("Version={version}\nControlGroup=/user\n");
    let now = |version| lacking(&shown(version), &scratch.0);
    assert_eq!(now("254"), Some("needs cgroup v2"));
    fs::write(group.join("cgroup.controllers"), "cpuset cpu memory pids\n").unwrap();
    assert_eq!(now("254"), Some("needs Linux 5.14"));
    fs::write(group.join("cgroup.kill"), "").unwrap();
    for new in ["254", "254.1-2", "v255.4-1.fc40", "263-1-arch"] {
        assert_eq!(now(new), None, "{new}");
    }
    for old in ["253", "v253.9", "25", "", "unknown"] {
        assert_eq!(now(old), Some("needs systemd 254"), "{old}");
    }
    assert_eq!(lacking("", &scratch.0), Some("needs systemd 254"));
    let nowhere = lacking("Version=254\n", &scratch.0);
    assert_eq!(nowhere, Some("needs cgroup v2"));
    for some in ["", "cpu memory", "cpuset memory pids", "cpu pids"] {
        fs::write(group.join("cgroup.controllers"), some).unwrap();
        let all = Some("needs the cpu, memory and pids controllers");
        assert_eq!(now("254"), all, "{some}");
    }
}

#[test]
fn installed_launch_binds_the_program_read_only() {
    let file = "/usr/bin/true";
    let expected = modernflowbench_core::suite::fixture::request().expected;
    let mut agent = super::Installed::labelled(Path::new(file), &expected, None).unwrap();
    let plan = modernflowbench_core::suite::fixture::locked();
    let mut extra = Extra::new(&plan);
    let none = Default::default();
    extra
        .supply(&Systemd, &plan, Some(&mut agent), &none)
        .unwrap();
    let limits = super::tests::setup().limits;
    let installed = (&extra, wire::INSTALLED);
    let args = arguments("unit", "worker", &limits, 1, installed, &[]);
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", file, "/tools/agent"])
    );
    assert!(args.ends_with(&["/adapter".to_owned(), "--mfb-v3".to_owned()]));
    let none = (&Extra::default(), wire::SCRIPT);
    let args = arguments("unit", "worker", &limits, 1, none, &[]);
    assert!(!args.iter().any(|s| s == file));
    assert_eq!(args.last().unwrap(), "--mfb-v2");
}

#[test]
fn only_known_places_in_proc_stay_visible() {
    let scratch = crate::broker::tests::Scratch::new();
    // Nobody knows the last one yet.
    for folder in ["42", "tty", "asound", "spl", "new driver"] {
        fs::create_dir(scratch.0.join(folder)).unwrap();
    }
    for folder in ["kernel/random", "kernel/spl", "fs/epoll", "vm", "dev"] {
        fs::create_dir_all(scratch.0.join("sys").join(folder)).unwrap();
    }
    for file in ["cpuinfo", "version", "cmdline", "42nd", "partitions"] {
        fs::write(scratch.0.join(file), "Ann").unwrap();
    }
    // Only a process can have a number as its name.
    for file in [
        "kernel/core_pattern",
        "kernel/pid_max",
        "kernel/42",
        "fs/ann",
    ] {
        fs::write(scratch.0.join("sys").join(file), "/home/ann").unwrap();
    }
    for (target, link) in [("42", "self"), ("/sys/firmware", "device-tree")] {
        std::os::unix::fs::symlink(target, scratch.0.join(link)).unwrap();
    }
    // A service can get a folder with nothing but processes. The worker would
    // see everything else, and nobody would know what to hide.
    let incomplete = Error::Sandbox("needs all of /proc, not only processes");
    assert_eq!(unknown(&scratch.0), Err(incomplete));
    fs::write(scratch.0.join("stat"), "cpu").unwrap();
    let hidden = unknown(&scratch.0).unwrap();
    let expected = [
        ("/proc/42nd", false),
        ("/proc/asound", true),
        ("/proc/cmdline", false),
        ("/proc/new driver", true),
        ("/proc/partitions", false),
        ("/proc/spl", true),
        ("/proc/sys/dev", true),
        ("/proc/sys/fs/ann", false),
        ("/proc/sys/kernel/42", false),
        ("/proc/sys/kernel/core_pattern", false),
        ("/proc/sys/kernel/spl", true),
        ("/proc/version", false),
    ];
    assert_eq!(
        hidden,
        expected.map(|(path, folder)| (path.to_owned(), folder))
    );
    // The same if one of the folders cannot be listed.
    fs::rename(scratch.0.join("sys"), scratch.0.join("moved")).unwrap();
    assert!(unknown(&scratch.0).is_err());

    let limits = super::tests::setup().limits;
    let none = (&Extra::default(), wire::SCRIPT);
    let args = arguments("unit", "worker", &limits, 1, none, &hidden);
    let at = |rows: &[&str]| args.windows(rows.len()).position(|args| args == rows);
    let proc = at(&["--proc", "/proc"]).unwrap();
    for (path, folder) in expected {
        let empty = ["--perms", "0555", "--tmpfs", path, "--remount-ro", path];
        let closed = ["--ro-bind", "/dev/null", path];
        let found = at(if folder { &empty } else { &closed });
        assert!(found.is_some_and(|n| n > proc), "{path}");
    }
    // The same names without any file, and the ways out without a network.
    let calls = "-p SystemCallFilter=~@keyring syslog perf_event_open \
                 io_uring_setup io_uring_enter io_uring_register \
                 -p SystemCallErrorNumber=EPERM -p SystemCallArchitectures=native \
                 -p RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK /usr";
    assert!(args.join(" ").contains(calls));
}

#[test]
fn every_sandbox_knows_the_same_names() {
    assert!(START.contains(
        " 6<<'END' 7<<'CONF' 8<<'GAI' && shift && /usr/bin/env -i \"$@\"\n\
         127.0.0.1 localhost\n::1 localhost\nEND\n\
         multi on\nCONF\nprecedence ::ffff:0:0/96 100\nGAI\nIFS="
    ));
    // The project verifier runs both the first script and its own. The helper
    // that unpacks archives gets no names, because it runs no code of a project.
    for script in [crate::prepare::linux::CHECK, crate::verifier::SANDBOX] {
        assert!(script.starts_with(
            "NAMES = {'/etc/hosts': b'''127.0.0.1 localhost\n::1 localhost\n''', \
             '/etc/host.conf': b'''multi on\n''', \
             '/etc/gai.conf': b'''precedence ::ffff:0:0/96 100\n'''}\n\"\"\""
        ));
    }
    // Other checks run the first two scripts, but only labs run this one.
    assert!(include_str!("../verifier/sandbox.py").contains(
        r#"
        for path, content in NAMES.items():  # From names.rs.
            args += ["--perms", "0444", "--ro-bind-data", str(handle(content)), path]
"#
    ));
    let limits = super::tests::setup().limits;
    let none = (&Extra::default(), wire::SCRIPT);
    let args = arguments("unit", "worker", &limits, 1, none, &[]).join(" ");
    let hosts = "--perms 0444 --ro-bind-data 6 /etc/hosts";
    let conf = "--perms 0444 --ro-bind-data 7 /etc/host.conf";
    let order = "--perms 0444 --ro-bind-data 8 /etc/gai.conf";
    assert!(args.contains(&format!(" {hosts} {conf} {order} ")));
}

#[test]
fn another_way_to_hide_places_is_another_sandbox() {
    let both = [false, true].map(|folder| (String::new(), folder));
    let now = Systemd.digest();
    assert_eq!(now, identity(&both, &KNOWN));
    // A run must not continue if one of these was different when it started.
    for hidden in [&both[..0], &both[..1], &both[1..]] {
        assert_ne!(now, identity(hidden, &KNOWN));
    }
    let mut known = KNOWN;
    known[0].1 = &known[0].1[1..];
    assert_ne!(now, identity(&both, &known));
}
