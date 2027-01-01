use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{self, Tree};
use std::{os::unix::fs::symlink, sync::Barrier, thread};

const CARGO: &str = "/tools/bin/cargo";
const DRIVER: &str = "/tools/lib/driver.so";
const NOTE: &str = "/tools/lib/note";
const CC: &str = "/usr/bin/cc";

/// An installation in a folder that names its user, next to the copies.
struct Lab {
    scratch: Scratch,
    copies: Copies,
}

impl Lab {
    fn new() -> Self {
        let scratch = Scratch::new();
        fs::create_dir_all(scratch.0.join("home/ann")).unwrap();
        let copies = Copies {
            base: scratch.0.clone(),
            limit: 1 << 30,
            reserve: 0,
            wait: Duration::from_secs(10),
            ..Copies::default()
        };
        Self { scratch, copies }
    }

    fn source(&self, place: &str) -> PathBuf {
        let name = place.replace('/', "_");
        self.scratch.0.join("home/ann").join(name)
    }

    /// Only the note is no program.
    fn install(&self, place: &str, bytes: &[u8]) {
        let (path, mode) = (
            self.source(place),
            if place == NOTE { 0o644 } else { 0o755 },
        );
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    /// The bytes of each tool are its own place.
    fn tools(&self, places: &[&str]) -> (BTreeMap<String, Tool>, Installation) {
        for place in places {
            self.install(place, place.as_bytes());
        }
        let found = self.found(places);
        (self.found(places).inspect().unwrap().pins, found)
    }

    fn found(&self, places: &[&str]) -> Installation {
        let files = places.iter().map(|p| ((*p).to_owned(), self.source(p)));
        Installation(files.collect())
    }

    fn root(&self) -> PathBuf {
        self.scratch.0.join("modernflowbench-1")
    }

    /// Everything in the folder for copies, with the mode and content of files.
    fn listing(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let mut all = BTreeMap::new();
        let mut folders = vec![self.root()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                let mode = fs::symlink_metadata(&path).unwrap().mode() & 0o7777;
                let bytes = fs::read(&path).unwrap_or_default();
                if path.is_dir() {
                    folders.push(path.clone());
                }
                all.insert(path, (mode, bytes));
            }
        }
        all
    }

    fn sets(&self) -> usize {
        fs::read_dir(self.root()).map_or(0, Iterator::count)
    }
}

fn file(tools: &Tools, place: &str) -> PathBuf {
    tools.files[place].0.clone()
}

/// Change something in a finished copy.
fn open_up(path: &Path) {
    mode(path.parent().unwrap(), 0o700).unwrap();
}

#[test]
fn everything_outside_usr_comes_from_a_neutral_copy() {
    let lab = Lab::new();
    let (mut pins, mut found) = lab.tools(&[CARGO, DRIVER, NOTE, CC]);
    // Other places with the same bytes, once as a program and once not.
    let plain = lab.source("plain");
    fs::write(&plain, CARGO).unwrap();
    mode(&plain, 0o644).unwrap();
    let twin = [(CARGO.to_owned(), plain.clone())].into();
    let twin = Installation(twin).inspect().unwrap().pins[CARGO].clone();
    for (place, pin, source) in [
        ("/tools/bin/again", pins[CARGO].clone(), lab.source(CARGO)),
        ("/tools/lib/plain", twin, plain),
    ] {
        pins.insert(place.into(), pin);
        found.0.insert(place.into(), source);
    }
    let tools = lab.copies.supply(&pins, &found).unwrap();
    assert_eq!(*tools.pins(), pins);
    assert!(tools.neutral());
    tools.check().unwrap();
    let permissions = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o7777;
    assert_eq!(permissions(&lab.root()), 0o700);
    assert_eq!(tools.mounts().count(), 5);
    let hex = |name: &str| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit());
    for (place, path) in tools.mounts() {
        let parts: Vec<_> = path.strip_prefix(lab.root()).unwrap().iter().collect();
        let [set, name] = parts[..] else {
            panic!("{path:?}");
        };
        let name = name.to_str().unwrap();
        assert!(hex(set.to_str().unwrap()) && hex(name.trim_end_matches('x')));
        let executable = pins[place].executable;
        assert_eq!(name.ends_with('x'), executable);
        assert_eq!(permissions(path), if executable { 0o555 } else { 0o444 });
        assert_eq!(permissions(path.parent().unwrap()), 0o555);
        assert!(check(path, &pins[place]) == Some(tools.files[place].1));
    }
    assert_eq!(file(&tools, CARGO), file(&tools, "/tools/bin/again"));
    // Workers see the system's own files anyway.
    assert_eq!(file(&tools, CC), lab.source(CC));
    // One set, and one file for the same content and mode.
    assert_eq!(lab.listing().len(), 1 + 4);
}

#[test]
fn tools_in_usr_need_no_copy() {
    let lab = Lab::new();
    let link = lab.scratch.0.join("link");
    let real = Path::new("/usr/bin/env").canonicalize().unwrap();
    symlink(&real, &link).unwrap();
    let supply = |path: &Path| {
        let found = || Installation([(CARGO.to_owned(), path.to_owned())].into());
        lab.copies
            .supply(&found().inspect().unwrap().pins, &found())
    };
    let tools = supply(&link).unwrap();
    assert_eq!(file(&tools, CARGO), real);
    assert!(tools.neutral() && lab.sets() == 0 && !lab.root().exists());
    // Another folder can have a similar name.
    fs::create_dir(lab.scratch.0.join("usr")).unwrap();
    let similar = lab.scratch.0.join("usr/env");
    fs::copy(&real, &similar).unwrap();
    let tools = supply(&similar).unwrap();
    assert!(file(&tools, CARGO).starts_with(lab.root()) && tools.neutral());

    // Bubblewrap would show the place of each of these.
    let raw = |path: &Path| Installation([(CARGO.to_owned(), path.to_owned())].into()).inspect();
    assert!(raw(&real).unwrap().neutral());
    for path in [&link, &similar, &file(&tools, CARGO)] {
        assert!(!raw(path).unwrap().neutral(), "{path:?}");
    }
    let mut moved = supply(&similar).unwrap();
    assert!(moved.neutral());
    let copy = file(&moved, CARGO);
    open_up(&copy);
    fs::remove_file(&copy).unwrap();
    symlink(&similar, &copy).unwrap();
    assert!(!moved.neutral());
    moved.copies = None;
    assert!(!moved.neutral());
}

#[test]
fn a_damaged_or_missing_copy_is_made_again() {
    let lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO, DRIVER, NOTE]);
    let supply = || lab.copies.supply(&pins, &found).unwrap();
    let first = supply();
    let (path, other) = (file(&first, DRIVER), file(&first, CARGO));
    let kept = first.files[CARGO].1;
    let whole = lab.listing();
    drop(first);
    let original = lab.source(DRIVER);
    let set = path.parent().unwrap();
    let new = lab.root().join(NEW);
    let damages: [(&str, &dyn Fn()); 8] = [
        ("one file is gone", &|| fs::remove_file(&path).unwrap()),
        ("other bytes", &|| {
            mode(&path, 0o700).unwrap();
            fs::write(&path, vec![b'x'; DRIVER.len()]).unwrap();
            mode(&path, 0o555).unwrap();
        }),
        ("cut off", &|| {
            mode(&path, 0o700).unwrap();
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(3)
                .unwrap();
        }),
        ("not executable", &|| mode(&path, 0o444).unwrap()),
        ("a link to the original", &|| {
            fs::remove_file(&path).unwrap();
            symlink(&original, &path).unwrap();
        }),
        ("lost while it was made", &|| {
            fs::create_dir(&new).unwrap();
            fs::write(new.join("half"), b"half").unwrap();
            fs::remove_file(&path).unwrap();
            mode(&new, 0o555).unwrap();
        }),
        ("something else in the way", &|| {
            symlink(lab.scratch.0.join("home"), &new).unwrap();
            fs::remove_file(&path).unwrap();
        }),
        ("all of it is gone", &|| fs::remove_dir_all(set).unwrap()),
    ];
    for (case, damage) in damages {
        open_up(&path);
        damage();
        assert_ne!(lab.listing(), whole, "{case}");
        let tools = supply();
        tools.check().unwrap();
        assert!(tools.neutral(), "{case}");
        assert_eq!(lab.listing(), whole, "{case}");
        // Another run can use the rest at this time.
        let same = check(&other, &pins[CARGO]) == Some(kept);
        assert_eq!(same, !case.starts_with("all"), "{case}");
    }
    // Whatever was behind the link is still there.
    assert!(original.exists());
}

#[test]
fn a_copy_outlives_its_installation_and_never_takes_other_bytes() {
    let lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO, DRIVER, CC]);
    let path = file(&lab.copies.supply(&pins, &found).unwrap(), DRIVER);
    let whole = lab.listing();
    // An update gives some files a new name.
    lab.install(CARGO, b"new cargo");
    fs::remove_file(lab.source(DRIVER)).unwrap();
    lab.install("/tools/lib/driver-2.so", b"new driver");
    let updated = lab.found(&[CARGO, "/tools/lib/driver-2.so", CC]);
    let tools = lab.copies.supply(&pins, &updated).unwrap();
    assert_eq!(tools.mounts().count(), 2);
    drop(tools);
    assert_eq!(lab.listing(), whole);

    open_up(&path);
    fs::remove_file(&path).unwrap();
    mode(path.parent().unwrap(), 0o555).unwrap();
    let left = lab.listing();
    let wrong = |place: &str| Some(Error::Tool(place.into()));
    assert_eq!(lab.copies.supply(&pins, &updated).err(), wrong(DRIVER));
    lab.install(DRIVER, b"/tools/lib/DRIVER.so");
    assert_eq!(lab.copies.supply(&pins, &found).err(), wrong(DRIVER));
    assert_eq!(lab.listing(), left);
    // Only the lost file has to come back.
    lab.install(DRIVER, DRIVER.as_bytes());
    lab.copies.supply(&pins, &found).unwrap();
    assert_eq!(lab.listing(), whole);

    // The system's own files are never copied.
    lab.install(CC, b"other");
    assert_eq!(lab.copies.supply(&pins, &found).err(), wrong(CC));
    // Nobody approved a tool for a plan without a preparation.
    assert_eq!(
        lab.copies.supply(&BTreeMap::new(), &found).err(),
        wrong(CARGO)
    );
    let none = lab
        .copies
        .supply(&BTreeMap::new(), &Installation::default());
    assert_eq!(none.unwrap().mounts().count(), 0);
}

#[test]
fn a_file_that_changes_while_it_is_copied_is_refused() {
    let lab = Lab::new();
    let (pins, _) = lab.tools(&[CARGO]);
    let to = lab.scratch.0.join("to");
    copy(&lab.source(CARGO), &to, &pins[CARGO], CARGO).unwrap();
    fs::remove_file(&to).unwrap();
    for bytes in [&b"/tools/bin/CARGO"[..], b"/tools/bin/cargo2"] {
        lab.install(CARGO, bytes);
        let refused = copy(&lab.source(CARGO), &to, &pins[CARGO], CARGO);
        assert_eq!(refused, Err(Error::Tool(CARGO.into())));
        fs::remove_file(&to).unwrap();
    }
}

#[test]
fn a_disk_that_fills_up_during_a_copy_is_called_that() {
    let lab = Lab::new();
    let (pins, _) = lab.tools(&[CARGO]);
    let pin = &pins[CARGO];
    let failed = |errno: rustix::io::Errno| io::Error::from(errno);
    for errno in [rustix::io::Errno::NOSPC, rustix::io::Errno::DQUOT] {
        assert_eq!(storage(failed(errno)), Error::Space(0));
        let stopped = copied(Err(failed(errno)), CARGO, pin, || true);
        assert_eq!(stopped, Err(Error::Space(0)));
    }
    let stopped = copied(Err(failed(rustix::io::Errno::IO)), CARGO, pin, || true);
    assert_eq!(stopped, Err(Error::Storage));
    // Then it was the tool.
    let stopped = copied(Err(failed(rustix::io::Errno::NOSPC)), CARGO, pin, || false);
    assert_eq!(stopped, Err(Error::Tool(CARGO.into())));
}

#[test]
fn runs_that_start_at_once_share_one_complete_copy() {
    let lab = Lab::new();
    lab.install(CARGO, &vec![7; 1 << 20]);
    lab.install(DRIVER, &vec![8; 1 << 20]);
    let pins = lab.found(&[CARGO, DRIVER]).inspect().unwrap().pins;
    let (start, end) = (Barrier::new(6), Barrier::new(6));
    let stamps: Vec<_> = thread::scope(|scope| {
        let runs = (0..6).map(|_| {
            scope.spawn(|| {
                start.wait();
                let tools = lab.copies.supply(&pins, &lab.found(&[CARGO, DRIVER]));
                // All of them use it at the same time.
                end.wait();
                let tools = tools.unwrap();
                tools.check().unwrap();
                [CARGO, DRIVER].map(|place| tools.files[place].1.inode)
            })
        });
        let runs: Vec<_> = runs.collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    });
    assert!(stamps.iter().all(|stamp| *stamp == stamps[0]));
    assert_eq!(lab.listing().len(), 1 + 2);
}

#[test]
fn unused_copies_make_room_and_used_ones_never_do() {
    let mut lab = Lab::new();
    let places = ["/tools/a", "/tools/b", "/tools/c", "/tools/d"];
    let bytes = places[0].len() as u64;
    lab.copies.limit = 3 * bytes;
    let supply = |lab: &Lab, place: &str| {
        let (pins, found) = lab.tools(&[place]);
        lab.copies.supply(&pins, &found)
    };
    let mut files = BTreeMap::new();
    for place in &places[..3] {
        files.insert(*place, file(&supply(&lab, place).unwrap(), place));
    }
    let exist =
        |files: &BTreeMap<&str, PathBuf>| files.values().map(|f| f.exists()).collect::<Vec<_>>();
    // Exactly the limit still fits.
    assert_eq!(exist(&files), [true, true, true]);
    // The first one was used again, and somebody still uses the second.
    supply(&lab, places[0]).unwrap();
    let used = supply(&lab, places[1]).unwrap();
    // The order must not depend on when this test took a lock.
    File::open(files[places[1]].parent().unwrap())
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let new = supply(&lab, places[3]).unwrap();
    assert_eq!(exist(&files), [true, true, false]);

    // Nothing is removed if that is not enough.
    let (first, before) = (supply(&lab, places[0]).unwrap(), lab.listing());
    assert_eq!(supply(&lab, places[2]).err(), Some(FULL));
    drop(first);
    lab.copies.limit = 2 * bytes;
    assert_eq!(supply(&lab, places[2]).err(), Some(FULL));
    assert_eq!(lab.listing(), before);
    // Nobody uses this one any more.
    drop(used);
    lab.copies.limit = 3 * bytes;
    drop(supply(&lab, places[2]).unwrap());
    assert_eq!(exist(&files), [true, false, true]);
    new.check().unwrap();
}

#[test]
fn a_set_under_repair_does_not_make_room_for_itself() {
    let mut lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO, DRIVER]);
    let path = file(&lab.copies.supply(&pins, &found).unwrap(), DRIVER);
    open_up(&path);
    fs::remove_file(&path).unwrap();
    // The rest of the set is the only thing that could go.
    lab.copies.limit = (CARGO.len() + DRIVER.len()) as u64 - 1;
    assert_eq!(lab.copies.supply(&pins, &found).err(), Some(FULL));
    lab.copies.limit += 1;
    lab.copies.supply(&pins, &found).unwrap().check().unwrap();
}

/// The new file takes the place of the damaged one.
#[test]
fn a_repair_needs_no_room_for_the_damaged_file() {
    let mut lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO, DRIVER]);
    let path = file(&lab.copies.supply(&pins, &found).unwrap(), DRIVER);
    let whole = (CARGO.len() + DRIVER.len()) as u64;
    let long = "x".repeat(1000);
    for damaged in ["", "short", &long] {
        open_up(&path);
        mode(&path, 0o600).unwrap();
        fs::write(&path, damaged).unwrap();
        lab.copies.limit = whole - 1;
        assert_eq!(lab.copies.supply(&pins, &found).err(), Some(FULL));
        lab.copies.limit = whole;
        lab.copies.supply(&pins, &found).unwrap().check().unwrap();
        assert_eq!(fs::read(&path).unwrap(), DRIVER.as_bytes());
    }
    // The same name in another set belongs to somebody else.
    let (other, more) = lab.tools(&[DRIVER, NOTE]);
    lab.copies.limit = u64::MAX;
    let kept = lab.copies.supply(&other, &more).unwrap();
    open_up(&path);
    fs::remove_file(&path).unwrap();
    let all = whole + (DRIVER.len() + NOTE.len()) as u64;
    lab.copies.limit = all - 1;
    assert_eq!(lab.copies.supply(&pins, &found).err(), Some(FULL));
    lab.copies.limit = all;
    // Both files are on the disk for a moment, so that needs the space.
    lab.copies.disk = |folder| {
        let mut disk = fstatvfs(folder)?;
        (disk.f_bavail, disk.f_frsize) = (1, DRIVER.len() as u64 - 1);
        Ok(disk)
    };
    let short = Some(Error::Space(1));
    assert_eq!(lab.copies.supply(&pins, &found).err(), short);
    lab.copies.disk = |folder| fstatvfs(folder);
    lab.copies.supply(&pins, &found).unwrap().check().unwrap();
    kept.check().unwrap();
}

/// This many files of one block each.
fn files(count: usize) -> Tree {
    let file = |n| {
        (
            format!("packages/{n}/lib.rs"),
            suite::File::new(false, &[7; 4096]),
        )
    };
    Tree::new((0..count).map(file).collect()).unwrap()
}

#[test]
fn files_of_a_run_are_private_and_end_with_it() {
    let lab = Lab::new();
    let kept = lab.copies.hold(&files(2)).unwrap();
    // A sandbox shows this path to its worker.
    let home = kept.home().canonicalize().unwrap();
    assert_eq!(home, lab.root().join("packages-1/home"));
    let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o7777;
    for folder in [&home, kept.source(), home.parent().unwrap()] {
        assert_eq!(mode(folder), 0o700);
    }
    let file = home.join("packages/1/lib.rs");
    assert_eq!(
        (mode(&file), fs::read(file).unwrap()),
        (0o600, vec![7; 4096])
    );
    assert_eq!(fs::read_dir(kept.source()).unwrap().count(), 0);

    // Another open run gets its own, and removes only what nobody uses.
    let folder = |n: u32| lab.root().join(format!("packages-{n}"));
    let other = lab.copies.hold(&files(1)).unwrap();
    assert!(other.home().starts_with(folder(2)));
    drop(kept);
    assert!(!folder(1).exists() && folder(2).exists());
    fs::create_dir_all(folder(3).join("home/packages")).unwrap();
    fs::write(folder(4), "no folder").unwrap();
    lab.copies.tidy().unwrap();
    assert!(!folder(3).exists() && !folder(4).exists());
    // The copies of tools have another name.
    let (pins, found) = lab.tools(&[CARGO]);
    let copy = file_of(&lab.copies.supply(&pins, &found).unwrap());
    lab.copies.tidy().unwrap();
    assert!(copy.exists());
    assert_eq!(
        fs::read_dir(other.home().join("packages")).unwrap().count(),
        1
    );
    drop(other);
    assert!(!folder(2).exists());
}

/// Where the only tool of these is.
fn file_of(tools: &Tools) -> PathBuf {
    file(tools, CARGO)
}

#[test]
fn files_of_a_run_share_the_space_with_the_copies() {
    let mut lab = Lab::new();
    // Even the smallest file takes a block.
    let small = [("a".into(), suite::File::new(false, b"a"))];
    let small = Tree::new(small.into()).unwrap();
    lab.copies.limit = 4095;
    assert_eq!(lab.copies.hold(&small).err(), Some(FULL));
    lab.copies.limit = 4096;
    drop(lab.copies.hold(&small).unwrap());

    let supply = |lab: &Lab| {
        let (pins, found) = lab.tools(&[CARGO]);
        lab.copies.supply(&pins, &found)
    };
    let tool = CARGO.len() as u64;
    // Nobody uses the copy any more, so it makes room.
    let copy = file_of(&supply(&lab).unwrap());
    lab.copies.limit = 3 * 4096 + tool;
    let kept = lab.copies.hold(&files(3)).unwrap();
    assert!(copy.exists());
    drop(kept);
    lab.copies.limit -= 1;
    let kept = lab.copies.hold(&files(3)).unwrap();
    assert!(!copy.exists());
    // The files of an open run never do.
    let before = lab.listing();
    assert_eq!(supply(&lab).err(), Some(FULL));
    assert_eq!(lab.copies.hold(&files(1)).err(), Some(FULL));
    assert_eq!(lab.listing(), before);
    lab.copies.limit += 1;
    let used = supply(&lab).unwrap();
    lab.copies.limit += 4096;
    drop(lab.copies.hold(&files(1)).unwrap());
    drop((kept, used));

    // The same space stays free on the disk as for a copy.
    lab.copies.disk = |folder| {
        let mut disk = fstatvfs(folder)?;
        (disk.f_bavail, disk.f_frsize) = (10, 4096);
        Ok(disk)
    };
    lab.copies.reserve = 9 * 4096;
    drop(lab.copies.hold(&files(1)).unwrap());
    let before = lab.listing();
    let short = lab.copies.hold(&files(2)).err();
    // The copy would give its bytes back.
    assert_eq!(short, Some(Error::Space(4096 - tool)));
    assert_eq!(lab.listing(), before);
}

#[test]
fn too_little_space_creates_and_removes_nothing() {
    let mut lab = Lab::new();
    let supply = |lab: &Lab, place: &str| {
        let (pins, found) = lab.tools(&[place]);
        lab.copies.supply(&pins, &found).map(drop)
    };
    supply(&lab, "/tools/old").unwrap();
    let before = lab.listing();
    lab.copies.disk = |folder| {
        let mut disk = fstatvfs(folder)?;
        (disk.f_bavail, disk.f_frsize) = (10, 100);
        Ok(disk)
    };
    // The old copy would give its ten bytes back.
    lab.copies.reserve = 1000 + 10 - 8 + 1;
    assert_eq!(supply(&lab, "/tools/1").err(), Some(Error::Space(1)));
    lab.copies.reserve += 500;
    assert_eq!(supply(&lab, "/tools/1").err(), Some(Error::Space(501)));
    assert_eq!(lab.listing(), before);
    // A complete copy needs no more space.
    supply(&lab, "/tools/old").unwrap();
    lab.copies.reserve = 1000 - 8;
    supply(&lab, "/tools/1").unwrap();
    assert_eq!(lab.sets(), 2);
    lab.copies.reserve += 1;
    supply(&lab, "/tools/2").unwrap();
    assert_eq!(lab.sets(), 2);
    // An installation with other bytes costs no copy its place either.
    let (mut pins, found) = lab.tools(&["/tools/3"]);
    pins.get_mut("/tools/3").unwrap().sha256 = "0".repeat(64).try_into().unwrap();
    let before = lab.listing();
    let refused = lab.copies.supply(&pins, &found).err();
    assert_eq!(refused, Some(Error::Tool("/tools/3".into())));
    assert_eq!(lab.listing(), before);
}

#[test]
fn the_folder_for_copies_has_to_be_private() {
    let lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO]);
    let refused = || lab.copies.supply(&pins, &found).err();
    for open in [0o701, 0o710, 0o740, 0o755, 0o777] {
        fs::create_dir(lab.root()).unwrap();
        mode(&lab.root(), open).unwrap();
        assert_eq!(refused(), Some(PRIVATE), "{open:o}");
        assert_eq!(lab.sets(), 0);
        fs::remove_dir(lab.root()).unwrap();
    }
    // Others could replace it, except in a folder like `/var/tmp`.
    for (open, expected) in [(0o777, Some(PRIVATE)), (0o1777, None)] {
        mode(&lab.scratch.0, open).unwrap();
        assert_eq!(lab.copies.root().err(), expected, "{open:o}");
    }
    fs::remove_dir(lab.root()).unwrap();
    let elsewhere = lab.scratch.0.join("elsewhere");
    DirBuilder::new().mode(0o700).create(&elsewhere).unwrap();
    symlink(&elsewhere, lab.root()).unwrap();
    assert_eq!(refused(), Some(PRIVATE));
    fs::remove_file(lab.root()).unwrap();
    // The same for the folder of one set.
    let set = file(&lab.copies.supply(&pins, &found).unwrap(), CARGO);
    open_up(&set);
    let set = set.parent().unwrap();
    let moved = elsewhere.join("set");
    fs::rename(set, &moved).unwrap();
    symlink(&moved, set).unwrap();
    assert_eq!(refused(), Some(PRIVATE));
}

#[test]
fn a_folder_of_somebody_else_is_left_alone() {
    let mut lab = Lab::new();
    // Whatever others may look into stands in for that of another user.
    lab.copies.owner = |folder| folder.uid() ^ u32::from(folder.mode() & 0o077 != 0);
    let (pins, found) = lab.tools(&[CARGO]);
    let folder = |n| lab.scratch.0.join(format!("modernflowbench-{n}"));
    fs::create_dir(folder(1)).unwrap();
    mode(&folder(1), 0o755).unwrap();
    // It can also be a link, wherever that leads.
    symlink(lab.scratch.0.join("home"), folder(2)).unwrap();
    for _ in 0..2 {
        let copy = file(&lab.copies.supply(&pins, &found).unwrap(), CARGO);
        assert!(copy.starts_with(folder(3)), "{copy:?}");
        assert!(!folder(4).exists());
        open_up(&copy);
    }
    assert_eq!(lab.listing(), BTreeMap::new());
    assert_eq!(folder(1).metadata().unwrap().mode() & 0o777, 0o755);
    assert_eq!(fs::read_dir(folder(2)).unwrap().count(), 1);

    // Without a name that is left there is no folder.
    mode(&folder(3), 0o755).unwrap();
    for n in 4..=FOLDERS {
        fs::create_dir(folder(n)).unwrap();
        mode(&folder(n), 0o755).unwrap();
    }
    assert_eq!(lab.copies.supply(&pins, &found).err(), Some(PRIVATE));
    assert!(!folder(FOLDERS + 1).exists());
}

#[test]
fn a_short_lock_of_somebody_else_only_delays_a_run() {
    let mut lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO]);
    let set = file(&lab.copies.supply(&pins, &found).unwrap(), CARGO);
    let set = set.parent().unwrap().to_owned();
    for folder in [&lab.root(), &set] {
        let lock = DirectoryLock::new(File::open(folder).unwrap()).unwrap();
        thread::scope(|scope| {
            scope.spawn(move || {
                sleep(Duration::from_millis(100));
                drop(lock);
            });
            lab.copies.supply(&pins, &found).unwrap();
        });
    }
    lab.copies.wait = Duration::from_millis(50);
    for folder in [&lab.root(), &set] {
        let lock = DirectoryLock::new(File::open(folder).unwrap()).unwrap();
        assert_eq!(lab.copies.supply(&pins, &found).err(), Some(BUSY));
        drop(lock);
    }
    // `systemd-tmpfiles` tries the same before it looks into a folder.
    let tools = lab.copies.supply(&pins, &found).unwrap();
    let lock = || DirectoryLock::new(File::open(&set).unwrap());
    assert!(lock().is_err());
    drop(tools);
    assert!(lock().is_ok());
}

#[test]
fn a_disk_without_programs_is_refused_even_with_a_complete_copy() {
    let mut lab = Lab::new();
    let (pins, found) = lab.tools(&[CARGO]);
    let noexec = |folder: &File| {
        let mut disk = fstatvfs(folder)?;
        disk.f_flag |= StatVfsMountFlags::NOEXEC;
        Ok(disk)
    };
    for complete in [false, true] {
        lab.copies.disk = noexec;
        assert_eq!(lab.copies.supply(&pins, &found).err(), Some(NOEXEC));
        assert_eq!(lab.sets(), usize::from(complete));
        lab.copies.disk = Copies::default().disk;
        lab.copies.supply(&pins, &found).unwrap();
    }
}
