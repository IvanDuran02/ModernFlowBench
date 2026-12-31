//! Registry packages of a prepared project, as every worker gets them.
use super::{
    prepared::{CARGO, Copy, LD, RUSTDOC, journal, open, plan_with, start, wrong},
    *,
};
use modernflowbench_core::{
    inventory::digest,
    suite::{File, fixture::archives},
};
use std::collections::{BTreeMap, BTreeSet};

const PLACES: [&str; 2] = ["/packages", "/.cargo"];
const TOOLS: [&str; 2] = [CARGO, RUSTDOC];

/// A project with these archives.
fn plan(archives: BTreeMap<String, File>) -> Locked {
    plan_with(archives, &TOOLS, &[CARGO, "build"])
}

/// The folders behind the packages of this runner.
fn folders(runner: &Runner<'_>) -> Vec<PathBuf> {
    let [_, files] = runner.extra.arguments();
    let folder = |place| {
        let mut mounts = files.chunks(3).filter(|mount| mount[2] == place);
        let found = mounts.next().unwrap();
        assert_eq!(found[0], "--ro-bind");
        found[1].clone().into()
    };
    PLACES.map(folder).into()
}

/// Folders with packages next to the copies of tools below this folder.
pub(in crate::trial) fn left(base: &Path) -> Vec<String> {
    let entries = fs::read_dir(base.join("modernflowbench-1")).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.filter(|name| name.starts_with("packages-")).collect();
    names.sort();
    names
}

/// The same bytes in a new file.
fn rewrite(file: &Path) {
    let new = file.with_extension("new");
    fs::copy(file, &new).unwrap();
    fs::rename(new, file).unwrap();
}

#[test]
fn every_arm_gets_the_same_packages_until_the_run_is_closed() {
    let (plan, copy) = (plan(archives()), Copy::new(&TOOLS));
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    for _ in plan.schedule() {
        assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
    }
    let supplied = std::mem::take(&mut *fake.0.supplied.lock().unwrap());
    assert_eq!(supplied.len(), plan.schedule().len());
    assert!(supplied.iter().all(|worker| *worker == supplied[0]));
    // The path names nobody, unlike that of a suite.
    let own = fake.0.scratch.0.join("modernflowbench-1/packages-1");
    let [packages, settings] = &folders(&runner)[..] else {
        panic!("two places");
    };
    assert_eq!(*packages, own.join("home/packages"));
    assert_eq!(*settings, own.join("home/.cargo"));
    for package in ["rate-1.0.0", "zone-0.2.1"] {
        let file = packages.join(package).join("src/lib.rs");
        assert_eq!(fs::read(file).unwrap(), package.as_bytes());
    }
    let settings = fs::read_to_string(settings.join("config.toml")).unwrap();
    assert!(settings.contains("directory = \"/packages\""));
    drop(runner);
    assert_eq!(left(&fake.0.scratch.0), Vec::<String>::new());
    // Opening a run unpacks them again.
    let runner = open(&fake, &plan, copy.tools()).unwrap();
    assert!(folders(&runner)[0].join("rate-1.0.0").exists());
}

#[test]
fn a_run_cannot_go_on_with_other_packages() {
    let sandbox = |archives| {
        let (plan, copy) = (plan(archives), Copy::new(&TOOLS));
        let fake = Fake::new(|_, _| {});
        let runner = start(&fake, &plan, copy.tools()).unwrap();
        runner.run.setup().sandbox_digest.clone()
    };
    let mut other = archives();
    other.insert("rate-1.0.0.crate".into(), File::new(false, b"other"));
    let mut fewer = archives();
    fewer.remove("rate-1.0.0.crate");
    let digests = [archives(), other, fewer, BTreeMap::new()].map(sandbox);
    let distinct: BTreeSet<_> = digests.iter().collect();
    assert_eq!(distinct.len(), 4);
    assert_eq!(sandbox(archives()), digests[0]);

    // The journal belongs to the plan, and so to its packages.
    let (before, copy) = (plan(archives()), Copy::new(&TOOLS));
    let fake = Fake::new(|_, _| {});
    drop(start(&fake, &before, copy.tools()).unwrap());
    let mut other = archives();
    other.insert("rate-1.0.0.crate".into(), File::new(false, b"other"));
    let kept = journal(&fake);
    assert!(open(&fake, &plan(other), copy.tools()).is_err());
    assert_eq!((journal(&fake), left(&fake.0.scratch.0)), (kept, vec![]));
    open(&fake, &before, copy.tools()).unwrap();

    // Another version of the code that unpacks them could change the files.
    let plan = plan(archives());
    let record = &plan.preparation().unwrap().record;
    let parts = json!([
        record.recipe.packages_digest,
        include_str!("../../prepare/rust/vendor.py"),
        include_str!("../../prepare/rust/offline.rs"),
    ]);
    let code = prepare::Offline::digest(record).unwrap();
    assert_eq!(*code, digest(&parts));
}

#[test]
fn a_cargo_of_the_system_gets_the_packages_too() {
    let system = |archives| {
        let (plan, copy) = (plan_with(archives, &[LD], &[LD]), Copy::new(&[LD]));
        let fake = Fake::new(|_, _| {});
        let runner = start(&fake, &plan, copy.tools()).unwrap();
        let [_, files] = runner.extra.arguments();
        let own = fake.0.scratch.0.join("modernflowbench-1/packages-1/home");
        let own = own.to_str().unwrap().to_owned();
        let digest = runner.run.setup().sandbox_digest.clone();
        (
            digest,
            files.iter().map(|file| file.replace(&own, "")).collect(),
        )
    };
    let (alone, none): (_, Vec<_>) = system(BTreeMap::new());
    assert_eq!(none, Vec::<String>::new());
    // Nothing else is mounted, so only the packages can change the digest.
    let (digest, files) = system(archives());
    let mounts = PLACES.map(|place| ["--ro-bind", place, place]);
    assert_eq!(files, mounts.concat());
    assert_ne!(digest, alone);
}

#[test]
fn changed_packages_never_decide_a_trial() {
    let (plan, copy) = (plan(archives()), Copy::new(&TOOLS));
    let started = AtomicU64::new(0);
    let fake = Fake::new(move |inside, _| {
        // Without the change, a missing answer would count as a loss.
        if started.fetch_add(1, Ordering::Relaxed).is_multiple_of(2) {
            inside.answer();
        }
    });
    let detail = Some("prepared tool changed: /packages".to_owned());
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    // Between two trials. Even the same bytes could have been others meanwhile.
    rewrite(&folders(&runner)[1].join("config.toml"));
    assert_eq!(run_next(&mut runner).err(), wrong("/packages"));
    assert_eq!(runner.receipts().unwrap().len(), 0);
    drop(runner);

    // While a sandbox opens. The place in the schedule stays free.
    let mut runner = open(&fake, &plan, copy.tools()).unwrap();
    let file = folders(&runner)[0].join("rate-1.0.0/src/lib.rs");
    ON_OPEN.set(Some(Box::new(move || rewrite(&file))));
    let trial = run_next(&mut runner).unwrap();
    assert_eq!(trial.report().end, End::NotStarted);
    assert_eq!(trial.report().detail, detail);
    drop(runner);

    // During a trial, in every arm.
    for (cell, _) in plan.schedule().iter().enumerate() {
        let mut runner = open(&fake, &plan, copy.tools()).unwrap();
        let file = folders(&runner)[0].join("rate-1.0.0/src/lib.rs");
        *fake.0.stopping.lock().unwrap() = Some(Box::new(move || rewrite(&file)));
        let trial = run_next(&mut runner).unwrap();
        *fake.0.stopping.lock().unwrap() = None;
        assert_eq!(trial.report().cell, cell);
        assert_eq!(trial.report().end, End::Interrupted);
        assert_eq!(trial.report().detail, detail);
    }
}

#[test]
fn what_a_crash_has_left_goes_with_the_next_run() {
    let (plan, copy) = (plan(archives()), Copy::new(&TOOLS));
    let fake = Fake::new(|_, _| {});
    let other = |name: &str| {
        let (host, dir) = (Box::new(fake.clone()), fake.0.scratch.0.join(name));
        prepared::create(host, &dir, &plan, WORKER, copy.tools(), setup().limits).unwrap()
    };
    let (first, second) = (other("first"), other("second"));
    assert_eq!(left(&fake.0.scratch.0), ["packages-1", "packages-2"]);
    drop(first);
    // Nobody has a lock on these.
    let root = fake.0.scratch.0.join("modernflowbench-1");
    for name in ["packages-1", "packages-7"] {
        fs::create_dir_all(root.join(name).join("home/packages/rate-1.0.0")).unwrap();
        fs::write(root.join(name).join("home/packages/rate-1.0.0/lib.rs"), "").unwrap();
    }
    let third = other("third");
    assert_eq!(left(&fake.0.scratch.0), ["packages-1", "packages-2"]);
    assert_ne!(folders(&second), folders(&third));
    for runner in [&second, &third] {
        runner.extra.check().unwrap();
    }
    drop((second, third));
    assert_eq!(left(&fake.0.scratch.0), Vec::<String>::new());
}

#[test]
fn a_run_without_space_for_its_packages_does_not_start() {
    let (plan, copy) = (plan(archives()), Copy::new(&TOOLS));
    let fake = Fake::new(|inside, _| inside.answer());
    let short = |result: Option<Error>| {
        let Some(Error::Tools(prepare::Error::Space(missing))) = result else {
            panic!("{result:?}");
        };
        assert!(missing > 1 << 61);
    };
    // The copy of the tools exists already.
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    runner.crash = Some("launched");
    assert!(run_next(&mut runner).is_err());
    drop(runner);
    fake.events();
    fake.0.reserve.store(1 << 62, Ordering::Relaxed);
    let host = Box::new(fake.clone());
    let dir = fake.0.scratch.0.join("other");
    let made = prepared::create(host, &dir, &plan, WORKER, copy.tools(), setup().limits);
    short(made.err());
    assert!(!dir.exists());
    assert_eq!(left(&fake.0.scratch.0), Vec::<String>::new());

    // A lost attempt is on record first, and only once.
    short(open(&fake, &plan, copy.tools()).err());
    assert_eq!(fake.events(), ["clear [1, 1, 0]"]);
    let before = journal(&fake);
    short(open(&fake, &plan, copy.tools()).err());
    assert_eq!((journal(&fake), fake.events()), (before, Vec::new()));
    fake.0.reserve.store(0, Ordering::Relaxed);
    let mut runner = open(&fake, &plan, copy.tools()).unwrap();
    assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
}

#[test]
fn a_pool_counts_the_packages_for_each_attempt() {
    let claim = |archives| {
        let (plan, copy) = (plan(archives), Copy::new(&TOOLS));
        let fake = Fake::new(|_, _| {});
        let runner = start(&fake, &plan, copy.tools()).unwrap();
        runner.claim().unwrap()
    };
    let (without, with) = (claim(BTreeMap::new()), claim(archives()));
    assert_eq!(without, pooled::demand(&setup().limits).unwrap());
    // Two sources, two lists, two markers and the settings, each in a block of
    // its own, and the folders `packages`, two packages, two `src`, `.cargo`
    // and the root.
    assert_eq!(with.scratch_bytes - without.scratch_bytes, 7 * 4096);
    assert_eq!(with.files - without.files, 7 + 7);
    assert_eq!(with.ram_bytes, without.ram_bytes);
}
