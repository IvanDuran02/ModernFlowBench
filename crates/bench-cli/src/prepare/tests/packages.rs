use super::*;
use crate::broker::Id;
use modernflowbench_core::suite::{MAX_BYTES, MAX_FILE, MAX_FILES};
use rust::offline::{Place, finish, read};
use std::io::Write;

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

pub(crate) fn attach(proposal: &mut Proposal, archives: &Tree) {
    proposal.attach(archives.clone()).unwrap();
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
    Proposal::new(
        b"inventory",
        source(lock),
        &["Cargo.lock".into()],
        rust::recipe("units", "/usr/bin/gcc"),
        fake(&file),
    )
    .unwrap()
}

fn put(cache: &mut Cache, p: &mut Proposal, dir: &Path) {
    let fetch = cache.local(p, dir).unwrap();
    let confirm = fetch.digest();
    fetch.populate(&confirm).unwrap();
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
        assert!(p.needs_packages);
        let mut cache = Cache::open(&cache_dir, Id::of(b"lab"), BUDGET).unwrap();
        assert_eq!(cache.restore(&mut p).unwrap(), !cold);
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
fn fetch_binds_origin_sizes_and_locked_bytes() {
    let dir = Scratch::new();
    let path = dir.0.join(NAME);
    let origin = dir.0.join("another");
    fs::create_dir(&origin).unwrap();
    let cache_dir = dir.0.join("cache");
    let scope = Id::of(b"personal");
    let mut cache = Cache::open(&cache_dir, scope, BUDGET).unwrap();
    assert!(Cache::open(&cache_dir, scope, BUDGET).is_err());
    let lock = locked(b"data");
    let mut p = fixture(&dir.0, &lock);
    let before = p.review().digest();
    assert_eq!(
        cache.local(&mut p, &dir.0).err(),
        Some(Error::Package(NAME.into()))
    );
    for file in [&path, &origin.join(NAME)] {
        fs::write(file, b"data").unwrap();
    }
    assert_eq!(
        cache.local(&mut p, Path::new(".")).err(),
        Some(Error::PackageSource)
    );
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(&origin, &link).unwrap();
    assert_eq!(cache.local(&mut p, &link).err(), Some(Error::PackageSource));
    let fetch = cache.local(&mut p, &dir.0).unwrap();
    let (root, packs) = fetch.review();
    assert_eq!(root, dir.0);
    let [pkg] = packs else { panic!() };
    assert_eq!((&*pkg.name, &*pkg.version, pkg.bytes), ("rate", "1.0.0", 4));
    assert_eq!(&*pkg.sha256, File::new(false, b"data").digest());
    let approval = fetch.digest();
    assert_eq!(fetch.populate(&before), Err(Error::Approval));
    assert_eq!(
        cache.local(&mut p, &origin).unwrap().populate(&approval),
        Err(Error::Approval)
    );
    fs::write(&path, b"more data").unwrap();
    assert_eq!(
        cache.local(&mut p, &dir.0).unwrap().populate(&approval),
        Err(Error::Approval)
    );
    let larger = cache.local(&mut p, &dir.0).unwrap();
    let confirm = larger.digest();
    fs::write(&path, b"data").unwrap();
    assert_eq!(larger.populate(&confirm), Err(Error::Package(NAME.into())));
    let fetch = cache.local(&mut p, &dir.0).unwrap();
    fs::write(&path, b"fake").unwrap();
    assert_eq!(fetch.populate(&approval), Err(Error::Package(NAME.into())));
    assert_eq!(cache.usage().unwrap().bytes, 0);
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(origin.join(NAME), &path).unwrap();
    assert!(cache.local(&mut p, &dir.0).is_err());
    fs::remove_file(&path).unwrap();
    fs::File::create(&path)
        .unwrap()
        .set_len((16 << 20) + 1)
        .unwrap();
    assert_eq!(
        cache.local(&mut p, &dir.0).err(),
        Some(Error::Package(NAME.into()))
    );
    fs::write(&path, b"data").unwrap();
    let fetch = cache.local(&mut p, &origin).unwrap();
    let confirm = fetch.digest();
    fs::rename(&origin, dir.0.join("moved")).unwrap();
    let result = fetch.populate(&confirm);
    assert_eq!(result, Err(Error::PackageSource));
    put(&mut cache, &mut p, &dir.0);
    assert_ne!(p.review().digest(), before);
    assert_eq!(
        p.review().recipe.packages_digest.as_deref(),
        Some(p.start.home.digest())
    );
    assert!(cache.restore(&mut p).is_err());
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
            supervisor::Pool::Files,
            1
        )))
    );
    drop(cache);
    assert!(Cache::open(&cache_dir, Id::of(b"foreign"), BUDGET).is_err());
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
    let key = cache.key(&p);
    let mut other = original();
    other.record.manifest_digest = "3".repeat(64).try_into().unwrap();
    other.record.snapshot_digest = other.record.manifest_digest.clone();
    assert_eq!(cache.key(&other), key);
    for change in ["recipe", "tools", "platform", "lock", "driver"] {
        let mut other = original();
        let r = &mut other.record;
        match change {
            "recipe" => r.recipe.argv.push("--verbose".into()),
            "tools" => r.tools.clear(),
            "platform" => r.platform.clear(),
            "lock" => r.lockfiles.clear(),
            _ => r.driver_digest = "0".repeat(64).try_into().unwrap(),
        }
        assert_ne!(cache.key(&other), key, "{change}");
    }
    let other_scope = Cache::open(&dir.0.join("other"), Id::of(b"other"), BUDGET).unwrap();
    assert_ne!(other_scope.key(&p), key);
    fs::write(dir.0.join(NAME), b"rate").unwrap();
    put(&mut cache, &mut p, &dir.0);
    drop(cache);
    fs::remove_file(dir.0.join(NAME)).unwrap();
    let mut cache = open();
    let mut q = original();
    assert!(cache.restore(&mut q).unwrap());
    assert_eq!(q.review(), p.review());
    assert!(q.with_limits(LIMITS).is_err());
    drop(cache);
    let poison = rusqlite::Connection::open(path.join("packages.sqlite3")).unwrap();
    poison
        .execute(
            "INSERT INTO archives SELECT bundle, 'extra', body, used, tick FROM archives",
            [],
        )
        .unwrap();
    assert_eq!(open().restore(&mut original()), Err(Error::Storage));
    poison
        .execute("DELETE FROM archives WHERE file='extra'", [])
        .unwrap();
    poison
        .execute("UPDATE archives SET body=?1", [&b"fake"[..]])
        .unwrap();
    drop(poison);
    assert_eq!(
        open().restore(&mut original()),
        Err(Error::Package(NAME.into()))
    );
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
        assert!(cache.restore(&mut copy(b"aaaa")).unwrap());
        add(&mut cache, b"cccc");
        let usage = cache.usage().unwrap();
        assert_eq!((usage.entries, usage.bytes), (2, 8));
        assert!(!cache.restore(&mut copy(b"bbbb")).unwrap());
        assert!(cache.restore(&mut copy(b"aaaa")).unwrap());
        assert!(cache.restore(&mut copy(b"cccc")).unwrap());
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
        assert!(smaller.restore(&mut copy(b"cccc")).unwrap());
        drop(smaller);
        let db = rusqlite::Connection::open(path.join("packages.sqlite3")).unwrap();
        db.execute("UPDATE archives SET used=0", []).unwrap();
        drop(db);
        let mut expired = Cache::open(&path, scope, budget).unwrap();
        assert!(!expired.restore(&mut copy(b"cccc")).unwrap());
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
    assert_eq!(
        open(1, 131072).local(&mut p, &dir.0).err(),
        Some(Error::Limit("cache entries"))
    );
    assert_eq!(
        open(2, 131071).local(&mut p, &dir.0).err(),
        Some(Error::Limit("cache bytes"))
    );
    let mut cache = open(2, 131072);
    let fetch = cache.local(&mut p, &dir.0).unwrap();
    let grant = fetch.digest();
    fs::write(dir.0.join("extra-1.0.0.crate"), b"changed").unwrap();
    assert!(fetch.populate(&grant).is_err());
    assert_eq!(cache.usage().unwrap().entries, 0);
    fs::write(dir.0.join("extra-1.0.0.crate"), &data).unwrap();
    put(&mut cache, &mut p, &dir.0);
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
            Some(Error::Capacity(supervisor::Error::Insufficient(pool, missing))) => {
                Some((pool, missing))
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

#[test]
fn the_host_checks_everything_that_the_helper_sends() {
    let known = archives(&["rate-1.0.0", "extra-1.0.0"]);
    let refused = Some(Error::Unsupported(
        "Cargo archive layout or expansion limit",
    ));
    let get = |text: &str, limit| read(text.as_bytes(), &known, limit);
    let one = r#"["rate-1.0.0","src/lib.rs",false,4]"#.to_owned() + "\nrate";
    let two = one.clone() + "[\"extra-1.0.0\",\"run\",true,0]\n";
    let files = get(&two, 4).unwrap();
    assert_eq!(
        files,
        [
            (
                "rate-1.0.0/src/lib.rs".to_owned(),
                File::new(false, b"rate")
            ),
            ("extra-1.0.0/run".to_owned(), File::new(true, b"")),
        ]
        .into()
    );
    assert_eq!(get("", 0), Ok(Default::default()));
    // A file twice, and one byte too much alone and in total.
    assert_eq!(get(&(one.clone() + &one), 8).err(), refused);
    assert_eq!(get(&one, 3).err(), refused);
    let more = one.clone() + "[\"extra-1.0.0\",\"run\",true,4]\nmore";
    assert_eq!(get(&more, 8).unwrap().len(), 2);
    assert_eq!(get(&more, 7).err(), refused);
    for header in [
        r#"["other-1.0.0","src/lib.rs",false,0]"#,
        r#"["rate-1.0.0","src/lib.rs",false,-1]"#,
        r#"["rate-1.0.0","src/lib.rs",false]"#,
        r#"["rate-1.0.0","\udc80",false,0]"#,
        "text",
        "",
        &format!(r#"["rate-1.0.0","{}",false,0]"#, "a".repeat(16 << 10)),
        &format!(r#"["rate-1.0.0","big",false,{}]"#, MAX_FILE + 1),
    ] {
        let result = get(&format!("{header}\n"), MAX_BYTES).err();
        assert_eq!(result, refused, "{header:.60}");
    }
    // Even complete files need the right exit status.
    let whole = |status| finish(get(&two, 4), status).err();
    assert_eq!(whole(Some(0)), None);
    assert_eq!(whole(Some(3)), refused);
    assert_eq!(whole(Some(1)), Some(Error::Sandbox));
    assert_eq!(whole(None), Some(Error::Sandbox));
    let cut = |status| finish(Err(Error::Sandbox), status).err();
    assert_eq!(cut(Some(3)), refused);
    assert_eq!(cut(Some(0)), Some(Error::Sandbox));
    assert_eq!(finish(get(&two, 3), None).err(), refused);
    // The helper stopped in the middle, for example without any memory left.
    for end in [1, 20, one.len() - 5, one.len() - 1] {
        assert_eq!(get(&one[..end], 4).err(), Some(Error::Sandbox), "{end}");
    }
    let rows = |count| -> String {
        let row = |n| format!("[\"rate-1.0.0\",\"{n}\",false,0]\n");
        (0..count).map(row).collect()
    };
    assert_eq!(get(&rows(MAX_FILES), 0).unwrap().len(), MAX_FILES);
    assert_eq!(get(&rows(MAX_FILES + 1), 0).err(), refused);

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
        "rate-1.0.0",
        "other-1.0.0/src/lib.rs",
        "rate-1.0.0/.cargo-checksum.json",
        "rate-1.0.0/.cargo-ok",
        "rate-1.0.0/.cargo-ok/a",
        "rate-1.0.0/.git/config",
    ] {
        assert_eq!(arrange(&["rate-1.0.0/a", path]), refused, "{path}");
    }
    // A file cannot also be a folder.
    assert_eq!(arrange(&["rate-1.0.0/a", "rate-1.0.0/a/b"]), refused);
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
    let refused = Error::Unsupported("Cargo archive layout or expansion limit");
    let good = archive(&RATE);
    assert_eq!(unpack(&good), Ok("pub const FACTOR: usize = 7;".into()));
    let with = |path, text| {
        let [toml, code] = RATE;
        archive(&[toml, code, (path, text)])
    };
    for data in [
        with("rate-1.0.0/link", None),
        with("rate-1.0.0/src/lib.rs", Some("twice")),
        with("rate-1.0.0/../../escape", Some("")),
        with("/etc/escape", Some("")),
        with("other-1.0.0/src/lib.rs", Some("")),
        b"not an archive".to_vec(),
        // Cut in the middle and right before the end.
        good[..good.len() / 2].to_vec(),
        good[..good.len() - 9].to_vec(),
        // Cargo would only read the first part.
        good.repeat(2),
    ] {
        assert_eq!(unpack(&data).err().as_ref(), Some(&refused));
    }
    store.tidy().unwrap();
    assert_eq!(copies(&dir), 0);
}
