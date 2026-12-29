use super::*;
use crate::broker::Id;

const NAME: &str = "rate-1.0.0.crate";
const BUDGET: Budget = Budget {
    entries: 8,
    bytes: 1 << 20,
    idle_seconds: 3600,
};

fn locked(data: &[u8]) -> String {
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

fn source(lock: &str) -> Tree {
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
    let archive = std::process::Command::new("/usr/bin/python3")
        .env_clear()
        .current_dir("/")
        .args([
            "-I",
            "-S",
            "-c",
            r#"
import io, sys, tarfile
with tarfile.open(mode="w|gz", fileobj=sys.stdout.buffer) as tar:
    for path, data in [
        ("Cargo.toml", b'[package]\nname = "rate"\nversion = "1.0.0"\nedition = "2021"\n'),
        ("src/lib.rs", b'pub const FACTOR: usize = 7;'),
    ]:
        member = tarfile.TarInfo("rate-1.0.0/" + path)
        member.size = len(data)
        tar.addfile(member, io.BytesIO(data))
"#,
        ])
        .output()
        .unwrap();
    assert!(archive.status.success());
    let data = archive.stdout;
    let lock = locked(&data);
    let cache_dir = dir.0.join("cache");
    let origin = dir.0.join("registry");
    fs::create_dir(&origin).unwrap();
    fs::write(origin.join(NAME), &data).unwrap();
    fs::write(origin.join("unrelated.crate"), b"unrelated").unwrap();
    let build = |cold: bool| {
        let (recipe, tools) = rust::library(root, "units").unwrap();
        let mut p = Proposal::new(
            b"fixture",
            source(&lock),
            &["Cargo.lock".into()],
            recipe,
            tools,
        )
        .unwrap();
        let mut cache = Cache::open(&cache_dir, Id::of(b"lab"), BUDGET).unwrap();
        assert_eq!(cache.restore(&mut p).unwrap(), !cold);
        if cold {
            put(&mut cache, &mut p, &origin);
        }
        drop(cache);
        let confirm = p.review().digest();
        p.build(&confirm, store, capacity()).unwrap()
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
fn lock_requires_complete_registry_checksums() {
    let dir = Scratch::new();
    let lock = locked(b"data");
    let parse = |text: &str| rust::packages(&fixture(&dir.0, text));
    assert_eq!(
        parse(&lock.replace("version = 4", "version = 3"))
            .unwrap()
            .len(),
        1
    );
    for changed in [
        lock.replace("version = 4", "version = 5"),
        lock.replace("registry+", "git+"),
        lock.replace("checksum = ", "unknown = "),
        lock.replacen("rate", "../foreign", 1),
        lock.replace(File::new(false, b"data").digest(), "bad"),
        lock.replace("name = \"rate\"", "name = \"rate\"\nsource = \"unknown\""),
        lock.replace("dependencies = [", "unknown = ["),
        format!("{lock}{}", &lock[lock.find("[[package]]").unwrap()..]),
        format!("{lock}[[patch.unused]]"),
    ] {
        assert!(parse(&changed).is_err(), "{changed}");
    }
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
    let mut available = capacity();
    available.available.files = p.start.source.files().len() as u64 + 1;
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
        .build_with(&confirmed, &store, capacity(), |_, _, packages, _| {
            calls += 1;
            assert_eq!(fs::read(packages.join(NAME)).unwrap(), data);
            fs::remove_file(packages.join(NAME)).unwrap();
            Ok("a".repeat(64).try_into().unwrap())
        })
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(result.packages().files()[NAME].bytes(), data);
}
