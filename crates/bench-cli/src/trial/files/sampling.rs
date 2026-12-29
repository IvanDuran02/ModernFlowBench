//! A live walk shares the descriptor and tree limits of final capture. Keep
//! only content digests in the coordinator. No change to worker permissions.
use super::{File, Metadata, MetadataExt, Problem, path, walk};
use modernflowbench_core::suite::{GeneratedDirs, MAX_BYTES, MAX_FILES, Tree, activity::Reason};
use rustix::fs::{Mode, OFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    time::{Duration, Instant},
};

const TIME: Duration = Duration::from_millis(500);

#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    dev: u64,
    inode: u64,
    size: u64,
    mode: u32,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    pub(super) fn new(meta: &Metadata) -> Self {
        let stamp = Self {
            dev: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mode: meta.mode(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        };
        #[cfg(test)]
        if tests::FIXED_TIMES.get() && meta.is_file() {
            return Self {
                modified: (0, 0),
                changed: (0, 0),
                ..stamp
            };
        }
        stamp
    }

    pub(super) fn verify(&self, file: &File) -> Result<(), Problem> {
        if file.metadata().is_ok_and(|m| Self::new(&m) == *self) {
            Ok(())
        } else {
            Err(Problem::Host("changed during observation".into()))
        }
    }
}

pub(super) fn open(handle: &File) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOATIME;
    Ok(rustix::fs::open(path(handle), flags, Mode::empty())?.into())
}

type DigestBytes = [u8; 32];
type Entries = BTreeMap<String, (u32, DigestBytes)>;

#[derive(Default)]
pub(in crate::trial) struct States {
    numbers: BTreeMap<DigestBytes, u64>,
    #[cfg(test)]
    before_publish: Option<tests::BeforePublish>,
}

pub(super) struct Scan<'a> {
    files: Entries,
    until: Instant,
    cancel: &'a dyn Fn() -> bool,
    max_files: usize,
    max_bytes: usize,
    limited: bool,
    #[cfg(test)]
    during: Option<&'a dyn Fn(&str)>,
}

impl States {
    pub(in crate::trial) fn sample(
        &mut self,
        root: &File,
        policy: Option<&GeneratedDirs>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<u64, Reason> {
        self.scan(
            root,
            policy,
            cancel,
            TIME,
            (MAX_FILES, MAX_BYTES),
            #[cfg(test)]
            None,
        )
    }

    fn scan(
        &mut self,
        root: &File,
        policy: Option<&GeneratedDirs>,
        cancel: &dyn Fn() -> bool,
        time: Duration,
        (max_files, max_bytes): (usize, usize),
        #[cfg(test)] during: Option<&dyn Fn(&str)>,
    ) -> Result<u64, Reason> {
        let mut scan = Scan {
            files: Entries::new(),
            until: Instant::now() + time,
            cancel,
            max_files,
            max_bytes,
            limited: false,
            #[cfg(test)]
            during,
        };
        let result = walk(root, &Tree::default(), None, policy, Some(&mut scan));
        if scan.limited || Instant::now() >= scan.until {
            return Err(Reason::Limit);
        }
        result.map_err(|_| Reason::Unavailable)?;
        let mut hash = Sha256::new();
        for (name, (mode, content)) in &scan.files {
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name.as_bytes());
            hash.update((mode & 0o170100).to_be_bytes());
            hash.update(content);
        }
        #[cfg(test)]
        if let Some(probe) = self.before_publish.take() {
            probe(&mut scan);
        }
        if Instant::now() >= scan.until {
            return Err(Reason::Limit);
        }
        if cancel() {
            return Err(Reason::Unavailable);
        }
        let number = self.numbers.len() as u64 + 1;
        Ok(*self.numbers.entry(hash.finalize().into()).or_insert(number))
    }
}

impl Scan<'_> {
    fn limit(&mut self) -> Problem {
        self.limited = true;
        Problem::Rule("sample limit".into())
    }
    pub(super) fn check(&mut self) -> Result<(), Problem> {
        if Instant::now() >= self.until {
            return Err(self.limit());
        }
        if (self.cancel)() {
            return Err(Problem::Host("reply ended".into()));
        }
        Ok(())
    }

    pub(super) fn file(
        &mut self,
        name: String,
        entry: &File,
        meta: &Metadata,
        total: u64,
    ) -> Result<(), Problem> {
        let stamp = Stamp::new(meta);
        if self.files.len() >= self.max_files || total > self.max_bytes as u64 {
            return Err(self.limit());
        }
        // A second write through a shared mapping may change no metadata.
        // Reread every entry, even if its last stamp would still match.
        let size = meta.len();
        let failed = |_: io::Error| Problem::Host("could not read sample".into());
        let content: DigestBytes = if meta.file_type().is_symlink() {
            let target =
                rustix::fs::readlinkat(entry, "", Vec::new()).map_err(|e| failed(e.into()))?;
            Sha256::digest(target.as_bytes()).into()
        } else if meta.is_file() {
            let mut reader = open(entry).map_err(failed)?.take(size);
            let mut hash = Sha256::new();
            let mut buffer = [0; 64 << 10];
            while reader.limit() > 0 {
                self.check()?;
                let n = reader.read(&mut buffer).map_err(failed)?;
                if n == 0 {
                    return Err(Problem::Host("short read".into()));
                }
                hash.update(&buffer[..n]);
            }
            hash.finalize().into()
        } else {
            return Err(Problem::Rule("special file".into()));
        };
        #[cfg(test)]
        if let Some(during) = self.during {
            during(&name)
        }
        stamp.verify(entry)?;
        self.files.insert(name, (stamp.mode, content));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::tests::Scratch;
    use modernflowbench_core::suite::fixture;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        os::unix::net::UnixListener,
    };

    pub(super) type BeforePublish = Box<dyn FnOnce(&mut Scan<'_>)>;

    // Model the unchanged timestamps of two writes through one shared
    // mapping, even on filesystems that update them. The lab uses mmap.
    thread_local! {
        pub(super) static FIXED_TIMES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn identical_stamps_do_not_allow_reusing_a_digest() {
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let file = scratch.0.join("source");
        let mut states = States::default();
        FIXED_TIMES.set(true);
        fs::write(&file, "a").unwrap();
        let first = Stamp::new(&fs::metadata(&file).unwrap());
        for (bytes, expected) in [("a", 1), ("b", 2), ("a", 1)] {
            fs::write(&file, bytes).unwrap();
            assert!(Stamp::new(&fs::metadata(&file).unwrap()) == first);
            assert_eq!(states.sample(&root, None, &|| false), Ok(expected));
        }
        FIXED_TIMES.set(false);
    }

    #[test]
    fn samples_compare_names_modes_contents_and_link_text_without_touching_output() {
        let plan = fixture::locked();
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let mut states = States::default();
        let read = |states: &mut States| states.sample(&root, plan.generated_dirs(), &|| false);
        let file = scratch.0.join("source");
        let link = scratch.0.join("alias");
        fs::write(&file, b"ab").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        symlink("source", &link).unwrap();
        let opened = open(&File::open(&file).unwrap()).unwrap();
        assert!(
            rustix::fs::fcntl_getfl(&opened)
                .unwrap()
                .contains(OFlags::NOATIME)
        );
        let original = read(&mut states).unwrap();
        let output = scratch.0.join("target");
        fs::create_dir(&output).unwrap();
        let _socket = UnixListener::bind(path(&root).join("target/socket")).unwrap();
        // Even listing this folder would fail. A live sample skips it at
        // the root, before opening the directory or any of its contents.
        fs::set_permissions(&output, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read(&mut states), Ok(original));
        assert_eq!(fs::metadata(&output).unwrap().mode() & 0o777, 0);
        fs::set_permissions(&output, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&file, b"cd").unwrap();
        let edited = read(&mut states).unwrap();
        assert_ne!(edited, original);
        fs::write(&file, b"ab").unwrap();
        assert_eq!(read(&mut states), Ok(original));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert_ne!(read(&mut states).unwrap(), original);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_file(&link).unwrap();
        symlink("./source", &link).unwrap();
        assert_ne!(read(&mut states).unwrap(), original);
        fs::remove_file(&link).unwrap();
        symlink("alias", &link).unwrap();
        let looping = read(&mut states).unwrap();
        fs::rename(&file, scratch.0.join("rename")).unwrap();
        assert_ne!(read(&mut states).unwrap(), looping);
        fs::rename(scratch.0.join("rename"), &file).unwrap();
        let locked = scratch.0.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read(&mut states), Err(Reason::Unavailable));
        assert_eq!(fs::metadata(&locked).unwrap().mode() & 0o777, 0);
        fs::remove_dir(locked).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read(&mut states), Err(Reason::Unavailable));
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0);
        fs::remove_file(file).unwrap();
        let _outside = UnixListener::bind(path(&root).join("socket")).unwrap();
        assert_eq!(read(&mut states), Err(Reason::Unavailable));
    }

    #[test]
    fn every_walk_obeys_the_time_file_and_byte_limits() {
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let mut states = States::default();
        fs::write(scratch.0.join("one"), "ab").unwrap();
        fs::write(scratch.0.join("two"), "cd").unwrap();
        let unexpected = |_: &str| panic!("read after cancellation or deadline");
        assert_eq!(
            states.scan(&root, None, &|| true, TIME, (2, 4), Some(&unexpected)),
            Err(Reason::Unavailable)
        );
        assert_eq!(
            states.scan(
                &root,
                None,
                &|| false,
                Duration::ZERO,
                (2, 4),
                Some(&unexpected)
            ),
            Err(Reason::Limit)
        );
        let mut scan =
            |files, bytes| states.scan(&root, None, &|| false, TIME, (files, bytes), None);
        assert_eq!(scan(1, 4), Err(Reason::Limit));
        assert_eq!(scan(2, 3), Err(Reason::Limit));
        assert_eq!(scan(2, 4), Ok(1));
        assert_eq!(scan(2, 3), Err(Reason::Limit));
        assert_eq!(scan(2, 4), Ok(1));
        assert_eq!(states.numbers.len(), 1);
    }

    #[test]
    fn a_live_walk_uses_the_full_limits_and_rejects_a_late_result() {
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let budget = Duration::from_millis(500);
        let earliest = Instant::now() + budget;
        let mut states = States {
            before_publish: Some(Box::new(move |scan| {
                assert_eq!((scan.max_files, scan.max_bytes), (20_000, 96 << 20));
                assert!((earliest..=Instant::now() + budget).contains(&scan.until));
                // Let the walk finish in time, but the digest arrive too late.
                scan.until = Instant::now();
            })),
            ..States::default()
        };
        assert_eq!(states.sample(&root, None, &|| false), Err(Reason::Limit));
        assert!(states.before_publish.is_none() && states.numbers.is_empty());
    }

    #[test]
    fn a_walk_cancelled_during_hashing_has_no_state() {
        use std::{cell::Cell, rc::Rc};

        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let cancelled = Rc::new(Cell::new(false));
        let stop = cancelled.clone();
        let mut states = States {
            before_publish: Some(Box::new(move |_| stop.set(true))),
            ..States::default()
        };
        assert_eq!(
            states.sample(&root, None, &|| cancelled.get()),
            Err(Reason::Unavailable)
        );
        assert!(cancelled.get() && states.numbers.is_empty());
    }

    #[test]
    fn a_tree_outside_the_capture_rules_has_no_live_sample() {
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let mut states = States::default();
        let file = scratch.0.join("large");
        File::create(&file)
            .unwrap()
            .set_len(super::super::MAX_FILE as u64 + 1)
            .unwrap();
        assert_eq!(
            states.sample(&root, None, &|| false),
            Err(Reason::Unavailable)
        );
        fs::remove_file(file).unwrap();
        fs::create_dir_all(scratch.0.join("d/".repeat(super::super::MAX_DEPTH))).unwrap();
        assert_eq!(
            states.sample(&root, None, &|| false),
            Err(Reason::Unavailable)
        );
        assert!(states.numbers.is_empty());
    }

    #[test]
    fn changing_a_file_or_its_directory_during_a_read_discards_the_sample() {
        for target in ["src/main", "src", ""] {
            let scratch = Scratch::new();
            let root = File::open(&scratch.0).unwrap();
            let mut states = States::default();
            let container = scratch.0.join("src");
            fs::create_dir(&container).unwrap();
            let path = container.join("main");
            fs::write(&path, "x").unwrap();
            // Even on a coarse clock, a write now will change the timestamp.
            let item = scratch.0.join(target);
            File::open(&item)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            let change = |_: &str| {
                if item == path {
                    fs::write(&item, "y").unwrap();
                } else {
                    fs::write(item.join("other"), "y").unwrap();
                }
            };
            assert_eq!(
                states.scan(&root, None, &|| false, TIME, (2, 100), Some(&change)),
                Err(Reason::Unavailable)
            );
            assert!(states.numbers.is_empty());
            assert_eq!(states.sample(&root, None, &|| false), Ok(1));
        }
    }
}
