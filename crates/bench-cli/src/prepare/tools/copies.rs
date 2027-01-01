//! Copies of tools that are installed outside `/usr`, and the registry packages
//! of open runs. A worker can read where each of its files comes from, and a
//! toolchain or suite is often in a home folder.
use super::*;
use crate::{
    broker::storage::{self, DirectoryLock, is_at},
    prepare::rust::offline::{Kept, Place},
    suite,
};
use modernflowbench_core::{inventory::digest, suite::Tree};
use rustix::fs::{StatVfs, StatVfsMountFlags, fstatvfs};
use serde_json::json;
use std::{
    fs::{DirBuilder, OpenOptions, Permissions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    thread::sleep,
    time::{Duration, Instant, SystemTime},
};

const MOUNTED: &str = "/tools/";
const SYSTEM: &str = "/usr";
/// Everything is made here first. Whoever has the lock of all copies owns it.
const NEW: &str = "new";
/// The files of one open run, with a number. Nobody uses them after its end.
const OWN: &str = "packages-";
/// Other users of this computer can have some of the names.
const FOLDERS: usize = 64;
const PRIVATE: Error = Error::Copies("the folder for copies of tools is not private");
const BUSY: Error = Error::Copies("another program keeps the copies of tools locked");
const NOEXEC: Error = Error::Copies("the disk with the copies of tools permits no programs");
const FULL: Error = Error::Copies("open runs need all the space for copies of tools and packages");
const DAMAGED: Error = Error::Copies("the copies of tools change while they are made");

pub(crate) struct Copies {
    /// A folder that says nothing about the user.
    pub base: PathBuf,
    pub name: &'static str,
    /// All copies together, in bytes.
    pub limit: u64,
    /// What stays free on that disk, as during a build.
    pub reserve: u64,
    pub disk: fn(&File) -> rustix::io::Result<StatVfs>,
    /// The user that a folder belongs to.
    pub owner: fn(&Metadata) -> u32,
    pub wait: Duration,
}

impl Default for Copies {
    fn default() -> Self {
        #[cfg(not(test))]
        let base = "/var/tmp".into();
        #[cfg(test)]
        let base = std::env::temp_dir();
        Self {
            base,
            name: "modernflowbench",
            limit: 2 << 30,
            reserve: 2 << 30,
            disk: |folder| fstatvfs(folder),
            owner: Metadata::uid,
            wait: Duration::from_secs(60),
        }
    }
}

/// The folder of one list of files. The lock also keeps `systemd-tmpfiles`
/// away, which deletes old files in `/var/tmp`.
pub(super) struct Used {
    folder: PathBuf,
    _lock: DirectoryLock,
}

/// Only one run at a time looks for copies, makes or removes them.
struct Turn {
    root: PathBuf,
    disk: StatVfs,
    _lock: DirectoryLock,
}

/// Files that belong to one open run alone.
struct Own {
    folder: PathBuf,
    source: PathBuf,
    home: PathBuf,
    _lock: DirectoryLock,
}

impl Kept for Own {
    fn source(&self) -> &Path {
        &self.source
    }
    fn home(&self) -> &Path {
        &self.home
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        // The next turn tries again, and reports it if that fails.
        let _ = discard(&self.folder);
    }
}

impl Place<'static> for &Copies {
    fn hold(self, files: &Tree) -> Result<Box<dyn Kept>> {
        let turn = self.turn()?;
        // Whole blocks, as every small file takes one.
        let sizes = files.files().values().map(|file| file.bytes().len() as u64);
        let bytes = sizes.map(|size| size.next_multiple_of(4096)).sum();
        self.room(&turn, bytes, |_| false)?;
        // The turn has removed all that nobody uses.
        let free = (1..).map(|n| turn.root.join(format!("{OWN}{n}")));
        let folder = free
            .into_iter()
            .find(|folder| fs::symlink_metadata(folder).is_err())
            .expect("a free number");
        DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .map_err(storage)?;
        let own = Own {
            source: folder.join("source"),
            home: folder.join("home"),
            _lock: self.lock(&folder, DirectoryLock::new)?,
            folder,
        };
        suite::write(&own.source, &Tree::default()).map_err(storage)?;
        suite::write(&own.home, files).map_err(storage)?;
        Ok(Box::new(own))
    }
    fn tidy(self) -> Result<()> {
        self.turn().map(drop)
    }
}

/// The name of a copy, its contents and one place that needs it.
type Files<'a> = BTreeMap<String, (&'a Tool, &'a String)>;

impl Tools {
    /// Whether no mounted file tells a worker anything about its user.
    pub(crate) fn neutral(&self) -> bool {
        self.mounts().all(|(_, path)| {
            let copied = self.copies.as_ref();
            let known = path.starts_with(SYSTEM)
                || copied.is_some_and(|used| path.parent() == Some(&used.folder));
            known && path.canonicalize().is_ok_and(|real| real == path)
        })
    }
}

impl Copies {
    /// The approved tools, checked by content. Files outside `/usr` lead to
    /// copies. The installation is only read for what is missing there.
    pub(crate) fn supply(
        &self,
        approved: &BTreeMap<String, Tool>,
        installation: &Installation,
    ) -> Result<Tools> {
        let sources = &installation.0;
        if let (true, Some(place)) = (approved.is_empty(), sources.keys().next()) {
            return Err(Error::Tool(place.clone()));
        }
        let real = |place: &String| sources.get(place)?.canonicalize().ok();
        let mounted = |place: &&String| place.starts_with(MOUNTED);
        let direct = approved
            .keys()
            .filter(mounted)
            .all(|place| real(place).is_some_and(|path| path.starts_with(SYSTEM)));
        let mut tools = Tools::default();
        let mut files = Files::new();
        for (place, pin) in approved {
            let path = if !mounted(&place) {
                // Such a place is also the path on this computer.
                sources.get(place).unwrap_or(&place.into()).clone()
            } else if direct {
                real(place).ok_or_else(|| Error::Tool(place.clone()))?
            } else {
                files.insert(name(pin), (pin, place));
                continue;
            };
            let stamp = check(&path, pin).ok_or_else(|| Error::Tool(place.clone()))?;
            tools.files.insert(place.clone(), (path, stamp));
        }
        if !files.is_empty() {
            let (used, stamps) = self.copied(&files, sources)?;
            for (place, pin) in approved.iter().filter(|(place, _)| mounted(place)) {
                let name = name(pin);
                let file = (used.folder.join(&name), stamps[&name]);
                tools.files.insert(place.clone(), file);
            }
            tools.copies = Some(used);
        }
        tools.pins = approved.clone();
        Ok(tools)
    }

    /// The same for files that somebody has just inspected.
    pub(crate) fn keep(&self, tools: &Tools) -> Result<Tools> {
        let files = tools.files.iter();
        let files = files.map(|(place, (path, _))| (place.clone(), path.clone()));
        self.supply(&tools.pins, &Installation(files.collect()))
    }

    /// Leads to the disk with the copies.
    pub(crate) fn folder(&self) -> Result<File> {
        File::open(self.root()?).map_err(storage)
    }

    /// Wait for the turn, and remove what a crash has left.
    fn turn(&self) -> Result<Turn> {
        let root = self.root()?;
        let lock = self.lock(&root, DirectoryLock::new)?;
        let disk = (self.disk)(lock.folder()).map_err(|_| Error::Storage)?;
        // A sandbox keeps this rule of the disk, and no tool would start.
        if disk.f_flag.contains(StatVfsMountFlags::NOEXEC) {
            return Err(NOEXEC);
        }
        discard(&root.join(NEW))?;
        for entry in fs::read_dir(&root).map_err(storage)? {
            let entry = entry.map_err(storage)?;
            let own = entry.file_name().to_string_lossy().starts_with(OWN);
            // An open run has a lock on its own.
            if own && let Ok(_lock) = File::open(entry.path()).and_then(DirectoryLock::new) {
                discard(&entry.path())?;
            }
        }
        let _lock = lock;
        Ok(Turn { root, disk, _lock })
    }

    fn copied(
        &self,
        files: &Files<'_>,
        sources: &BTreeMap<String, PathBuf>,
    ) -> Result<(Used, BTreeMap<String, Identity>)> {
        let turn = self.turn()?;
        let names: Vec<_> = files.keys().collect();
        let folder = turn.root.join(digest(&json!(names)));
        for repaired in [false, true] {
            let lock = match fs::symlink_metadata(&folder) {
                Ok(_) => Some(self.lock(&folder, DirectoryLock::shared)?),
                Err(_) => None,
            };
            let mut stamps = BTreeMap::new();
            let mut missing = Files::new();
            for (name, file) in files {
                let path = folder.join(name);
                // A link could lead back to where the original is.
                let own = fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
                match check(&path, file.0).filter(|_| own) {
                    Some(stamp) => drop(stamps.insert(name.clone(), stamp)),
                    None => drop(missing.insert(name.clone(), *file)),
                }
            }
            match lock {
                Some(lock) if missing.is_empty() => {
                    // The ones unused for longest go first.
                    let used = lock.folder().set_modified(SystemTime::now());
                    used.map_err(storage)?;
                    mode(&folder, 0o555)?;
                    let _lock = lock;
                    return Ok((Used { folder, _lock }, stamps));
                }
                _ if repaired => break,
                // Nobody may remove what is left of it meanwhile.
                _lock => self.make(&turn, &folder, &missing, sources)?,
            }
        }
        Err(DAMAGED)
    }

    /// The first folder that belongs to this user. Its name has no user number,
    /// because every worker can read it.
    fn root(&self) -> Result<PathBuf> {
        for n in 1..=FOLDERS {
            let root = self.base.join(format!("{}-{n}", self.name));
            let made = DirBuilder::new().mode(0o700).create(&root);
            if let Err(error) = made
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(storage(error));
            }
            let folder = fs::symlink_metadata(&root).map_err(storage)?;
            if (self.owner)(&folder) == rustix::process::geteuid().as_raw() {
                storage::protected(&root).map_err(|_| PRIVATE)?;
                return Ok(root);
            }
        }
        Err(PRIVATE)
    }

    /// Waits for a short check or copy of somebody else.
    fn lock(
        &self,
        folder: &Path,
        take: fn(File) -> io::Result<DirectoryLock>,
    ) -> Result<DirectoryLock> {
        let end = Instant::now() + self.wait;
        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW;
        loop {
            let mut options = OpenOptions::new();
            options.read(true).custom_flags(flags.bits() as i32);
            match take(options.open(folder).map_err(|_| PRIVATE)?) {
                Ok(lock) if is_at(lock.folder(), folder) => return Ok(lock),
                Err(error) if error.kind() != io::ErrorKind::WouldBlock => {
                    return Err(Error::Storage);
                }
                _ if Instant::now() >= end => return Err(BUSY),
                _ => sleep(Duration::from_millis(20)),
            }
        }
    }

    /// Fill in what is missing. Each file and each new folder appears complete.
    fn make(
        &self,
        turn: &Turn,
        folder: &Path,
        missing: &Files<'_>,
        sources: &BTreeMap<String, PathBuf>,
    ) -> Result<()> {
        let source = |place: &String| {
            let source = sources.get(place);
            source.ok_or_else(|| Error::Tool(place.clone()))
        };
        // Look at all of them before anything is written or removed.
        for (pin, place) in missing.values() {
            check(source(place)?, pin).ok_or_else(|| Error::Tool((*place).clone()))?;
        }
        let bytes = missing.values().map(|(pin, _)| pin.bytes).sum();
        self.room(turn, bytes, |path| {
            let name = path.file_name().and_then(|name| name.to_str());
            path.parent() == Some(folder) && name.is_some_and(|name| missing.contains_key(name))
        })?;
        let new = turn.root.join(NEW);
        let made = (|| {
            DirBuilder::new()
                .mode(0o700)
                .create(&new)
                .map_err(storage)?;
            for (name, (pin, place)) in missing {
                copy(source(place)?, &new.join(name), pin, place)?;
            }
            if folder.exists() {
                mode(folder, 0o700)?;
                for name in missing.keys() {
                    fs::rename(new.join(name), folder.join(name)).map_err(storage)?;
                }
                return Ok(());
            }
            fs::rename(&new, folder).map_err(storage)
        })();
        made.and(discard(&new))
    }

    /// Remove the copies unused for longest until this many bytes fit. The
    /// files they replace stay until then, but do not count toward the limit.
    fn room(&self, turn: &Turn, bytes: u64, replaced: impl Fn(&Path) -> bool) -> Result<()> {
        let mut total = bytes;
        let mut idle = Vec::new();
        for entry in fs::read_dir(&turn.root).map_err(storage)? {
            let entry = entry.map_err(storage)?;
            if !entry.file_type().map_err(storage)?.is_dir() {
                continue;
            }
            let size = size(&entry.path(), &replaced)?;
            total += size;
            // An open run has a lock on its own.
            if let Ok(lock) = File::open(entry.path()).and_then(DirectoryLock::new) {
                let last = lock.folder().metadata().and_then(|meta| meta.modified());
                idle.push((last.map_err(storage)?, size, entry.path(), lock));
            }
        }
        let free = turn.disk.f_bavail.saturating_mul(turn.disk.f_frsize);
        let over = total.saturating_sub(self.limit);
        let short = (bytes + self.reserve).saturating_sub(free);
        let unused: u64 = idle.iter().map(|(_, size, ..)| size).sum();
        if over > unused {
            return Err(FULL);
        }
        if short > unused {
            return Err(Error::Space(short - unused));
        }
        idle.sort_by_key(|(last, ..)| *last);
        let mut needed = over.max(short);
        for (_, size, path, _lock) in idle {
            if needed == 0 {
                break;
            }
            discard(&path)?;
            needed = needed.saturating_sub(size);
        }
        Ok(())
    }
}

/// Everything below a folder. Its owner may delete it meanwhile.
fn size(folder: &Path, skipped: &impl Fn(&Path) -> bool) -> Result<u64> {
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let files = match fs::read_dir(folder) {
        Err(error) if gone(&error) => return Ok(0),
        files => files.map_err(storage)?,
    };
    let mut total = 0;
    for file in files {
        let path = file.map_err(storage)?.path();
        total += match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => size(&path, skipped)?,
            Ok(meta) if !skipped(&path) => meta.len(),
            Err(error) if !gone(&error) => return Err(storage(error)),
            _ => 0,
        };
    }
    Ok(total)
}

/// Something else can use up the space after the look at it.
fn storage(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Error::Space(0),
        _ => Error::Storage,
    }
}

/// The same contents need one copy, however many places they have.
fn name(pin: &Tool) -> String {
    let kind = if pin.executable { "x" } else { "" };
    format!("{}{kind}", &*pin.sha256)
}

fn check(path: &Path, approved: &Tool) -> Option<Identity> {
    let (stamp, pin) = inspect(path, approved.bytes, false).ok()?;
    (pin == *approved).then_some(stamp)
}

fn copy(from: &Path, to: &Path, approved: &Tool, place: &str) -> Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)
        .map_err(storage)?;
    let read = read(from, approved.bytes, false, &mut file);
    copied(read, place, approved, || check(from, approved).is_some())?;
    mode(to, if approved.executable { 0o555 } else { 0o444 })
}

/// Whether a copy is complete, or what was in the way.
fn copied(
    read: io::Result<(Identity, Tool)>,
    place: &str,
    approved: &Tool,
    fine: impl FnOnce() -> bool,
) -> Result<()> {
    match read {
        Ok((_, pin)) if pin == *approved => Ok(()),
        // The source is still fine, so it was the disk.
        Err(error) if fine() => Err(storage(error)),
        _ => Err(Error::Tool(place.into())),
    }
}

fn mode(path: &Path, mode: u32) -> Result<()> {
    fs::set_permissions(path, Permissions::from_mode(mode)).map_err(storage)
}

/// Copies are read-only for their owner as well.
fn discard(folder: &Path) -> Result<()> {
    match fs::symlink_metadata(folder) {
        Err(_) => return Ok(()),
        Ok(meta) if meta.is_dir() => mode(folder, 0o700)?,
        Ok(_) => return fs::remove_file(folder).map_err(storage),
    }
    fs::remove_dir_all(folder).map_err(storage)
}

#[cfg(test)]
mod tests;
