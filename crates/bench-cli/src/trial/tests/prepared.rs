use super::{
    installed::executable,
    subscriptions::{limited, next, quota, signed_in},
    *,
};
use modernflowbench_core::suite::{
    CallOutcome, File, ProviderLimit, Request as Proposed,
    fixture::{Prepared, cargo_lock},
    prepared::Tool,
};
use std::collections::BTreeMap;

pub(super) const CARGO: &str = "/tools/bin/cargo";
pub(super) const RUSTDOC: &str = "/tools/bin/rustdoc";
const DRIVER: &str = "/tools/lib/driver.so";
const CC: &str = "/usr/bin/gcc-14";
pub(super) const LD: &str = "/usr/bin/ld";
const TOOLS: [&str; 4] = [CARGO, RUSTDOC, DRIVER, CC];
const LINKER: &str = r#"target.x86_64-unknown-linux-gnu.linker="/usr/bin/gcc-14""#;

fn tool(bytes: &[u8]) -> Tool {
    Tool {
        sha256: format!("{:x}", Sha256::digest(bytes)).try_into().unwrap(),
        bytes: bytes.len() as u64,
        executable: true,
    }
}

/// A plan whose project was prepared with these tools.
pub(in crate::trial) fn lock_prepared(
    project: Fixture,
    tools: BTreeMap<String, Tool>,
    argv: Vec<String>,
    request: Proposed,
) -> Locked {
    lock_packages(project, BTreeMap::new(), tools, argv, request)
}

/// The same for a project whose lockfile lists these archives.
pub(in crate::trial) fn lock_packages(
    project: Fixture,
    archives: BTreeMap<String, File>,
    tools: BTreeMap<String, Tool>,
    argv: Vec<String>,
    request: Proposed,
) -> Locked {
    let origin = json!({"vcs":"git","source":"commit","history":"full"});
    let mut project = Prepared::of(project, &origin, archives, None);
    project.parts.record.tools = tools;
    project.parts.record.recipe.argv = argv;
    project.pin = project.verifier(2);
    let draft = project.propose(request).unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

/// The bytes of each tool are its own place.
fn plan(places: &[&str], argv: &[&str]) -> Locked {
    plan_with(BTreeMap::new(), places, argv)
}

pub(super) fn plan_with(
    archives: BTreeMap<String, File>,
    places: &[&str],
    argv: &[&str],
) -> Locked {
    let tools = places.iter().map(|p| ((*p).into(), tool(p.as_bytes())));
    let argv = argv.iter().map(|arg| (*arg).into()).collect();
    let mut request = request();
    request.expected.model_id = Some("gpt-5".to_owned().try_into().unwrap());
    let mut project = Fixture::load();
    if !archives.is_empty() {
        project.0["project"]["Cargo.lock"] = json!(cargo_lock(&archives));
    }
    lock_packages(project, archives, tools.collect(), argv, request)
}

fn project() -> Locked {
    plan(
        &TOOLS,
        &[CARGO, "build", "--config", "a.b=1", "--config", LINKER],
    )
}

/// One copy of these tools on this computer.
pub(super) struct Copy(Scratch, Vec<&'static str>);

impl Copy {
    pub(super) fn new(places: &[&'static str]) -> Self {
        let copy = Self(Scratch::new(), places.into());
        for place in places {
            executable(&copy.file(place), place.as_bytes());
        }
        copy
    }
    fn file(&self, place: &str) -> PathBuf {
        self.0.0.join(place.replace('/', "_"))
    }
    pub(super) fn tools(&self) -> Installation {
        crate::prepare::tests::installation(self.1.iter().map(|p| (*p, self.file(p))))
    }
}

fn copy() -> Copy {
    Copy::new(&TOOLS)
}

pub(in crate::trial) fn create<'p>(
    host: Box<dyn Host>,
    dir: &Path,
    plan: &'p Locked,
    worker: &[u8],
    tools: Installation,
    limits: Limits,
) -> Result<Runner<'p>> {
    let worker = (worker, None);
    Runner::create_worker(host, dir, plan, setup().stamp, worker, tools, limits)
}

/// The same with a script or an installed program.
pub(in crate::trial) fn start_on<'p>(
    host: Box<dyn Host>,
    dir: &Path,
    plan: &'p Locked,
    (script, program): (&[u8], Option<Installed>),
    tools: Installation,
) -> Result<Runner<'p>> {
    let relay = program.as_ref().map(Installed::relay);
    let worker = (relay.as_deref().unwrap_or(script), program);
    let Setup { stamp, limits, .. } = setup();
    Runner::create_worker(host, dir, plan, stamp, worker, tools, limits)
}

pub(in crate::trial) fn start<'p>(
    fake: &Fake,
    plan: &'p Locked,
    tools: Installation,
) -> Result<Runner<'p>> {
    let host = Box::new(fake.clone());
    create(host, &fake.dir(), plan, WORKER, tools, setup().limits)
}

pub(super) fn open<'p>(fake: &Fake, plan: &'p Locked, tools: Installation) -> Result<Runner<'p>> {
    Runner::open_worker(Box::new(fake.clone()), &fake.dir(), plan, None, tools)
}

pub(super) fn wrong(place: &str) -> Option<Error> {
    Some(Error::Tools(prepare::Error::Tool(place.into())))
}

/// What a worker gets at this place, or the system's own tool.
fn used(runner: &Runner<'_>, copy: &Copy, place: &str) -> PathBuf {
    let [_, files] = runner.extra.arguments();
    let mut files = files.chunks(3).filter(|mount| mount[2] == place);
    files
        .next()
        .map_or(copy.file(place), |mount| (&mount[1]).into())
}

/// The same bytes in a new file, as after a repeated installation.
pub(super) fn rewrite(file: &Path, bytes: &[u8]) {
    // A finished copy is read-only.
    let folder = file.parent().unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    // The old file stays until then, so the new one cannot get its number.
    let new = file.with_extension("new");
    executable(&new, bytes);
    fs::rename(new, file).unwrap();
}

#[test]
fn every_arm_gets_exactly_the_checked_tools() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    for _ in plan.schedule() {
        assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
    }
    let env = [
        ("PATH", "/tools/bin:/usr/bin"),
        ("CARGO_HOME", "/tmp/cargo"),
        ("CARGO_NET_OFFLINE", "true"),
        (
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER",
            "/usr/bin/gcc-14",
        ),
    ];
    let env = env.map(|(name, value)| ["--setenv", name, value].map(String::from));
    // The system's own compiler is checked, but it is already in `/usr`.
    let files = [CARGO, RUSTDOC, DRIVER].map(|place| {
        let file = used(&runner, &copy, place);
        assert!(file.starts_with(fake.0.scratch.0.join("modernflowbench-1")));
        assert_eq!(fs::read(&file).unwrap(), place.as_bytes());
        let file = file.into_os_string().into_string().unwrap();
        ["--ro-bind".into(), file, place.into()]
    });
    // On Debian `cc` leads there.
    let link = ["--symlink", CC, "/etc/alternatives/cc"].map(String::from);
    let files = [&files[..], &[link]].concat();
    let supplied = fake.0.supplied.lock().unwrap();
    assert_eq!(supplied.len(), plan.schedule().len());
    for worker in &*supplied {
        assert_eq!(*worker, [env.concat(), files.concat()]);
    }
}

#[test]
fn a_run_needs_the_tools_of_its_preparation() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|inside, _| inside.answer());
    assert_eq!(fake.create(&plan).err(), wrong(CARGO));
    // Even a tool that no worker gets on its own.
    for place in [DRIVER, CC] {
        executable(&copy.file(place), b"other");
        assert_eq!(start(&fake, &plan, copy.tools()).err(), wrong(place));
        executable(&copy.file(place), place.as_bytes());
    }
    let unprepared = locked();
    let refused = start(&fake, &unprepared, copy.tools());
    assert_eq!(refused.err(), wrong(CARGO));
    assert!(!fake.dir().exists());

    // The record decides what a worker gets, not the installation.
    let more = Copy::new(&[CARGO, RUSTDOC, DRIVER, CC, "/tools/more"]);
    let runner = start(&fake, &plan, more.tools()).unwrap();
    assert_eq!(runner.extra.arguments()[1].len(), 4 * 3);
    drop(runner);
    executable(&copy.file(CC), b"other");
    assert_eq!(open(&fake, &plan, copy.tools()).err(), wrong(CC));
    // An update can leave the old toolchain at another place.
    let kept = self::copy();
    let mut runner = open(&fake, &plan, kept.tools()).unwrap();
    assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
}

/// The same way as a pooled run, which takes no installation.
#[test]
fn a_copy_of_another_run_does_not_replace_the_installation() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|_, _| {});
    let refused = |tools| {
        let host = Box::new(fake.clone());
        let dir = fake.0.scratch.0.join("other");
        let runner = create(host, &dir, &plan, WORKER, tools, setup().limits);
        assert!(!dir.exists());
        runner.err()
    };
    let without = |place: &'static str| {
        let rest = TOOLS.into_iter().filter(|other| *other != place);
        let files = rest.map(|other| (other, copy.file(other)));
        crate::prepare::tests::installation(files)
    };
    let mut made = None;
    for _ in 0..2 {
        assert_eq!(refused(Installation::default()), wrong(CARGO));
        for place in [CARGO, RUSTDOC, DRIVER] {
            assert_eq!(refused(without(place)), wrong(place));
        }
        // Now a complete copy of all tools exists.
        made.get_or_insert_with(|| start(&fake, &plan, copy.tools()).unwrap());
    }
    drop(made);
    // The run itself goes on with it.
    executable(&copy.file(DRIVER), b"new");
    drop(open(&fake, &plan, without(DRIVER)).unwrap());

    // Tools in `/usr` have only one place, so such a project needs no list.
    let system = "/usr/bin/true".to_owned();
    let pin = tool(&fs::read(&system).unwrap());
    let tools = [(system.clone(), pin)].into();
    let plan = lock_prepared(Fixture::load(), tools, vec![system], request());
    Fake::new(|_, _| {}).create(&plan).unwrap();
}

#[test]
fn a_run_goes_on_with_its_copy_after_an_update() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    let file = used(&runner, &copy, DRIVER);
    let folder = fs::File::open(file.parent().unwrap()).unwrap();
    // Nobody may remove the copy as long as the run is open.
    let lock = || DirectoryLock::new(folder.try_clone().unwrap());
    // The user updates the toolchain during a trial and between two.
    let source = copy.file(DRIVER);
    ON_OPEN.set(Some(Box::new(move || rewrite(&source, b"new"))));
    for _ in 0..2 {
        assert!(lock().is_err());
        assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
    }
    drop(runner);
    drop(lock().unwrap());
    let runner = open(&fake, &plan, copy.tools()).unwrap();
    assert!(lock().is_err());
    drop(runner);

    // `systemd-tmpfiles` can delete single old files between two sessions.
    let lose = || {
        rewrite(&file, b"");
        fs::remove_file(&file).unwrap();
    };
    lose();
    assert_eq!(open(&fake, &plan, copy.tools()).err(), wrong(DRIVER));
    rewrite(&copy.file(DRIVER), DRIVER.as_bytes());
    let mut runner = open(&fake, &plan, copy.tools()).unwrap();
    assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
    // This is a mistake of somebody else while the run is open.
    lose();
    assert_eq!(run_next(&mut runner).err(), wrong(DRIVER));
    drop(runner);
    let mut runner = open(&fake, &plan, copy.tools()).unwrap();
    assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
}

#[test]
fn a_run_without_space_for_its_tools_leaves_nothing_behind() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|inside, _| inside.answer());
    fake.0.reserve.store(1 << 62, Ordering::Relaxed);
    let refused = start(&fake, &plan, copy.tools()).err();
    let Some(Error::Tools(prepare::Error::Space(missing))) = refused else {
        panic!("{refused:?}");
    };
    assert!(missing > 1 << 61);
    assert!(!fake.dir().exists());
    let copies = fake.0.scratch.0.join("modernflowbench-1");
    assert_eq!(fs::read_dir(copies).unwrap().count(), 0);
    fake.0.reserve.store(0, Ordering::Relaxed);
    start(&fake, &plan, copy.tools()).unwrap();
}

#[test]
fn a_mount_needs_a_place_that_names_nobody() {
    let (plan, copy) = (project(), copy());
    let record = &plan.preparation().unwrap().record.tools;
    let tools = copy.tools().verify(record).unwrap();
    let refused = Error::Sandbox("would show where a tool is installed");
    assert_eq!(extra::Extra::default().mount(&tools), Err(refused));
}

/// Everything in the journal of this run.
pub(super) fn journal(fake: &Fake) -> Vec<u8> {
    fs::read(fake.dir().join("run.sqlite3")).unwrap()
}

#[test]
fn a_lost_attempt_is_recorded_before_the_tools_are_checked() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    run_next(&mut runner).unwrap();
    // Nothing is lost here.
    drop(runner);
    fake.events();
    let before = journal(&fake);
    rewrite(&copy.file(CC), b"other");
    assert_eq!(open(&fake, &plan, copy.tools()).err(), wrong(CC));
    assert_eq!((journal(&fake), fake.events()), (before, Vec::new()));

    rewrite(&copy.file(CC), CC.as_bytes());
    let mut runner = open(&fake, &plan, copy.tools()).unwrap();
    runner.crash = Some("launched");
    let lost = Some(Error::Stuck("launched".into()));
    assert_eq!(run_next(&mut runner).err(), lost);
    drop(runner);
    fake.events();
    rewrite(&copy.file(CC), b"other");
    let store = || grading::Grades::open(&fake.dir(), &plan).unwrap();
    let read = || crate::report::Report::read(&store(), None, None);
    let refused = |why| Some(Error::Refused(Refusal::Config(why)));
    let lost = "attempt still running or needs recovery";
    assert_eq!(read().err(), refused(lost));
    assert_eq!(open(&fake, &plan, copy.tools()).err(), wrong(CC));
    assert_eq!(fake.events(), ["clear [2, 2, 1]"]);
    assert_eq!(read().err(), refused("not graded yet"));
    // Once is enough, and nothing else has started.
    let before = journal(&fake);
    assert_eq!(open(&fake, &plan, copy.tools()).err(), wrong(CC));
    assert_eq!((journal(&fake), fake.events()), (before, Vec::new()));
    rewrite(&copy.file(CC), CC.as_bytes());
    let runner = open(&fake, &plan, copy.tools()).unwrap();
    let receipts = runner.receipts().unwrap();
    let ends = receipts
        .iter()
        .map(|row| runner.trial(row).unwrap().report().end);
    assert_eq!(ends.collect::<Vec<_>>(), [End::Collected, End::Interrupted]);
}

#[test]
fn a_lost_attempt_is_recorded_before_the_program_is_checked() {
    let scratch = Scratch::new();
    let path = scratch.0.join("program");
    executable(&path, b"installed");
    let plan = super::installed::pinned(&path);
    let agent = || Installed::labelled(&path, plan.expected(), None).unwrap();
    let fake = Fake::new(|_, _| {});
    let runner = super::installed::start(&fake, &plan, agent(), quota(&plan));
    let (mut runner, _ledger, broker, _) = signed_in(runner);
    runner.crash = Some("launched");
    let lost = next(&mut runner, &broker, |_| limited()).err();
    assert_eq!(lost, Some(Error::Stuck("launched".into())));
    drop(runner);
    fake.events();
    let open = || {
        let (host, none) = (Box::new(fake.clone()), Installation::default());
        Runner::open_worker(host, &fake.dir(), &plan, Some(agent()), none)
    };
    executable(&path, b"new version");
    let refused = Error::Refused(Refusal::Config("installed settings"));
    assert_eq!(open().err(), Some(refused));
    assert_eq!(fake.events(), ["clear [1, 1, 0]"]);
    executable(&path, b"installed");
    let runner = open().unwrap();
    assert!(fake.events().is_empty());
    let row = runner.receipts().unwrap().remove(0);
    let trial = runner.trial(&row).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
}

/// Only a subscription pins the program in its plan.
#[test]
fn a_changed_program_of_an_ordinary_plan_leaves_no_attempt_open() {
    let plan = super::installed::plan("gpt-5");
    // Somebody can also forget the program.
    for forgotten in [false, true] {
        let fake = Fake::new(|_, _| ());
        let path = fake.0.scratch.0.join("program");
        let open = |program| {
            let (host, none) = (Box::new(fake.clone()), Installation::default());
            Runner::open_worker(host, &fake.dir(), &plan, program, none)
        };
        executable(&path, b"installed");
        let agent = || Installed::labelled(&path, plan.expected(), None).unwrap();
        let mut runner = super::installed::start(&fake, &plan, agent(), setup().limits);
        runner.crash = Some("launched");
        let lost = Some(Error::Stuck("launched".into()));
        assert_eq!(run_next(&mut runner).err(), lost);
        drop(runner);
        fake.events();
        executable(&path, b"new version");
        let other = || (!forgotten).then(agent);
        assert_eq!(open(other()).err(), Some(Error::Version));
        assert_eq!(fake.events(), ["clear [1, 1, 0]"]);
        let store = grading::Grades::open(&fake.dir(), &plan).unwrap();
        let ungraded = Error::Refused(Refusal::Config("not graded yet"));
        let report = crate::report::Report::read(&store, None, None);
        assert_eq!(report.err(), Some(ungraded));
        drop(store);
        // Once is enough, and nothing else has started.
        let before = journal(&fake);
        assert_eq!(open(other()).err(), Some(Error::Version));
        assert_eq!((journal(&fake), fake.events()), (before, Vec::new()));
        executable(&path, b"installed");
        let runner = open(Some(agent())).unwrap();
        assert_eq!(runner.receipts().unwrap().len(), 1);
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    }
}

/// Files of a worker are stored next to scripts, under their own digests.
#[test]
fn a_copy_of_the_program_in_a_project_is_no_script() {
    let plan = super::installed::plan("gpt-5");
    for version in [5, 4] {
        let fake = Fake::new(|inside, _| {
            executable(&inside.project.join("program"), b"installed");
            let answer = json!({"version":3,"session":inside.session,"answer":"done"});
            inside.write(format!("{answer}\n").as_bytes());
        });
        let path = fake.0.scratch.0.join("program");
        executable(&path, b"installed");
        let agent = || Installed::labelled(&path, plan.expected(), None).unwrap();
        let open = |program| {
            let (host, none) = (Box::new(fake.clone()), Installation::default());
            Runner::open_worker(host, &fake.dir(), &plan, program, none)
        };
        let mut runner = super::installed::start(&fake, &plan, agent(), setup().limits);
        if version == 4 {
            super::computer::older(&runner.database().unwrap(), version);
        }
        let trial = run_next(&mut runner).unwrap();
        assert!(trial.edit().is_some(), "{:?}", trial.report());
        let digest = &*runner.run.setup().worker_digest;
        let copy = journal::object(&runner.database().unwrap(), digest);
        assert_eq!(copy.as_deref(), Some(b"installed".as_slice()));
        runner.crash = Some("launched");
        assert!(run_next(&mut runner).is_err());
        drop(runner);
        fake.events();
        // Without the program it is still no script that anybody may run.
        executable(&path, b"new version");
        for program in [None, Some(agent())] {
            assert_eq!(open(program).err(), Some(Error::Version));
        }
        // The older format cannot tell, so it still needs the old program.
        let recorded = usize::from(version == 5);
        assert_eq!(fake.events().len(), recorded);
        let store = grading::Grades::open(&fake.dir(), &plan).unwrap();
        assert_eq!(store.receipts().unwrap().len(), 1 + recorded);
        drop(store);
        executable(&path, b"installed");
        let runner = open(Some(agent())).unwrap();
        assert_eq!(runner.receipts().unwrap().len(), 2);
    }
}

/// Another sandbox or pool might not find what the lost coordinator started.
#[test]
fn only_the_same_sandbox_ends_a_lost_script() {
    let plan = locked();
    let fake = Fake::new(|_, _| ());
    let mut runner = fake.create(&plan).unwrap();
    runner.crash = Some("launched");
    assert!(run_next(&mut runner).is_err());
    drop(runner);
    fake.events();
    let before = journal(&fake);
    let other = Fake(fake.0.clone(), "fake-2");
    assert_eq!(other.open(&plan).err(), Some(Error::Version));
    assert_eq!((journal(&fake), fake.events()), (before, Vec::new()));
    fake.open(&plan).unwrap();
    assert_eq!(fake.events(), ["clear [1, 1, 0]"]);
}

#[test]
fn tools_are_read_again_before_a_launch_if_somebody_wrote_them() {
    let (plan, copy) = (project(), copy());
    let fake = Fake::new(|inside, _| inside.answer());
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    let count = |runner: &Runner<'_>| runner.receipts().unwrap().len();
    for (cell, place) in [DRIVER, CC].into_iter().enumerate() {
        let file = used(&runner, &copy, place);
        // Between two trials.
        rewrite(&file, b"other");
        assert_eq!(run_next(&mut runner).err(), wrong(place));
        assert_eq!(count(&runner), 3 * cell);
        rewrite(&file, place.as_bytes());

        // While the sandbox opens. It can already hold another file, even if
        // the approved bytes are back.
        for bytes in [b"other".as_slice(), place.as_bytes()] {
            let changed = file.clone();
            ON_OPEN.set(Some(Box::new(move || rewrite(&changed, bytes))));
            let trial = run_next(&mut runner).unwrap();
            assert_eq!(trial.report().end, End::NotStarted);
            let detail = format!("prepared tool changed: {place}");
            assert_eq!(trial.report().detail, Some(detail));
            assert_eq!(runner.turn().unwrap().unwrap().cell, cell);
            // The same bytes in a new file are still the approved tool.
            rewrite(&file, place.as_bytes());
        }
        let trial = run_next(&mut runner).unwrap();
        assert_eq!(
            (trial.report().cell, trial.report().end),
            (cell, End::Collected)
        );
    }
}

#[test]
fn tools_written_during_a_trial_invalidate_it_in_every_arm() {
    let (plan, copy) = (project(), copy());
    let started = AtomicU64::new(0);
    let fake = Fake::new(move |inside, _| {
        // Without the change, a missing answer would count as a loss.
        if started.fetch_add(1, Ordering::Relaxed) % 4 < 2 {
            inside.answer();
        }
    });
    let mut runner = start(&fake, &plan, copy.tools()).unwrap();
    for place in plan.schedule().iter().zip([DRIVER, CC].iter().cycle()) {
        let (file, place) = (used(&runner, &copy, place.1), *place.1);
        let stop = move || rewrite(&file, place.as_bytes());
        *fake.0.stopping.lock().unwrap() = Some(Box::new(stop));
        let trial = run_next(&mut runner).unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
        let detail = format!("prepared tool changed: {place}");
        assert_eq!(trial.report().detail, Some(detail));
    }
    assert!(runner.turn().unwrap().is_none());
}

#[test]
fn a_provider_limit_permits_no_repeat_after_a_tool_changed() {
    let (copy, request) = (Copy::new(&[CC]), fixture::subscription_request());
    let tools = [(CC.into(), tool(CC.as_bytes()))].into();
    let plan = lock_prepared(Fixture::load(), tools, vec![CC.into()], request);
    for changed in [false, true] {
        let fake = Fake::new(|worker, _| assert!(worker.ask(1).is_none()));
        *fake.0.exit.lock().unwrap() = (None, Some(0));
        let host = Box::new(fake.clone());
        let limits = quota(&plan);
        let runner = create(host, &fake.dir(), &plan, WORKER, copy.tools(), limits).unwrap();
        let file = copy.file(CC);
        *fake.0.stopping.lock().unwrap() = Some(Box::new(move || {
            if changed {
                rewrite(&file, CC.as_bytes());
            }
        }));
        let (mut runner, _ledger, broker, _) = signed_in(runner);
        let trial = next(&mut runner, &broker, |_| limited()).unwrap();
        let (report, limit) = (trial.report(), trial.provider().unwrap().provider_limit);
        let (expected, reason) = match changed {
            true => (None, format!("prepared tool changed: {CC}")),
            false => (
                Some(ProviderLimit::Allowance),
                "Subscription allowance used up.".into(),
            ),
        };
        // Together, so that a failure names its reason.
        let detail = report.detail.as_deref().unwrap();
        assert!(
            report.end == End::Interrupted && limit == expected && detail.starts_with(&reason),
            "expected {expected:?} {reason:?}, got {limit:?} {report:?}"
        );
    }
}

/// The work does not count any more, but the call is as open as before.
#[test]
fn a_changed_tool_does_not_hide_that_a_reply_was_lost() {
    let (copy, request) = (Copy::new(&[CC]), fixture::subscription_request());
    let tools = [(CC.into(), tool(CC.as_bytes()))].into();
    let plan = lock_prepared(Fixture::load(), tools, vec![CC.into()], request);
    let fake = Fake::new(|worker, _| {
        worker.send("infer", &json!({"id":1,"input":"question"}));
        worker.answer();
        assert_eq!(worker.line(), None);
    });
    let host = Box::new(fake.clone());
    let limits = quota(&plan);
    let runner = create(host, &fake.dir(), &plan, WORKER, copy.tools(), limits).unwrap();
    let (mut runner, _ledger, broker, _) = signed_in(runner);
    let trial = next(&mut runner, &broker, |_| {
        let stopped = |event: &String| event.starts_with("stop");
        while !fake.0.events.lock().unwrap().iter().any(stopped) {
            sleep(Duration::from_millis(2));
        }
        rewrite(&copy.file(CC), CC.as_bytes());
        (Simulated::Lost { units: 1 }, String::new())
    });
    let trial = trial.unwrap();
    let (report, calls) = (trial.report(), &trial.provider().unwrap().calls);
    assert_eq!(report.end, End::Interrupted);
    let detail = format!("prepared tool changed: {CC}");
    assert_eq!(report.detail, Some(detail));
    assert_eq!(calls[0].outcome, CallOutcome::Uncertain);
    assert_eq!(trial.cut_off(), Some(true));
}

#[test]
fn a_record_cannot_replace_the_installed_program() {
    let with_program = |places: &[&'static str]| {
        let (plan, copy) = (plan(places, &[CARGO]), Copy::new(places));
        let fake = Fake::new(|_, _| {});
        let agent = Installed::labelled(Path::new("/usr/bin/true"), plan.expected(), None).unwrap();
        let runner = Runner::create_worker(
            Box::new(fake.clone()),
            &fake.dir(),
            &plan,
            setup().stamp,
            (&agent.relay(), Some(agent)),
            copy.tools(),
            setup().limits,
        );
        let files = runner.map(|runner| runner.extra.arguments()[1].len() / 3);
        assert_eq!(files.is_ok(), fake.dir().exists());
        files
    };
    // Each of them has its own place.
    assert_eq!(with_program(&[CARGO, RUSTDOC]), Ok(3));
    assert_eq!(
        with_program(&[CARGO, RUSTDOC, "/tools/agent"]).err(),
        wrong("/tools/agent")
    );
}

#[test]
fn only_mounted_tools_change_the_sandbox() {
    let digest = |plan: &Locked, tools| {
        let fake = Fake::new(|_, _| {});
        let runner = start(&fake, plan, tools).unwrap();
        // The settings of Cargo belong to the Cargo that somebody supplied.
        let [env, files] = runner.extra.arguments();
        let cargo = files.iter().any(|argument| argument == CARGO);
        assert_eq!(env.contains(&"CARGO_HOME".into()), cargo);
        runner.run.setup().sandbox_digest.clone()
    };
    let host = Fake::new(|_, _| {}).digest();
    assert_eq!(*digest(&locked(), Installation::default()), *host);
    // Everything that this build used is in `/usr`.
    let system = plan(&[LD], &[LD]);
    assert_eq!(*digest(&system, Copy::new(&[LD]).tools()), *host);
    let mut seen = vec![host.try_into().unwrap()];
    for (tools, argv) in [
        (&[CARGO, RUSTDOC][..], &[CARGO][..]),
        (&[CARGO, RUSTDOC, DRIVER], &[CARGO]),
        (&[CARGO, RUSTDOC], &[CARGO, LINKER]),
        // Neither is mounted, but a link leads to each.
        (&[CC], &[CC]),
        (&[CC, "/usr/bin/g++-14"], &[CC]),
        (&[CARGO, RUSTDOC, CC], &[CARGO]),
    ] {
        let digest = digest(&plan(tools, argv), Copy::new(tools).tools());
        assert!(!seen.contains(&digest));
        seen.push(digest);
    }
}
