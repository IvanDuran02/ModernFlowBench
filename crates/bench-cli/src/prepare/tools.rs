//! A trusted installation and its short-lived checks. Only sandbox paths
//! and contents enter the record. Host paths never come from a recipe.
use super::{Error, Result};
use modernflowbench_core::suite::prepared::Tool;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    bytes: u64,
    changed: (i64, i64),
}

fn identity(meta: &Metadata) -> Identity {
    Identity {
        device: meta.dev(),
        inode: meta.ino(),
        bytes: meta.len(),
        changed: (meta.ctime(), meta.ctime_nsec()),
    }
}

#[derive(Default)]
pub struct Installation(pub(super) BTreeMap<String, PathBuf>);

/// A new preparation and each new run require a full content check. Within
/// that session only unchanged files may stand in for their hashes.
pub struct Tools {
    files: BTreeMap<String, (PathBuf, Identity)>,
    pub(super) pins: BTreeMap<String, Tool>,
}

impl Installation {
    pub(super) fn host(&mut self, path: &str) {
        self.0.insert(path.to_owned(), path.into());
    }

    pub(super) fn inspect(self) -> Result<Tools> {
        let mut tools = Tools {
            files: BTreeMap::new(),
            pins: BTreeMap::new(),
        };
        let mut remaining = 2 << 30;
        for (destination, path) in self.0 {
            let (stamp, pin) =
                inspect(&path, remaining).map_err(|_| Error::Tool(destination.clone()))?;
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

fn inspect(path: &Path, remaining: u64) -> io::Result<(Identity, Tool)> {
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
    let bytes = io::copy(&mut (&file).take(before.bytes + 1), &mut hash)?;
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

    pub(super) fn mounts(&self) -> impl Iterator<Item = (&str, &Path)> {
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
    assert!(inspect(&file, 7).is_ok());
    assert!(inspect(&file, 6).is_err());
    fs::write(&file, b"").unwrap();
    assert!(inspect(&file, 7).is_err());
}
