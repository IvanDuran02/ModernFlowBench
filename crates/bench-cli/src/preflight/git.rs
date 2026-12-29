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

pub const MISSING: Problem = Problem(
    "missing_dependency",
    "Provision executable Git, timeout and prlimit under /usr/bin or select --working-tree.",
);
pub(super) const TOOLS: [&str; 3] = ["/usr/bin/git", "/usr/bin/timeout", "/usr/bin/prlimit"];
pub fn dependencies() -> Result<()> {
    check_tools(&TOOLS)
}
fn check_tools(paths: &[&str]) -> Result<()> {
    for path in paths {
        let meta = fs::metadata(path).map_err(|_| MISSING)?;
        if !meta.is_file() || meta.mode() & 0o111 == 0 {
            return Err(MISSING);
        }
    }
    Ok(())
}

pub struct Repository {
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
    pub fn locate(root: &Root, req: &Request, state: &Path) -> Result<Self> {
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

        let file = state.join(format!("binding_{}", hash(proof.as_bytes())));
        let valid = match fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() => {
                meta.len() == proof.len() as u64 && fs::read(&file)? == proof.as_bytes()
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            _ => return Err(BIND),
        };
        let binding = if valid {
            None
        } else {
            if !req.interactive {
                return Err(BIND);
            }
            writeln!(
                io::stderr(),
                "Trust read-only Git metadata at {:?} for this worktree? [y/N]",
                common.path
            )
            .map_err(|_| BIND)?;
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
        let value = if self.common.exists(&name)? && !self.common.meta(&name)?.is_dir() {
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
        "info/grafts",
    ] {
        if repo.exists(unsupported)? {
            return Err(GIT);
        }
    }
    // Git can leave this directory behind when the last replacement is deleted.
    if repo.exists("refs/replace")? {
        repo.walk("refs/replace", &mut |_, _, _| Err(GIT))?;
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
    repo.walk("objects", &mut |p, _, meta| {
        if meta.is_symlink() {
            return Err(SCOPE);
        }
        let dir = meta.is_dir();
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
                .or_else(|| name.strip_prefix("loose-"))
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
    let mut command = Command::new(TOOLS[1]);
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
            TOOLS[2],
            "--as=536870912",
            "--core=0",
            "--",
            TOOLS[0],
            "-c",
            "core.packedGitWindowSize=16m",
            "-c",
            "core.packedGitLimit=64m",
        ])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = command.spawn().map_err(|_| MISSING)?;
    Ok(Job(child))
}
// Git supplies untrusted, decompressed bytes. Check the Git object identity
// before using even the first commit header or tree entry. SHA-256 remains
// the inventory digest. SHA-1 here is solely for Git format interoperability.
struct Reader {
    input: std::process::ChildStdin,
    output: BufReader<std::process::ChildStdout>,
}
impl Reader {
    fn read(&mut self, id: &str, kind: &str, limit: u64) -> Result<Vec<u8>> {
        if !oid(id) {
            return Err(GIT);
        }
        writeln!(self.input, "{id}").map_err(|_| GIT)?;
        let mut header = String::new();
        (&mut self.output)
            .take(128)
            .read_line(&mut header)
            .map_err(|_| GIT)?;
        let size = header
            .strip_prefix(&format!("{id} {kind} "))
            .and_then(|s| s.trim().parse::<u64>().ok())
            .ok_or(GIT)?;
        if size > limit {
            return Err(if kind == "blob" { scan::CONTENT } else { LIMIT });
        }
        let mut data = vec![0; size as usize + 1];
        self.output.read_exact(&mut data).map_err(|_| GIT)?;
        let mut hash = sha1::Sha1::new();
        hash.update(format!("{kind} {size}\0"));
        if data.pop() != Some(b'\n') {
            return Err(GIT);
        }
        hash.update(&data);
        if format!("{:x}", hash.finalize()) != id {
            return Err(GIT);
        }
        Ok(data)
    }

    fn snapshot(&mut self, id: &str, scan: &mut scan::Scan) -> Result<()> {
        let commit = self.read(id, "commit", scan::FILE_MAX)?;
        let root = commit
            .split(|b| *b == b'\n')
            .next()
            .and_then(|s| s.strip_prefix(b"tree "))
            .ok_or(GIT)?;
        let root = std::str::from_utf8(root).map_err(|_| GIT)?;
        let mut pending = vec![(String::new(), root.to_owned())];
        let mut left = 24 << 20;
        while let Some((base, tree)) = pending.pop() {
            scan.remaining()?;
            let data = self.read(&tree, "tree", left)?;
            left -= data.len() as u64;
            let mut entries = data.as_slice();
            let mut names = std::collections::BTreeSet::new();
            while !entries.is_empty() {
                scan.step()?;
                // Binary tree record: octal mode, space, name, NUL, 20-byte object ID.
                let end = entries.iter().position(|b| *b == 0).ok_or(GIT)?;
                let (mode, name) = std::str::from_utf8(&entries[..end])
                    .map_err(|_| GIT)?
                    .split_once(' ')
                    .ok_or(GIT)?;
                if matches!(name, "" | "." | ".." | ".git")
                    || name.contains('/')
                    || !names.insert(name)
                {
                    return Err(GIT);
                }
                let path = format!("{base}{name}");
                scan.account_path(&path, matches!(mode, "40000" | "040000"))?;
                let raw = entries.get(end + 1..end + 21).ok_or(GIT)?;
                let object = raw.iter().fold(String::with_capacity(40), |mut s, b| {
                    use std::fmt::Write;
                    write!(&mut s, "{b:02x}").expect("writing to String");
                    s
                });
                entries = &entries[end + 21..];
                match mode {
                    "40000" | "040000" => pending.push((format!("{path}/"), object)),
                    "100644" | "100664" | "100755" => {
                        let max = scan::FILE_MAX.min(scan.available_bytes());
                        let blob = self.read(&object, "blob", max)?;
                        scan.add(&path, mode == "100755", &blob)?;
                    }
                    "120000" => {
                        let max = (links::MAX_TARGET as u64).min(scan.available_bytes());
                        let blob = self.read(&object, "blob", max)?;
                        scan.add_link(&path, &blob)?;
                    }
                    "160000" => {
                        return Err(Problem(
                            "unsupported",
                            "Submodule in selected commit. Choose a root without submodules.",
                        ));
                    }
                    _ => return Err(GIT),
                }
            }
        }
        Ok(())
    }
}

fn tree(store: &Path, id: &str, scan: &mut scan::Scan) -> Result<()> {
    let mut cat = run(store, scan, &["cat-file", "--batch"])?;
    let mut reader = Reader {
        input: cat.0.stdin.take().ok_or(GIT)?,
        output: BufReader::new(cat.0.stdout.take().ok_or(GIT)?),
    };
    let result = reader.snapshot(id, scan);
    drop(reader);
    if result.is_err() {
        // A failed launch may surface as a broken pipe or an empty header.
        // Only wait for the wrapper when the reader reached a protocol error.
        if !matches!(result, Err(Problem("invalid_artifact", _))) {
            return result;
        }
    }
    let status = cat.0.wait()?;
    scan.remaining()?;
    wrapper_status(status.code())?;
    result
}

fn wrapper_status(code: Option<i32>) -> Result<()> {
    match code {
        Some(125..=127) => Err(MISSING),
        Some(0) => Ok(()),
        _ => Err(GIT),
    }
}

pub fn capture(
    repo: Repository,
    root: &Root,
    req: &Request,
    scan: &mut scan::Scan,
    dir: &Path,
) -> Result<Value> {
    let selector = req.revision.as_deref().unwrap_or("HEAD");
    let revision = repo.revision(selector)?.to_ascii_lowercase();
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
    if !repo.revision(selector)?.eq_ignore_ascii_case(&revision) {
        return Err(GIT);
    }
    if let Some((file, proof)) = repo.binding {
        let tmp = dir.join("binding.tmp");
        let mut f = output::new_file(&tmp).map_err(|_| STATE)?;
        f.write_all(proof.as_bytes())
            .and_then(|_| f.sync_all())
            .and_then(|_| fs::rename(tmp, file))
            .map_err(|_| STATE)?;
    }
    Ok(json!({"source":"commit","history":history,"revision":revision}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrapper_failures_are_not_corrupt_repositories() {
        for code in 125..=127 {
            assert!(matches!(
                wrapper_status(Some(code)),
                Err(Problem("missing_dependency", _))
            ));
        }
        assert!(matches!(
            wrapper_status(Some(128)),
            Err(Problem("invalid_artifact", _))
        ));
        assert!(wrapper_status(Some(0)).is_ok());
    }
    #[test]
    fn missing_tools_are_dependencies() {
        for index in 0..TOOLS.len() {
            let mut paths = TOOLS;
            paths[index] = "/nonexistent/bench-tool";
            assert!(matches!(
                check_tools(&paths),
                Err(Problem("missing_dependency", _))
            ));
        }
    }
}
