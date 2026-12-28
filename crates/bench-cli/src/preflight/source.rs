//! Resolve each path from a pinned root, never through checkout links.
use super::*;
use rustix::fs::{CWD, Dir, Mode, OFlags, ResolveFlags, openat2};
use std::{fs::Metadata, os::fd::AsRawFd};

pub struct Root {
    pub path: PathBuf,
    fd: File,
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino(), a.ctime(), a.ctime_nsec(), a.len())
        == (b.dev(), b.ino(), b.ctime(), b.ctime_nsec(), b.len())
}

impl Root {
    pub fn open(path: &Path) -> Result<Self> {
        let fd = File::from(openat2(
            CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        let path = fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))?;
        let root = Self { path, fd };
        root.check()?;
        Ok(root)
    }
    pub fn check(&self) -> Result<()> {
        if same(&self.fd.metadata()?, &fs::symlink_metadata(&self.path)?) {
            Ok(())
        } else {
            Err(SCOPE)
        }
    }
    pub fn identity(&self) -> Result<(u64, u64)> {
        let m = self.fd.metadata()?;
        Ok((m.dev(), m.ino()))
    }
    fn handle(&self, path: &str) -> io::Result<File> {
        Ok(File::from(openat2(
            &self.fd,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?))
    }
    pub fn exists(&self, path: &str) -> Result<bool> {
        match self.handle(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            _ => Err(SCOPE),
        }
    }
    pub fn meta(&self, path: &str) -> Result<Metadata> {
        Ok(self.handle(path)?.metadata()?)
    }
    fn reader(&self, path: &str, dir: bool) -> Result<File> {
        let guard = self.handle(path)?;
        let meta = guard.metadata()?;
        if !(if dir {
            meta.is_dir()
        } else {
            meta.is_file() && meta.nlink() == 1
        }) {
            return Err(SCOPE);
        }
        // Reopen the checked inode, never a potentially replaced device/FIFO.
        Ok(File::open(format!("/proc/self/fd/{}", guard.as_raw_fd()))?)
    }
    pub fn copy_object(&self, path: &str, dest: &Path, max: u64) -> Result<u64> {
        if self.meta(path)?.nlink() != 1 {
            return Err(Problem(
                "scope_denied",
                "Hardlinked Git object. Use git clone --no-hardlinks or select --working-tree.",
            ));
        }
        let file = self.reader(path, false)?;
        let before = file.metadata()?;
        if before.len() > max {
            return Err(LIMIT);
        }
        let mut target = output::new_file(dest).map_err(|_| STATE)?;
        let copied = io::copy(&mut file.take(max + 1), &mut target).map_err(|_| STATE)?;
        if copied != before.len() || !same(&before, &self.meta(path)?) {
            return Err(SCOPE);
        }
        Ok(copied)
    }
    pub fn read(&self, path: &str, max: u64) -> Result<Vec<u8>> {
        let mut file = self.reader(path, false)?;
        let before = file.metadata()?;
        if before.len() > max {
            return Err(LIMIT);
        }
        let mut bytes = Vec::new();
        (&mut file).take(max + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != before.len() || !same(&before, &self.meta(path)?) {
            return Err(SCOPE);
        }
        Ok(bytes)
    }
    pub fn text(&self, path: &str, max: u64) -> Result<String> {
        String::from_utf8(self.read(path, max)?).map_err(|_| SCOPE)
    }
    pub fn walk(
        &self,
        base: &str,
        visit: &mut impl FnMut(&str, bool) -> Result<bool>,
    ) -> Result<()> {
        let dir = self.reader(if base.is_empty() { "." } else { base }, true)?;
        let before = dir.metadata()?;
        for e in Dir::read_from(&dir)? {
            let entry = e?;
            let name = entry.file_name().to_str().map_err(|_| SCOPE)?;
            if matches!(name, "." | "..") {
                continue;
            }
            let path = if base.is_empty() {
                name.to_owned()
            } else {
                format!("{base}/{name}")
            };
            if path.len() > 2048 || path.matches('/').count() > 64 {
                return Err(LIMIT);
            }
            let m = match self.handle(&path) {
                Err(e) if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
                    return Err(link_error(&path));
                }
                other => other?.metadata()?,
            };
            if !(m.is_dir() || m.is_file()) {
                return Err(SCOPE);
            }
            if visit(&path, m.is_dir())? && m.is_dir() {
                self.walk(&path, visit)?
            }
        }
        if !same(&before, &dir.metadata()?) {
            return Err(SCOPE);
        }
        Ok(())
    }
}
