//! Never point Git at the selected checkout. Copy only bounded object data
//! to a private, config-free bare store. Parse HEAD and refs as inert data.
use super::*;
use rustix::process::{Pid, Signal, kill_process_group};
use source::Root;
use std::os::unix::process::CommandExt;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
};

const GIT: Problem = Problem(
    "invalid_artifact",
    "Incomplete or unsupported Git snapshot. Use a complete SHA-1 checkout or explicitly choose --working-tree.",
);
const BIND: Problem = Problem(
    "approval_required",
    "Linked worktree needs a trusted binding. Confirm interactively or provision the binding in protected state.",
);
const PACK_LIMIT: u64 = 256 << 20;

struct Repository {
    common: Root,
    local: Root,
    pointer: Option<String>,
    binding: Option<(PathBuf, String)>,
}
fn pointer(root: &Root) -> Result<String> {
    let text = root.text(".git", 4096)?;
    let path = text.trim_end().strip_prefix("gitdir: ").ok_or(GIT)?;
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return Err(GIT);
    }
    Ok(path.to_owned())
}

impl Repository {
    fn locate(root: &Root, req: &Request, dir: &Path) -> Result<Self> {
        if root.meta(".git")?.is_dir() {
            let path = root.path.join(".git");
            return Ok(Self {
                common: Root::open(&path)?,
                local: Root::open(&path)?,
                pointer: None,
                binding: None,
            });
        }
        let raw = pointer(root)?;
        let path = Path::new(&raw);
        let parent = path.parent().ok_or(GIT)?;
        let common_path = parent.parent().ok_or(GIT)?;
        if parent.file_name().is_none_or(|n| n != "worktrees")
            || path.components().any(|p| p == Component::ParentDir)
        {
            return Err(GIT);
        }
        let common = Root::open(common_path)?;
        let local = Root::open(path)?;
        let proof=json!({"version":1,"root":root.identity()?,"common":common.identity()?,"local":local.identity()?,
            "path_digest":hash(raw.as_bytes())}).to_string();
        let state = dir.parent().ok_or(STATE)?;
        let file = state.join(format!("binding_{}", hash(proof.as_bytes())));
        let binding = if file.try_exists()? {
            if !fs::symlink_metadata(&file)?.is_file() || fs::read_to_string(&file)? != proof {
                return Err(BIND);
            }
            None
        } else {
            if !req.interactive {
                return Err(BIND);
            }
            eprintln!(
                "Trust read-only Git metadata at {:?} for this worktree? [y/N]",
                common.path
            );
            let mut line = String::new();
            io::stdin().lock().take(16).read_line(&mut line)?;
            if !matches!(line.trim(), "y" | "Y") {
                return Err(BIND);
            }
            Some((file, proof))
        };
        let repo = Self {
            common,
            local,
            pointer: Some(raw),
            binding,
        };
        repo.check(root)?;
        Ok(repo)
    }
    fn check(&self, root: &Root) -> Result<()> {
        self.local.check()?;
        self.common.check()?;
        if let Some(raw) = &self.pointer
            && (pointer(root)? != *raw
                || self.local.text("commondir", 256)?.trim() != "../.."
                || Path::new(self.local.text("gitdir", 4096)?.trim_end()) != root.path.join(".git"))
        {
            return Err(GIT);
        }
        Ok(())
    }
    fn revision(&self, selector: &str) -> Result<String> {
        let mut name = selector.to_owned();
        if name == "HEAD" {
            let head = self.local.text("HEAD", 4096)?;
            name = match head.trim().strip_prefix("ref: ") {
                Some(r) if r.starts_with("refs/heads/") => r.to_owned(),
                Some(_) => return Err(GIT),
                None => head.trim().to_owned(),
            }
        }
        if oid(&name) {
            return Ok(name);
        }
        if !name.starts_with("refs/heads/") && !name.starts_with("refs/tags/") {
            return Err(USAGE);
        }
        if name.split('/').any(|c| c.is_empty() || c.starts_with('.'))
            || name.contains("..")
            || name.chars().any(char::is_whitespace)
        {
            return Err(GIT);
        }
        let value = if self.common.exists(&name)? {
            self.common.text(&name, 256)?.trim().to_owned()
        } else {
            self.common
                .text("packed-refs", 4 << 20)?
                .lines()
                .filter_map(|l| l.split_once(' '))
                .find(|(_, r)| *r == name)
                .map(|(v, _)| v.to_owned())
                .ok_or(GIT)?
        };
        if oid(&value) { Ok(value) } else { Err(GIT) }
    }
}

fn oid(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn stage_objects(repo: &Root, store: &Path, scan: &scan::Scan) -> Result<()> {
    for unsupported in [
        "objects/info/alternates",
        "objects/info/http-alternates",
        "refs/replace",
        "info/grafts",
    ] {
        if repo.exists(unsupported)? {
            return Err(GIT);
        }
    }
    let space = statvfs(store)?;
    let mut left = PACK_LIMIT.min(
        space
            .f_bavail
            .saturating_mul(space.f_frsize)
            .saturating_sub(128 << 20),
    );
    fs::create_dir(store.join("refs"))?;
    fs::create_dir(store.join("objects"))?;
    fs::write(store.join("HEAD"), "ref: refs/heads/unused\n")?;
    let mut count = 0;
    repo.walk("objects", &mut |p, dir| {
        scan.remaining()?;
        count += 1;
        if count > scan::COUNT {
            return Err(LIMIT);
        }
        let parts = p.split('/').collect::<Vec<_>>();
        let wanted = match parts.as_slice() {
            [_, part] if dir => {
                *part == "pack" || part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit())
            }
            [_, "pack", name] if name.ends_with(".promisor") => return Err(GIT),
            [_, "pack", name] => name
                .strip_prefix("pack-")
                .and_then(|s| s.split_once('.'))
                .is_some_and(|(id, ext)| oid(id) && matches!(ext, "idx" | "pack")),
            [_, prefix, suffix] => prefix.len() == 2 && oid(&format!("{prefix}{suffix}")),
            _ => false,
        };
        if !wanted {
            return Ok(false);
        }
        let dest = store.join(p);
        if dir {
            fs::create_dir(dest).map_err(|_| STATE)?
        } else {
            left -= repo.copy_object(p, &dest, left)?;
        }
        Ok(true)
    })
}

struct Job(Child);
impl Drop for Job {
    fn drop(&mut self) {
        // Keep timeout and its Git child in our own group. Never signal a
        // reaped PID, even if a subsequent command reuses the number.
        if matches!(self.0.try_wait(), Ok(None))
            && self.0.id() > 1
            && let Some(pid) = Pid::from_raw(self.0.id() as i32)
        {
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = self.0.wait();
    }
}
fn run(store: &Path, scan: &scan::Scan, args: &[&str]) -> Result<Job> {
    let seconds = scan.remaining()?.to_string();
    let mut command = Command::new("/usr/bin/timeout");
    command
        .process_group(0)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_DIR", ".")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .current_dir(store)
        .args([
            "-s",
            "KILL",
            &seconds,
            "/usr/bin/prlimit",
            "--as=536870912",
            "--core=0",
            "--",
            "/usr/bin/git",
            "-c",
            "core.packedGitWindowSize=16m",
            "-c",
            "core.packedGitLimit=64m",
        ])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = command.spawn().map_err(|_| {
        Problem(
            "missing_dependency",
            "Provision system Git, timeout and prlimit under /usr/bin or select --working-tree.",
        )
    })?;
    Ok(Job(child))
}
fn tree(store: &Path, id: &str, scan: &mut scan::Scan) -> Result<()> {
    let mut check = run(store, scan, &["cat-file", "-t", id])?;
    let mut kind = String::new();
    check
        .0
        .stdout
        .take()
        .ok_or(GIT)?
        .take(16)
        .read_to_string(&mut kind)?;
    if !check.0.wait()?.success() || kind != "commit\n" {
        return Err(GIT);
    }
    let mut list = run(store, scan, &["ls-tree", "-rz", "--full-tree", id])?;
    let mut entries = Vec::new();
    list.0
        .stdout
        .take()
        .ok_or(GIT)?
        .take((24 << 20) + 1)
        .read_to_end(&mut entries)?;
    if entries.len() > 24 << 20 {
        return Err(LIMIT);
    }
    if !list.0.wait()?.success() {
        return Err(GIT);
    }
    let mut cat = run(store, scan, &["cat-file", "--batch"])?;
    let mut input = cat.0.stdin.take().ok_or(GIT)?;
    let mut output = BufReader::new(cat.0.stdout.take().ok_or(GIT)?);
    for entry in entries.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        scan.step()?;
        let (head, path) = std::str::from_utf8(entry)
            .map_err(|_| GIT)?
            .split_once('\t')
            .ok_or(GIT)?;
        let (mode, object) = head.split_once(" blob ").ok_or(GIT)?;
        if !matches!(mode, "100644" | "100755")
            || !oid(object)
            || path.len() > 2048
            || path.matches('/').count() > 64
            || path
                .split('/')
                .any(|p| matches!(p, "" | "." | ".." | ".git"))
        {
            return Err(GIT);
        }
        writeln!(input, "{object}").map_err(|_| GIT)?;
        let mut header = String::new();
        (&mut output)
            .take(128)
            .read_line(&mut header)
            .map_err(|_| GIT)?;
        let size = header
            .strip_prefix(&format!("{object} blob "))
            .and_then(|s| s.trim().parse::<u64>().ok())
            .ok_or(GIT)?;
        if size > scan::FILE_MAX || size > scan::TOTAL - scan.counts().1 {
            return Err(LIMIT);
        }
        let mut data = vec![0; size as usize + 1];
        output.read_exact(&mut data).map_err(|_| GIT)?;
        if data.pop() != Some(b'\n') {
            return Err(GIT);
        }
        scan.add(path, mode == "100755", &data)?;
    }
    drop(input);
    if !cat.0.wait()?.success() {
        return Err(GIT);
    }
    Ok(())
}

pub fn capture(root: &Root, req: &Request, scan: &mut scan::Scan, dir: &Path) -> Result<Value> {
    let repo = Repository::locate(root, req, dir)?;
    let selector = req.revision.as_deref().unwrap_or("HEAD");
    let revision = repo.revision(selector)?;
    let store = dir.join("objects.tmp");
    fs::create_dir(&store).map_err(|_| STATE)?;
    stage_objects(&repo.common, &store, scan)?;
    tree(&store, &revision, scan)?;
    fs::remove_dir_all(store).map_err(|_| STATE)?;
    let history = if repo.common.exists("shallow")? {
        "shallow"
    } else {
        "full"
    };
    repo.check(root)?;
    if repo.revision(selector)? != revision {
        return Err(GIT);
    }
    if let Some((file, proof)) = repo.binding {
        let mut f = output::new_file(&file).map_err(|_| STATE)?;
        f.write_all(proof.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|_| STATE)?;
    }
    Ok(json!({"source":"commit","history":history,"revision":revision}))
}
