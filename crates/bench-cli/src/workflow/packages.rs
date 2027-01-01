//! The registry packages of a project, from a folder that a person names to a
//! frozen suite. In between they are in a private copy, which may disappear.
use super::prepare::{path, shown};
use crate::{
    broker::Id,
    prepare::{Budget, Cache, Error, Found, Proposal, Recipe, Unusable},
};
use modernflowbench_core::suite::{
    Tree,
    prepared::{LIMITS, Limits, Record, lock},
};
use std::{
    env,
    path::{Path, PathBuf},
    thread::sleep,
    time::Duration,
};

/// Private copies of archives, in a folder of private state.
const COPIES: &str = "packages";
const BUDGET: Budget = Budget {
    bytes: 1 << 30,
    entries: 20_000,
    idle_seconds: 30 * 24 * 60 * 60,
};
/// The tests of a workspace with 58 packages needed 3.1 GiB, together with the
/// files that they made. Nobody has measured the time of a build yet.
const MEMORY: u64 = 4 << 30;

/// Why a project does not get its registry packages. Names are private.
#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    /// Nobody has named a folder, and there is no private copy of these files.
    Unknown(Vec<String>),
    /// A folder was named for a project without registry packages.
    Unneeded,
    /// The folder is not there or cannot be read.
    Folder,
    /// Files that are missing in the folder or not the right ones.
    Unusable(Vec<Unusable>),
    /// The right archive, but nothing here can unpack it.
    Refused(Unusable),
    /// All packages together take more than a suite can hold.
    Large,
    Busy,
    /// The folder with the private copies is unusable, or its disk is full.
    Copies,
}

/// The `bench prepare` that made a build. With the same archives it makes the
/// private copy and the IDs of that build usable again.
#[derive(Debug, PartialEq, Eq)]
pub struct Again {
    pub inventory: String,
    /// `Cargo.toml` and `lib:NAME` or `bin:NAME`. The command always has them,
    /// so nobody has to know whether the project has several.
    pub entry: String,
    pub target: String,
    pub toolchain: Option<PathBuf>,
    pub limits: Limits,
}

impl Again {
    pub(super) fn new(
        inventory: &str,
        recipe: &Recipe,
        toolchain: Option<PathBuf>,
        limits: Limits,
    ) -> Self {
        let file = &*recipe.artifact;
        let file = file.strip_prefix("debug/").unwrap_or(file);
        let library = file.strip_prefix("lib");
        let library = library.and_then(|name| name.strip_suffix(".rlib"));
        Self {
            inventory: inventory.into(),
            entry: match &*recipe.root {
                "" => "Cargo.toml".into(),
                root => format!("{root}/Cargo.toml"),
            },
            target: library.map_or_else(|| format!("bin:{file}"), |name| format!("lib:{name}")),
            toolchain,
            limits,
        }
    }

    /// Names and folders are private, so a log gets only their options. So does
    /// the terminal if it cannot show one as it is.
    #[must_use]
    pub fn command(&self, attended: bool) -> String {
        let word = |text: Option<&str>, place: &str| {
            let word = text.filter(|_| attended).and_then(quoted);
            word.unwrap_or_else(|| place.into())
        };
        let mut command = format!(
            "bench prepare --inventory {} --entry {} --target {}",
            self.inventory,
            word(Some(&self.entry), "FILE"),
            word(Some(&self.target), "KIND:NAME")
        );
        if let Some(folder) = &self.toolchain {
            command.push_str(&format!(" --toolchain {}", word(folder.to_str(), "DIR")));
        }
        command.push_str(" --packages DIR");
        let Limits {
            memory_bytes,
            timeout_seconds,
            ..
        } = self.limits;
        if memory_bytes != LIMITS.memory_bytes {
            command.push_str(&format!(" --memory-mib {}", memory_bytes >> 20));
        }
        if timeout_seconds != LIMITS.timeout_seconds {
            command.push_str(&format!(" --timeout-seconds {timeout_seconds}"));
        }
        command
    }
}

/// This as one word for a shell, or `None` if a terminal cannot show it as it is.
fn quoted(text: &str) -> Option<String> {
    let printed = |c: char| "\"'\\".contains(c) || c.escape_debug().eq([c]);
    text.chars().all(printed).then(|| match shown(text) {
        simple if simple == text => simple,
        _ => format!("'{}'", text.replace('\'', r"'\''")),
    })
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        match error {
            Error::PackageSource => Self::Folder,
            Error::Packages(list) => Self::Unusable(list),
            Error::Limit(_) => Self::Large,
            Error::Busy => Self::Busy,
            _ => Self::Copies,
        }
    }
}

/// Why unpacking stopped, if that is because of the packages.
pub(super) fn refused(error: Error) -> Result<Problem, Error> {
    match error {
        Error::Archive(file) => Ok(Problem::Refused(file)),
        Error::Limit("packages") => Ok(Problem::Large),
        other => Err(other),
    }
}

/// Another command needs the copies only for a moment.
fn patient<T>(mut work: impl FnMut() -> Result<T, Error>) -> Result<T, Problem> {
    for _ in 0..1500 {
        match work() {
            Err(Error::Busy) => sleep(Duration::from_millis(20)),
            other => return Ok(other?),
        }
    }
    Ok(work()?)
}

fn open(state: &Path) -> Result<Cache, Error> {
    let owner = Id::bind(("local-user-1", rustix::process::geteuid().as_raw()));
    Cache::open(&state.join(COPIES), owner, BUDGET)
}

/// Nothing is made here before anybody has agreed to something.
fn existing<T>(
    state: &Path,
    work: impl Fn(&mut Cache) -> Result<Option<T>, Error>,
) -> Result<Option<T>, Problem> {
    match state.join(COPIES).symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => patient(|| work(&mut open(state)?)),
    }
}

/// The archives that one command works with. It reads its private copy only
/// once, so nobody can take them away while a question is open.
#[derive(Default)]
pub(super) struct Held {
    copy: Option<(Tree, u64)>,
    /// When the private copy was stored that is not used.
    other: Option<Option<u64>>,
}

impl Held {
    /// The archives from a validated suite. Nothing else is read then.
    pub fn only(archives: &Tree) -> Self {
        Self {
            copy: Some((archives.clone(), 0)),
            other: None,
        }
    }

    /// Whoever uses these archives compares them with the record.
    fn copy(&mut self, state: &Path, record: &Record) -> Result<Option<(Tree, u64)>, Problem> {
        if self.copy.is_none() {
            self.copy = existing(state, |cache| cache.restore(record))?;
        }
        Ok(self.copy.clone())
    }

    /// For a build that is already prepared. Empty without registry packages.
    pub fn archives(
        &mut self,
        state: &Path,
        record: &Record,
        source: &Tree,
    ) -> Result<Tree, Problem> {
        if digest(record).is_none() {
            return Ok(Tree::default());
        }
        let copy = self.copy(state, record)?;
        copy.map(|(tree, _)| tree)
            .ok_or_else(|| Problem::Unknown(names(record, source)))
    }

    /// For a new build. This reads no file of the named folder.
    pub fn origin(
        &mut self,
        state: &Path,
        proposal: &Proposal,
        folder: Option<&Path>,
    ) -> Result<Option<Origin>, Problem> {
        let (record, source) = (proposal.review(), proposal.source());
        if digest(record).is_none() {
            return match folder {
                Some(_) => Err(Problem::Unneeded),
                None => Ok(None),
            };
        }
        let Some(folder) = folder else {
            let copy = self.copy(state, record)?;
            let (tree, saved) = copy.ok_or_else(|| Problem::Unknown(names(record, source)))?;
            return Ok(Some(Origin::Copy { tree, saved }));
        };
        let other = match self.other {
            Some(other) => other,
            None => existing(state, |cache| cache.saved(record))?,
        };
        self.other = Some(other);
        let found = Found::look(record, source, folder)?;
        Ok(Some(Origin::Folder { found, other }))
    }
}

fn digest(record: &Record) -> Option<&str> {
    record.recipe.packages_digest.as_deref()
}

/// The files that Cargo.lock asks for.
fn names(record: &Record, source: &Tree) -> Vec<String> {
    let locked = record.lock(source).and_then(lock::packages);
    let locked = locked.unwrap_or_default();
    locked.iter().map(lock::Locked::filename).collect()
}

/// Where the archives of a new build come from.
pub(super) enum Origin {
    /// Nobody has read them yet.
    Folder {
        found: Found,
        other: Option<u64>,
    },
    Copy {
        tree: Tree,
        saved: u64,
    },
}

impl Origin {
    /// Give the archives to an approved build. Those from a folder are checked
    /// first. Then they are stored, because later commands need them too.
    pub fn supply(self, state: &Path, proposal: &mut Proposal) -> Result<(), Problem> {
        match self {
            Self::Copy { tree, .. } => Ok(proposal.supply(tree)?),
            Self::Folder { found, .. } => {
                proposal.supply(found.read()?)?;
                patient(|| open(state)?.save(proposal))
            }
        }
    }

    /// The same in one line, for whoever has allowed this build before.
    pub fn told(&self) -> String {
        match self {
            Self::Folder { found, .. } => {
                let packages = counted(found.size().0);
                format!("Copying {packages} from {} …", path(found.dir()))
            }
            Self::Copy { tree, saved } => {
                let packages = counted(tree.files().len());
                format!(
                    "Using {packages} from the private copy of {}.",
                    moment(*saved)
                )
            }
        }
    }

    /// What a person reads before anything is read, stored or built.
    pub fn entry(&self) -> Vec<String> {
        let head = |count: usize, bytes: u64| {
            format!("{}, {} MiB", counted(count), bytes.div_ceil(1 << 20))
        };
        match self {
            Self::Folder { found, other } => {
                let (count, bytes) = found.size();
                let mut lines = vec![
                    format!("{}, from the folder", head(count, bytes)),
                    path(found.dir()),
                    "Nothing is downloaded. Each file has to match its checksum in".into(),
                    "Cargo.lock before it is copied to private state and used. The copy".into(),
                    "is deleted after 30 days without use.".into(),
                ];
                if let Some(saved) = other {
                    let saved = moment(*saved);
                    lines.push(format!("There is a private copy from {saved}, but this"));
                    lines.push("command uses the folder.".into());
                }
                lines
            }
            Self::Copy { tree, saved } => {
                let files = tree.files().values();
                let bytes = files.map(|file| file.bytes().len() as u64).sum();
                vec![
                    format!("{}, from the private", head(tree.files().len(), bytes)),
                    format!(
                        "copy of {}. Each file still has to match its",
                        moment(*saved)
                    ),
                    "checksum in Cargo.lock. Nothing is downloaded, and no other folder is".into(),
                    "read.".into(),
                ]
            }
        }
    }
}

/// Seconds since 1970 as a date for people. It has to look the same before and
/// after a question, so it does not depend on a time zone.
fn moment(seconds: u64) -> String {
    let (mut days, minutes) = (seconds / 86400, seconds / 60 % 1440);
    let mut year = 1970;
    let long = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let length = |year| 365 + u64::from(long(year));
    while days >= length(year) {
        days -= length(year);
        year += 1;
    }
    let february = 28 + u64::from(long(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    let (hour, minute) = (minutes / 60, minutes % 60);
    format!(
        "{year}-{month:02}-{:02} {hour:02}:{minute:02} UTC",
        days + 1
    )
}

fn counted(count: usize) -> String {
    match count {
        1 => "1 registry package".into(),
        many => format!("{many} registry packages"),
    }
}

/// The defaults fit a project without packages. Nobody is told twice, so this
/// is empty once the limits are higher.
pub(super) fn tight(limits: &Limits) -> Vec<String> {
    let mut options = Vec::new();
    if limits.memory_bytes < MEMORY {
        options.push(format!("--memory-mib {}", MEMORY >> 20));
    }
    if limits.timeout_seconds <= LIMITS.timeout_seconds {
        options.push("--timeout-seconds 600".into());
    }
    if options.is_empty() {
        return options;
    }
    vec![
        "This is too little for many projects with registry packages. If the build".into(),
        format!("reaches a limit, try {}.", options.join(" ")),
    ]
}

/// What an agent finds of them.
pub(super) fn lent(archives: &Tree) -> Vec<String> {
    let Some(text) = carried(archives) else {
        return vec![];
    };
    let rest = "An agent has no network, so it cannot add others.";
    vec![text, rest.into()]
}

/// What the project of a suite brings along for its agents or its checks.
pub(super) fn carried(archives: &Tree) -> Option<String> {
    match archives.files().len() {
        0 => None,
        1 => Some("The registry package of the prepared project, read-only.".into()),
        many => Some(format!(
            "The {many} registry packages of the prepared project, read-only."
        )),
    }
}

/// The folder that a command names. The screen shows the real one. One that is
/// not there is refused later.
#[must_use]
pub fn folder(path: &str) -> PathBuf {
    let path = env::current_dir().unwrap_or_default().join(path);
    path.canonicalize().unwrap_or(path)
}

/// What a person can still choose. Every other problem is with that choice.
#[must_use]
pub fn choice(problem: &Problem) -> Option<&'static str> {
    matches!(problem, Problem::Unknown(_)).then_some("packages")
}

/// Exit code, reason and what to do. Without names, so it can go to a log.
#[must_use]
pub fn answer(problem: &Problem) -> (u8, &'static str, &'static str) {
    const CONFIG: &str = "config";
    match problem {
        Problem::Unknown(_) => (
            2,
            CONFIG,
            "This project needs registry packages, and there is no private copy of them for this build. Name a folder with their archives with --packages DIR. Cargo usually keeps them in registry/cache in its own folder. This command has not looked there and downloads nothing.",
        ),
        Problem::Unneeded => (
            2,
            CONFIG,
            "This project has no registry packages. Leave out --packages.",
        ),
        Problem::Folder => (
            2,
            CONFIG,
            "Cannot read the folder given with --packages. Nothing was built.",
        ),
        Problem::Unusable(_) => (
            2,
            CONFIG,
            "Some archives in the folder given with --packages are missing or not the ones that Cargo.lock names. Nothing was stored or built. In a terminal this command names them.",
        ),
        Problem::Refused(_) => (
            2,
            "unsupported",
            "This version cannot unpack one of the registry packages. It takes only archives like those that cargo package writes. Nothing was built. Another version of that package may work. In a terminal this command names it.",
        ),
        Problem::Large => (
            2,
            "unsupported",
            "All registry packages together take more than 96 MiB, packed or unpacked, or have more than 20,000 files. This version cannot prepare such a project.",
        ),
        Problem::Busy => (
            2,
            "busy",
            "Another command is using the private copies of packages. Try again when it finishes.",
        ),
        Problem::Copies => (
            4,
            "internal",
            "Cannot use the folder named packages in private state. It holds private copies of package archives only. Check the free space, or delete it and run bench prepare with --packages DIR again.",
        ),
    }
}

/// The names of a list for the person at the terminal, and not too many. A log
/// gets none.
#[must_use]
pub fn listed(problem: &Problem, attended: bool) -> Vec<String> {
    const LISTED: usize = 20;
    let row = |file: &Unusable| format!("{}   {}", shown(&file.file), file.why);
    let rows: Vec<_> = match problem {
        _ if !attended => vec![],
        Problem::Unknown(files) => files.iter().map(|file| shown(file)).collect(),
        Problem::Unusable(files) => files.iter().map(row).collect(),
        Problem::Refused(file) => vec![row(file)],
        _ => vec![],
    };
    let more = rows.len().saturating_sub(LISTED);
    let mut lines: Vec<_> = rows.into_iter().take(LISTED).collect();
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::tests::Scratch;

    #[test]
    fn a_date_is_the_same_everywhere() {
        for (seconds, expected) in [
            (0, "1970-01-01 00:00 UTC"),
            (951_782_399, "2000-02-28 23:59 UTC"),
            (951_782_400, "2000-02-29 00:00 UTC"),
            (951_868_800, "2000-03-01 00:00 UTC"),
            (1_798_704_300, "2026-12-31 08:05 UTC"),
            (1_798_761_600, "2027-01-01 00:00 UTC"),
            (4_107_542_400, "2100-03-01 00:00 UTC"),
        ] {
            assert_eq!(moment(seconds), expected);
        }
    }

    #[test]
    fn only_low_limits_come_with_advice() {
        let limits = |mib: u64, seconds| Limits {
            memory_bytes: mib << 20,
            timeout_seconds: seconds,
            ..LIMITS
        };
        for (mib, seconds, expected) in [
            (512, 30, Some("--memory-mib 4096 --timeout-seconds 600.")),
            (4095, 31, Some("--memory-mib 4096.")),
            (4096, 30, Some("--timeout-seconds 600.")),
            (4096, 31, None),
        ] {
            let expected = expected.map(|text| format!("reaches a limit, try {text}"));
            let options = tight(&limits(mib, seconds)).pop();
            assert_eq!(options, expected, "{mib} {seconds}");
        }
    }

    #[test]
    fn each_refusal_leads_to_its_own_advice() {
        let list = || {
            let (file, why) = ("rate-1.0.0.crate".into(), "missing");
            vec![Unusable { file, why }]
        };
        for (error, problem) in [
            (Error::PackageSource, Problem::Folder),
            (Error::Packages(list()), Problem::Unusable(list())),
            (Error::Limit("archives"), Problem::Large),
            (Error::Busy, Problem::Busy),
            (Error::Storage, Problem::Copies),
            (Error::CacheOwner, Problem::Copies),
        ] {
            assert_eq!(Problem::from(error), problem);
        }
        // The build that comes next has limits of its own.
        let one = || list().remove(0);
        assert_eq!(refused(Error::Archive(one())), Ok(Problem::Refused(one())));
        assert_eq!(refused(Error::Limit("packages")), Ok(Problem::Large));
        for error in [Error::Limit("tasks"), Error::Sandbox, Error::Storage] {
            assert!(refused(error).is_err());
        }
    }

    #[test]
    fn a_short_use_by_another_command_ends_nothing() {
        let mut left = 3;
        let opened = patient(|| {
            left -= 1;
            if left > 0 { Err(Error::Busy) } else { Ok(7) }
        });
        assert_eq!(opened, Ok(7));
        let failed = patient(|| Err::<(), _>(Error::Storage));
        assert_eq!(failed, Err(Problem::Copies));
    }

    #[test]
    fn the_screen_gets_the_real_folder_of_the_archives() {
        let dir = Scratch::new();
        std::fs::create_dir(dir.0.join("crates")).unwrap();
        std::os::unix::fs::symlink("crates", dir.0.join("link")).unwrap();
        let named = |name| folder(dir.0.join(name).to_str().unwrap());
        let real = dir.0.canonicalize().unwrap();
        assert_eq!(named("link"), real.join("crates"));
        assert_eq!(named("none"), dir.0.join("none"));
    }

    #[test]
    fn a_long_list_ends_and_a_log_gets_no_names() {
        let names: Vec<_> = (0..23).map(|n| format!("p{n}-1.0.0.crate")).collect();
        let unknown = Problem::Unknown(names);
        let lines = listed(&unknown, true);
        assert_eq!((lines.len(), &*lines[0]), (21, "p0-1.0.0.crate"));
        assert_eq!(lines[20], "and 3 more");
        let file = |why| Unusable {
            file: "rate-1.0.0.crate".into(),
            why,
        };
        let one = Problem::Unusable(vec![file("missing")]);
        assert_eq!(listed(&one, true), ["rate-1.0.0.crate   missing"]);
        let refused = Problem::Refused(file("is cut off"));
        assert_eq!(listed(&refused, true), ["rate-1.0.0.crate   is cut off"]);
        assert!(listed(&refused, false).is_empty());
        let (code, reason, text) = answer(&refused);
        assert_eq!((code, reason), (2, "unsupported"));
        assert!(!text.contains("rate") && !text.contains("cut off"));
        assert!(listed(&Problem::Folder, true).is_empty());
        assert_eq!((choice(&unknown), choice(&one)), (Some("packages"), None));
        for problem in [unknown, one] {
            let (code, reason, text) = answer(&problem);
            assert_eq!((code, reason), (2, "config"));
            assert!(text.contains("--packages") && !text.contains("-1.0.0"));
            assert!(listed(&problem, false).is_empty());
        }
        assert_eq!(answer(&Problem::Copies).0, 4);
        assert_eq!(answer(&Problem::Large).1, "unsupported");
        assert_eq!(answer(&Problem::Busy).1, "busy");
    }

    #[test]
    fn an_agent_hears_only_of_packages_that_are_there() {
        let lent = |names: &[&str]| lent(&crate::prepare::tests::packages::archives(names));
        assert_eq!(lent(&[]), Vec::<String>::new());
        let one = &lent(&["rate-1.0.0"])[0];
        assert!(one.starts_with("The registry package of"), "{one}");
        let expected = [
            "The 2 registry packages of the prepared project, read-only.",
            "An agent has no network, so it cannot add others.",
        ];
        assert_eq!(lent(&["rate-1.0.0", "zone-0.2.1"]), expected);
    }
}
