//! Registry archives for a build. Cargo.lock names all of them with their
//! checksums. So the digest of a build covers their contents before anybody
//! has read one, and one approval is enough for reading and building.
use super::{Error, Proposal, Result, rust};
use crate::broker::storage::is_at;
use modernflowbench_core::suite::{
    File, MAX_BYTES, MAX_FILE, Sha, Tree,
    prepared::{Record, lock},
};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat, openat2};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub sha256: Sha,
}

impl Package {
    pub(super) fn filename(&self) -> String {
        format!("{}-{}.crate", self.name, self.version)
    }
}

/// An archive that nobody can use, by the name of its file.
#[derive(Debug, PartialEq, Eq)]
pub struct Unusable {
    pub file: String,
    pub why: &'static str,
}

const MISSING: &str = "missing";
const NO_FILE: &str = "not a file";
const LARGE: &str = "larger than 16 MiB";
const UNREADABLE: &str = "cannot be read";
const OTHER: &str = "not the archive that Cargo.lock names";

/// The archives of a build in a folder that a person has named. Nobody has
/// read them yet, only their sizes.
#[derive(Debug)]
pub struct Found {
    root: fs::File,
    dir: PathBuf,
    packages: Vec<Package>,
    bytes: u64,
}

impl Found {
    /// Look for all of them. The folder can hold anything else as well.
    pub fn look(record: &Record, source: &Tree, dir: &Path) -> Result<Self> {
        let packages = rust::packages(record, source)?;
        if !dir.is_absolute() {
            return Err(Error::PackageSource);
        }
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = openat2(CWD, dir, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS);
        let root = fs::File::from(root.map_err(|_| Error::PackageSource)?);
        let sizes = every(&packages, |file, _| Ok(regular(&root, file)?.1))?;
        let bytes = sizes.iter().sum();
        if bytes > MAX_BYTES as u64 {
            return Err(Error::Limit("archives"));
        }
        Ok(Self {
            root,
            dir: dir.to_owned(),
            packages,
            bytes,
        })
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The number of archives and their size together.
    #[must_use]
    pub fn size(&self) -> (usize, u64) {
        (self.packages.len(), self.bytes)
    }

    /// Read each file once, after the approval. Only the bytes that had the
    /// right checksum in memory are in the result.
    pub fn read(self) -> Result<Tree> {
        self.within(MAX_BYTES)
    }

    /// The files can have grown since somebody has looked at their sizes.
    pub(super) fn within(self, mut left: usize) -> Result<Tree> {
        let files = every(&self.packages, |file, package| {
            let data = bytes(&regular(&self.root, file)?.0, left.min(MAX_FILE))?;
            left -= data.len();
            let read = File::new(false, &data);
            match read.digest() == &*package.sha256 {
                true => Ok((file.to_owned(), read)),
                false => Err(OTHER),
            }
        })?;
        if !is_at(&self.root, &self.dir) {
            return Err(Error::PackageSource);
        }
        Tree::new(files.into_iter().collect()).map_err(Error::Invalid)
    }
}

/// The same step for each archive, and everything that is wrong at once.
fn every<T>(
    packages: &[Package],
    mut step: impl FnMut(&str, &Package) -> std::result::Result<T, &'static str>,
) -> Result<Vec<T>> {
    let (mut done, mut unusable) = (Vec::new(), Vec::new());
    for package in packages {
        let file = package.filename();
        match step(&file, package) {
            Ok(value) => done.push(value),
            Err(why) => unusable.push(Unusable { file, why }),
        }
    }
    match unusable.is_empty() {
        true => Ok(done),
        false => Err(Error::Packages(unusable)),
    }
}

/// A file and its size, without opening it. A pipe or a device is none. A link
/// can lead anywhere, because only the checksum of the contents counts.
fn regular(root: &fs::File, name: &str) -> std::result::Result<(fs::File, u64), &'static str> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let handle = openat(root, name, flags, Mode::empty()).map_err(|error| match error {
        rustix::io::Errno::NOENT => MISSING,
        _ => UNREADABLE,
    })?;
    let handle = fs::File::from(handle);
    let meta = handle.metadata().map_err(|_| UNREADABLE)?;
    match meta.len() {
        _ if !meta.is_file() => Err(NO_FILE),
        size if size > MAX_FILE as u64 => Err(LARGE),
        size => Ok((handle, size)),
    }
}

/// Read the file behind this handle, which nothing can replace.
fn bytes(handle: &fs::File, limit: usize) -> std::result::Result<Vec<u8>, &'static str> {
    let file = fs::File::open(format!("/proc/self/fd/{}", handle.as_raw_fd()));
    let mut data = Vec::new();
    file.and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut data))
        .map_err(|_| UNREADABLE)?;
    match data.len() > limit {
        true => Err(LARGE),
        false => Ok(data),
    }
}

impl Proposal {
    /// Let the digest of this build cover the archives that Cargo.lock names.
    /// Their contents follow with [`Proposal::supply`].
    pub(super) fn expect(&mut self) -> Result<()> {
        let locked = self.record.lock(&self.start.source);
        let locked = locked
            .and_then(lock::packages)
            .map_err(Error::Unsupported)?;
        if locked.is_empty() {
            return Ok(());
        }
        let mut record = self.record.clone();
        record.recipe.packages_digest = Some(lock::digest(&locked));
        // Adding a digest can take a near-full record over the size limit.
        self.record =
            super::Record::read(&record.bytes(), &record.digest()).map_err(Error::Invalid)?;
        Ok(())
    }

    /// Exactly the archives that the approval covers.
    pub fn supply(&mut self, archives: Tree) -> Result<()> {
        if Some(archives.digest()) != self.record.recipe.packages_digest.as_deref() {
            return Err(Error::Approval);
        }
        self.start.home = archives;
        Ok(())
    }

    /// The project, for a look at its Cargo.lock.
    #[must_use]
    pub fn source(&self) -> &Tree {
        &self.start.source
    }
}

/// Whether these are the archives of this build.
pub(super) fn complete(record: &Record, files: BTreeMap<String, File>) -> Option<Tree> {
    let tree = Tree::new(files).ok()?;
    (Some(tree.digest()) == record.recipe.packages_digest.as_deref()).then_some(tree)
}
