//! A live walk shares the descriptor and tree limits of final capture. Keep
//! only content digests in the coordinator. No change to worker permissions.
use super::{File, Metadata, MetadataExt, Problem, path, walk};
use modernflowbench_core::suite::{GeneratedDirs, MAX_BYTES, MAX_FILES, Tree, activity::Reason};
use rustix::fs::{Mode, OFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    time::{Duration, Instant, SystemTime},
};

const TIME: Duration = Duration::from_millis(500);

#[derive(Clone, PartialEq, Eq)]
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
        Self {
            dev: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mode: meta.mode(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }

    pub(super) fn verify(&self, file: &File) -> Result<(), Problem> {
        if file.metadata().is_ok_and(|m| Self::new(&m) == *self) {
            Ok(())
        } else {
            Err(Problem::Host("changed during observation".into()))
        }
    }

    // Allow for timestamps rounded down to whole seconds. A same-tick
    // rewrite could otherwise reuse the digest of the previous contents.
    fn reusable(&self, previous: i64) -> bool {
        self.modified.0 < previous - 1 && self.changed.0 < previous - 1
    }
}

pub(super) fn open(handle: &File) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOATIME;
    Ok(rustix::fs::open(path(handle), flags, Mode::empty())?.into())
}

type DigestBytes = [u8; 32];
type Entries = BTreeMap<String, (Stamp, DigestBytes)>;

#[derive(Default)]
pub(in crate::trial) struct Cache {
    previous: i64,
    files: Entries,
    states: BTreeMap<DigestBytes, u64>,
}

pub(super) struct Scan<'a> {
    old: &'a Cache,
    next: Entries,
    until: Instant,
    cancel: &'a dyn Fn() -> bool,
    remaining: usize,
    limited: bool,
    #[cfg(test)]
    during: Option<&'a dyn Fn(&str)>,
}

impl Cache {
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
            MAX_BYTES,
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
        bytes: usize,
        #[cfg(test)] during: Option<&dyn Fn(&str)>,
    ) -> Result<u64, Reason> {
        let start = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| Reason::Unavailable)?
            .as_secs() as i64;
        let mut scan = Scan {
            old: self,
            next: Entries::new(),
            until: Instant::now() + time,
            cancel,
            remaining: bytes,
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
        for (name, (stamp, content)) in &scan.next {
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name.as_bytes());
            hash.update((stamp.mode & 0o170100).to_be_bytes());
            hash.update(content);
        }
        if Instant::now() >= scan.until {
            return Err(Reason::Limit);
        }
        if cancel() {
            return Err(Reason::Unavailable);
        }
        self.files = scan.next;
        self.previous = start;
        let number = self.states.len() as u64 + 1;
        Ok(*self.states.entry(hash.finalize().into()).or_insert(number))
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
        if self.next.len() >= MAX_FILES || total > MAX_BYTES as u64 {
            return Err(self.limit());
        }
        let cached = self
            .old
            .files
            .get(&name)
            .filter(|(old, _)| *old == stamp && old.reusable(self.old.previous));
        let content = if let Some((_, digest)) = cached {
            *digest
        } else {
            let size = meta.len() as usize;
            self.remaining = self
                .remaining
                .checked_sub(size)
                .ok_or_else(|| self.limit())?;
            let failed = |_: io::Error| Problem::Host("could not read sample".into());
            if meta.file_type().is_symlink() {
                let target =
                    rustix::fs::readlinkat(entry, "", Vec::new()).map_err(|e| failed(e.into()))?;
                Sha256::digest(target.as_bytes()).into()
            } else if meta.is_file() {
                let mut reader = open(entry).map_err(failed)?.take(size as u64);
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
            }
        };
        #[cfg(test)]
        if let Some(during) = self.during {
            during(&name)
        }
        stamp.verify(entry)?;
        self.next.insert(name, (stamp, content));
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

    #[test]
    fn samples_compare_names_modes_contents_and_link_text_without_touching_output() {
        let plan = fixture::locked();
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let mut cache = Cache::default();
        let read = |cache: &mut Cache| cache.sample(&root, plan.generated_dirs(), &|| false);
        let file = scratch.0.join("source");
        let link = scratch.0.join("alias");
        fs::write(&file, b"ab").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        symlink("source", &link).unwrap();
        let original = read(&mut cache).unwrap();
        let output = scratch.0.join("target");
        fs::create_dir(&output).unwrap();
        let _socket = UnixListener::bind(path(&root).join("target/socket")).unwrap();
        // Even listing this folder would fail. A live sample skips it at
        // the root, before opening the directory or any of its contents.
        fs::set_permissions(&output, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read(&mut cache), Ok(original));
        assert_eq!(fs::metadata(&output).unwrap().mode() & 0o777, 0);
        fs::set_permissions(&output, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&file, b"cd").unwrap();
        let edited = read(&mut cache).unwrap();
        assert_ne!(edited, original);
        fs::write(&file, b"ab").unwrap();
        assert_eq!(read(&mut cache), Ok(original));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert_ne!(read(&mut cache).unwrap(), original);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_file(&link).unwrap();
        symlink("./source", &link).unwrap();
        assert_ne!(read(&mut cache).unwrap(), original);
        fs::remove_file(&link).unwrap();
        symlink("alias", &link).unwrap();
        let looping = read(&mut cache).unwrap();
        fs::rename(&file, scratch.0.join("rename")).unwrap();
        assert_ne!(read(&mut cache).unwrap(), looping);
        fs::rename(scratch.0.join("rename"), &file).unwrap();
        let locked = scratch.0.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read(&mut cache), Err(Reason::Unavailable));
        assert_eq!(fs::metadata(&locked).unwrap().mode() & 0o777, 0);
        fs::remove_dir(locked).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read(&mut cache), Err(Reason::Unavailable));
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0);
        fs::remove_file(file).unwrap();
        let _outside = UnixListener::bind(path(&root).join("socket")).unwrap();
        assert_eq!(read(&mut cache), Err(Reason::Unavailable));
    }

    #[test]
    fn cache_reuse_needs_old_matching_metadata_and_a_finished_sample() {
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let mut cache = Cache::default();
        let path = scratch.0.join("source");
        fs::write(&path, "data").unwrap();
        let unexpected = |_: &str| panic!("ran after cancellation or deadline");
        assert_eq!(
            cache.scan(&root, None, &|| true, TIME, 4, Some(&unexpected)),
            Err(Reason::Unavailable)
        );
        let limited = |cache: &mut Cache, n| cache.scan(&root, None, &|| false, TIME, n, None);
        assert_eq!(
            cache.scan(&root, None, &|| false, Duration::ZERO, 4, Some(&unexpected)),
            Err(Reason::Limit)
        );
        assert_eq!(
            cache.sample(&root, None, &|| true),
            Err(Reason::Unavailable)
        );
        assert_eq!(limited(&mut cache, 3), Err(Reason::Limit));
        assert!(cache.files.is_empty());
        assert_eq!(limited(&mut cache, 4), Ok(1));
        // Simulate the previous sample on either side of a clock tick.
        let stamp = cache.files["source"].0.clone();
        for (seconds, expected) in [(1, Err(Reason::Limit)), (2, Ok(1))] {
            cache.previous = stamp.changed.0 + seconds;
            assert_eq!(limited(&mut cache, 0), expected);
        }
        // Force an old timestamp to test each invalidation independently.
        cache.previous = stamp.changed.0 + 10;
        for field in 0..5 {
            let old = &mut cache.files.get_mut("source").unwrap().0;
            *old = stamp.clone();
            match field {
                0 => old.inode += 1,
                1 => old.size += 1,
                2 => old.modified.1 += 1,
                3 => old.changed.1 += 1,
                _ => old.dev += 1,
            }
            assert_eq!(limited(&mut cache, 0), Err(Reason::Limit));
        }
        assert_eq!(limited(&mut cache, 4), Ok(1));
        fs::write(scratch.0.join("second"), "123").unwrap();
        cache.previous = stamp.changed.0 + 10;
        assert_eq!(limited(&mut cache, 3), Ok(2));
        fs::write(&path, "new content").unwrap();
        cache.previous = stamp.changed.0 + 10;
        assert_eq!(limited(&mut cache, 11), Ok(3));
    }

    #[test]
    fn changing_a_file_or_its_directory_during_a_read_discards_the_sample() {
        for folder in [false, true] {
            let scratch = Scratch::new();
            let root = File::open(&scratch.0).unwrap();
            let mut cache = Cache::default();
            let container = scratch.0.join("src");
            fs::create_dir(&container).unwrap();
            let path = container.join("main");
            fs::write(&path, "x").unwrap();
            let write = |_: &str| {
                let target = if folder {
                    container.join("other")
                } else {
                    path.clone()
                };
                fs::write(target, "new").unwrap();
            };
            assert_eq!(
                cache.scan(&root, None, &|| false, TIME, 100, Some(&write)),
                Err(Reason::Unavailable)
            );
            assert!(cache.files.is_empty());
            assert_eq!(cache.sample(&root, None, &|| false), Ok(1));
        }
    }
}
