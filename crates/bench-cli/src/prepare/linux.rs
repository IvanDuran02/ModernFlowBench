//! As in the M2 verifier, a transient user service owns the whole tree
//! and dies on a hard deadline even if its client goes away.
use super::*;
use modernflowbench_core::inventory::digest;
use serde_json::json;
use std::{
    fs::File,
    io::{Read, Write},
    process::{Child, Command, Stdio},
};

pub(crate) const CHECK: &str = concat!(names!(python), include_str!("limits.py"));
const BUILD: &str = concat!(
    "QUERY = r'''\n",
    include_str!("python/query.py"),
    "\n'''\n",
    include_str!("python/service.py"),
    "\n",
    include_str!("build.py")
);
const STREAM: &str = concat!(
    "__name__ = 'unpack'\n",
    include_str!("limits.py"),
    "\nsys.exit(main(stream))"
);
pub(crate) const TIMEOUT: &str = "/usr/bin/timeout";

pub(crate) fn identity() -> Sha {
    digest(&json!([
        CHECK,
        BUILD,
        include_str!("python.rs"),
        include_str!("rust/vendor.py"),
        include_str!("rust/offline.rs"),
        include_str!("linux.rs"),
        include_str!("mod.rs"),
        include_str!("tools.rs"),
        LIMITS
    ]))
    .try_into()
    .expect("sha256")
}

pub(super) fn configure(
    run: &mut Command,
    tools: &Tools,
    source: &Path,
    packages: &Offline<'_>,
    nonce: u128,
    limits: &Limits,
) {
    let mounts = packages.mounts();
    service(run, tools, source, mounts, nonce, limits, Job::Build);
    run.args(["/usr/bin/python3", "-I", "-S", "-c", BUILD]);
}

/// The observer runs outside Bubblewrap. Preparation has one fixed build
/// helper, and one that unpacks archives. Verification runs fresh targets and
/// checks their exit reports with the given script.
pub(crate) enum Job<'a> {
    Build,
    Unpack,
    Verify(&'a str),
}

/// `mounts` are the packages and their places. Like the tools they are
/// read-only.
pub(crate) fn service<'a>(
    run: &mut Command,
    tools: &'a Tools,
    source: &Path,
    mounts: impl IntoIterator<Item = (&'a str, &'a Path)>,
    nonce: u128,
    limits: &Limits,
    job: Job<'_>,
) {
    let (name, observer, oom) = match job {
        Job::Build => ("prepare", CHECK, "OOMPolicy=kill"),
        Job::Unpack => ("unpack", STREAM, "OOMPolicy=kill"),
        Job::Verify(script) => ("verify", script, "OOMPolicy=continue"),
    };
    let timeout = (limits.timeout_seconds + 5).to_string();
    run.args(["--kill-after=2", &timeout, "/usr/bin/systemd-run"])
        .arg(format!("--unit=mfb-{name}-{nonce:032x}"))
        .args([
            "--user",
            "--pipe",
            "--wait",
            "--collect",
            "--quiet",
            "--expand-environment=no",
            "--working-directory=/",
        ]);
    for property in [
        format!("MemoryMax={}", limits.memory_bytes),
        format!("TasksMax={}", limits.tasks),
        format!("RuntimeMaxSec={}", limits.timeout_seconds),
        format!("CPUQuota={}%", limits.cpu_percent),
        "MemorySwapMax=0".into(),
        oom.into(),
        "LimitCORE=0".into(),
        "TimeoutStopSec=1".into(),
        "KillMode=control-group".into(),
        "KeyringMode=private".into(),
        // The same calls as in a trial. The last three can open sockets past the
        // last rule here.
        "SystemCallFilter=~@keyring syslog perf_event_open \
         io_uring_setup io_uring_enter io_uring_register"
            .into(),
        "SystemCallErrorNumber=EPERM".into(),
        "SystemCallArchitectures=native".into(),
        // Others can lead out of an empty network, such as `AF_VSOCK`.
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK".into(),
    ] {
        run.arg("-p").arg(property);
    }
    run.args([
        "/usr/bin/env",
        "-i",
        "/usr/bin/python3",
        "-I",
        "-S",
        "-c",
        observer,
    ])
    .arg(json!(limits).to_string())
    .args([
        "--die-with-parent",
        "--new-session",
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
        "--clearenv",
        "--setenv",
        "PATH",
        "/tools/bin:/usr/bin",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "HOME",
        "/tmp",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--proc",
        "/proc",
        "--ro-bind",
        "/dev/null",
        "/proc/keys",
    ]);
    // As in a trial, or an edit that works there could fail here. But there are
    // no terminals. What they hold counts towards no limit of this service.
    for device in ["null", "zero", "full", "random", "urandom"] {
        let device = format!("/dev/{device}");
        run.args(["--dev-bind", &device, &device]);
    }
    for (link, place) in [
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
        // Shared memory has no room of its own.
        ("shm", "/tmp"),
    ] {
        run.args(["--symlink", place, &format!("/dev/{link}")]);
    }
    run.arg("--size")
        .arg(limits.scratch_bytes.to_string())
        .args(["--tmpfs", "/tmp"])
        .arg("--ro-bind")
        .arg(source)
        .arg("/work");
    for (target, path) in mounts.into_iter().chain(tools.mounts()) {
        run.arg("--ro-bind").arg(path).arg(target);
    }
    for (link, file) in links(&tools.pins) {
        run.args(["--symlink", file, link]);
    }
    run.args(["--remount-ro", "/", "--chdir", "/work"])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
}

/// Start a service under a name that no other one has.
pub(super) fn start(configure: impl FnOnce(&mut Command, u128)) -> Result<Child> {
    let mut random = [0; 16];
    let failed = |_| Error::Sandbox;
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .map_err(failed)?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or(Error::Sandbox)?;
    let mut run = Command::new(TIMEOUT);
    configure(&mut run, u128::from_be_bytes(random));
    run.env("XDG_RUNTIME_DIR", runtime).spawn().map_err(failed)
}

pub(super) fn build(
    tools: &Tools,
    source: &Path,
    packages: &Offline<'_>,
    recipe: &Recipe,
    service: Option<&serde_json::Value>,
    limits: &Limits,
) -> Result<Sha> {
    let mut child = start(|run, nonce| configure(run, tools, source, packages, nonce, limits))?;
    // Only the fixed helper in Bubblewrap interprets the approved arguments.
    let mut job = json!(recipe);
    job["service"] = json!(service);
    let sent = child
        .stdin
        .take()
        .expect("pipe")
        .write_all(job.to_string().as_bytes());
    let mut answer = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("pipe")
        .take(65)
        .read_to_end(&mut answer);
    let status = child.wait().map_err(|_| Error::Sandbox)?;
    result(
        status.success() && sent.is_ok() && read.is_ok(),
        answer,
        recipe,
    )
}

pub(super) fn result(complete: bool, answer: Vec<u8>, recipe: &Recipe) -> Result<Sha> {
    if !complete {
        return Err(Error::Sandbox);
    }
    if answer == b"failed" {
        return Err(Error::Build);
    }
    if answer == b"tasks" {
        return Err(Error::Limit("tasks"));
    }
    if answer == b"scratch" {
        return Err(Error::Limit("scratch"));
    }
    let service = recipe.services_digest.is_some();
    if answer == b"sqlite-full" && service {
        return Err(Error::Limit("SQLite capacity"));
    }
    for stage in [
        "migration",
        "seed",
        "migration-transaction",
        "seed-transaction",
        "readiness",
        "exited",
        "oversize",
        "truncated",
        "database",
        "query",
        "query-size",
        "query-rows",
        "query-columns",
        "query-value",
    ] {
        if answer == stage.as_bytes() && service {
            return Err(Error::Service(stage));
        }
    }
    if answer == b"missing" {
        return Err(Error::Artifact(recipe.artifact.clone()));
    }
    let text = String::from_utf8(answer).map_err(|_| Error::Sandbox)?;
    if let Some(code) = text.strip_prefix("signal:") {
        return match code.parse::<u8>() {
            Ok(number @ 1..=64) if code == number.to_string() => Err(Error::Signal(number)),
            _ => Err(Error::Sandbox),
        };
    }
    text.try_into().map_err(|_| Error::Sandbox)
}
