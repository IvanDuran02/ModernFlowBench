//! Only the final directory is caller-selected. Reject links in any parent
//! and reserve the output with a single mkdir under the trusted parent.
use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

/// Locate private state. Callers check the path and its ownership before use.
pub fn state_root() -> io::Result<PathBuf> {
    let root = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/state"))
        })
        .ok_or(io::ErrorKind::InvalidInput)?;
    Ok(root.join("modernflowbench"))
}

pub fn prepare(out: Option<PathBuf>, namespace: &str) -> io::Result<PathBuf> {
    let custom = out.is_some();
    let path = match out {
        Some(path) => path,
        None => state_root()?.join(format!("run_{namespace}")),
    };
    let path = if path.is_absolute() {
        path
    } else {
        env::current_dir()?.join(path)
    };
    let mut dir = DirBuilder::new();
    dir.mode(0o700);
    let mut parent = PathBuf::new();
    for part in path
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .components()
    {
        if matches!(part, Component::ParentDir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(meta) if meta.is_dir() => (),
            Err(e) if !custom && e.kind() == io::ErrorKind::NotFound => {
                if let Err(error) = dir.create(&parent) {
                    // Another first run may have created this ancestor.
                    if error.kind() != io::ErrorKind::AlreadyExists
                        || !fs::symlink_metadata(&parent)?.is_dir()
                    {
                        return Err(error);
                    }
                }
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    dir.create(&path)?;
    Ok(path)
}

pub fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub fn export(dir: &Path, name: &str, body: &str) -> io::Result<()> {
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut file = new_file(&tmp)?;
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    fs::rename(tmp, dir.join(name))?;
    File::open(dir)?.sync_all()
}
