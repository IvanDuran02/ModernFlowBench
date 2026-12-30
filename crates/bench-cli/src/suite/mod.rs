//! Import folders, private storage and working copies for authored suites.
//! Library only: no command can run a suite or plan yet.
use crate::broker::{
    self,
    storage::{self, DirectoryLock, connect, is_at},
};
use modernflowbench_core::suite::{
    Cases, Environment, Locked, MAX_BLOB, MAX_JSON, Objects, Refusal, Start, Suite, Tree,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use rustix::{
    fs::{
        AtFlags, CWD, Dir, Mode, OFlags, RenameFlags, ResolveFlags, openat, openat2, renameat_with,
        unlinkat,
    },
    io::Errno,
    path::Arg,
};
use std::{
    cell::{OnceCell, RefCell},
    ffi::{CStr, CString, OsStr},
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

const NAME: &str = "suites.sqlite3";
/// Shows that a folder and all files in it belong to a store.
const MARK: &str = "store";
const MARKED: &[u8] = b"ModernFlowBench suite store\n";
/// Working space for trials.
const COPIES: &str = "copies";
/// The name of a new folder in there, until the store can give it its own.
const NEW: &str = "new";
/// Shows that a folder in there belongs to a trial. The trial does not see this
/// file, and it is the last one to be deleted.
const TRIAL: &CStr = c"modernflowbench-trial";
/// How long one deletion may take. Only a program that keeps adding files needs
/// more, or a huge folder on a slow disk. The next attempt continues there.
const MAX_DELETION: Duration = Duration::from_secs(300);
const V1: &str = include_str!("v1.sql");

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Refused(Refusal),
    /// The folder or database is missing, unsafe or damaged.
    Storage,
    /// There is already something at this path. Open it if it is a store.
    Exists,
    /// The database was written by an unsupported version, or changed since.
    Version,
    /// Another process is using this store.
    Busy,
    /// No suite or plan with this digest was saved here.
    Unknown,
    /// Something in this folder cannot be deleted. It may not belong to an old
    /// trial, so nobody should delete it without looking.
    Leftovers(PathBuf),
}
pub type Result<T> = std::result::Result<T, Error>;

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl From<broker::Error> for Error {
    fn from(error: broker::Error) -> Self {
        match error {
            broker::Error::Busy => Self::Busy,
            broker::Error::Version => Self::Version,
            _ => Self::Storage,
        }
    }
}

/// Import `cases.json` and `blobs/<sha256>` from an authored folder. Links and
/// special files are refused, and nothing in the folder is executed.
pub fn import(environment: Environment, folder: &Path) -> Result<Cases> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let root = openat2(CWD, folder, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS);
    let root = root.map_err(io::Error::from)?;
    let manifest = read(&root, "cases.json", MAX_JSON).ok_or(Error::Storage)?;
    let blob = |id: &str| read(&root, &format!("blobs/{id}"), MAX_BLOB);
    Ok(environment.import(&manifest, blob)?)
}

/// Pin a single regular file without opening a device or pipe.
pub(crate) fn regular(root: impl AsFd, path: &str) -> Option<File> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let inside = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    let handle = File::from(openat2(root, path, flags, Mode::empty(), inside).ok()?);
    let meta = handle.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return None;
    }
    Some(handle)
}

/// Read a regular file inside `root`. A longer file ends one byte after `max`,
/// so that the caller notices.
pub(crate) fn read(root: impl AsFd, path: &str, max: usize) -> Option<Vec<u8>> {
    let handle = regular(root, path)?;
    // Reopen the checked inode, so that a FIFO can never take its place.
    let file = File::open(format!("/proc/self/fd/{}", handle.as_raw_fd())).ok()?;
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Frozen suites and locked plans in a private folder with one owner.
pub struct Store {
    dir: PathBuf,
    /// Locked like the store, so that another one never takes it for its own.
    copies: OnceCell<DirectoryLock>,
    /// Trials whose files still exist. Nothing else holds those that ended.
    trials: RefCell<Vec<Rc<Trial>>>,
    lock: DirectoryLock,
}

impl Store {
    /// Create `dir` and set up a store in it. The parent has to exist.
    pub fn create(dir: &Path) -> Result<Self> {
        // This makes a new folder or fails, so nothing in it can be older.
        folder(dir).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => Error::Exists,
            _ => Error::Storage,
        })?;
        match install(dir) {
            Ok(lock) => Self::load(dir, lock),
            Err(error) => {
                for name in [MARK, NAME, "suites.sqlite3-journal"] {
                    let _ = fs::remove_file(dir.join(name));
                }
                let _ = fs::remove_dir(dir);
                Err(error)
            }
        }
    }

    /// Open a store that [`Store::create`] set up. Trial files that a crash
    /// left in it are deleted. If that fails, only [`Store::copy`] is refused.
    /// The folder has to stay where it is while the store is open.
    pub fn open(dir: &Path) -> Result<Self> {
        let lock = storage::lock(dir)?;
        // SQLite can change or delete files next to a database as soon as it
        // looks at it. Find out first whether this folder belongs to a store.
        if read(File::open(lock.path())?, MARK, MARKED.len()).as_deref() != Some(MARKED) {
            return Err(Error::Storage);
        }
        Self::load(dir, lock)
    }

    fn load(dir: &Path, lock: DirectoryLock) -> Result<Self> {
        let store = Self {
            dir: dir.into(),
            copies: OnceCell::new(),
            trials: RefCell::default(),
            lock,
        };
        store.database()?;
        // Saved suites and plans need no working space. `copy` tries again.
        let _ = store.copies();
        Ok(store)
    }

    /// Try again to delete what earlier trials left, and report what remains.
    /// Dropping a trial cannot report a failure, so call this after the last.
    pub fn tidy(&self) -> Result<()> {
        self.stayed()?;
        self.copies().map(drop)
    }
    /// Working space without anything that earlier trials left. Current ones
    /// are not affected.
    fn copies(&self) -> Result<&DirectoryLock> {
        // The first path always leads into this store, the second is for people.
        let (place, shown) = (self.lock.path().join(COPIES), self.dir.join(COPIES));
        if self.copies.get().is_none() {
            match folder(&place) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                made => made?,
            }
            let stuck = || Error::Leftovers(shown.clone());
            let copies = unlock(self.lock.folder(), COPIES).ok().flatten();
            let copies = copies.ok_or_else(stuck)?;
            let _ = self.copies.set(copies);
        }
        let copies = self.copies.get().ok_or(Error::Storage)?;
        let stayed = is_at(copies.folder(), &place);
        stayed.then_some(()).ok_or(Error::Storage)?;
        let mut trials = self.trials.borrow_mut();
        clean(copies, &mut trials, &limit(MAX_DELETION))?;
        Ok(copies)
    }
    /// Another store may be at the old path by now, so nothing works until this
    /// one is opened again.
    fn stayed(&self) -> Result<()> {
        let stayed = is_at(self.lock.folder(), &self.dir);
        stayed.then_some(()).ok_or(Error::Storage)
    }
    /// Every operation opens the database again. An older connection could still
    /// show what was there before someone replaced or restored the file.
    fn database(&self) -> Result<Connection> {
        self.stayed()?;
        Ok(storage::database(&self.dir.join(NAME), V1)?)
    }

    pub fn save_suite(&mut self, suite: &Suite) -> Result<()> {
        self.save("suite", suite.digest(), suite.objects())
    }
    pub fn save_plan(&mut self, plan: &Locked) -> Result<()> {
        self.save("plan", plan.draft().digest(), &plan.objects())
    }
    fn save(&mut self, kind: &str, id: &str, objects: &Objects) -> Result<()> {
        let mut db = self.database()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Existing rows are never replaced. Saving is only complete if they are
        // right, so damage is reported now and not when someone needs the plan.
        {
            let mut insert = tx.prepare("INSERT INTO object VALUES(?,?) ON CONFLICT DO NOTHING")?;
            let mut same = tx.prepare("SELECT 1 FROM object WHERE id=? AND bytes=?")?;
            for (id, bytes) in objects.iter() {
                if insert.execute(params![id, bytes])? == 0 && !same.exists(params![id, bytes])? {
                    return Err(Error::Storage);
                }
            }
        }
        let insert = "INSERT INTO root VALUES(?,?) ON CONFLICT DO NOTHING";
        tx.execute(insert, [id, kind])?;
        if !known(&tx, kind, id)? {
            return Err(Error::Storage);
        }
        Ok(tx.commit()?)
    }

    /// Check only the registration. To verify the stored bytes before use,
    /// reopen the content with [`Self::suite`] or [`Self::plan`].
    pub(crate) fn has_suite(&self, digest: &str) -> Result<bool> {
        known(&self.database()?, "suite", digest)
    }

    /// Rebuild a saved suite. Every byte is checked against `digest`.
    pub fn suite(&self, digest: &str) -> Result<Suite> {
        let db = self.database()?;
        if !known(&db, "suite", digest)? {
            return Err(Error::Unknown);
        }
        Ok(Suite::reopen(digest, |id| object(&db, id))?)
    }
    /// Rebuild a saved plan. Every byte is checked against `digest`.
    pub fn plan(&self, digest: &str) -> Result<Locked> {
        let db = self.database()?;
        if !known(&db, "plan", digest)? {
            return Err(Error::Unknown);
        }
        Ok(Locked::reopen(digest, |id| object(&db, id))?)
    }

    /// Write a separate, writable copy of what an arm starts with. Nothing in
    /// it is shared with the store or with another copy.
    pub fn copy(&self, start: &Start) -> Result<TrialFiles<'_>> {
        self.stayed()?;
        let copies = self.copies()?;
        let trial = Rc::new(Trial::new(copies)?);
        self.trials.borrow_mut().push(trial.clone());
        let path = trial.folder.path();
        // Dropping `copy` on an error deletes whatever was written.
        let copy = TrialFiles {
            trial,
            source: path.join("source"),
            home: path.join("home"),
            store: self,
        };
        write(copy.source(), &start.source)?;
        write(copy.home(), &start.home)?;
        Ok(copy)
    }
}

fn known(db: &Connection, kind: &str, digest: &str) -> Result<bool> {
    let sql = "SELECT 1 FROM root WHERE id=? AND kind=?";
    Ok(db.prepare(sql)?.exists([digest, kind])?)
}
fn object(db: &Connection, id: &str) -> Option<Vec<u8>> {
    let sql = "SELECT bytes FROM object WHERE id=?";
    let row = db.query_row(sql, [id], |r| r.get(0));
    row.optional().ok().flatten()
}

/// Fill a new folder. The mark comes last, so that `open` refuses a folder
/// that a crash left incomplete.
fn install(dir: &Path) -> Result<DirectoryLock> {
    let lock = storage::lock(dir)?;
    let new = |name| {
        let mut options = OpenOptions::new();
        let options = options.write(true).create_new(true).mode(0o600);
        options.open(dir.join(name))
    };
    let database = new(NAME)?;
    connect(&dir.join(NAME))?.execute_batch(V1)?;
    database.sync_all()?;
    let mut mark = new(MARK)?;
    mark.write_all(MARKED)?;
    mark.sync_all()?;
    for folder in dir.ancestors().take(2) {
        File::open(folder)?.sync_all()?;
    }
    Ok(lock)
}

fn folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

/// Delete everything that ended trials left. One that cannot be deleted does not
/// stop the others. This fails and names the first of these, because it can be
/// the one that took all the time.
fn clean(
    copies: &DirectoryLock,
    trials: &mut Vec<Rc<Trial>>,
    in_time: &impl Fn() -> io::Result<()>,
) -> Result<()> {
    // Someone may have moved one into another. That one can only be deleted
    // after the one inside it, so repeat this until nothing changes.
    loop {
        let (before, mut stuck) = (trials.len(), None);
        trials.retain(|trial| {
            if Rc::strong_count(trial) > 1 {
                return true;
            }
            let failed = trial.delete(copies, in_time).err();
            let keep = failed.is_some();
            stuck = stuck.take().or(failed);
            keep
        });
        let failed = recover(copies, trials, in_time).err();
        match stuck.or(failed) {
            None => return Ok(()),
            Some(error) if trials.len() == before || in_time().is_err() => return Err(error),
            Some(_) => (),
        }
    }
}

/// Delete the trials that a crash left. Anything else stays as it is, such as a
/// store that someone moved in here. This fails and names the first of these.
/// It skips the trials in `known`.
fn recover(
    copies: &DirectoryLock,
    known: &[Rc<Trial>],
    in_time: &impl Fn() -> io::Result<()>,
) -> Result<()> {
    let (place, mut stuck) = (real(copies), None);
    for name in names(copies.folder(), in_time)? {
        let Ok(name) = name else {
            // Nobody can tell what else is in there.
            stuck.get_or_insert(place);
            break;
        };
        let path = copies.path().join(OsStr::from_bytes(name.to_bytes()));
        if known.iter().any(|t| is_at(t.folder.folder(), &path)) {
            continue;
        }
        if !discard(copies, &name, in_time) {
            stuck.get_or_insert_with(|| place.join(OsStr::from_bytes(name.to_bytes())));
        }
    }
    stuck.map_or(Ok(()), |stuck| Err(Error::Leftovers(stuck)))
}

/// Delete a folder if it belongs to a trial that ended, or if it is empty. A
/// crash leaves an empty one before a trial has its mark, or after it has lost
/// it again. Returns false for anything else, which stays as it is, and for a
/// trial that cannot be deleted.
fn discard(copies: &DirectoryLock, name: &CStr, in_time: &impl Fn() -> io::Result<()>) -> bool {
    let path = copies.path().join(OsStr::from_bytes(name.to_bytes()));
    let Ok(old) = fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(Some(folder)) = unlock(copies.folder(), name) else {
        return false;
    };
    let mark = folder.path().join(OsStr::from_bytes(TRIAL.to_bytes()));
    if fs::symlink_metadata(mark).is_ok_and(|mark| mark.is_file()) {
        let name = name.to_owned();
        return Trial { name, folder }.delete(copies, in_time).is_ok();
    }
    // This keeps a folder with anything in it.
    let empty = unlinkat(copies.folder(), name, AtFlags::REMOVEDIR).is_ok();
    if !empty {
        // It is reported in any case.
        let _ = folder.folder().set_permissions(old.permissions());
    }
    empty
}

/// Where a folder is now, in a form that people can use.
fn real(folder: &DirectoryLock) -> PathBuf {
    fs::read_link(folder.path()).unwrap_or_default()
}

/// Delete everything in a folder, however a trial left it. A folder may be
/// read-only, or nested so deeply that `fs::remove_dir_all` would run out of
/// stack. Move every nested folder to the top before emptying it. Then paths
/// stay short, nothing recurses and only a few descriptors are open at a time.
/// If someone moved a running trial or a store in here, this fails and leaves it
/// alone. The same goes for a mounted file system. It also fails when the time
/// is over. The mark of a trial stays, so that a crash cannot hide the rest.
fn empty(root: &File, in_time: &impl Fn() -> io::Result<()>) -> io::Result<()> {
    root.set_permissions(Permissions::from_mode(0o700))?;
    let mut next = 0_u64;
    loop {
        let mut done = true;
        for name in names(root, in_time)? {
            let name = name?;
            let folder = unlock(root, &name)?;
            if folder.is_none() && *name == *TRIAL {
                continue;
            }
            done = false;
            let Some(folder) = folder else {
                unlinkat(root, &name, AtFlags::empty())?;
                continue;
            };
            let folder = folder.folder();
            for name in names(folder, in_time)? {
                let name = name?;
                if unlock(folder, &name)?.is_none() {
                    unlinkat(folder, &name, AtFlags::empty())?;
                    continue;
                }
                lift(folder, &name, root, &mut next, in_time)?;
            }
            unlinkat(root, &name, AtFlags::REMOVEDIR)?;
        }
        if done {
            return Ok(());
        }
    }
}

/// Move a nested folder to the top. Its new name is the next free number.
fn lift(
    from: &File,
    name: &CStr,
    root: &File,
    next: &mut u64,
    in_time: &impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    loop {
        in_time()?;
        *next += 1;
        let to = next.to_string();
        // Without this flag, it would replace an empty folder, even the one of
        // a running trial.
        let flags = RenameFlags::NOREPLACE;
        match renameat_with(from, name, root, to, flags) {
            Err(Errno::EXIST) => (),
            result => return Ok(result?),
        }
    }
}

/// Fails as soon as the time is over.
fn limit(time: Duration) -> impl Fn() -> io::Result<()> {
    let end = Instant::now() + time;
    move || {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

fn names(
    folder: &File,
    in_time: &impl Fn() -> io::Result<()>,
) -> io::Result<impl Iterator<Item = io::Result<CString>>> {
    let names = Dir::read_from(folder)?.map(move |entry| {
        in_time()?;
        Ok(entry?.file_name().to_owned())
    });
    Ok(names.filter(|name| !matches!(name, Ok(name) if [c".", c".."].contains(&&**name))))
}

/// Lock a folder and allow its owner to change it. Links are not followed.
/// Returns `None` for anything that is not a folder. Fails for a folder that
/// someone else has locked, and for one that is a store or could be one. These
/// keep their permissions.
fn unlock(at: impl AsFd, name: impl Arg) -> io::Result<Option<DirectoryLock>> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let handle = match openat2(at, name, flags, Mode::empty(), ResolveFlags::NO_XDEV) {
        Err(Errno::NOTDIR | Errno::LOOP) => return Ok(None),
        handle => File::from(handle?),
    };
    let path = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let open = Permissions::from_mode(0o700);
    let old = handle.metadata()?.permissions();
    let restore = || drop(fs::set_permissions(&path, old.clone()));
    let lock = || File::open(&path).and_then(DirectoryLock::new);
    let folder = match lock() {
        // Only a folder that can be opened can be locked.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            fs::set_permissions(&path, open.clone())?;
            lock().inspect_err(|_| restore())?
        }
        folder => folder?,
    };
    folder.folder().set_permissions(open)?;
    if marked(folder.folder()).inspect_err(|_| restore())? {
        restore();
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(Some(folder))
}

/// Whether a folder has the mark of a store. This fails if nobody can tell, and
/// then nothing in the folder may be deleted. A project can use the same name
/// for something else.
fn marked(folder: &File) -> io::Result<bool> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mark = match openat2(folder, MARK, flags, Mode::empty(), ResolveFlags::NO_XDEV) {
        Err(Errno::NOENT) => return Ok(false),
        mark => File::from(mark?),
    };
    let meta = mark.metadata()?;
    if !meta.is_file() || meta.len() != MARKED.len() as u64 {
        return Ok(false);
    }
    Ok(fs::read(format!("/proc/self/fd/{}", mark.as_raw_fd()))? == MARKED)
}

/// Trees go into fresh, private roots before any worker can write there.
/// A checked tree never uses a link as a directory for another entry.
pub(crate) fn write(root: &Path, tree: &Tree) -> io::Result<()> {
    let mut folders = DirBuilder::new();
    folders.mode(0o700).recursive(true).create(root)?;
    for (path, file) in tree.files() {
        let path = root.join(path);
        folders.create(path.parent().unwrap_or(root))?;
        if let Some(target) = file.target() {
            std::os::unix::fs::symlink(target, path)?;
            continue;
        }
        let mode = if file.exec() { 0o700 } else { 0o600 };
        let mut options = OpenOptions::new();
        let mut target = options.write(true).create_new(true).mode(mode).open(path)?;
        target.write_all(file.bytes())?;
    }
    Ok(())
}

/// The folder of one trial. The lock leads to it, whatever has its name, and
/// keeps every store from deleting it.
struct Trial {
    name: CString,
    folder: DirectoryLock,
}

impl Trial {
    /// Make an empty folder with a mark. If this fails halfway, `recover` finds
    /// what is left.
    fn new(copies: &DirectoryLock) -> io::Result<Self> {
        folder(&copies.path().join(NEW))?;
        let folder = unlock(copies.folder(), NEW)?.ok_or(io::ErrorKind::NotADirectory)?;
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        openat(folder.folder(), TRIAL, flags, Mode::RUSR | Mode::WUSR)?;
        // No other folder here can have this number.
        let name = format!("trial-{}", folder.folder().metadata()?.ino());
        let name = CString::new(name)?;
        let (copies, flags) = (copies.folder(), RenameFlags::NOREPLACE);
        renameat_with(copies, NEW, copies, &name, flags)?;
        Ok(Self { name, folder })
    }
    fn path(&self, copies: &Path) -> PathBuf {
        copies.join(OsStr::from_bytes(self.name.to_bytes()))
    }
    fn delete(&self, copies: &DirectoryLock, in_time: &impl Fn() -> io::Result<()>) -> Result<()> {
        // It can be somewhere else by now.
        let stuck = |_| Error::Leftovers(real(&self.folder));
        let folder = self.folder.folder();
        empty(folder, in_time).map_err(stuck)?;
        match unlinkat(folder, TRIAL, AtFlags::empty()) {
            // An earlier attempt got this far.
            Err(Errno::NOENT) => (),
            deleted => deleted.map_err(io::Error::from).map_err(stuck)?,
        }
        // `recover` looks at anything else that is in its place.
        let path = self.path(&copies.path());
        if is_at(folder, &path) {
            let stuck = |_| Error::Leftovers(self.path(&real(copies)));
            fs::remove_dir(path).map_err(stuck)?;
        }
        Ok(())
    }
}

/// Files for one trial. They are deleted when this is dropped.
///
/// Both paths work in this process only. They lead to the files of this trial
/// even if something was renamed and another folder took its place. Resolve
/// them with [`fs::canonicalize`] before another program gets them. Never keep
/// a copy of them for longer than the trial. They can lead to a later one.
pub struct TrialFiles<'a> {
    trial: Rc<Trial>,
    source: PathBuf,
    home: PathBuf,
    // The locks of the store have to outlive its copies.
    store: &'a Store,
}

impl TrialFiles<'_> {
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }
}
impl Drop for TrialFiles<'_> {
    fn drop(&mut self) {
        // `tidy` and the next copy try again, and report it if that fails.
        let copies = self.store.copies.get();
        if copies.is_some_and(|copies| self.trial.delete(copies, &limit(MAX_DELETION)).is_ok()) {
            let mut trials = self.store.trials.borrow_mut();
            trials.retain(|trial| !Rc::ptr_eq(trial, &self.trial));
        }
    }
}

#[cfg(test)]
mod lab;
#[cfg(test)]
pub(crate) mod tests;
