//! Registry packages for everything that runs offline. Preparation, workers
//! and the verifier mount the same files at the same places.
use super::super::{Error, Result, Tools, Unusable, linux, tools};
use crate::{
    suite::{Store, TrialFiles},
    supervisor::{self, Capacity},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        File, MAX_BYTES, MAX_FILE, MAX_FILES, Refusal, Sha, Start, Tree,
        prepared::{Limits, Record},
    },
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::Command,
};

const PACKAGES: &str = "/packages";
/// Cargo also reads the settings in every folder above a project. Those of the
/// project itself come first, as with a real registry.
const SETTINGS: &str = "/.cargo";
const CONFIG: &str = r#"[source.crates-io]
replace-with = "prepared"
[source.prepared]
directory = "/packages"
"#;
const HELPER: &str = include_str!("vendor.py");
const UNPACKED: &str = r#"{"v":1}"#;
/// The helper's exit status for archives that are too large together.
const TOTAL: i32 = 3;
/// Its exit statuses for one archive that it does not take. Only these texts
/// reach a person, none from an archive.
const REASONS: [(i32, &str); 7] = [
    (4, "is cut off"),
    (
        5,
        "is damaged or has another format than the archives of cargo package",
    ),
    (6, "has something after its end"),
    (7, "has an entry for a folder, a link or a device"),
    (8, PATH),
    (9, "has a file with unusual permissions"),
    (10, LARGE),
];
const PATH: &str = "has a file path that cannot be used";
const LARGE: &str = "has a file with more than 16 MiB";

/// Until they are checked, the files are only in this process.
const BUFFER: u64 = MAX_BYTES as u64;
/// The most disk space for the files of one project, in whole blocks.
const SPACE: u64 = (MAX_BYTES + MAX_FILES * 4096) as u64;
/// Files and folders. Hardly any archive has more folders than files.
const ENTRIES: u64 = 2 * MAX_FILES as u64;

type Files = BTreeMap<String, File>;

/// Where the files go. A worker can read the path of a mount, so its place must
/// not name anybody.
pub(crate) trait Place<'a>: Copy {
    /// Write these files to a new private folder.
    fn hold(self, files: &Tree) -> Result<Box<dyn Kept + 'a>>;
    /// Delete what ended before and is still there. Fails if it stays.
    fn tidy(self) -> Result<()>;
}

/// Files in their own folder. Dropping this deletes them.
pub(crate) trait Kept {
    /// A folder without any files next to them.
    fn source(&self) -> &Path;
    fn home(&self) -> &Path;
}

impl<'a> Place<'a> for &'a Store {
    fn hold(self, files: &Tree) -> Result<Box<dyn Kept + 'a>> {
        let (source, home) = (Tree::default(), files.clone());
        let copy = self.copy(&Start { source, home });
        Ok(Box::new(copy.map_err(|_| Error::Storage)?))
    }
    fn tidy(self) -> Result<()> {
        Store::tidy(self).map_err(|_| Error::Storage)
    }
}

impl Kept for TrialFiles<'_> {
    fn source(&self) -> &Path {
        self.source()
    }
    fn home(&self) -> &Path {
        self.home()
    }
}

/// Nothing is wrong with a single archive.
fn total() -> Error {
    Error::Limit("packages")
}

fn refused(package: &str, why: &'static str) -> Error {
    let file = format!("{package}.crate");
    Error::Archive(Unusable { file, why })
}

/// The unpacked archives of one preparation, for as long as this exists. A
/// crash leaves them to their place, which deletes them when it is used again.
/// Without registry packages there is nothing, not even an empty folder.
pub(crate) struct Offline<'a> {
    mounts: Vec<(&'static str, PathBuf)>,
    stamps: Vec<(PathBuf, tools::Identity)>,
    /// Files and folders, and the space for their contents.
    entries: u64,
    bytes: u64,
    /// The paths above lead here. Dropping this deletes the files.
    _files: Option<Box<dyn Kept + 'a>>,
}

impl<'a> Offline<'a> {
    /// Unpack the approved archives once, in a sandbox with the limits of the
    /// preparation. The record names the only archives that fit.
    pub fn open(
        place: impl Place<'a>,
        tools: &Tools,
        record: &Record,
        archives: &Tree,
        capacity: Capacity,
    ) -> Result<Self> {
        Self::with(place, record, archives, capacity, |copy| {
            tools.during(|| unpack(tools, record, copy, archives))
        })
    }

    pub(crate) fn with(
        place: impl Place<'a>,
        record: &Record,
        archives: &Tree,
        capacity: Capacity,
        unpack: impl FnOnce(&dyn Kept) -> Result<Files>,
    ) -> Result<Self> {
        let found = (!archives.files().is_empty()).then(|| archives.digest());
        if found != record.recipe.packages_digest.as_deref() {
            return Err(Error::Invalid(Refusal::Mismatch));
        }
        let mut offline = Self {
            mounts: Vec::new(),
            stamps: Vec::new(),
            entries: 0,
            bytes: 0,
            _files: None,
        };
        if found.is_none() {
            return Ok(offline);
        }
        let service = service(record);
        let unpacking = supervisor::Limits {
            ram_bytes: service.ram_bytes + BUFFER,
            scratch_bytes: service.scratch_bytes + size(archives),
            files: service.files + archives.files().len() as u64,
            ..service
        };
        capacity.admit(unpacking).map_err(Error::Capacity)?;
        let packed = place.hold(archives)?;
        let files = unpack(&*packed);
        drop(packed);
        place.tidy()?;
        let tree = arrange(files?, archives)?;
        let mut places = BTreeSet::new();
        for path in tree.files().keys() {
            places.extend(Path::new(path).ancestors());
        }
        (offline.entries, offline.bytes) = (places.len() as u64, size(&tree));
        let later = offline.claim(service);
        capacity.admit(later).map_err(Error::Capacity)?;
        let files = place.hold(&tree)?;
        let home = files.home().canonicalize().map_err(|_| Error::Storage)?;
        for place in places {
            let path = home.join(place);
            let meta = fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
            offline.stamps.push((path, tools::identity(&meta)));
        }
        offline.mounts = [PACKAGES, SETTINGS]
            .map(|place| (place, home.join(&place[1..])))
            .into();
        offline._files = Some(files);
        Ok(offline)
    }

    /// Places in a sandbox and the folders behind them. Mount them read-only.
    pub fn mounts(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.mounts
            .iter()
            .map(|(place, path)| (*place, path.as_path()))
    }

    /// Nobody has a reason to touch these files, so even the same bytes in a
    /// new file are an error. A folder changes with every name in it.
    pub fn check(&self) -> Result<()> {
        for (path, stamp) in &self.stamps {
            if !fs::symlink_metadata(path).is_ok_and(|m| tools::identity(&m) == *stamp) {
                return Err(Error::Tool(PACKAGES.into()));
            }
        }
        Ok(())
    }

    /// Changes with the approved archives, and with the code that turns them
    /// into files. `None` without packages.
    pub fn digest(record: &Record) -> Option<Sha> {
        let archives = record.recipe.packages_digest.as_ref()?;
        let parts = json!([archives, HELPER, include_str!("offline.rs")]);
        Some(digest(&parts).try_into().expect("sha256"))
    }

    /// The most that unpacking these archives takes, together with the files
    /// that stay. How much that is shows only afterwards. `None` without any.
    pub fn demand(record: &Record, archives: &Tree) -> Option<supervisor::Limits> {
        let service = service(record);
        (!archives.files().is_empty()).then(|| supervisor::Limits {
            ram_bytes: service.ram_bytes + BUFFER,
            scratch_bytes: service.scratch_bytes + SPACE,
            files: service.files + ENTRIES,
            ..service
        })
    }

    /// The same for something that runs next to these files afterwards.
    pub fn beside(
        record: &Record,
        archives: &Tree,
        claim: supervisor::Limits,
    ) -> supervisor::Limits {
        let Some(first) = Self::demand(record, archives) else {
            return claim;
        };
        supervisor::Limits {
            cpu_millis: first.cpu_millis.max(claim.cpu_millis),
            ram_bytes: first.ram_bytes.max(claim.ram_bytes),
            processes: first.processes.max(claim.processes),
            scratch_bytes: first.scratch_bytes.max(claim.scratch_bytes + SPACE),
            files: first.files.max(claim.files + ENTRIES),
        }
    }

    /// Add what these files take, because they exist next to every sandbox.
    pub fn claim(&self, mut claim: supervisor::Limits) -> supervisor::Limits {
        claim.scratch_bytes += self.bytes;
        claim.files += self.entries;
        claim
    }
}

/// What the helper gets, without the archives.
fn service(record: &Record) -> supervisor::Limits {
    let limits = &record.limits;
    supervisor::Limits {
        cpu_millis: 10 * limits.cpu_percent,
        ram_bytes: limits.memory_bytes,
        processes: limits.tasks,
        scratch_bytes: limits.scratch_bytes,
        files: 1,
    }
}

/// Disk space for the contents, in the usual blocks.
fn size(tree: &Tree) -> u64 {
    let sizes = tree.files().values().map(|file| file.bytes().len() as u64);
    sizes.map(|size| size.next_multiple_of(4096)).sum()
}

/// The helper sees no project and can only write to its own scratch space.
pub(in crate::prepare) fn configure(
    run: &mut Command,
    tools: &Tools,
    empty: &Path,
    packed: &Path,
    nonce: u128,
    limits: &Limits,
) {
    let packed = [(PACKAGES, packed)];
    let job = linux::Job::Unpack;
    linux::service(run, tools, empty, packed, nonce, limits, job);
    run.args(["/usr/bin/python3", "-I", "-S", "-c", HELPER]);
}

fn unpack(tools: &Tools, record: &Record, copy: &dyn Kept, archives: &Tree) -> Result<Files> {
    let folder = |path: &Path| path.canonicalize().map_err(|_| Error::Storage);
    let (empty, packed) = (folder(copy.source())?, folder(copy.home())?);
    let mut child =
        linux::start(|run, nonce| configure(run, tools, &empty, &packed, nonce, &record.limits))?;
    drop(child.stdin.take());
    let output = BufReader::new(child.stdout.take().expect("pipe"));
    receive(output, archives, || {
        let status = child.wait().map_err(|_| Error::Sandbox)?;
        Ok(status.code())
    })
}

/// Files only count if the helper says that they are complete.
pub(in crate::prepare) fn receive(
    output: impl BufRead,
    archives: &Tree,
    status: impl FnOnce() -> Result<Option<i32>>,
) -> Result<Files> {
    let mut package = None;
    // This closes the pipe, so a helper that sends too much cannot go on.
    let files = read(output, archives, &mut package);
    match (files, status()?, package) {
        (Ok(files), Some(0), _) => Ok(files),
        (Err(error @ (Error::Archive(_) | Error::Limit(_))), ..) => Err(error),
        (_, Some(TOTAL), Some(_)) => Err(total()),
        (_, Some(status), Some(package)) => {
            let reason = REASONS.iter().find(|(code, _)| *code == status);
            let (_, why) = reason.ok_or(Error::Sandbox)?;
            Err(refused(package, why))
        }
        _ => Err(Error::Sandbox),
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Line {
    /// The next archive begins.
    Archive(String),
    /// The path of a file in it, whether it is executable and its size.
    File(String, bool, usize),
}

/// The helper is trusted, but it reads untrusted archives. So nothing it says
/// is used before it is checked here. `package` is the last one that it began.
fn read<'a>(
    mut output: impl BufRead,
    archives: &'a Tree,
    package: &mut Option<&'a str>,
) -> Result<Files> {
    const LONGEST: usize = 16 << 10;
    let failed = |_| Error::Sandbox;
    let mut names = archives.files().keys();
    let (mut files, mut remaining) = (Files::new(), MAX_BYTES);
    loop {
        let mut line = Vec::new();
        let mut header = output.by_ref().take(LONGEST as u64);
        let length = header.read_until(b'\n', &mut line).map_err(failed)?;
        if length == 0 && names.next().is_none() {
            return Ok(files);
        }
        if !line.ends_with(b"\n") {
            return Err(match package {
                // Only a path can be that long.
                Some(package) if length == LONGEST => refused(package, PATH),
                // The helper stopped, which says nothing about the archive.
                _ => Error::Sandbox,
            });
        }
        let (path, exec, bytes) = match serde_json::from_slice(&line) {
            Ok(Line::File(path, exec, bytes)) => (path, exec, bytes),
            other => {
                // Each archive comes once, in this order. After any other line
                // nobody knows which one the helper means.
                let begins =
                    |next: &&String| matches!(&other, Ok(Line::Archive(name)) if name == *next);
                let next = names.next().filter(begins);
                *package = next.and_then(|next| next.strip_suffix(".crate"));
                package.ok_or(Error::Sandbox)?;
                continue;
            }
        };
        let package = package.ok_or(Error::Sandbox)?;
        if bytes > MAX_FILE {
            return Err(refused(package, LARGE));
        }
        if files.len() == MAX_FILES || bytes > remaining {
            return Err(total());
        }
        remaining -= bytes;
        let mut data = Vec::new();
        let mut body = output.by_ref().take(bytes as u64);
        body.read_to_end(&mut data).map_err(failed)?;
        if data.len() != bytes {
            return Err(Error::Sandbox);
        }
        let file = File::new(exec, &data);
        if files.insert(format!("{package}/{path}"), file).is_some() {
            return Err(refused(package, "has two files with the same path"));
        }
    }
}

/// Add what Cargo needs to use the packages: a list of checksums for each, and
/// the settings that lead to them. The tree has the usual limits of a project.
/// Each package also gets the file that Cargo leaves in it after unpacking.
fn arrange(files: Files, archives: &Tree) -> Result<Tree> {
    let mut sums = BTreeMap::new();
    for (name, archive) in archives.files() {
        let package = name.strip_suffix(".crate").ok_or(Error::Sandbox)?;
        sums.insert(package, (archive.digest(), BTreeMap::new()));
    }
    let root = &PACKAGES[1..];
    let mut tree = Files::new();
    for (path, file) in &files {
        let (package, name) = path.split_once('/').ok_or(Error::Sandbox)?;
        let (_, sums) = sums.get_mut(package).ok_or(Error::Sandbox)?;
        sums.insert(name, file.digest());
        tree.insert(format!("{root}/{path}"), file.clone());
    }
    for (package, (archive, files)) in &sums {
        let list = json!({"files": files, "package": archive}).to_string();
        for (name, text) in [(".cargo-checksum.json", &*list), (".cargo-ok", UNPACKED)] {
            let path = format!("{root}/{package}/{name}");
            let file = File::new(false, text.as_bytes());
            if tree.insert(path, file).is_some() {
                return Err(refused(package, PATH));
            }
        }
    }
    let settings = format!("{}/config.toml", &SETTINGS[1..]);
    tree.insert(settings, File::new(false, CONFIG.as_bytes()));
    Tree::new(tree).map_err(|error| match error {
        Refusal::Path(path) => refused(path.split('/').nth(1).unwrap_or_default(), PATH),
        _ => total(),
    })
}
