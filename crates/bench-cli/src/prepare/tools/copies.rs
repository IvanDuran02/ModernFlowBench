//! Copies of tools that are installed outside `/usr`. A worker can read where
//! each of its files comes from, and a toolchain is often in a home folder.
use super::*;
use crate::broker::storage::{self, DirectoryLock, is_at};
use modernflowbench_core::inventory::digest;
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
/// Other users of this computer can have some of the names.
const FOLDERS: usize = 64;
const PRIVATE: Error = Error::Copies("the folder for copies of tools is not private");
const BUSY: Error = Error::Copies("another program keeps the copies of tools locked");
const NOEXEC: Error = Error::Copies("the disk with the copies of tools permits no programs");
const FULL: Error = Error::Copies("open runs need all the space for copies of tools");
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

    fn copied(
        &self,
        files: &Files<'_>,
        sources: &BTreeMap<String, PathBuf>,
    ) -> Result<(Used, BTreeMap<String, Identity>)> {
        let root = self.root()?;
        // Only one run at a time looks for copies, makes or removes them.
        let turn = self.lock(&root, DirectoryLock::new)?;
        let disk = (self.disk)(turn.folder()).map_err(|_| Error::Storage)?;
        // A sandbox keeps this rule of the disk, and no tool would start.
        if disk.f_flag.contains(StatVfsMountFlags::NOEXEC) {
            return Err(NOEXEC);
        }
        discard(&root.join(NEW))?;
        let names: Vec<_> = files.keys().collect();
        let folder = root.join(digest(&json!(names)));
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
                _lock => self.make(&disk, &root, &folder, &missing, sources)?,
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
            if made.is_err_and(|error| error.kind() != io::ErrorKind::AlreadyExists) {
                return Err(Error::Storage);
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
        disk: &StatVfs,
        root: &Path,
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
        self.room(disk, root, bytes, |path| {
            let name = path.file_name().and_then(|name| name.to_str());
            path.parent() == Some(folder) && name.is_some_and(|name| missing.contains_key(name))
        })?;
        let new = root.join(NEW);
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
    fn room(
        &self,
        disk: &StatVfs,
        root: &Path,
        bytes: u64,
        replaced: impl Fn(&Path) -> bool,
    ) -> Result<()> {
        let mut total = bytes;
        let mut idle = Vec::new();
        for entry in fs::read_dir(root).map_err(storage)? {
            let entry = entry.map_err(storage)?;
            let Ok(files) = fs::read_dir(entry.path()) else {
                continue;
            };
            let mut size = 0;
            for file in files {
                let file = file.map_err(storage)?;
                if !replaced(&file.path()) {
                    size += file.metadata().map_err(storage)?.len();
                }
            }
            total += size;
            // An open run has a lock on its own.
            if let Ok(lock) = File::open(entry.path()).and_then(DirectoryLock::new) {
                let last = lock.folder().metadata().and_then(|meta| meta.modified());
                idle.push((last.map_err(storage)?, size, entry.path(), lock));
            }
        }
        let free = disk.f_bavail.saturating_mul(disk.f_frsize);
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

fn storage(_: io::Error) -> Error {
    Error::Storage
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
    match read(from, approved.bytes, false, &mut file) {
        Ok((_, pin)) if pin == *approved => {}
        // The source is still fine, so it was the disk.
        _ if check(from, approved).is_some() => return Err(Error::Storage),
        _ => return Err(Error::Tool(place.into())),
    }
    mode(to, if approved.executable { 0o555 } else { 0o444 })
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
