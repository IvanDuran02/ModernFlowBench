//! M2.1 metadata only. This module has no execution or provider authority.
mod git;
mod scan;
mod source;

use crate::output;
use modernflowbench_core::inventory::digest;
use rustix::fs::statvfs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, DirBuilder, File},
    io::{self, IsTerminal, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
static CANCELLED: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static SHOW_PATHS: AtomicBool = AtomicBool::new(false);
fn link_error(path: &str) -> Problem {
    if SHOW_PATHS.load(Ordering::Relaxed) {
        eprintln!("Unsupported symbolic link: {path:?}");
    }
    Problem(
        "scope_denied",
        "Symbolic links are unsupported. Select a directory or commit without links.",
    )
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
    "Unsafe or unreadable input. Choose a stable local directory without links, mounts or special files.",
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

// No inference from the shell, repository, PATH or account files.
#[derive(Debug, Default, PartialEq)]
struct DeclaredSelection<'a> {
    model: Option<&'a str>,
    effort: Option<&'a str>,
    tier: Option<&'a str>,
}
impl DeclaredSelection<'_> {
    fn status(&self) -> &'static str {
        if self.model.is_some() {
            "declared only"
        } else {
            "unknown"
        }
    }
}
fn doctor(root: &Path, git: bool) -> Result<String> {
    let disk = statvfs(root)?;
    let present = |p: &str| {
        if Path::new(p).is_file() {
            "present (version unverified)"
        } else {
            "not detected"
        }
    };
    let git_tools = git::dependencies().is_ok();
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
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
    let mut text = format!(
        "Offline preflight   Linux/{}   {} available CPUs\nHost RAM available   {memory} (before cgroup limits)\nRepository   {}\nFilesystem   {} MiB available   {} free inodes\nGit commit reader   {}\nOptional Docker CLI   {}\nDevice acceleration   {}\nProvider selection   {}   Sign-in unknown\nIsolation, RAM and disk ceilings unverified. Execution disabled.",
        env::consts::ARCH,
        cpus,
        if git {
            "Git (default HEAD)"
        } else {
            "plain (use --working-tree)"
        },
        disk.f_bavail.saturating_mul(disk.f_frsize) >> 20,
        disk.f_favail,
        if git_tools {
            "tools detected, versions unverified"
        } else {
            "requires Git, coreutils and util-linux under /usr/bin"
        },
        present("/usr/bin/docker"),
        if Path::new("/dev/kvm").exists() {
            "KVM device detected, access unverified"
        } else {
            "unknown"
        },
        DeclaredSelection::default().status()
    );
    if !git_tools {
        text.push_str("\nProvision missing packages from your trusted distribution or use --working-tree. Automatic installation unavailable.")
    }
    Ok(text)
}

fn state_root(root: &Path) -> Result<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/state"))
        })
        .ok_or(SCOPE)?;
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
    Ok(path)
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
        return doctor(&root.path, has_git);
    }
    if !has_git && !req.working {
        return Err(Problem(
            "approval_required",
            "Plain directory. Use discover --repo DIR --working-tree to include local files.",
        ));
    }
    if !req.working {
        git::dependencies()?;
    }
    let state = state_root(&root.path)?;
    let repo = if req.working {
        None
    } else {
        Some(git::Repository::locate(&root, &req, &state)?)
    };
    SHOW_PATHS.store(req.interactive, Ordering::Relaxed);
    watch_signals()?;
    let mut random = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let id = format!("inventory_{:032x}", u128::from_be_bytes(random));
    let tmp = state.join(format!(".{id}"));
    DirBuilder::new()
        .mode(0o700)
        .create(&tmp)
        .map_err(|_| STATE)?;
    let stage = Stage(tmp);
    let dir = &stage.0;
    let mut scan = scan::Scan::default();
    let capture = if let Some(repo) = repo {
        git::capture(repo, &root, &req, &mut scan, dir)
    } else {
        scan.working(&root)
            .map(|()| json!({"history":"none","source":"working_tree"}))
    };
    let meta=capture.inspect_err(|_|{
        let (files,bytes)=scan.counts();
        eprintln!("Incomplete inventory. Scanned {files} files, {bytes} bytes. Remaining scope unverified. No inventory saved.");
    })?;
    root.check()?;
    let (mut inv, blobs, summary) = scan.finish(&meta, has_git)?;
    inv["inventory_id"] = json!(id);
    let mut hashes = vec![];
    for (name, bytes) in blobs {
        hashes.push(hash(bytes.as_bytes()));
        output::export(dir, name, &bytes).map_err(|_| STATE)?;
    }
    hashes.sort();
    hashes.dedup();
    let manifest = json!({"schema_version":"1.0","kind":"manifest","producer":"preflight_1",
        "created_ms":SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|STATE)?.as_millis(),
        "artifact_kind":"inventory","artifact_digest":digest(&inv),"inputs":[],"blobs":hashes});
    for (name, value) in [("inventory.json", inv), ("manifest.json", manifest)] {
        output::export(dir, name, &value.to_string()).map_err(|_| STATE)?;
    }
    checkpoint()?;
    fs::rename(dir, state.join(&id)).map_err(|_| STATE)?;
    File::open(&state)
        .and_then(|f| f.sync_all())
        .map_err(|_| STATE)?;
    result["refs"] = json!({"inventory_id":id});
    Ok(format!("{summary}\nInventory   {id}   Local only"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relayed_values_are_only_declared() {
        let selection = DeclaredSelection {
            model: Some("example"),
            ..Default::default()
        };
        assert_eq!(selection.status(), "declared only");
        assert_eq!((selection.effort, selection.tier), (None, None));
    }
}
