//! M2.1 metadata only. This module has no execution or provider authority.
mod git;
mod policy;
mod scan;
mod source;

use crate::{output, stages};
use modernflowbench_core::{inventory::digest, suite::links};
use rustix::fs::statvfs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, DirBuilder, File},
    io::{self, IsTerminal, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
static CANCELLED: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static SHOW_PATHS: AtomicBool = AtomicBool::new(false);
fn link_error(path: &str, reason: &'static str) -> Problem {
    if SHOW_PATHS.load(Ordering::Relaxed) {
        let _ = writeln!(io::stderr(), "Unsupported symbolic link: {path:?}");
    }
    Problem("scope_denied", reason)
}
fn checkpoint() -> Result<()> {
    if CANCELLED
        .get()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(Problem(
            "cancelled",
            "Discovery cancelled. No inventory published.",
        ));
    }
    Ok(())
}
fn watch_signals() -> Result<()> {
    let flag = CANCELLED.get_or_init(|| Arc::new(AtomicBool::new(false)));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, flag.clone()).map_err(|_| STATE)?;
    }
    Ok(())
}
type Result<T> = std::result::Result<T, Problem>;
#[derive(Debug)]
pub struct Problem(pub &'static str, pub &'static str);
const SCOPE: Problem = Problem(
    "scope_denied",
    "Unsafe or unreadable input. Choose a stable local directory without unsafe links, mounts or special files.",
);
const STATE: Problem = Problem(
    "internal",
    "Private storage failed. Check state directory permissions and free space.",
);
const LIMIT: Problem = Problem(
    "unsupported",
    "Inventory limit exceeded. Select a smaller root with --working-tree.",
);
const USAGE: Problem = Problem("usage", "Invalid arguments. Use bench --help.");
impl From<io::Error> for Problem {
    fn from(_: io::Error) -> Self {
        SCOPE
    }
}
impl From<rustix::io::Errno> for Problem {
    fn from(_: rustix::io::Errno) -> Self {
        SCOPE
    }
}

pub struct Request {
    root: PathBuf,
    doctor: bool,
    working: bool,
    revision: Option<String>,
    interactive: bool,
}

pub fn parse(
    doctor: bool,
    mut args: &[String],
    unattended: bool,
) -> std::result::Result<Request, &'static str> {
    let (mut root, mut working, mut revision, mut install) = (None, false, None, false);
    while let Some((flag, rest)) = args.split_first() {
        args = rest;
        match flag.as_str() {
            "--working-tree" if !doctor && !working && revision.is_none() => working = true,
            "--install" if doctor && !install => install = true,
            "--repo" | "--revision" => {
                let (v, rest) = args.split_first().ok_or("usage")?;
                if v.is_empty() || v.starts_with('-') {
                    return Err("usage");
                }
                match flag.as_str() {
                    "--repo" if root.is_none() => root = Some(PathBuf::from(v)),
                    "--revision" if !doctor && !working && revision.is_none() => {
                        revision = Some(v.clone())
                    }
                    _ => return Err("usage"),
                }
                args = rest;
            }
            _ => return Err("usage"),
        }
    }
    let root = root.ok_or("usage")?;
    if install {
        return Err("unsupported");
    }
    Ok(Request {
        root,
        doctor,
        working,
        revision,
        interactive: !unattended
            && env::var("CI").as_deref() != Ok("true")
            && io::stdin().is_terminal()
            && io::stderr().is_terminal(),
    })
}

fn doctor(
    root: &Path,
    state: Option<&Path>,
    git: bool,
    policy: &policy::Policy,
    private: bool,
) -> Result<String> {
    let disk = statvfs(root)?;
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get().to_string())
        .unwrap_or_else(|_| "unknown".into());
    let memory = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
        .map_or_else(|| "unknown".to_owned(), |k| format!("{} MiB", k / 1024));
    let source = if git {
        "Git (default HEAD)"
    } else {
        "plain (use --working-tree)"
    };
    let available = disk.f_bavail.saturating_mul(disk.f_frsize) >> 20;
    let storage = state.and_then(|path| statvfs(path).ok()).map_or_else(
        || "unknown until private storage exists".to_owned(),
        |disk| {
            format!(
                "{} MiB available   {} free inodes",
                disk.f_bavail.saturating_mul(disk.f_frsize) >> 20,
                disk.f_favail
            )
        },
    );
    let acceleration = if Path::new("/dev/kvm").exists() {
        "KVM device detected, access unverified"
    } else {
        "KVM unavailable. Use a provisioned VM runner."
    };
    let limits = policy.limits;
    Ok(format!(
        "Offline preflight   Linux/{}   {cpus} available CPUs
Host RAM available   {memory} (before cgroup limits)
Repository   {source}
Source filesystem   {available} MiB available   {} free inodes
State filesystem   {storage}\nDiscovery limits   {} entries   {} bytes   {} seconds
{}Device acceleration   {acceleration}
Provider selection   {}
Sign-in unknown. No account probe.
Isolation and disk quotas unverified. Use the dedicated storage probe before enabling a runner.
No installs, project execution or inference.",
        env::consts::ARCH,
        disk.f_favail,
        limits.entries,
        limits.bytes,
        limits.seconds,
        policy.tools(private),
        policy.selection(private)
    ))
}

fn state_root(root: &Path, create: bool) -> Result<Option<PathBuf>> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/state"))
        });
    let Some(base) = base else {
        return if create { Err(SCOPE) } else { Ok(None) };
    };
    let path = base.join("modernflowbench");
    if path.starts_with(root) || root.starts_with(&path) {
        return Err(SCOPE);
    }
    let mut current = PathBuf::new();
    let uid = rustix::process::geteuid().as_raw();
    for c in path.components() {
        if matches!(c, Component::ParentDir) {
            return Err(SCOPE);
        }
        current.push(c);
        if !current.try_exists()? {
            if !create {
                return Ok(None);
            }
            match DirBuilder::new().mode(0o700).create(&current) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(STATE),
            }
        }
        let m = fs::symlink_metadata(&current)?;
        if !m.is_dir()
            || (m.uid() != 0 && m.uid() != uid)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
            || (current == path && (m.uid() != uid || m.mode() & 0o077 != 0))
        {
            return Err(SCOPE);
        }
    }
    Ok(Some(path))
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn execute(req: Request, result: &mut Value) -> Result<String> {
    let root = source::Root::open(&req.root)?;
    let has_git = root.exists(".git")?;
    if req.doctor {
        let state = state_root(&root.path, false)?;
        let policy = policy::Policy::load(state.as_deref())?;
        let report = doctor(
            &root.path,
            state.as_deref(),
            has_git,
            &policy,
            req.interactive && io::stdout().is_terminal(),
        )?;
        if has_git && git::dependencies().is_err() {
            let _ = writeln!(io::stderr(), "{report}");
            return Err(git::MISSING);
        }
        return Ok(report);
    }
    let (text, inventory) = publish(req, root, has_git)?;
    remember(&inventory)?;
    result["refs"] = json!({"inventory_id":inventory.id});
    Ok(format!(
        "{text}\nNext        bench prepare --inventory {}",
        inventory.id
    ))
}

/// Keep the project's path in private state, so that `prepare` finds it again.
fn remember(inventory: &Inventory) -> Result<()> {
    let state = state_root(&inventory.root, false)?.ok_or(STATE)?;
    let save = || {
        let Inventory {
            root,
            id,
            manifest_digest,
        } = inventory;
        stages::save_inventory(&state, id, root, manifest_digest)
    };
    // Other commands hold the lock for a moment only. Do not lose a long scan.
    for _ in 0..100 {
        match save() {
            Err(stages::Error::Busy) => std::thread::sleep(Duration::from_millis(20)),
            other => return other.map_err(|_| STATE),
        }
    }
    Err(STATE)
}

/// Only for private stage storage. The public discovery result contains the ID alone.
pub struct Inventory {
    pub root: PathBuf,
    pub id: String,
    pub manifest_digest: String,
}

pub fn discover(req: Request) -> Result<(String, Inventory)> {
    if req.doctor {
        return Err(USAGE);
    }
    let root = source::Root::open(&req.root)?;
    let has_git = root.exists(".git")?;
    publish(req, root, has_git)
}

fn capture(
    req: &Request,
    root: &source::Root,
    state: &Path,
    keep: bool,
) -> Result<(String, Stage, scan::Scan, Value)> {
    let policy = policy::Policy::load(Some(state))?;
    let repo = if req.working {
        None
    } else {
        Some(git::Repository::locate(root, req, state)?)
    };
    SHOW_PATHS.store(req.interactive, Ordering::Relaxed);
    if !keep {
        watch_signals()?;
    }
    let mut random = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let id = format!("inventory_{:032x}", u128::from_be_bytes(random));
    let tmp = state.join(format!(".{id}"));
    DirBuilder::new()
        .mode(0o700)
        .create(&tmp)
        .map_err(|_| STATE)?;
    let stage = Stage(tmp);
    let scope = digest(&json!([
        root.identity()?,
        hash(root.path.as_os_str().as_encoded_bytes()),
        if req.working {
            "working_tree"
        } else {
            "commit"
        }
    ]));
    let mut scan = scan::Scan::new(policy, scope);
    scan.retained = keep.then(Default::default);
    let capture = if let Some(repo) = repo {
        git::capture(repo, root, req, &mut scan, &stage.0)
    } else {
        scan.working(root)
            .map(|()| json!({"history":"none","source":"working_tree"}))
    };
    let meta = capture.inspect_err(|cause| {
        if !keep {
            scan.report_stop(cause);
        }
    })?;
    root.check()?;
    Ok((id, stage, scan, meta))
}

fn publish(req: Request, root: source::Root, has_git: bool) -> Result<(String, Inventory)> {
    if !has_git && !req.working {
        return Err(Problem(
            "approval_required",
            "Plain directory. Use discover --repo DIR --working-tree to include local files.",
        ));
    }
    if !req.working {
        git::dependencies()?;
    }
    let state = state_root(&root.path, true)?.ok_or(STATE)?;
    let (id, stage, scan, meta) = capture(&req, &root, &state, false)?;
    let dir = &stage.0;
    let producer = scan.producer();
    let (mut inv, blobs, summary) = scan.finish(&meta, has_git)?;
    inv["inventory_id"] = json!(id);
    let mut hashes = vec![];
    for (name, bytes) in blobs {
        hashes.push(hash(bytes.as_bytes()));
        output::export(dir, name, &bytes).map_err(|_| STATE)?;
    }
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| STATE)?
        .as_millis();
    let bytes = manifest(producer, created, &inv, hashes);
    output::export(dir, "inventory.json", &inv.to_string()).map_err(|_| STATE)?;
    output::export(dir, "manifest.json", &bytes).map_err(|_| STATE)?;
    checkpoint()?;
    fs::rename(dir, state.join(&id)).map_err(|_| STATE)?;
    File::open(&state)
        .and_then(|f| f.sync_all())
        .map_err(|_| STATE)?;
    Ok((
        format!("{summary}\nInventory   {id}   Local only"),
        Inventory {
            root: root.path,
            id,
            manifest_digest: hash(bytes.as_bytes()),
        },
    ))
}

fn manifest(producer: &str, created: u128, inv: &Value, mut hashes: Vec<String>) -> String {
    hashes.sort();
    hashes.dedup();
    json!({"schema_version":"1.0","kind":"manifest","producer":producer,
        "created_ms":created, "artifact_kind":"inventory","artifact_digest":digest(inv),
        "inputs":[],"blobs":hashes})
    .to_string()
}

mod recapture;
pub use recapture::Snapshot;
