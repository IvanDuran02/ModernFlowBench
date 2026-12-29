//! A fetch grant covers one explicit local directory and the complete list
//! of registry archives. Only the trusted controller can attach those files.
use super::{Error, Proposal, Result, cache::Cache, rust};
use crate::{
    broker::{Id, storage::is_at},
    suite,
};
use modernflowbench_core::suite::{File, MAX_BYTES, MAX_FILE, Sha, Tree};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub sha256: Sha,
    pub bytes: u64,
}

impl Package {
    pub(super) fn filename(&self) -> String {
        format!("{}-{}.crate", self.name, self.version)
    }
}

/// A one-use review of metadata only. The contents are read after approval.
pub struct Fetch<'a> {
    pub(super) cache: &'a mut Cache,
    pub(super) proposal: &'a mut Proposal,
    root: fs::File,
    dir: PathBuf,
    packages: Vec<Package>,
}

impl Cache {
    pub fn local<'a>(&'a mut self, proposal: &'a mut Proposal, dir: &Path) -> Result<Fetch<'a>> {
        let mut packages = rust::packages(proposal)?;
        if !dir.is_absolute() {
            return Err(Error::PackageSource);
        }
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = fs::File::from(
            openat2(CWD, dir, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)
                .map_err(|_| Error::PackageSource)?,
        );
        let mut total = 0;
        for package in &mut packages {
            let file = package.filename();
            let bytes = suite::regular(&root, &file)
                .and_then(|f| f.metadata().ok())
                .ok_or_else(|| Error::Package(file.clone()))?
                .len();
            if !(1..=MAX_FILE as u64).contains(&bytes) {
                return Err(Error::Package(file));
            }
            package.bytes = bytes;
            total += bytes;
        }
        self.fits(packages.len(), total)?;
        Ok(Fetch {
            cache: self,
            proposal,
            root,
            dir: dir.to_owned(),
            packages,
        })
    }
}

impl Fetch<'_> {
    #[must_use]
    pub fn review(&self) -> (&Path, &[Package]) {
        (&self.dir, &self.packages)
    }

    #[must_use]
    pub fn digest(&self) -> String {
        Id::bind((
            "local-crates-1",
            self.cache.key(self.proposal),
            self.dir.as_os_str().as_encoded_bytes(),
            &self.packages,
        ))
        .hex()
    }

    pub fn populate(self, confirmed: &str) -> Result<()> {
        if confirmed != self.digest() {
            return Err(Error::Approval);
        }
        let tree = verified(&self.packages, |name, size| {
            let data = suite::read(&self.root, name, size as usize)
                .ok_or_else(|| Error::Package(name.into()))?;
            if data.len() as u64 != size {
                return Err(Error::Package(name.into()));
            }
            Ok(data)
        })?;
        if !is_at(&self.root, &self.dir) {
            return Err(Error::PackageSource);
        }
        self.cache.save(self.proposal, &tree)?;
        self.proposal.attach(tree)
    }
}

/// Recompute each digest from the bytes before accepting a cold or warm copy.
pub(super) fn verified(
    packages: &[Package],
    mut read: impl FnMut(&str, u64) -> Result<Vec<u8>>,
) -> Result<Tree> {
    let mut files = BTreeMap::new();
    let mut remaining = MAX_BYTES;
    for package in packages {
        let name = package.filename();
        let data = read(&name, package.bytes)?;
        if data.is_empty() || data.len() > MAX_FILE || data.len() > remaining {
            return Err(Error::Package(name));
        }
        remaining -= data.len();
        let file = File::new(false, &data);
        if file.digest() != &*package.sha256 {
            return Err(Error::Package(name));
        }
        files.insert(name, file);
    }
    Tree::new(files).map_err(Error::Invalid)
}

impl Proposal {
    pub(super) fn attach(&mut self, packages: Tree) -> Result<()> {
        let mut record = self.record.clone();
        record.recipe.packages_digest =
            Some(packages.digest().to_owned().try_into().expect("sha256"));
        // Adding a digest can take a near-full record over the size limit.
        self.record =
            super::Record::read(&record.bytes(), &record.digest()).map_err(Error::Invalid)?;
        self.start.home = packages;
        Ok(())
    }
}
