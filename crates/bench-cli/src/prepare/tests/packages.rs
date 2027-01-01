use super::*;
use crate::broker::Id;
use modernflowbench_core::suite::{MAX_BYTES, MAX_FILE, MAX_FILES};
use rust::offline::{Place, receive};
use std::io::{self, BufReader, Read, Write};

const NAME: &str = "rate-1.0.0.crate";
const BUDGET: Budget = Budget {
    entries: 8,
    bytes: 1 << 20,
    idle_seconds: 3600,
};

/// Room to unpack the small archives of these tests.
pub(crate) fn roomy() -> Capacity {
    let mut room = capacity();
    room.available.ram_bytes += MAX_BYTES as u64;
    room.available.scratch_bytes += 1 << 20;
    room
}

/// As if every archive had its own bytes as the only source file.
pub(crate) fn unpacked<'a>(
    place: impl Place<'a>,
    record: &Record,
    archives: &Tree,
    capacity: Capacity,
) -> Result<Offline<'a>> {
    Offline::with(place, record, archives, capacity, |copy| {
        assert_eq!(fs::read_dir(copy.source()).unwrap().count(), 0);
        let file = |(name, file): (&String, &File)| {
            assert_eq!(fs::read(copy.home().join(name)).unwrap(), file.bytes());
            let package = name.strip_suffix(".crate").unwrap();
            (format!("{package}/src/lib.rs"), file.clone())
        };
        Ok(archives.files().iter().map(file).collect())
    })
}

impl Proposal {
    /// Neither build runs, and the archives can have any contents.
    pub(crate) fn build_with(
        self,
        confirmed: &str,
        store: &Store,
        capacity: Capacity,
        run: impl FnMut(&Tools, &Path, &Offline<'_>, &Recipe) -> Result<Sha>,
    ) -> Result<Prepared> {
        let unpack = |p: &Self| unpacked(store, &p.record, &p.start.home, capacity);
        self.build_from(confirmed, store, capacity, unpack, run)
    }
}

pub(crate) fn archives(packages: &[&str]) -> Tree {
    let file = |name: &&str| (format!("{name}.crate"), File::new(false, name.as_bytes()));
    Tree::new(packages.iter().map(file).collect()).unwrap()
}

/// Give a build archives that no Cargo.lock has to name.
pub(crate) fn attach(proposal: &mut Proposal, archives: &Tree) {
    let sha = archives.digest().to_owned().try_into().unwrap();
    proposal.record.recipe.packages_digest = Some(sha);
    proposal.supply(archives.clone()).unwrap();
}

/// The approval of a build with these archives.
pub(crate) fn approved(archives: &Tree) -> Record {
    let mut recipe = rust::recipe("units", "/usr/bin/gcc");
    let sha = |text: &str| Sha::try_from(text.to_owned()).unwrap();
    if !archives.files().is_empty() {
        recipe.packages_digest = Some(sha(archives.digest()));
    }
    let some = sha(&"a".repeat(64));
    let cargo = Tool {
        sha256: some.clone(),
        bytes: 1,
        executable: true,
    };
    let tools = [("/tools/bin/cargo".into(), cargo)].into();
    Record::new(some.clone(), &project(), &[], recipe, tools, some).unwrap()
}

/// The unpacked files of these packages. Nothing runs.
pub(crate) fn offline<'a>(store: &'a Store, packages: &[&str]) -> Offline<'a> {
    let archives = archives(packages);
    unpacked(store, &approved(&archives), &archives, roomy()).unwrap()
}

/// A registry archive, always with the same bytes. A member without text is a
/// link.
pub(crate) fn archive(members: &[(&str, Option<&str>)]) -> Vec<u8> {
    let mut child = std::process::Command::new("/usr/bin/python3")
        .env_clear()
        .current_dir("/")
        .args([
            "-I",
            "-S",
            "-c",
            r#"
import gzip, io, json, sys, tarfile
packed = io.BytesIO()
with tarfile.open(mode="w", fileobj=packed, format=tarfile.GNU_FORMAT) as tar:
    for path, text in json.load(sys.stdin):
        member = tarfile.TarInfo(path)
        if text is None:
            member.type, member.linkname = tarfile.SYMTYPE, "Cargo.toml"
        data = (text or "").encode()
        member.size = len(data)
        tar.addfile(member, io.BytesIO(data))
sys.stdout.buffer.write(gzip.compress(packed.getvalue(), mtime=0))
"#,
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let members = serde_json::json!(members).to_string();
    let mut input = child.stdin.take().unwrap();
    input.write_all(members.as_bytes()).unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    output.stdout
}

/// Many data files that hardly shrink, next to an empty library.
pub(crate) fn bulk(name: &str, files: usize, bytes: usize) -> Vec<u8> {
    let output = std::process::Command::new("/usr/bin/python3")
        .env_clear()
        .current_dir("/")
        .args([
            "-I",
            "-S",
            "-c",
            r#"
import gzip, io, random, sys, tarfile
name, files, size = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
data = random.Random(name)
with gzip.GzipFile(fileobj=sys.stdout.buffer, mode="wb", compresslevel=1) as out, tarfile.open(fileobj=out, mode="w|") as tar:
    def add(path, text):
        member = tarfile.TarInfo(f"{name}-1.0.0/{path}")
        member.size = len(text)
        tar.addfile(member, io.BytesIO(text))
    add("Cargo.toml", f'[package]\nname = "{name}"\nversion = "1.0.0"\nedition = "2021"\n'.encode())
    add("src/lib.rs", b"")
    for n in range(files):
        add(f"data/{n // 100}/{n}", data.randbytes(size))
"#,
        ])
        .args([name, &files.to_string(), &bytes.to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}

/// The only dependency of these projects, without any code of others.
pub(crate) const RATE: [(&str, Option<&str>); 2] = [
    (
        "rate-1.0.0/Cargo.toml",
        Some("[package]\nname = \"rate\"\nversion = \"1.0.0\"\nedition = \"2021\"\n"),
    ),
    (
        "rate-1.0.0/src/lib.rs",
        Some("pub const FACTOR: usize = 7;"),
    ),
];

pub(crate) fn locked(data: &[u8]) -> String {
    let sha = File::new(false, data);
    format!(
        r#"version = 4

[[package]]
name = "rate"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "{}"

[[package]]
name = "units"
version = "0.1.0"
dependencies = [
 "rate",
]
"#,
        sha.digest()
    )
}

pub(super) fn source(lock: &str) -> Tree {
    let mut files = project().files().clone();
    for (name, body) in [
        ("Cargo.lock", lock),
        (
            "Cargo.toml",
            "[package]\nname = \"units\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nrate = \"1\"\n",
        ),
        (
            "src/lib.rs",
            "pub fn cost(n: usize) -> usize { n * rate::FACTOR }",
        ),
    ] {
        files.insert(name.into(), File::new(false, body.as_bytes()));
    }
    Tree::new(files).unwrap()
}

fn fixture(dir: &Path, lock: &str) -> Proposal {
    let file = dir.join("tool");
    if !file.exists() {
        program(&file);
    }
    let mut proposal = Proposal::new(
        b"inventory",
        source(lock),
        &["Cargo.lock".into()],
        rust::recipe("units", "/usr/bin/gcc"),
        fake(&file),
    )
    .unwrap();
    proposal.expect().unwrap();
    proposal
}

fn look(p: &Proposal, dir: &Path) -> Result<Found> {
    Found::look(p.review(), p.source(), dir)
}

/// The way of a command after a yes: read, check, store.
pub(crate) fn put(cache: &mut Cache, p: &mut Proposal, dir: &Path) {
    let found = look(p, dir).unwrap();
    p.supply(found.read().unwrap()).unwrap();
    cache.save(p).unwrap();
}

/// Take the archives of a build out of the private copy.
fn restored(cache: &mut Cache, p: &mut Proposal) -> bool {
    let copy = cache.restore(p.review()).unwrap();
    copy.map(|(tree, _)| p.supply(tree).unwrap()).is_some()
}

fn unusable(why: &'static str) -> Error {
    let file = NAME.into();
    Error::Packages(vec![Unusable { file, why }])
}

/// Generate only the fixed archive. The package itself is compiled exclusively
/// by Cargo inside the networkless lab.
pub(super) fn offline_library(root: &Path, store: &Store) {
    let dir = Scratch::new();
    let data = archive(&RATE);
    let lock = locked(&data);
    let cache_dir = dir.0.join("cache");
    let origin = dir.0.join("registry");
    fs::create_dir(&origin).unwrap();
    fs::write(origin.join(NAME), &data).unwrap();
    fs::write(origin.join("unrelated.crate"), b"unrelated").unwrap();
    let input = discovery::save(&source(&lock), &dir.0.join("source"));
    let build = |cold: bool| {
        let mut p = discovery::rust(&input, root);
        assert!(p.review().recipe.packages_digest.is_some());
        let mut cache = Cache::open(&cache_dir, Id::of(b"lab"), BUDGET).unwrap();
        assert_eq!(restored(&mut cache, &mut p), !cold);
        if cold {
            put(&mut cache, &mut p, &origin);
        }
        drop(cache);
        let confirm = p.review().digest();
        p.build(&confirm, store, roomy()).unwrap()
    };
    let cold = build(true);
    fs::remove_dir_all(origin.as_path()).unwrap();
    let warm = build(false);
    assert_eq!(cold.record(), warm.record());
    assert_eq!(cold.artifact(), warm.artifact());
    assert_eq!(warm.packages().files()[NAME].bytes(), data);
    println!(
        "Cold and offline archive builds produced {}",
        &**warm.artifact()
    );
}

#[test]
fn retry_empty_cache_but_never_adopt_unmarked_files() {
    let dir = Scratch::new();
    let parent = dir.0.join("parent");
    fs::create_dir(&parent).unwrap();
    let cache = parent.join("cache");
    let open = || Cache::open(&cache, Id::of(b"retry"), BUDGET);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(open().err(), Some(Error::Storage));
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    drop(open().unwrap());
    fs::remove_file(cache.join("owner")).unwrap();
    let database = cache.join("packages.sqlite3");
    let saved = fs::read(&database).unwrap();
    assert_eq!(open().err(), Some(Error::CacheOwner));
    assert_eq!(fs::read(&database).unwrap(), saved);
    fs::remove_file(database).unwrap();
    fs::write(cache.join("other"), b"keep").unwrap();
    assert_eq!(open().err(), Some(Error::CacheOwner));
    assert_eq!(fs::read(cache.join("other")).unwrap(), b"keep");
    assert!(!cache.join("owner").exists());
}

#[test]
fn a_first_copy_that_ends_at_any_moment_needs_no_help() {
    let dir = Scratch::new();
    put_file(&dir, b"rate");
    let open = |path: &Path| Cache::open(path, Id::of(b"scope"), BUDGET);
    let works = |path: &Path| {
        let mut cache = open(path).unwrap();
        let mut proposal = fixture(&dir.0, &locked(b"rate"));
        put(&mut cache, &mut proposal, &dir.0);
        assert!(restored(&mut cache, &mut proposal), "{path:?}");
    };
    for step in 1..=5 {
        let path = dir.0.join(format!("step{step}"));
        super::cache::END.set(step);
        assert_eq!(open(&path).err(), Some(Error::Storage));
        super::cache::END.set(0);
        works(&path);
    }
    // A full disk can take a part of the first file.
    let owner = fs::read(dir.0.join("step1/owner")).unwrap();
    let made = |name: &str, text: &[u8]| {
        let path = dir.0.join(name);
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(path.join("owner"), text).unwrap();
        path
    };
    for length in [0, 1, owner.len() - 1] {
        works(&made(&format!("part{length}"), &owner[..length]));
    }
    // Nobody takes over anything else.
    let other = made("other", b"Modern art");
    let more = made("more", &owner[..5]);
    fs::write(more.join("other"), "keep").unwrap();
    for (path, text) in [(other, &b"Modern art"[..]), (more, &owner[..5])] {
        assert_eq!(open(&path).err(), Some(Error::CacheOwner));
        assert_eq!(fs::read(path.join("owner")).unwrap(), text);
    }
}

/// One approval covers everything, because Cargo.lock names each checksum.
#[test]
fn only_the_bytes_that_were_checked_are_used() {
    let dir = Scratch::new();
    let path = dir.0.join(NAME);
    let p = fixture(&dir.0, &locked(b"data"));
    let mut none = p.review().clone();
    let expected = none.recipe.packages_digest.take();
    fs::write(&path, b"data").unwrap();
    let tree = look(&p, &dir.0).unwrap().read().unwrap();
    assert_eq!(expected.as_deref(), Some(tree.digest()));
    assert_eq!(tree.files()[NAME].bytes(), b"data");
    assert_ne!(none.digest(), p.review().digest());

    // The file can change between the question and the build, even in size.
    for (changed, why) in [
        (&b"fake"[..], "not the archive that Cargo.lock names"),
        (b"more data", "not the archive that Cargo.lock names"),
        (b"", "not the archive that Cargo.lock names"),
        (&vec![0; MAX_FILE + 1], "larger than 16 MiB"),
    ] {
        fs::write(&path, b"data").unwrap();
        let found = look(&p, &dir.0).unwrap();
        fs::write(&path, changed).unwrap();
        assert_eq!(found.read().err(), Some(unusable(why)));
    }
    fs::write(&path, b"fake").unwrap();
    let found = look(&p, &dir.0).unwrap();
    fs::write(&path, b"data").unwrap();
    assert_eq!(found.read().unwrap().digest(), tree.digest());
    let found = look(&p, &dir.0).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(found.read().err(), Some(unusable("missing")));

    // Other archives than the approved ones never get into a build.
    let mut p = fixture(&dir.0, &locked(b"data"));
    for other in [
        archives(&[]),
        archives(&["rate-1.0.0"]),
        archives(&["rate-1.0.0", "zone-0.2.1"]),
    ] {
        assert_eq!(p.supply(other), Err(Error::Approval));
    }
    let store = Store::create(&dir.0.join("store")).unwrap();
    let confirmed = p.review().digest();
    let never = |_: &Tools, _: &Path, _: &Offline<'_>, _: &Recipe| panic!("no archives");
    let built = p.build_with(&confirmed, &store, roomy(), never);
    assert_eq!(built.err(), Some(Error::PackageSource));
}

#[test]
fn a_folder_with_odd_names_neither_hangs_nor_counts() {
    let dir = Scratch::new();
    let origin = dir.0.join("another");
    fs::create_dir(&origin).unwrap();
    fs::write(origin.join("real"), b"data").unwrap();
    let path = dir.0.join(NAME);
    let p = fixture(&dir.0, &locked(b"data"));
    // Nobody is asked about such a file.
    let odd = |make: &dyn Fn()| {
        make();
        let found = look(&p, &dir.0);
        let _ = fs::remove_dir(&path);
        let _ = fs::remove_file(&path);
        found
    };
    let fifo = || {
        let mode = rustix::fs::Mode::RWXU;
        let kind = rustix::fs::FileType::Fifo;
        rustix::fs::mknodat(rustix::fs::CWD, &path, kind, mode, 0).unwrap();
    };
    let link = |to: &str| std::os::unix::fs::symlink(to, &path).unwrap();
    for (make, why) in [
        (&(|| ()) as &dyn Fn(), "missing"),
        (&|| link("nowhere"), "missing"),
        (&|| link(NAME), "cannot be read"),
        (&|| fs::create_dir(&path).unwrap(), "not a file"),
        (&fifo, "not a file"),
        (&|| link("/dev/zero"), "not a file"),
        (&|| link("another"), "not a file"),
        (
            &|| {
                let file = fs::File::create(&path).unwrap();
                file.set_len(MAX_FILE as u64 + 1).unwrap();
            },
            "larger than 16 MiB",
        ),
    ] {
        assert_eq!(odd(make).err(), Some(unusable(why)));
    }
    // Only the checksum decides, wherever the file is.
    link("another/real");
    let tree = look(&p, &dir.0).unwrap().read().unwrap();
    assert_eq!(tree.files()[NAME].bytes(), b"data");
    fs::remove_file(&path).unwrap();

    let folder = dir.0.join("link");
    std::os::unix::fs::symlink(&origin, &folder).unwrap();
    fs::rename(origin.join("real"), origin.join(NAME)).unwrap();
    for bad in [Path::new("."), &folder, &dir.0.join("none"), &path] {
        assert_eq!(look(&p, bad).err(), Some(Error::PackageSource));
    }
    let found = look(&p, &origin).unwrap();
    assert_eq!((found.dir(), found.size()), (&*origin, (1, 4)));
    // Somebody puts another folder in its place.
    fs::rename(&origin, dir.0.join("moved")).unwrap();
    assert_eq!(found.read().err(), Some(Error::PackageSource));
}

#[test]
fn everything_that_is_wrong_with_the_archives_is_named_at_once() {
    let dir = Scratch::new();
    let all = archives(&["rate-1.0.0", "zone-0.2.1", "more-1.0.0"]);
    let lock = modernflowbench_core::suite::fixture::cargo_lock(all.files());
    let p = fixture(&dir.0, &lock);
    let row = |file: &str, why| Unusable {
        file: file.into(),
        why,
    };
    fs::write(dir.0.join("rate-1.0.0.crate"), b"rate-1.0.0").unwrap();
    fs::create_dir(dir.0.join("zone-0.2.1.crate")).unwrap();
    let expected = vec![
        row("more-1.0.0.crate", "missing"),
        row("zone-0.2.1.crate", "not a file"),
    ];
    let sorted = |found: Option<Error>| {
        let Some(Error::Packages(mut list)) = found else {
            panic!("{found:?}");
        };
        list.sort_by(|a, b| a.file.cmp(&b.file));
        list
    };
    assert_eq!(sorted(look(&p, &dir.0).err()), expected);
    fs::remove_dir(dir.0.join("zone-0.2.1.crate")).unwrap();
    for name in ["zone-0.2.1.crate", "more-1.0.0.crate"] {
        fs::write(dir.0.join(name), b"other").unwrap();
    }
    let other = "not the archive that Cargo.lock names";
    let expected = [
        row("more-1.0.0.crate", other),
        row("zone-0.2.1.crate", other),
    ];
    assert_eq!(sorted(look(&p, &dir.0).unwrap().read().err()), expected);

    // Together they may only take so much memory, even if they have grown.
    for (name, file) in all.files() {
        fs::write(dir.0.join(name), file.bytes()).unwrap();
    }
    let read = |limit| look(&p, &dir.0).unwrap().within(limit);
    assert_eq!(read(30).unwrap(), all);
    let last = vec![row("zone-0.2.1.crate", "larger than 16 MiB")];
    assert_eq!(sorted(read(29).err()), last);

    // Seven of 16 MiB are more than a suite can hold. No byte is written.
    let names: Vec<_> = (0..7).map(|n| format!("p{n}-1.0.0")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let lock = modernflowbench_core::suite::fixture::cargo_lock(archives(&names).files());
    let p = fixture(&dir.0, &lock);
    for name in &names {
        let file = fs::File::create(dir.0.join(format!("{name}.crate"))).unwrap();
        file.set_len(MAX_FILE as u64).unwrap();
    }
    assert_eq!(look(&p, &dir.0).err(), Some(Error::Limit("archives")));
}

#[test]
fn unpacked_files_need_room_next_to_the_source() {
    let dir = Scratch::new();
    let mut p = fixture(&dir.0, &locked(b"data"));
    fs::write(dir.0.join(NAME), b"data").unwrap();
    p.supply(look(&p, &dir.0).unwrap().read().unwrap()).unwrap();
    // The unpacked files stay next to the source: one with its list of
    // checksums and Cargo's marker, the settings and five folders.
    let mut available = roomy();
    available.available.files = p.start.source.files().len() as u64 + 9;
    let confirm = p.review().digest();
    assert_eq!(
        p.build_with(
            &confirm,
            &Store::create(&dir.0.join("store")).unwrap(),
            available,
            |_, _, _, _| panic!("too few files")
        )
        .err(),
        Some(Error::Capacity(supervisor::Error::Insufficient(
            supervisor::Lack {
                pool: supervisor::Pool::Files,
                needs: available.available.files + 1,
                free: available.available.files,
            }
        )))
    );
}

#[test]
fn cache_rechecks_each_blob_and_separates_build_inputs() {
    let dir = Scratch::new();
    let path = dir.0.join("cache");
    let scope = Id::of(b"private");
    let open = || Cache::open(&path, scope, BUDGET).unwrap();
    let mut cache = open();
    let lock = locked(b"rate");
    let original = || fixture(&dir.0, &lock);
    let mut p = original();
    // Nobody else can use the folder meanwhile, and no other scope ever.
    assert_eq!(Cache::open(&path, scope, BUDGET).err(), Some(Error::Busy));
    put_file(&dir, b"rate");
    put(&mut cache, &mut p, &dir.0);
    let saved = |other: &Proposal| cache.saved(other.review()).unwrap().is_some();
    let mut other = original();
    other.record.manifest_digest = "3".repeat(64).try_into().unwrap();
    other.record.snapshot_digest = other.record.manifest_digest.clone();
    assert!(saved(&other));
    for change in ["recipe", "tools", "platform", "lock", "driver", "limits"] {
        let mut other = original();
        let r = &mut other.record;
        match change {
            "recipe" => r.recipe.argv.push("--verbose".into()),
            "tools" => r.tools.clear(),
            "platform" => r.platform.clear(),
            "lock" => r.lockfiles.clear(),
            "limits" => r.limits.timeout_seconds += 1,
            _ => r.driver_digest = "0".repeat(64).try_into().unwrap(),
        }
        assert!(!saved(&other), "{change}");
    }
    let scoped = Cache::open(&dir.0.join("other"), Id::of(b"other"), BUDGET).unwrap();
    assert_ne!(scoped.key(p.review()), cache.key(p.review()));
    drop(cache);
    let other = Cache::open(&path, Id::of(b"other"), BUDGET);
    assert_eq!(other.err(), Some(Error::CacheOwner));
    fs::remove_file(dir.0.join(NAME)).unwrap();
    let mut cache = open();
    let mut q = original();
    assert!(restored(&mut cache, &mut q));
    assert_eq!(q.review(), p.review());
    assert_eq!(q.start.home, p.start.home);
    drop(cache);
    let poison = rusqlite::Connection::open(path.join("packages.sqlite3")).unwrap();
    poison
        .execute(
            "INSERT INTO archives SELECT bundle, 'extra', body, saved, used, tick FROM archives",
            [],
        )
        .unwrap();
    let gone = || open().restore(original().review()).unwrap().is_none();
    assert!(gone());
    poison
        .execute("DELETE FROM archives WHERE file='extra'", [])
        .unwrap();
    poison
        .execute("UPDATE archives SET body=?1", [&b"fake"[..]])
        .unwrap();
    drop(poison);
    assert!(gone());
    // A copy that somebody changed is as good as gone. The next one replaces it.
    put_file(&dir, b"rate");
    put(&mut open(), &mut original(), &dir.0);
    assert!(!gone());
}

fn put_file(dir: &Scratch, data: &[u8]) {
    fs::write(dir.0.join(NAME), data).unwrap();
}

#[test]
fn cache_keeps_recent_bundles_within_both_limits() {
    for (entries, bytes) in [(2, 100), (8, 8)] {
        let dir = Scratch::new();
        let budget = Budget {
            entries,
            bytes,
            ..BUDGET
        };
        let path = dir.0.join("cache");
        let scope = Id::of(b"scope");
        let mut cache = Cache::open(&path, scope, budget).unwrap();
        let copy = |data: &[u8]| fixture(&dir.0, &locked(data));
        let add = |cache: &mut Cache, data: &[u8]| {
            let mut p = copy(data);
            fs::write(dir.0.join(NAME), data).unwrap();
            put(cache, &mut p, &dir.0);
            p
        };
        add(&mut cache, b"aaaa");
        let active = add(&mut cache, b"bbbb");
        assert!(restored(&mut cache, &mut copy(b"aaaa")));
        add(&mut cache, b"cccc");
        let usage = cache.usage().unwrap();
        assert_eq!((usage.entries, usage.bytes), (2, 8));
        assert!(!restored(&mut cache, &mut copy(b"bbbb")));
        assert!(restored(&mut cache, &mut copy(b"aaaa")));
        assert!(restored(&mut cache, &mut copy(b"cccc")));
        assert_eq!(active.start.home.files()[NAME].bytes(), b"bbbb");
        drop(cache);
        let mut smaller = Cache::open(
            &path,
            scope,
            Budget {
                entries: 1,
                ..budget
            },
        )
        .unwrap();
        assert_eq!(smaller.usage().unwrap().entries, 1);
        assert!(restored(&mut smaller, &mut copy(b"cccc")));
        drop(smaller);
        let db = rusqlite::Connection::open(path.join("packages.sqlite3")).unwrap();
        db.execute("UPDATE archives SET used=0", []).unwrap();
        drop(db);
        let mut expired = Cache::open(&path, scope, budget).unwrap();
        assert!(!restored(&mut expired, &mut copy(b"cccc")));
    }
}

#[test]
fn package_set_is_atomic_and_disposable() {
    let dir = Scratch::new();
    let path = dir.0.join("cache");
    let data = vec![1; 65536];
    let base = locked(&data);
    let lock = format!(
        "{base}{}",
        base[base.find("[[package]]").unwrap()..base.rfind("[[package]]").unwrap()]
            .replacen("rate", "extra", 1)
    );
    for name in [NAME, "extra-1.0.0.crate"] {
        fs::write(dir.0.join(name), &data).unwrap();
    }
    let open = |entries, bytes| {
        Cache::open(
            &path,
            Id::of(b"scope"),
            Budget {
                entries,
                bytes,
                ..BUDGET
            },
        )
        .unwrap()
    };
    let mut p = fixture(&dir.0, &lock);
    p.supply(look(&p, &dir.0).unwrap().read().unwrap()).unwrap();
    for (entries, bytes, limit) in [(1, 131072, "cache entries"), (2, 131071, "cache bytes")] {
        assert_eq!(open(entries, bytes).save(&p), Err(Error::Limit(limit)));
    }
    let mut cache = open(2, 131072);
    assert_eq!(cache.usage().unwrap().entries, 0);
    cache.save(&p).unwrap();
    let used = cache.usage().unwrap();
    assert_eq!((used.entries, used.bytes), (2, 131072));
    drop(cache);
    let reclaimed = open(1, 131072).usage().unwrap();
    assert_eq!(reclaimed.entries, 0);
    assert!(reclaimed.database_bytes < used.database_bytes);
    let store = Store::create(&dir.0.join("store")).unwrap();
    let confirmed = p.review().digest();
    let mut calls = 0;
    let result = p
        .build_with(&confirmed, &store, roomy(), |_, source, packages, _| {
            calls += 1;
            let (_, root) = packages.mounts().next().unwrap();
            for name in ["rate", "extra"] {
                let file = root.join(name.to_owned() + "-1.0.0/src/lib.rs");
                assert_eq!(fs::read(file).unwrap(), data);
            }
            // Its own copy of the project, but the same packages.
            assert_eq!(copies(&dir), 2);
            fs::remove_file(source.join("README.md")).unwrap();
            Ok("a".repeat(64).try_into().unwrap())
        })
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(result.packages().files()[NAME].bytes(), data);
}

#[test]
fn a_disk_that_fills_up_keeps_older_sets_and_no_part_of_a_new_one() {
    let dir = Scratch::new();
    let mut cache = Cache::open(&dir.0.join("cache"), Id::of(b"scope"), BUDGET).unwrap();
    put_file(&dir, b"rate");
    let small = || fixture(&dir.0, &locked(b"rate"));
    put(&mut cache, &mut small(), &dir.0);
    // The first of these two still fits.
    let files = [("more-1.0.0.crate", 4), (NAME, 1 << 17)];
    let files = files.map(|(name, size)| (name.to_owned(), File::new(false, &vec![1; size])));
    let files = Tree::new(files.into()).unwrap();
    let lock = modernflowbench_core::suite::fixture::cargo_lock(files.files());
    let mut large = fixture(&dir.0, &lock);
    large.supply(files).unwrap();
    cache.fill(8);
    assert_eq!(cache.save(&large), Err(Error::Storage));
    assert_eq!(cache.saved(large.review()), Ok(None));
    assert_eq!(cache.usage().unwrap().entries, 1);
    assert!(restored(&mut cache, &mut small()));
    // Somebody makes room.
    cache.fill(1000);
    cache.save(&large).unwrap();
    assert!(restored(&mut cache, &mut large));
}

/// Folders in the store of a test.
fn copies(dir: &Scratch) -> usize {
    fs::read_dir(dir.0.join("store/copies")).unwrap().count()
}

#[test]
fn only_the_approved_archives_are_unpacked() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let (none, one) = (archives(&[]), archives(&["rate-1.0.0"]));
    let mut other = one.files().clone();
    other.insert("rate-1.0.0.crate".into(), File::new(false, b"other"));
    let changed = Tree::new(other).unwrap();
    let more = archives(&["rate-1.0.0", "extra-1.0.0"]);
    for (record, archives) in [
        (&one, &none),
        (&one, &changed),
        (&one, &more),
        (&none, &one),
    ] {
        let result = Offline::with(&store, &approved(record), archives, roomy(), |_| {
            panic!("not approved")
        });
        assert_eq!(result.err(), Some(Error::Invalid(Refusal::Mismatch)));
    }
    // Nothing starts with another tool than the approved one.
    let cargo = dir.0.join("cargo");
    program(&cargo);
    let tools = fake(&cargo).inspect().unwrap();
    fs::remove_file(&cargo).unwrap();
    let result = Offline::open(&store, &tools, &approved(&one), &one, roomy());
    let changed = || Some(Error::Tool("/tools/bin/cargo".into()));
    assert_eq!(result.err(), changed());
    assert_eq!(tools.during(|| -> Result<()> { panic!() }).err(), changed());
    program(&cargo);
    let tools = fake(&cargo).inspect().unwrap();
    let result = tools.during(|| {
        fs::remove_file(&cargo).unwrap();
        Ok(())
    });
    assert_eq!(result.err(), changed());
    store.tidy().unwrap();
    // Without packages nothing changes for a project, and nothing is needed.
    let mut empty = roomy();
    empty.available = supervisor::Limits::default();
    let result = Offline::with(&store, &approved(&none), &none, empty, |_| {
        panic!("nothing")
    });
    let offline = result.unwrap();
    assert_eq!(offline.mounts().count(), 0);
    offline.check().unwrap();
    let claim = supervisor::Limits::FIXTURE;
    assert_eq!(offline.claim(claim), claim);
    assert_eq!(copies(&dir), 0);
}

#[test]
fn unpacked_packages_stay_as_they_are_until_the_end() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let archives = archives(&["rate-1.0.0"]);
    let packages = offline(&store, &["rate-1.0.0"]);
    let places: Vec<_> = packages
        .mounts()
        .map(|(place, _)| place.to_owned())
        .collect();
    assert_eq!(places, ["/packages", "/.cargo"]);
    let (_, root) = packages.mounts().next().unwrap();
    let (_, settings) = packages.mounts().last().unwrap();
    let list = fs::read(root.join("rate-1.0.0/.cargo-checksum.json")).unwrap();
    let sha = archives.files()["rate-1.0.0.crate"].digest();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&list).unwrap(),
        serde_json::json!({"files": {"src/lib.rs": sha}, "package": sha})
    );
    let mark = fs::read_to_string(root.join("rate-1.0.0/.cargo-ok"));
    assert_eq!(mark.unwrap(), r#"{"v":1}"#);
    assert_eq!(
        fs::read_to_string(settings.join("config.toml")).unwrap(),
        "[source.crates-io]\nreplace-with = \"prepared\"\n[source.prepared]\ndirectory = \"/packages\"\n"
    );
    // Another trial and its end change nothing.
    store.tidy().unwrap();
    packages.check().unwrap();
    drop(packages);
    assert_eq!(copies(&dir), 0);

    type Change = fn(&Path, &Path);
    let changes: [Change; 7] = [
        |source, _| fs::write(source, b"other bytes").unwrap(),
        |source, _| fs::write(source, b"rate-1.0.0").unwrap(),
        |source, _| fs::remove_file(source).unwrap(),
        |source, _| fs::set_permissions(source, fs::Permissions::from_mode(0o700)).unwrap(),
        // Cargo would run this one.
        |source, _| fs::write(source.with_file_name("../build.rs"), b"").unwrap(),
        |source, _| fs::create_dir(source.with_file_name("more")).unwrap(),
        |_, settings| fs::write(settings.join("config"), b"").unwrap(),
    ];
    for (number, change) in changes.into_iter().enumerate() {
        let packages = offline(&store, &["rate-1.0.0"]);
        let folders: Vec<_> = packages.mounts().map(|(_, path)| path).collect();
        packages.check().unwrap();
        change(&folders[0].join("rate-1.0.0/src/lib.rs"), folders[1]);
        let changed = Some(Error::Tool("/packages".into()));
        assert_eq!(packages.check().err(), changed, "{number}");
    }
    store.tidy().unwrap();
    assert_eq!(copies(&dir), 0);
}

#[test]
fn a_build_stops_when_its_packages_change() {
    let dir = Scratch::new();
    let lock = locked(b"data");
    fs::write(dir.0.join(NAME), b"data").unwrap();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let mut cache = Cache::open(&dir.0.join("cache"), Id::of(b"change"), BUDGET).unwrap();
    let change = |packages: &Offline<'_>| {
        let (_, root) = packages.mounts().next().unwrap();
        fs::write(root.join("rate-1.0.0/src/lib.rs"), b"fake").unwrap();
    };
    // Before the first build, during it and during the second one.
    for changed in 0..=2 {
        let mut p = fixture(&dir.0, &lock);
        put(&mut cache, &mut p, &dir.0);
        let confirmed = p.review().digest();
        let unpack = |p: &Proposal| {
            let packages = unpacked(&store, &p.record, &p.start.home, roomy())?;
            if changed == 0 {
                change(&packages);
            }
            Ok(packages)
        };
        let mut calls = 0;
        let run = |_: &Tools, _: &Path, packages: &Offline<'_>, _: &Recipe| {
            calls += 1;
            if calls == changed {
                change(packages);
            }
            Ok("a".repeat(64).try_into().unwrap())
        };
        let result = p.build_from(&confirmed, &store, roomy(), unpack, run);
        assert_eq!(result.err(), Some(Error::Tool("/packages".into())));
        assert_eq!(calls, changed);
    }
}

#[test]
fn unpacking_needs_room_for_the_archives_and_the_files() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let archives = archives(&["rate-1.0.0"]);
    let record = approved(&archives);
    let short = |change: fn(&mut supervisor::Limits)| {
        let mut room = roomy();
        // Exactly what the unpacked files need next to a service.
        room.available.scratch_bytes = (256 << 20) + 4 * 4096;
        room.available.files = 1 + 9;
        change(&mut room.available);
        let result = unpacked(&store, &record, &archives, room);
        store.tidy().unwrap();
        match result.err() {
            None => None,
            Some(Error::Capacity(supervisor::Error::Insufficient(lack))) => {
                Some((lack.pool, lack.needs - lack.free))
            }
            other => panic!("{other:?}"),
        }
    };
    use supervisor::Pool::{Files, RamBytes, ScratchBytes};
    assert_eq!(short(|_| ()), None);
    assert_eq!(short(|room| room.ram_bytes -= 1), Some((RamBytes, 1)));
    assert_eq!(short(|room| room.files -= 1), Some((Files, 1)));
    assert_eq!(short(|room| room.files = 1), Some((Files, 1)));
    assert_eq!(
        short(|room| room.scratch_bytes -= 1),
        Some((ScratchBytes, 1))
    );
    let archive_only = short(|room| room.scratch_bytes = 256 << 20);
    assert_eq!(archive_only, Some((ScratchBytes, 4096)));
}

/// A person is only asked when there is room for the largest packages, because
/// nobody knows yet what is in the archives.
#[test]
fn the_space_for_unknown_files_is_the_most_that_they_can_take() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let archives = archives(&["rate-1.0.0"]);
    let record = approved(&archives);
    let blocks = (96 << 20) + 20_000 * 4096;
    let most = supervisor::Limits {
        cpu_millis: 1000,
        ram_bytes: (512 + 96) << 20,
        processes: LIMITS.tasks,
        scratch_bytes: (256 << 20) + blocks,
        files: 1 + 40_000,
    };
    assert_eq!(Offline::demand(&record, &archives), Some(most));
    let mut room = roomy();
    room.available = most;
    assert!(unpacked(&store, &record, &archives, room).is_ok());

    // They stay next to whatever runs afterwards. The helper ends before.
    let agent = supervisor::Limits {
        cpu_millis: 2000,
        ram_bytes: 1 << 20,
        processes: 2000,
        scratch_bytes: 1 << 30,
        files: 7,
    };
    let both = supervisor::Limits {
        ram_bytes: most.ram_bytes,
        scratch_bytes: (1 << 30) + blocks,
        files: 7 + 40_000,
        ..agent
    };
    assert_eq!(Offline::beside(&record, &archives, agent), both);
    let none = Tree::default();
    assert_eq!(Offline::demand(&approved(&none), &none), None);
    assert_eq!(Offline::beside(&approved(&none), &none, agent), agent);
}

fn refused(package: &str, why: &'static str) -> Option<Error> {
    let file = format!("{package}.crate");
    Some(Error::Archive(Unusable { file, why }))
}

const TOTAL: Option<Error> = Some(Error::Limit("packages"));
const PATH: &str = "has a file path that cannot be used";

/// What the helper sends for two archives.
const SENT_EXTRA: &str = "\"extra-1.0.0.crate\"\n[\"run\",true,0]\n";
const SENT_RATE: &str = "\"rate-1.0.0.crate\"\n[\"src/lib.rs\",false,4]\nrate";

fn sent(text: &str, status: Option<i32>) -> Option<Error> {
    let known = archives(&["rate-1.0.0", "extra-1.0.0"]);
    receive(text.as_bytes(), &known, || Ok(status)).err()
}

#[test]
fn a_refused_archive_comes_with_its_name_and_a_fixed_reason() {
    let both = SENT_EXTRA.to_owned() + SENT_RATE;
    let begun = SENT_EXTRA.len() + SENT_RATE.find('\n').unwrap() + 1;
    let first = SENT_EXTRA.find('\n').unwrap() + 1;
    for (status, why) in [
        (4, "is cut off"),
        (
            5,
            "is damaged or has another format than the archives of cargo package",
        ),
        (6, "has something after its end"),
        (7, "has an entry for a folder, a link or a device"),
        (8, PATH),
        (9, "has a file with unusual permissions"),
        (10, "has a file with more than 16 MiB"),
    ] {
        // After the last file, in the middle of it, before it, and the same in
        // the other archive.
        for (end, package) in [
            (both.len(), "rate-1.0.0"),
            (both.len() - 1, "rate-1.0.0"),
            (begun, "rate-1.0.0"),
            (SENT_EXTRA.len(), "extra-1.0.0"),
            (first, "extra-1.0.0"),
        ] {
            let found = sent(&both[..end], Some(status));
            assert_eq!(found, refused(package, why), "{end}");
        }
    }
    assert_eq!(sent(&both, Some(3)), TOTAL);
    // Any other end says nothing about an archive.
    for status in [None, Some(i32::MIN), Some(-1), Some(1), Some(2), Some(11)] {
        assert_eq!(sent(&both, status), Some(Error::Sandbox));
    }
    for status in 3..11 {
        assert_eq!(sent("", Some(status)), Some(Error::Sandbox));
        assert_eq!(sent(SENT_RATE, Some(status)), Some(Error::Sandbox));
        // An unknown archive, one that has come before, and lines that say
        // nothing. The reason could belong to any archive then.
        for line in [
            "\"other-1.0.0.crate\"",
            "\"rate-1.0.0\"",
            "\"extra-1.0.0.crate\"",
            r#"["src/lib.rs",false,-1]"#,
            r#"["src/lib.rs",false]"#,
            r#"["rate-1.0.0","src/lib.rs",false,0]"#,
            r#"["\udc80",false,0]"#,
            "text",
            "",
        ] {
            let found = sent(&format!("{SENT_EXTRA}{line}\n{SENT_RATE}"), Some(status));
            assert_eq!(found, Some(Error::Sandbox), "{line}");
        }
    }
}

#[test]
fn the_host_checks_everything_that_the_helper_sends() {
    let known = archives(&["rate-1.0.0", "extra-1.0.0"]);
    let both = SENT_EXTRA.to_owned() + SENT_RATE;
    let files = [
        ("extra-1.0.0/run".to_owned(), File::new(true, b"")),
        (
            "rate-1.0.0/src/lib.rs".to_owned(),
            File::new(false, b"rate"),
        ),
    ];
    let found = receive(both.as_bytes(), &known, || Ok(Some(0)));
    assert_eq!(found, Ok(files.into()));
    // The helper stopped before the last archive or in the middle of a file,
    // for example without any memory left.
    let begun = SENT_EXTRA.len() + SENT_RATE.find('\n').unwrap() + 1;
    for end in (0..both.len()).filter(|end| *end != begun) {
        let found = sent(&both[..end], Some(0));
        assert_eq!(found, Some(Error::Sandbox), "{end}");
    }
    let row = "[\"src/lib.rs\",false,4]\nrate";
    assert_eq!(sent(&format!("{row}{both}"), Some(0)), Some(Error::Sandbox));
    // The host stops here, so the status of the helper means nothing.
    let long = format!("[\"{}\",false,0]\n", "a".repeat(16 << 10));
    let big = format!("[\"big\",false,{}]\n", MAX_FILE + 1);
    for (row, why) in [
        (row, "has two files with the same path"),
        (&long, PATH),
        (&big, "has a file with more than 16 MiB"),
    ] {
        for status in [None, Some(0), Some(1), Some(4)] {
            let found = sent(&format!("{both}{row}"), status);
            assert_eq!(found, refused("rate-1.0.0", why));
        }
    }
    let rows = |count| -> String {
        let more = (2..count).map(|n| format!("[\"{n}\",false,0]\n"));
        both.clone() + &more.collect::<String>()
    };
    assert_eq!(sent(&rows(MAX_FILES), Some(0)), None);
    assert_eq!(sent(&rows(MAX_FILES + 1), Some(0)), TOTAL);

    // Together with the settings they have to be a valid tree.
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let record = approved(&known);
    let arrange = |paths: &[&str]| {
        let file = |path: &&str| ((*path).to_owned(), File::new(false, b"x"));
        let files = paths.iter().map(file).collect();
        Offline::with(&store, &record, &known, roomy(), |_| Ok(files))
            .map(drop)
            .err()
    };
    assert_eq!(
        arrange(&["rate-1.0.0/src/lib.rs", "extra-1.0.0/.gitignore"]),
        None
    );
    for path in [
        "rate-1.0.0/../../escape",
        "rate-1.0.0//etc/passwd",
        "rate-1.0.0/",
        "rate-1.0.0/.cargo-checksum.json",
        "rate-1.0.0/.cargo-ok",
        "rate-1.0.0/.cargo-ok/a",
        "rate-1.0.0/.git/config",
        // A file cannot also be a folder.
        "rate-1.0.0/a/b",
    ] {
        let found = arrange(&["extra-1.0.0/a", "rate-1.0.0/a", path]);
        assert_eq!(found, refused("rate-1.0.0", PATH), "{path}");
    }
    for path in ["rate-1.0.0", "other-1.0.0/src/lib.rs"] {
        let found = arrange(&["rate-1.0.0/a", path]);
        assert_eq!(found, Some(Error::Sandbox), "{path}");
    }
    let many: Vec<_> = (0..MAX_FILES).map(|n| format!("rate-1.0.0/{n}")).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    assert_eq!(arrange(&many), TOTAL);
}

/// The controller keeps all files in memory until they are complete. Nobody may
/// send more than it has asked for.
#[test]
fn the_host_keeps_no_more_than_a_project_can_have() {
    let known = archives(&["rate-1.0.0"]);
    let mut helper: Box<dyn Read> = Box::new(&b"\"rate-1.0.0.crate\"\n"[..]);
    for n in 0..MAX_BYTES / MAX_FILE {
        let line = format!("[\"{n}\",false,{MAX_FILE}]\n").into_bytes();
        let file = io::repeat(0).take(MAX_FILE as u64);
        helper = Box::new(helper.chain(io::Cursor::new(line)).chain(file));
    }
    let mut rest = &b"[\"more\",false,1]\n!"[..];
    let helper = BufReader::new(helper.chain(&mut rest));
    assert_eq!(receive(helper, &known, || Ok(None)).err(), TOTAL);
    assert!(rest.is_empty(), "the files before are allowed");
}

#[test]
#[ignore = "requires user systemd and Bubblewrap"]
fn archives_are_unpacked_in_the_sandbox() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let tools = Installation::system().unwrap().inspect().unwrap();
    let unpack = |data: &[u8]| {
        let archives = Tree::new([(NAME.to_owned(), File::new(false, data))].into()).unwrap();
        let record = approved(&archives);
        let result = Offline::open(&store, &tools, &record, &archives, roomy());
        result.map(|packages| {
            let (_, root) = packages.mounts().next().unwrap();
            fs::read_to_string(root.join("rate-1.0.0/src/lib.rs")).unwrap()
        })
    };
    let good = archive(&RATE);
    assert_eq!(unpack(&good), Ok("pub const FACTOR: usize = 7;".into()));
    let with = |path, text| {
        let [toml, code] = RATE;
        archive(&[toml, code, (path, text)])
    };
    for (data, why) in [
        (
            with("rate-1.0.0/link", None),
            "has an entry for a folder, a link or a device",
        ),
        (
            with("rate-1.0.0/src/lib.rs", Some("twice")),
            "has two files with the same path",
        ),
        (with("rate-1.0.0/../../escape", Some("")), PATH),
        (with("/etc/escape", Some("")), PATH),
        (with("other-1.0.0/src/lib.rs", Some("")), PATH),
        (
            b"not an archive".to_vec(),
            "is damaged or has another format than the archives of cargo package",
        ),
        // Cut in the middle and right before the end.
        (good[..good.len() / 2].to_vec(), "is cut off"),
        (good[..good.len() - 9].to_vec(), "is cut off"),
        // Cargo would only read the first part.
        (good.repeat(2), "has something after its end"),
    ] {
        assert_eq!(unpack(&data).err(), refused("rate-1.0.0", why));
    }
    store.tidy().unwrap();
    assert_eq!(copies(&dir), 0);
}
