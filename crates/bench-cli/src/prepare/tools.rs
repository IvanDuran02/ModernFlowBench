//! A trusted installation and its short-lived checks. Only sandbox paths
//! and contents enter the record. Host paths never come from a recipe.
pub(crate) mod copies;
use super::{Error, Result};
use modernflowbench_core::suite::prepared::Tool;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
    bytes: u64,
    changed: (i64, i64),
}

pub(super) fn identity(meta: &Metadata) -> Identity {
    Identity {
        device: meta.dev(),
        inode: meta.ino(),
        bytes: meta.len(),
        changed: (meta.ctime(), meta.ctime_nsec()),
    }
}

#[derive(Default)]
pub struct Installation(pub(super) BTreeMap<String, PathBuf>);

/// On Debian `/usr/bin/cc` and `/usr/bin/c++` lead through `/etc/alternatives`,
/// which no sandbox has. Each gets these two links instead, on every system and
/// only to approved files: the link, and where it leads.
pub(crate) fn links(approved: &BTreeMap<String, Tool>) -> Vec<(&'static str, &str)> {
    let compiler = |part: &str| {
        let mut places = approved.keys().map(String::as_str);
        places.find(|place| {
            let name = place.strip_prefix("/usr/bin/");
            name.is_some_and(|name| name.contains(part) && !name.contains('/'))
        })
    };
    let links = [
        ("/etc/alternatives/cc", "gcc"),
        ("/etc/alternatives/c++", "++"),
    ];
    let links = links.map(|(link, part)| Some((link, compiler(part)?)));
    links.into_iter().flatten().collect()
}

/// A new preparation and each new run require a full content check. Within
/// that session only unchanged files may stand in for their hashes.
#[derive(Default)]
pub struct Tools {
    files: BTreeMap<String, (PathBuf, Identity)>,
    pub(super) pins: BTreeMap<String, Tool>,
    /// Nobody removes the copies among these files before the end of this.
    copies: Option<copies::Used>,
}

impl Installation {
    pub(super) fn host(&mut self, path: &str) {
        self.0.insert(path.to_owned(), path.into());
    }

    /// Whether it says where this tool is.
    pub(crate) fn names(&self, place: &str) -> bool {
        self.0.contains_key(place)
    }

    pub(super) fn inspect(self) -> Result<Tools> {
        self.checked(None)
    }

    /// The trial controller supplies the complete list of executable files.
    pub(crate) fn programs<'a>(
        agent: &str,
        paths: impl IntoIterator<Item = (&'a str, &'a Path)>,
    ) -> Result<Tools> {
        let mut installation = Self::default();
        for (name, path) in paths {
            if !path.is_absolute() || path.to_str().is_none() {
                return Err(Error::Tool(name.into()));
            }
            installation.0.insert(name.into(), path.into());
        }
        installation.checked(Some(agent))
    }

    fn checked(self, agent: Option<&str>) -> Result<Tools> {
        let mut tools = Tools::default();
        let mut remaining = 2 << 30;
        for (destination, path) in self.0 {
            let (stamp, pin) = inspect(&path, remaining, agent == Some(&destination))
                .map_err(|_| Error::Tool(destination.clone()))?;
            if agent.is_some() && !pin.executable {
                return Err(Error::Tool(destination));
            }
            remaining -= pin.bytes;
            tools.files.insert(destination.clone(), (path, stamp));
            tools.pins.insert(destination, pin);
        }
        tools.check()?;
        Ok(tools)
    }

    /// Resolve an approved set again, for example from a kept toolchain.
    pub fn verify(self, expected: &BTreeMap<String, Tool>) -> Result<Tools> {
        let tools = self.inspect()?;
        if let Some(path) = expected
            .keys()
            .chain(tools.pins.keys())
            .find(|path| expected.get(*path) != tools.pins.get(*path))
        {
            return Err(Error::Tool(path.clone()));
        }
        Ok(tools)
    }
}

fn inspect(path: &Path, remaining: u64, agent: bool) -> io::Result<(Identity, Tool)> {
    read(path, remaining, agent, &mut io::sink())
}

/// Hash a file. Without `agent`, `copy` gets every byte that was hashed.
fn read(
    path: &Path,
    remaining: u64,
    agent: bool,
    copy: &mut dyn Write,
) -> io::Result<(Identity, Tool)> {
    // Inspect first. Never open a pipe or device as an installed tool.
    let handle = File::from(openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_MAGICLINKS,
    )?);
    let meta = handle.metadata()?;
    let before = identity(&meta);
    if !meta.is_file() || !(1..=remaining).contains(&before.bytes) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let file = File::open(format!("/proc/self/fd/{}", handle.as_raw_fd()))?;
    let mut hash = Sha256::new();
    let mut input = (&file).take(before.bytes + 1);
    let bytes = if agent {
        // Refuse even a marker prefix, including one across two reads.
        const PREFIX: &[u8] = b"mfb-canary-";
        let mut block = vec![0; 64 << 10];
        let (mut kept, mut total) = (0, 0);
        loop {
            let n = input.read(&mut block[kept..])?;
            if n == 0 {
                break total;
            }
            let end = kept + n;
            if block[..end].windows(PREFIX.len()).any(|w| w == PREFIX) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            hash.update(&block[kept..end]);
            total += n as u64;
            kept = end.min(PREFIX.len() - 1);
            block.copy_within(end - kept..end, 0);
        }
    } else {
        let mut block = vec![0; 256 << 10];
        let mut total = 0;
        loop {
            let n = input.read(&mut block)?;
            if n == 0 {
                break total;
            }
            hash.update(&block[..n]);
            copy.write_all(&block[..n])?;
            total += n as u64;
        }
    };
    if bytes != before.bytes || identity(&file.metadata()?) != before {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let sha256 = format!("{:x}", hash.finalize()).try_into().expect("sha256");
    Ok((
        before,
        Tool {
            sha256,
            bytes,
            executable: meta.mode() & 0o111 != 0,
        },
    ))
}

impl Tools {
    pub fn check(&self) -> Result<()> {
        for (name, (path, stamp)) in &self.files {
            if !fs::metadata(path).is_ok_and(|m| identity(&m) == *stamp) {
                return Err(Error::Tool(name.clone()));
            }
        }
        Ok(())
    }

    /// A result only counts with the same tools before and after it.
    pub(crate) fn during<T>(&self, run: impl FnOnce() -> Result<T>) -> Result<T> {
        self.check()?;
        let result = run();
        self.check()?;
        result
    }

    /// Read whatever was written since the last check once more. The same
    /// bytes are still the approved tool, even in a new file.
    pub(crate) fn refresh(&mut self) -> Result<()> {
        for (name, (path, stamp)) in &mut self.files {
            if fs::metadata(&*path).is_ok_and(|m| identity(&m) == *stamp) {
                continue;
            }
            let approved = &self.pins[name];
            match inspect(path, approved.bytes, false) {
                Ok((new, pin)) if pin == *approved => *stamp = new,
                _ => return Err(Error::Tool(name.clone())),
            }
        }
        Ok(())
    }

    pub(crate) fn pins(&self) -> &BTreeMap<String, Tool> {
        &self.pins
    }

    pub(crate) fn mounts(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.files
            .iter()
            .filter(|(name, _)| name.starts_with("/tools/"))
            .map(|(name, (path, _))| (name.as_str(), path.as_path()))
    }
}

#[test]
fn tool_must_fit_in_the_remaining_budget() {
    let dir = crate::broker::tests::Scratch::new();
    let file = dir.0.join("tool");
    fs::write(&file, b"fixture").unwrap();
    assert!(inspect(&file, 7, false).is_ok());
    assert!(inspect(&file, 6, false).is_err());
    fs::write(&file, b"").unwrap();
    assert!(inspect(&file, 7, false).is_err());
}
