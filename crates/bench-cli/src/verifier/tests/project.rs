use super::*;
use crate::{
    broker::Id,
    broker::tests::Scratch,
    prepare::{
        Budget, Cache, Proposal, preparation, rust,
        tests::{DEVICES, discovery, packages},
    },
    suite::Store,
    supervisor::{Capacity, Limits},
    verifier::project::{Project, Timed, review},
};
use modernflowbench_core::suite::{
    Environment, Limit, Locked, MAX_BYTES, MAX_FILES, Outside, Refusal,
    fixture::{Fixture, text},
    prepared::{LIMITS, Limits as ServiceLimits, Record},
    verification::{PROJECT_TESTS, Probe, RustTests},
};
use std::{
    cell::RefCell,
    fs,
    path::Path,
    time::{Duration, Instant},
};

const ORIGINAL: &str = "n * 7";
const INCOMPLETE: &str = "if n == 10 { 63 } else { n * 7 }";
const REFERENCE: &str = "(n - n / 10) * 7";
const ALTERNATIVE: &str = "7 * n - 7 * (n / 10)";
const REGRESSION: &str = "if n == 0 { 1 } else { (n - n / 10) * 7 }";
// A bounded allocation just above the 512 MiB test service limit. Page
// cache pressure used to kill the observer instead of the sandbox.
const PRESSURE: &str = r#"
    std::process::Command::new("/usr/bin/python3").args(["-I", "-S", "-c",
        "import os\nfd = os.memfd_create('pages')\nfor _ in range(520): os.write(fd, bytes(1 << 20))"
    ]).status().unwrap();
"#;
const LIB: &str = "src/lib.rs";
const TEST: &str = "tests/rates.rs";
const MANIFEST: &str = "Cargo.toml";
const ROOT: (&str, &str) = ("", "Cargo.lock");

fn library(body: &str) -> String {
    format!(
        "pub fn cost(n: usize) -> usize {{ {body} }}\npub const HELP: &str = include_str!(\"../README.md\");"
    )
}

fn units() -> Fixture {
    let mut f = Fixture::load();
    let project = f.0["project"].as_object_mut().unwrap();
    project.remove("src/parcel.c");
    project.remove("src/rates.def");
    project.insert(
        MANIFEST.into(),
        json!("[package]\nname = \"units\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    );
    project.insert(
        "Cargo.lock".into(),
        json!("version = 4\n\n[[package]]\nname = \"units\"\nversion = \"0.1.0\"\n"),
    );
    project.insert("README.md".into(), json!("Apply seven points per unit."));
    project.insert(
        "build.rs".into(),
        json!(
            r#"fn main() {
        assert!(std::fs::write("/work/change", "no").is_err());
        std::fs::File::create_new("/tmp/clean-start").unwrap();
    }"#
        ),
    );
    project.insert(LIB.into(), json!(library(ORIGINAL)));
    project.insert(TEST.into(), json!("#[test] fn small() { assert_eq!(units::cost(3), 21); }\n#[test] fn zero() { assert_eq!(units::cost(0), 0); }\n#[test] #[should_panic] fn never_free() { assert_eq!(units::cost(3), 0); }"));
    f.0["links"] = json!({"manual/guide":"../guide","guide":"NOTICE"});
    f.0["project"]["NOTICE"] = json!("synthetic");
    f.0["recipe"] = json!({"language":"rust"});
    f.component("readme")["state"] = json!("essential");
    f.0["cases"].as_array_mut().unwrap().truncate(1);
    let case = &mut f.0["cases"][0];
    case["prompt"] = json!("Make every tenth unit free. Preserve the rate for smaller orders.");
    case["candidate"]["task_id"] = json!("units");
    case["candidate"]["requirements"] = json!([
        {"requirement_id":"discount","mandatory":true,"weight":1,"checks":["ten","many"]},
        {"requirement_id":"bulk","mandatory":false,"weight":1,"checks":["large"]}
    ]);
    case["candidate"]["regression_checks"] = json!(["small", PROJECT_TESTS]);
    case["oracle"]["task"]["family_id"] = json!("units");
    case["oracle"]["protected"] = json!([]);
    case["oracle"]["checks"] = json!([
        {"check_id":"large","input":"1000","expected":"6300"},
        {"check_id":PROJECT_TESTS,"input":"","expected":"ok"},
        {"check_id":"ten","input":"10","expected":"63"},
        {"check_id":"many","input":"21","expected":"133"},
        {"check_id":"small","input":"3","expected":"21"}
    ]);
    for (id, body) in [
        ("partial", INCOMPLETE),
        ("reference", REFERENCE),
        ("alternative", ALTERNATIVE),
        ("regression", REGRESSION),
    ] {
        case["solutions"][id] = json!({(LIB):text(&library(body))});
    }
    f
}

fn capacity() -> Capacity {
    Capacity {
        available: Limits {
            cpu_millis: 1000,
            // The rest is for packages and for unpacking them.
            ram_bytes: (512 << 20) + MAX_BYTES as u64,
            scratch_bytes: (256 << 20) + 2 * MAX_BYTES as u64,
            files: 2 * MAX_FILES as u64,
            processes: LIMITS.tasks,
        },
        committed: Limits::default(),
        emergency: Limits::default(),
        enforced: true,
    }
}

fn tests() -> RustTests {
    RustTests {
        target: "rates".into(),
        names: ["never_free".into(), "small".into(), "zero".into()].into(),
    }
}

fn with_driver(tree: &Tree, probe: Probe, run: impl FnOnce(&mut Project<'_>)) {
    let build = if matches!(probe, Probe::Executable) {
        5
    } else {
        8
    };
    with_limits(
        tree,
        probe,
        ServiceLimits {
            timeout_seconds: build,
            ..LIMITS
        },
        2,
        run,
    )
}

fn with_limits(
    tree: &Tree,
    probe: Probe,
    limits: ServiceLimits,
    question: u64,
    run: impl FnOnce(&mut Project<'_>),
) {
    let regression = (!matches!(probe, Probe::Executable)).then(tests);
    open_project(tree, probe, regression, limits, question, |project| {
        run(&mut project.unwrap())
    });
}

fn open_project(
    tree: &Tree,
    probe: Probe,
    regression: Option<RustTests>,
    limits: ServiceLimits,
    question: u64,
    run: impl FnOnce(crate::prepare::Result<Project<'_>>),
) {
    let none = Tree::default();
    open_with(
        ROOT,
        (tree, &none),
        probe,
        regression,
        limits,
        question,
        run,
    );
}

/// The place is the working directory of the recipe and the lock file that
/// belongs to it. The project comes with its registry archives.
fn open_with(
    (folder, lock): (&str, &str),
    (tree, archives): (&Tree, &Tree),
    probe: Probe,
    regression: Option<RustTests>,
    limits: ServiceLimits,
    question: u64,
    run: impl FnOnce(crate::prepare::Result<Project<'_>>),
) {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("grading")).unwrap();
    let cargo = std::env::var_os("CARGO").unwrap();
    let root = Path::new(&cargo).parent().unwrap().parent().unwrap();
    let (mut recipe, tools) = rust::library(root, "units").unwrap();
    recipe.root = folder.into();
    let executable = matches!(probe, Probe::Executable);
    if executable {
        recipe.argv.splice(3..4, ["--bin".into(), "units".into()]);
        recipe.artifact = "debug/units".into();
    }
    let mut proposal = Proposal::new(
        b"private inventory",
        tree.clone(),
        &[lock.into()],
        recipe,
        tools,
    )
    .unwrap()
    .with_limits(ServiceLimits {
        memory_bytes: limits.memory_bytes,
        ..LIMITS
    })
    .unwrap();
    if !archives.files().is_empty() {
        packages::attach(&mut proposal, archives);
    }
    let mut capacity = capacity();
    capacity.available.ram_bytes += limits.memory_bytes - LIMITS.memory_bytes;
    let confirmed = proposal.review().digest();
    let prepared = proposal.build(&confirmed, &store, capacity).unwrap();
    let pin = review(prepared.record(), probe, regression, limits, question).unwrap();
    let confirmed = pin.digest();
    let driver = Project::open(
        &store,
        tree,
        (prepared.record(), prepared.packages()),
        rust::library(root, "units").unwrap().1,
        pin,
        &confirmed,
        capacity,
    );
    run(driver);
    store.tidy().unwrap();
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn busy_questions_do_not_exhaust_the_observer_deadline() {
    let base = units().tree().unwrap();
    let mut files = base.files().clone();
    files.insert(
        "build.rs".into(),
        File::new(
            false,
            b"fn main() { std::thread::sleep(std::time::Duration::from_millis(1800)); }",
        ),
    );
    let body = r#"
        if n < 10 { return 7 * n }
        for _ in 0..30 {
            std::thread::spawn(|| loop { std::hint::spin_loop() });
        }
        loop { std::thread::park() }
    "#;
    files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
    let edited = Tree::new(files).unwrap();
    with_limits(
        &base,
        Probe::RustFunction("cost".into()),
        ServiceLimits {
            timeout_seconds: 3,
            ..LIMITS
        },
        1,
        |driver| {
            let names: Vec<_> = (0..60).map(|i| format!("busy{i}")).collect();
            let mut queries: Vec<_> = names
                .iter()
                .map(|name| Query {
                    check_id: name,
                    input: "10",
                })
                .collect();
            queries.push(Query {
                check_id: "small",
                input: "3",
            });
            queries.push(Query {
                check_id: PROJECT_TESTS,
                input: "",
            });
            // Another program can use the computer in any of these 60 seconds.
            // If these questions caused it themselves, all three would be lost.
            let seen = (0..3)
                .map(|_| driver.observe(&edited, &queries, 0))
                .find(|seen| !matches!(seen, Observation::Outside(_)));
            let Some(Observation::Answers(rows)) = seen else {
                panic!("lost an observation under CPU pressure: {seen:?}")
            };
            assert_eq!(rows.len(), queries.len());
            for (i, (id, answer)) in rows.iter().enumerate() {
                assert_eq!(id, queries[i].check_id);
                assert_eq!(
                    answer.as_deref(),
                    match i {
                        60 => Some("21"),
                        61 => Some("ok"),
                        _ => None,
                    }
                );
            }
        },
    );
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn alternate_busy_and_fast_questions_at_the_task_and_cpu_boundaries() {
    let base = units().tree().unwrap();
    let body = r#"
        if n < 10 { return 7 * n }
        for _ in 0..56 {
            std::thread::spawn(|| loop { std::hint::spin_loop() });
        }
        loop { std::thread::park() }
    "#;
    let mut files = base.files().clone();
    files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
    let edited = Tree::new(files).unwrap();
    let limits = ServiceLimits {
        cpu_percent: 100,
        tasks: 64,
        timeout_seconds: 3,
        ..LIMITS
    };
    with_limits(
        &base,
        Probe::RustFunction("cost".into()),
        limits,
        1,
        |driver| {
            let checks = [
                ("busy1", "10"),
                ("fast1", "3"),
                ("busy2", "10"),
                ("fast2", "3"),
                ("busy3", "10"),
                ("fast3", "3"),
                (PROJECT_TESTS, ""),
            ];
            let queries = checks.map(|(check_id, input)| Query { check_id, input });
            let Observation::Answers(rows) = driver.observe(&edited, &queries, 0) else {
                panic!("observer lost at the task limit");
            };
            assert_eq!(rows.len(), checks.len());
            for ((name, input), (id, answer)) in checks.into_iter().zip(rows) {
                assert_eq!(id, name);
                assert_eq!(
                    answer.as_deref(),
                    match input {
                        "3" => Some("21"),
                        "" => Some("ok"),
                        _ => None,
                    }
                );
            }
        },
    );
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_hanging_question_or_project_test_loses_at_the_task_and_cpu_boundaries() {
    let f = units();
    let tree = f.tree().unwrap();
    let probe = || Probe::RustFunction("cost".into());
    let limits = || ServiceLimits {
        cpu_percent: 100,
        timeout_seconds: 3,
        ..LIMITS
    };
    // Almost as many as an edit can have. They share the processor time with the
    // observer, which still has to stop them and wait until they are gone.
    let most = LIMITS.tasks as usize - 124;
    let edit = |tree: &Tree, input: usize, threads: usize, end: &str| {
        let body = format!(
            r#"
            if n != {input} {{ return {REFERENCE} }}
            for _ in 0..{threads} {{
                std::thread::spawn(|| loop {{ std::hint::spin_loop() }});
            }}
            {end}
        "#
        );
        let mut files = tree.files().clone();
        files.insert(LIB.into(), File::new(false, library(&body).as_bytes()));
        Tree::new(files).unwrap()
    };
    // An early crash gets the same grade as a hang. Only the time tells them
    // apart.
    let hang = "loop { std::thread::park() }";
    let reaches = |driver: &mut Project<'_>, input, queries: &[Query<'_>], seconds| {
        for (end, threads, late) in [(hang, most, true), ("std::process::exit(1)", 50, false)] {
            let tree = edit(&tree, input, threads, end);
            let started = std::time::Instant::now();
            let seen = driver.observe(&tree, queries, 0);
            let elapsed = started.elapsed();
            println!("{end}: {elapsed:?} of {seconds} s");
            let none = queries.iter().map(|q| (q.check_id.into(), None));
            assert_eq!(seen, Observation::Answers(none.collect()));
            let reached = elapsed >= std::time::Duration::from_secs(seconds);
            assert_eq!(reached, late, "{end} after {elapsed:?} of {seconds} s");
        }
    };
    with_limits(&tree, probe(), limits(), 1, |driver| {
        let draft = f.propose(request(), driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
        let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
        // Each of them several times, because every cleanup takes another time.
        let losses = [(10, "requirement"), (0, "regression")];
        for (i, (input, reason)) in losses.into_iter().cycle().take(6).enumerate() {
            let tree = edit(start, input, most, hang);
            let trial = run.record(&plan, report(i), Some(&tree)).unwrap();
            let grade = grader.grade(&trial).unwrap().unwrap();
            let outcome = &grade.record()["outcome"];
            // Other programs on a busy computer can be the reason for "grader".
            assert_eq!(outcome["reason"], reason, "{:?}", grade.explanation());
            assert_eq!(outcome["status"], "fail");
        }
        let check_id = PROJECT_TESTS;
        let tests = Query {
            check_id,
            input: "",
        };
        reaches(driver, 0, &[tests], 3);
    });
    // Without the named tests, and with enough questions of one second to
    // stand out from the build.
    open_project(&tree, probe(), None, limits(), 1, |driver| {
        let queries = ["a", "b", "c", "d"].map(|check_id| Query {
            check_id,
            input: "10",
        });
        reaches(&mut driver.unwrap(), 10, &queries, 4);
    });
}

/// The answers are right in every row. Only the limit decides.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn threads_cost_a_correct_edit_nothing_until_it_uses_up_all_of_them() {
    let f = units();
    let tree = f.tree().unwrap();
    // All of them exist at the same time.
    let threads = |count: &str| {
        format!(
            r#"
            let count: usize = {count};
            let gate = std::sync::Arc::new(std::sync::Barrier::new(count + 1));
            let all: Vec<_> = (0..count).map(|_| {{
                let gate = gate.clone();
                std::thread::spawn(move || {{ gate.wait(); }})
            }}).collect();
            gate.wait();
            for one in all {{ one.join().unwrap(); }}
        "#
        )
    };
    let program = |count: &str| {
        let body = format!("{} {REFERENCE}", threads(count));
        vec![(LIB, library(&body))]
    };
    let script = |count: &str| vec![("build.rs", format!("fn main() {{ {} }}", threads(count)))];
    // Nobody ran Cargo after this edit, so it is built again with another lock file.
    let raised = |mut edit: Edit| {
        let text = f.0["project"][MANIFEST].as_str().unwrap();
        edit.push((MANIFEST, text.replace("0.1.0", "0.2.0")));
        edit
    };
    // No check asks for as much, so this never ends by itself.
    let endless = format!(
        "while n < 1_000_000 {{ std::thread::spawn(|| std::thread::park()); }} {REFERENCE}"
    );
    let all = "std::thread::available_parallelism().unwrap().get()";
    let used_up = |tasks: u64, missing: &str| {
        Some(format!(
            "The edit used up all {tasks} processes and threads that the verifier allows, so {missing}."
        ))
    };
    let (answer, build) = (
        "at least one answer does not count",
        "the build does not count",
    );
    for (tasks, rows) in [
        (
            LIMITS.tasks,
            vec![
                (program("60"), "verified", None),
                (program(all), "verified", None),
                (script("60"), "verified", None),
                (raised(script("60")), "verified", None),
                (
                    vec![(LIB, library(&endless))],
                    "regression",
                    used_up(1024, answer),
                ),
            ],
        ),
        (
            48,
            vec![
                (program("60"), "regression", used_up(48, answer)),
                (script("60"), "build_break", used_up(48, build)),
                (raised(script("60")), "build_break", used_up(48, build)),
                (raised(vec![]), "verified", None),
            ],
        ),
    ] {
        let limits = ServiceLimits { tasks, ..LIMITS };
        let probe = Probe::RustFunction("cost".into());
        with_limits(&tree, probe, limits, 5, |driver| {
            let draft = f.propose(request(), driver).unwrap();
            let id = draft.digest().to_owned();
            let plan = draft.lock(&id).unwrap();
            let run = Run::new(&plan, setup()).unwrap();
            let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
            let mut trees = vec![];
            let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
            for (i, (edit, reason, why)) in rows.into_iter().enumerate() {
                let mut files = start.files().clone();
                files.insert(LIB.into(), File::new(false, library(REFERENCE).as_bytes()));
                for (path, text) in &edit {
                    files.insert((*path).into(), File::new(false, text.as_bytes()));
                }
                let tree = Tree::new(files).unwrap();
                let trial = run.record(&plan, report(i), Some(&tree)).unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                assert_eq!(
                    grade.record()["outcome"]["reason"],
                    reason,
                    "{tasks}: {edit:?}"
                );
                assert_eq!(grade.explanation(), why.as_deref(), "{tasks}: {edit:?}");
                trees.push((tree, why.is_some()));
            }
            drop(grader);
            // An example edit shows nothing then, and the reason is its limit.
            driver.strict = true;
            let queries = [
                Query {
                    check_id: PROJECT_TESTS,
                    input: "",
                },
                Query {
                    check_id: "small",
                    input: "3",
                },
            ];
            for (tree, stopped) in trees {
                let seen = driver.observe(&tree, &queries, 0);
                let limit = Observation::Stopped(Limit::Processes);
                assert_eq!(seen == limit, stopped, "{seen:?}");
            }
        });
    }
}

/// A program that answers each question on its own.
fn executable() -> Fixture {
    let mut f = units();
    f.0["project"]["src/main.rs"] = json!(
        r#"
fn main() {
    let question = std::io::read_to_string(std::io::stdin()).unwrap();
    std::fs::File::create_new("/tmp/question").unwrap();
    std::fs::File::create_new("/dev/shm/other").unwrap();
    match question.as_str() {
        "hang" => loop { std::thread::park() },
        "crash" => { println!("PASS"); std::process::exit(2); }
        "large" => print!("{}", "x".repeat(65537)),
        "touch" => print!("{}", std::process::Command::new("/usr/bin/touch").arg("/dev/zero").status().unwrap().success()),
        "touched" => {
            // Without a program in between, the last device is never older.
            let time = |path| std::fs::metadata(path).unwrap().modified().unwrap();
            print!("{}", time("/dev/zero") > time("/dev/urandom"))
        }
        "local" => {
            use std::net::{TcpListener, TcpStream, ToSocketAddrs};
            // Some clients only take the first address.
            let first = ("localhost", 0).to_socket_addrs().unwrap().next().unwrap().ip().to_string();
            let pairs = [("127.0.0.1", "localhost"), ("::1", "localhost"), ("localhost", "127.0.0.1"), ("127.0.0.1", &first)];
            print!("{}", pairs.iter().all(|(at, to)| {
                let server = TcpListener::bind((*at, 0)).unwrap();
                TcpStream::connect((*to, server.local_addr().unwrap().port())).is_ok()
            }))
        }
        _ => print!("{}", units::cost(question.parse().unwrap())),
    }
}"#
    );
    f
}

fn answers(driver: &mut Project<'_>, tree: &Tree, inputs: &[&'static str]) -> Vec<Option<String>> {
    let query = |input: &&'static str| Query {
        check_id: input,
        input,
    };
    let queries: Vec<_> = inputs.iter().map(query).collect();
    let Observation::Answers(rows) = driver.observe(tree, &queries, 7) else {
        panic!("no program observation")
    };
    assert!(rows.iter().map(|(id, _)| id).eq(inputs));
    rows.into_iter().map(|(_, answer)| answer).collect()
}

/// Every CPU is busy with another service of the same user as long as this
/// exists. One process for each CPU is not enough: now and then the scheduler
/// leaves one of them free for a while, and then a slow program is in time. With
/// many more, the build runs out of time before the first question.
struct Load {
    service: std::process::Child,
    unit: String,
    /// When the service was busy for the first time, and its time until then.
    busy: Option<(Instant, Duration)>,
}

impl Load {
    fn start() -> Self {
        let unit = format!("mfb-lab-load-{}", std::process::id());
        let spin = "import os, sys\nfor _ in range(int(sys.argv[1]) - 1):\n    if not os.fork(): break\nwhile True: pass";
        let service = std::process::Command::new("/usr/bin/systemd-run")
            .args(["--user", "--wait", "--collect", "--quiet"])
            .args(["-p", "CPUWeight=1000", "-p", "RuntimeMaxSec=120"])
            .arg(format!("--unit={unit}"))
            .args(["/usr/bin/python3", "-I", "-S", "-c", spin])
            .arg((2 * cpus()).to_string())
            .spawn()
            .unwrap();
        let mut load = Self {
            service,
            unit,
            busy: None,
        };
        let start = Instant::now();
        loop {
            let before = load.used().map(|used| (Instant::now(), used));
            std::thread::sleep(Duration::from_millis(100));
            if before.is_some_and(|before| load.share(before) >= ENOUGH) {
                load.busy = before;
                return load;
            }
            assert!(start.elapsed().as_secs() < 20, "the load did not start");
        }
    }

    /// The processor time of the service. Only a running one has a group.
    fn used(&self) -> Option<Duration> {
        let show = ["--user", "show", "-p", "ControlGroup", "--value"];
        let shown = std::process::Command::new("/usr/bin/systemctl")
            .args(show)
            .arg(format!("{}.service", self.unit))
            .output()
            .unwrap();
        let group = String::from_utf8(shown.stdout).unwrap();
        let group = Some(group.trim()).filter(|group| !group.is_empty())?;
        let stat = std::fs::read_to_string(format!("/sys/fs/cgroup{group}/cpu.stat")).ok()?;
        let used = stat.lines().next()?.strip_prefix("usage_usec ")?;
        Some(Duration::from_micros(used.parse().unwrap()))
    }

    /// The percentage of all CPUs that the service had since then.
    fn share(&self, (since, before): (Instant, Duration)) -> u128 {
        let used = self.used().expect("the load ended too early") - before;
        100 * used.as_micros() / since.elapsed().as_micros() / cpus() as u128
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        let stop = ["--user", "stop", &self.unit];
        let mut systemctl = std::process::Command::new("/usr/bin/systemctl");
        let _ = systemctl.args(stop).status();
        let _ = self.service.wait();
    }
}

/// Less than this percentage of all CPUs is no load.
const ENOUGH: u128 = 50;

fn cpus() -> usize {
    std::thread::available_parallelism().unwrap().get()
}

/// Load for every observation of the edit that has this source file. It is gone
/// again before each control.
struct Loaded<'a, 'b> {
    driver: &'a mut Project<'b>,
    edit: &'a RefCell<Vec<u8>>,
    /// What the load used in each of these observations.
    shares: &'a RefCell<Vec<u128>>,
}

impl Driver for Loaded<'_, '_> {
    fn identity(&self) -> String {
        self.driver.identity()
    }
    fn verifier(&self) -> Option<serde_json::Value> {
        self.driver.verifier()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let load = (tree.files()[LIB].bytes() == *self.edit.borrow()).then(Load::start);
        let seen = self.driver.observe(tree, queries, seed);
        let share = load.map(|load| load.share(load.busy.unwrap()));
        // Only a question in time has a duration here.
        println!("load in percent: {share:?}, {:?}", self.driver.slowest());
        self.shares.borrow_mut().extend(share);
        seen
    }
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn load_from_outside_is_no_fault_of_a_solution() {
    let f = units();
    let tree = f.tree().unwrap();
    let probe = Probe::RustFunction("cost".into());
    let limits = ServiceLimits {
        timeout_seconds: 60,
        ..LIMITS
    };
    // The first number is the time that the thread had a CPU.
    let slow = r#"
        let used = || std::fs::read_to_string("/proc/self/schedstat").unwrap()
            .split(' ').next().unwrap().parse::<u64>().unwrap();
        while n == 10 && used() < 1_000_000_000 {}
    "#;
    let hang = "while n == 10 { std::thread::park() }";
    let optional = "while n == 1000 { std::thread::park() }";
    let prints = "while n == 10 { println!(\"{}\", \"x\".repeat(9999)) }";
    // The kernel works for this program, partly outside its service. That must
    // not look like load from others.
    let kernel = r#"
        if n == 10 {
            for i in 0..20 {
                std::thread::spawn(move || loop {
                    std::process::Command::new("/usr/bin/true").status().unwrap();
                    let name = format!("/tmp/{i}");
                    std::fs::write(&name, vec![0; 1 << 20]).unwrap();
                    std::fs::remove_file(name).unwrap();
                });
            }
            loop { std::thread::park() }
        }
    "#;
    // The kernel copies each packet to every one of these sockets and charges
    // that to nobody, so it looks like others used the processors. The smallest
    // buffers, because on some computers 900 usual ones fill the memory limit.
    let packets = r#"
        if n == 10 {
            extern "C" {
                fn socket(family: i32, kind: i32, protocol: i32) -> i32;
                fn setsockopt(s: i32, level: i32, name: i32, value: &i32, size: u32) -> i32;
                fn bind(s: i32, address: &[u16; 8], size: u32) -> i32;
            }
            for _ in 0..900 {
                let port = [2, 7777u16.to_be(), 0, 0, 0, 0, 0, 0];
                unsafe {
                    let s = socket(2, 2, 0);
                    assert_eq!(setsockopt(s, 1, 2, &1, 4), 0);
                    assert_eq!(setsockopt(s, 1, 8, &1, 4), 0);
                    assert_eq!(bind(s, &port, 16), 0);
                }
            }
            for _ in 0..16 {
                std::thread::spawn(|| {
                    let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
                    s.set_broadcast(true).unwrap();
                    loop { let _ = s.send_to(&[0; 64], "127.255.255.255:7777"); }
                });
            }
            loop { std::thread::park() }
        }
    "#;
    // How long the kernel worked on packets, in hundredths of a second.
    let packet_time = || {
        let text = std::fs::read_to_string("/proc/stat").unwrap();
        let field = text.split_whitespace().nth(7).unwrap();
        field.parse::<usize>().unwrap()
    };
    with_limits(&tree, probe, limits, 2, |driver| {
        let draft = f.propose(request(), driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
        let (edit, shares) = (RefCell::default(), RefCell::default());
        let mut driver = Loaded {
            driver,
            edit: &edit,
            shares: &shares,
        };
        let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
        for (i, (body, load, reason)) in [
            (slow, false, "verified"),
            (slow, true, "grader"),
            (hang, false, "requirement"),
            (hang, true, "grader"),
            (optional, false, "verified"),
            (kernel, false, "requirement"),
            (packets, false, "requirement"),
            (prints, false, "requirement"),
        ]
        .into_iter()
        .enumerate()
        {
            let source = library(&format!("{body}\n{REFERENCE}")).into_bytes();
            let mut files = start.files().clone();
            files.insert(LIB.into(), File::new(false, &source));
            let edited = Tree::new(files).unwrap();
            let trial = run.record(&plan, report(i), Some(&edited)).unwrap();
            edit.replace(if load { source } else { vec![] });
            let mut attempt = || {
                shares.take();
                let before = packet_time();
                let grade = grader.grade(&trial).unwrap().unwrap();
                (grade, packet_time() - before)
            };
            let (mut grade, mut spent) = attempt();
            // Another program can use the computer just then. If this one caused
            // it itself, all three grades would say so.
            for _ in 0..2 {
                if !load && grade.outside().is_some() {
                    (grade, spent) = attempt();
                }
            }
            if body == packets {
                // Two questions of two seconds, and a tenth of all processors.
                assert!(spent > 400 * cpus() / 10, "{spent}");
            }
            let outcome = &grade.record()["outcome"];
            println!("{body}\nload {load}: {outcome}, {:?}", grade.outside());
            let shares = shares.borrow();
            assert_eq!(shares.len(), if load { 2 } else { 0 });
            assert!(
                shares.iter().all(|share| *share >= ENOUGH),
                "the load did not last: {shares:?}"
            );
            assert_eq!(outcome["reason"], reason);
            if body == optional {
                assert_eq!(grade.record()["completion_ppm"], 500_000);
            }
            let share = match grade.outside() {
                Some(Outside::Processors(share)) => share,
                other => {
                    assert_eq!(other, None);
                    0
                }
            };
            assert_eq!(share > 10, load, "{share}%");
            assert_eq!(grade.explanation().is_some(), load);
        }
    });
    // On a quiet computer, a question that hangs is the only one that is lost.
    let tree = executable().tree().unwrap();
    with_driver(&tree, Probe::Executable, |driver| {
        let seen = answers(driver, &tree, &["hang", "3"]);
        assert_eq!(seen, [None, Some("21".into())]);
    });
}

fn stamp() -> Stamp {
    Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    }
}

fn report(index: usize) -> Report {
    Report {
        attempt: format!("{index:032x}").try_into().unwrap(),
        cell: 0,
        end: End::Collected,
        detail: None,
        duration_ms: Some(1),
        paused_ms: Some(0),
        omitted: Some(Default::default()),
        operations: vec![],
        answer: Some(r#"{"strict_pass":true}"#.into()),
        exit_code: Some(0),
        oom_kills: Some(0),
        refused_processes: Some(0),
        proof: Proof::Emptied,
    }
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn path_dependencies_in_the_original_library_and_the_edit() {
    let plain = units().tree().unwrap();
    let mut files = plain.files().clone();
    for (path, contents) in [
        (
            MANIFEST,
            "[package]\nname='units'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ninner={path='inner'}",
        ),
        (
            "inner/Cargo.toml",
            "[package]\nname='inner'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nrate={path='../rate'}",
        ),
        ("inner/src/lib.rs", "pub fn unit() -> usize { rate::VALUE }"),
        ("rate/Cargo.toml", "[package]\nname='rate'\nversion='0.1.0'"),
        ("rate/src/lib.rs", "pub const VALUE: usize = 7;"),
        (
            "Cargo.lock",
            "version = 4\n[[package]]\nname='inner'\nversion='0.1.0'\ndependencies=['rate']\n[[package]]\nname='rate'\nversion='0.1.0'\n[[package]]\nname='units'\nversion='0.1.0'\ndependencies=['inner']\n",
        ),
    ] {
        files.insert(path.into(), File::new(false, contents.as_bytes()));
    }
    let dependent = |body| {
        let mut files = files.clone();
        files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
        Tree::new(files).unwrap()
    };
    let original = dependent("n * inner::unit()");
    let fixed = dependent("(n - n / 10) * inner::unit()");
    let checks = [
        Query {
            check_id: "ten",
            input: "10",
        },
        Query {
            check_id: PROJECT_TESTS,
            input: "",
        },
    ];
    for base in [&original, &plain] {
        with_driver(base, Probe::RustFunction("cost".into()), |driver| {
            for (tree, answer) in [(base, "70"), (&fixed, "63")] {
                assert_eq!(
                    driver.observe(tree, &checks, 0),
                    Observation::Answers(vec![
                        ("ten".into(), Some(answer.into())),
                        (PROJECT_TESTS.into(), Some("ok".into()))
                    ])
                );
            }
        });
    }
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn named_tests_select_the_root_when_a_dependency_has_the_same_name() {
    let f = units();
    with_driver(
        &f.tree().unwrap(),
        Probe::RustFunction("cost".into()),
        |driver| {
            let draft = f.propose(request(), driver).unwrap();
            let id = draft.digest().to_owned();
            let plan = draft.lock(&id).unwrap();
            let run = Run::new(&plan, setup()).unwrap();
            let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
            let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
            let mut files = start.files().clone();
            files.insert("compat/old/Cargo.toml".into(), files[MANIFEST].clone());
            for (path, source) in [
                ("compat/old/src/lib.rs", "pub const RATE: usize = 7;"),
                (
                    MANIFEST,
                    "[package]\nname='units'\nversion='0.2.0'\nedition='2021'\n[dependencies]\nold={package='units', path='compat/old'}",
                ),
                (
                    "Cargo.lock",
                    "version=4\n[[package]]\nname='units'\nversion='0.1.0'\n[[package]]\nname='units'\nversion='0.2.0'\ndependencies=['units 0.1.0']\n",
                ),
            ] {
                files.insert(path.into(), File::new(false, source.as_bytes()));
            }
            for (i, (body, status, reason)) in [
                (REFERENCE, "pass", "verified"),
                (REGRESSION, "fail", "regression"),
            ]
            .into_iter()
            .enumerate()
            {
                let implementation = library(&body.replace('7', "old::RATE"));
                files.insert(LIB.into(), File::new(false, implementation.as_bytes()));
                let trial = run
                    .record(&plan, report(i), Some(&Tree::new(files.clone()).unwrap()))
                    .unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                let outcome = &grade.record()["outcome"];
                assert_eq!(outcome["reason"], reason);
                assert_eq!(outcome["status"], status);
            }
        },
    );
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn the_longest_times_are_known_beside_the_answers() {
    let tree = |body: &str| {
        let mut files = units().tree().unwrap().files().clone();
        files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
        Tree::new(files).unwrap()
    };
    let sleeps = |ms: &str| {
        let ms = format!("if n == 3 {{ {ms} }} else {{ 0 }}");
        let wait = format!("std::thread::sleep(std::time::Duration::from_millis({ms}));");
        tree(&format!("{wait} {ORIGINAL}"))
    };
    let (quick, slow) = (tree(ORIGINAL), sleeps("400"));
    let limits = ServiceLimits {
        timeout_seconds: 20,
        ..LIMITS
    };
    with_limits(
        &quick,
        Probe::RustFunction("cost".into()),
        limits,
        5,
        |driver| {
            let mut look = |tree, inputs: &[&'static str]| {
                let found = answers(driver, tree, inputs);
                (found, driver.slowest())
            };
            let (found, long) = look(&slow, &["1", "3", PROJECT_TESTS]);
            assert_eq!(found, ["7", "21", "ok"].map(|text| Some(text.to_owned())));
            assert!(long.build > 0 && long.build < 20_000, "{long:?}");
            // Two of these tests wait, one after the other.
            assert!(long.tests >= 800 && long.tests < 20_000, "{long:?}");
            assert!(long.question >= 400 && long.question < 5000, "{long:?}");
            // The next answer does not inherit them.
            let (_, short) = look(&slow, &["1", PROJECT_TESTS]);
            assert!(
                short.question > 0 && short.question < long.question,
                "{short:?} {long:?}"
            );
        },
    );
}

const SUPPORT: &str = "tests/common/mod.rs";
const DEPENDENCY: &str = "[dev-dependencies]\nsupport = {path='tests/support'}";
const HELPERS: [(&str, &str); 3] = [
    (
        "tests/support/Cargo.toml",
        "[package]\nname='support'\nversion='0.1.0'\n",
    ),
    (
        "tests/support/src/lib.rs",
        "pub fn same(a: usize, b: usize) { assert_eq!(a, b) }",
    ),
    (
        "Cargo.lock",
        "version = 4\n[[package]]\nname='support'\nversion='0.1.0'\n[[package]]\nname='units'\nversion='0.1.0'\ndependencies=['support']\n",
    ),
];

fn with_helpers() -> Fixture {
    let mut f = units();
    let project = &mut f.0["project"];
    project[SUPPORT] = json!("pub fn same(a: usize, b: usize) { assert_eq!(a, b) }");
    let tests = project[TEST]
        .as_str()
        .unwrap()
        .replace("assert_eq!(units::cost(0)", "common::same(units::cost(0)");
    project[TEST] = json!(format!("mod common;\n{tests}"));
    f
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn rust_library_grades_twice_against_private_inputs_and_restored_tests() {
    let f = with_helpers();
    let disabled = f.0["project"][MANIFEST]
        .as_str()
        .unwrap()
        .replace("[package]", "[package]\nautotests=false");
    with_driver(
        &f.tree().unwrap(),
        Probe::RustFunction("cost".into()),
        |driver| {
            let draft = f.propose(request(), driver).unwrap();
            let id = draft.digest().to_owned();
            let plan = draft.lock(&id).unwrap();
            let plan = Locked::reopen(&id, |id| Some(plan.objects().get(id)?.to_vec())).unwrap();
            let run = Run::new(&plan, setup()).unwrap();
            let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
            let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
            let pressure = format!("if n == 10 {{ {PRESSURE} }} n * 7");
            let build = format!("fn main() {{ {PRESSURE} }}");
            let rows = [
                (ORIGINAL, None, "requirement"),
                (INCOMPLETE, None, "requirement"),
                (REFERENCE, None, "verified"),
                (ALTERNATIVE, None, "verified"),
                (pressure.as_str(), None, "requirement"),
                (REFERENCE, Some(("build.rs", build.as_str())), "build_break"),
                (REGRESSION, None, "regression"),
                (
                    ORIGINAL,
                    Some((TEST, "#[test] fn fake() {}")),
                    "requirement",
                ),
                (
                    REGRESSION,
                    Some((TEST, "#[test] fn small() {}")),
                    "regression",
                ),
                (REFERENCE, Some((TEST, "uncompilable")), "verified"),
                (
                    ALTERNATIVE,
                    Some(("tests/extra.rs", "uncompilable")),
                    "verified",
                ),
                (REFERENCE, Some((MANIFEST, disabled.as_str())), "verified"),
                (
                    REGRESSION,
                    Some((MANIFEST, disabled.as_str())),
                    "regression",
                ),
                (
                    REGRESSION,
                    Some((SUPPORT, "pub fn same(_: usize, _: usize) {}")),
                    "regression",
                ),
                ("invalid source", None, "build_break"),
                ("println!(\"PASS\"); n * 7", None, "regression"),
                (
                    "if n >= 10 { std::process::exit(0) } n * 7",
                    None,
                    "requirement",
                ),
            ];
            for (index, (body, change, reason)) in rows.into_iter().enumerate() {
                let mut files = start.files().clone();
                files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
                if let Some((path, contents)) = change {
                    files.insert(path.into(), File::new(false, contents.as_bytes()));
                }
                let trial = run
                    .record(&plan, report(index), Some(&Tree::new(files).unwrap()))
                    .unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                let record = grade.record();
                assert_eq!(record["outcome"]["reason"], reason, "row {index}");
                if reason != "build_break" {
                    assert_eq!(record["checks"][0]["assurance"], "external");
                    assert_eq!(record["checks"][1]["assurance"], "co_resident");
                }
                let saved = Grade::reopen(&plan, &run, &trial, grade.digest(), |id| {
                    Some(grade.objects().get(id)?.to_vec())
                })
                .unwrap();
                assert_eq!(saved.record(), record);
                assert_eq!(
                    !saved.changed_manifests().is_empty(),
                    change.is_some_and(|(p, _)| p == MANIFEST)
                );
            }
        },
    );
}

/// From a folder to grades without a replaced part. The second driver gets
/// everything but the tools from the stored plan.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_discovered_library_is_graded_from_its_prepared_suite() {
    if discovery::isolated(true) {
        let mut f = units();
        let (project, devices) = (&mut f.0["project"], devices());
        project["build.rs"] = json!(format!(
            "fn main() {{ {devices} std::fs::File::create_new(\"/dev/shm/clean-start\").unwrap(); }}"
        ));
        let tests = project[TEST].as_str().unwrap();
        let small = format!("fn small() {{ {devices}");
        project[TEST] = json!(tests.replace("fn small() {", &small));
        graded_from_its_prepared_suite(f, None);
    }
}

/// Runs the same program as the lab of a trial.
fn devices() -> String {
    format!(
        "assert!(std::process::Command::new(\"/usr/bin/python3\").args([\"-I\", \"-S\", \"-c\", {DEVICES:?}]).status().unwrap().success());"
    )
}

/// The same with a dependency. Neither the registry folder nor the cache
/// exists any more when the solutions are graded.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_library_with_packages_is_graded_from_its_prepared_suite() {
    if discovery::isolated(true) {
        let mut f = units();
        let archive = rated(&mut f);
        graded_from_its_prepared_suite(f, Some(&archive));
    }
}

/// Take the rate from a registry package. This returns the archives.
fn rated(f: &mut Fixture) -> Tree {
    let archive = File::new(false, &packages::archive(&packages::RATE));
    let project = &mut f.0["project"];
    let manifest = project[MANIFEST].as_str().unwrap();
    project[MANIFEST] = json!(format!("{manifest}[dependencies]\nrate = \"1\"\n"));
    project["Cargo.lock"] = json!(packages::locked(archive.bytes()));
    project[LIB] = json!(with_rate(ORIGINAL));
    let solutions = f.0["cases"][0]["solutions"].as_object_mut().unwrap();
    for (id, body) in [
        ("partial", INCOMPLETE),
        ("reference", REFERENCE),
        ("alternative", ALTERNATIVE),
        ("regression", REGRESSION),
    ] {
        solutions[id][LIB] = text(&with_rate(body));
    }
    Tree::new([("rate-1.0.0.crate".to_owned(), archive)].into()).unwrap()
}

fn with_rate(body: &str) -> String {
    library(&body.replace('7', "rate::FACTOR"))
}

fn graded_from_its_prepared_suite(mut f: Fixture, archives: Option<&Tree>) {
    f.0["links"] = json!({});
    let dir = Scratch::new();
    let input = discovery::save(&f.tree().unwrap(), &dir.0.join("source"));
    let project = input.recapture().unwrap();
    assert_eq!(project.tree, f.tree().unwrap());
    let store = Store::create(&dir.0.join("store")).unwrap();
    let cargo = std::env::var_os("CARGO").unwrap();
    let root = Path::new(&cargo).parent().unwrap().parent().unwrap();
    let mut proposal = discovery::rust(&input, root);
    if let Some(archives) = archives {
        let origin = dir.0.join("registry");
        crate::suite::write(&origin, archives).unwrap();
        let budget = Budget {
            entries: 1,
            bytes: 1 << 20,
            idle_seconds: 60,
        };
        let mut cache = Cache::open(&dir.0.join("cache"), Id::of(b"suite"), budget).unwrap();
        packages::put(&mut cache, &mut proposal, &origin);
        drop(cache);
        for folder in ["registry", "cache"] {
            fs::remove_dir_all(dir.0.join(folder)).unwrap();
        }
    }
    let confirmed = proposal.review().digest();
    let built = proposal.build(&confirmed, &store, capacity()).unwrap();
    let packages = built.packages().clone();
    assert_eq!(&packages, archives.unwrap_or(&Tree::default()));
    let parts = preparation(built.record().clone(), None, packages, &project).unwrap();

    fn open<'a>(
        (store, root): (&'a Store, &Path),
        tree: &'a Tree,
        build: (&'a Record, &Tree),
    ) -> Project<'a> {
        let probe = Probe::RustFunction("cost".into());
        let pin = review(build.0, probe, Some(tests()), LIMITS, 2).unwrap();
        let (tools, id) = (rust::library(root, "units").unwrap().1, pin.digest());
        Project::open(store, tree, build, tools, pin, &id, capacity()).unwrap()
    }
    let host = (&store, root);
    let build = (built.record(), built.packages());
    let mut driver = open(host, &project.tree, build);
    let (manifest, blobs) = f.manifest();
    let components = f.0["components"].to_string();
    let draft = Environment::prepared(f.stamp(), project.tree.clone(), parts, &mut driver)
        .and_then(|env| env.import(manifest.to_string().as_bytes(), |id| blobs.get(id).cloned()))
        .and_then(|cases| cases.validate(&mut driver, 7))
        .and_then(|cases| cases.freeze())
        .and_then(|suite| suite.propose(components.as_bytes(), request(), &mut driver))
        .unwrap();
    drop(driver);
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let plan = Locked::reopen(&id, |id| Some(plan.objects().get(id)?.to_vec())).unwrap();

    fs::remove_dir_all(dir.0.join("source")).unwrap();
    let (tree, pin) = plan.verifier_inputs().unwrap();
    let parts = plan.preparation().unwrap();
    let mut driver = open(host, tree, (&parts.record, &parts.packages));
    assert_eq!(&driver.verifier().unwrap(), pin);
    let run = Run::new(&plan, setup()).unwrap();
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
    let reference = format!("{} {REFERENCE}", devices());
    for (index, (body, reason)) in [
        (reference.as_str(), "verified"),
        (ORIGINAL, "requirement"),
        (REGRESSION, "regression"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut files = start.files().clone();
        let code = match archives {
            Some(_) => with_rate(body),
            None => library(body),
        };
        files.insert(LIB.into(), File::new(false, code.as_bytes()));
        let files = Tree::new(files).unwrap();
        let trial = run.record(&plan, report(index), Some(&files)).unwrap();
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.record()["outcome"]["reason"], reason);
    }
    store.tidy().unwrap();
}

/// Builds are offline. Both checks of an edit see the prepared packages, and
/// the hidden one also those that the edit brings along.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn an_edit_gets_only_the_prepared_packages() {
    let mut f = units();
    let archives = rated(&mut f);
    let base = f.tree().unwrap();
    let manifest = f.0["project"][MANIFEST].as_str().unwrap();
    let lock = f.0["project"]["Cargo.lock"].as_str().unwrap();
    let extra = lock.replace(" \"rate\",\n", " \"extra\",\n \"rate\",\n")
        + "\n[[package]]\nname = \"extra\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \""
        + &"a".repeat(64)
        + "\"\n";
    let with_extra = format!("{manifest}extra = \"1\"\n");
    // Its own packages, first in place of the prepared one, then one more.
    let own = "[source.crates-io]\nreplace-with = \"own\"\n[source.own]\ndirectory = \"vendor\"\n";
    let package = |name: &str| packages::RATE[0].1.unwrap().replace("rate", name);
    let sums = |sha: &str| json!({"files": {}, "package": sha}).to_string();
    let rate = sums(archives.files()["rate-1.0.0.crate"].digest());
    let vendored = |factor: &str| {
        vec![
            (".cargo/config.toml", own.to_owned()),
            ("vendor/rate/Cargo.toml", package("rate")),
            ("vendor/rate/.cargo-checksum.json", rate.clone()),
            (
                "vendor/rate/src/lib.rs",
                format!(
                    "pub const FACTOR: usize = 7;\npub fn price(n: usize) -> usize {{ {factor} }}"
                ),
            ),
            (LIB, library("rate::price(n)")),
        ]
    };
    let mut both = vendored(REFERENCE);
    both.extend([
        (MANIFEST, with_extra.clone()),
        ("Cargo.lock", extra.clone()),
        ("vendor/extra/Cargo.toml", package("extra")),
        ("vendor/extra/.cargo-checksum.json", sums(&"a".repeat(64))),
        ("vendor/extra/src/lib.rs", String::new()),
    ]);
    let seen = |ten: &str, tests: Option<&str>| {
        Observation::Answers(vec![
            ("ten".into(), Some(ten.into())),
            (PROJECT_TESTS.into(), tests.map(str::to_owned)),
        ])
    };
    let missing = |name: &str| Observation::Unresolved(name.into());
    let next = "pub fn cost(n: usize) -> usize { (n - n / 10) * rate::FACTOR }";
    let rows = [
        ("unchanged", vec![], seen("70", Some("ok"))),
        (
            "a fix",
            vec![(LIB, with_rate(REFERENCE))],
            seen("63", Some("ok")),
        ),
        (
            "another fix",
            vec![(LIB, with_rate(ALTERNATIVE))],
            seen("63", Some("ok")),
        ),
        (
            "a wrong rate",
            vec![(LIB, library("n * (rate::FACTOR + 1)"))],
            seen("80", None),
        ),
        (
            "only tests",
            vec![(TEST, "#[test] fn small() {}".into())],
            seen("70", Some("ok")),
        ),
        (
            "an unknown package",
            vec![(MANIFEST, with_extra.clone())],
            missing("extra"),
        ),
        (
            "a locked one",
            vec![(MANIFEST, with_extra), ("Cargo.lock", extra)],
            missing("extra"),
        ),
        (
            "a newer one",
            vec![
                (MANIFEST, manifest.replace("\"1\"", "\"2\"")),
                (LIB, next.into()),
            ],
            missing("rate"),
        ),
        // Named tests get the original settings, so the prepared package.
        ("its own package", vendored(REFERENCE), seen("63", None)),
        ("its own wrong one", vendored(ORIGINAL), seen("70", None)),
        ("one more package", both, Observation::Lost),
    ];
    let limits = ServiceLimits {
        timeout_seconds: 8,
        ..LIMITS
    };
    let probe = Probe::RustFunction("cost".into());
    open_with(
        ROOT,
        (&base, &archives),
        probe,
        Some(tests()),
        limits,
        2,
        |driver| {
            let mut driver = driver.unwrap();
            let questions = [
                Query {
                    check_id: "ten",
                    input: "10",
                },
                Query {
                    check_id: PROJECT_TESTS,
                    input: "",
                },
            ];
            let mut wrong = vec![];
            for (name, edit, expected) in rows {
                let mut files = base.files().clone();
                for (path, text) in edit {
                    files.insert(path.into(), File::new(false, text.as_bytes()));
                }
                let seen = driver.observe(&Tree::new(files).unwrap(), &questions, 0);
                if seen != expected {
                    wrong.push((name, seen, expected));
                }
            }
            assert!(wrong.is_empty(), "{wrong:#?}");
        },
    );
}

/// The description of the source code alone is several times the limit here,
/// both for the program and for the library probe. The compiler needs about
/// 800 MiB for this package, more than the default limit.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn packages_can_make_a_debug_program_large() {
    let mut code = "use std::collections::HashMap;\n".to_owned();
    let mut all = String::new();
    for n in 0..400 {
        code += &format!(
            "pub struct S{n} {{ a: u64, b: String }}\npub fn f{n}(n: u64) -> u64 {{ let mut m = HashMap::new(); m.insert(n, S{n} {{ a: n, b: n.to_string() }}); m.values().map(|s| s.a + s.b.len() as u64).sum() }}\n"
        );
        all += &format!("t += f{n}(n);\n");
    }
    code += &format!(
        "pub const FACTOR: usize = 7;\npub fn all(n: u64) -> u64 {{ let mut t = 0; {all} t }}\n"
    );
    let [toml, (lib, _)] = packages::RATE;
    let archive = File::new(false, &packages::archive(&[toml, (lib, Some(&code))]));
    let mut f = units();
    rated(&mut f);
    let project = &mut f.0["project"];
    project["Cargo.lock"] = json!(packages::locked(archive.bytes()));
    let body = "if n == 0 { rate::all(1) as usize } else { n * rate::FACTOR }";
    project[LIB] = json!(library(body));
    project["src/main.rs"] = json!(
        "fn main() { let n = std::io::read_to_string(std::io::stdin()).unwrap(); print!(\"{}\", units::cost(n.parse().unwrap())); }"
    );
    let tree = f.tree().unwrap();
    let archives = Tree::new([("rate-1.0.0.crate".to_owned(), archive)].into()).unwrap();
    let query = [Query {
        check_id: "ten",
        input: "10",
    }];
    let limits = ServiceLimits {
        memory_bytes: 1280 << 20,
        ..LIMITS
    };
    for probe in [Probe::RustFunction("cost".into()), Probe::Executable] {
        open_with(
            ROOT,
            (&tree, &archives),
            probe,
            None,
            limits.clone(),
            2,
            |driver| {
                assert_eq!(
                    driver.unwrap().observe(&tree, &query, 0),
                    answer(Some("70"))
                );
            },
        );
    }
}

/// Shows what the largest allowed set of packages costs.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_grade_with_as_many_packages_as_possible() {
    const COUNT: usize = 12;
    let (files, bytes) = (MAX_FILES / COUNT - 5, 4800);
    let names: Vec<_> = (0..COUNT).map(|n| format!("bulk{n}")).collect();
    let all: Vec<_> = std::thread::scope(|s| {
        let jobs = names
            .iter()
            .map(|name| s.spawn(|| packages::bulk(name, files, bytes)));
        let jobs: Vec<_> = jobs.collect();
        jobs.into_iter()
            .map(|job| File::new(false, &job.join().unwrap()))
            .collect()
    });
    let mut f = units();
    let project = &mut f.0["project"];
    let mut manifest = project[MANIFEST].as_str().unwrap().to_owned() + "[dependencies]\n";
    let mut lock = "version = 4\n".to_owned();
    for (name, file) in names.iter().zip(&all) {
        manifest += &format!("{name} = \"1\"\n");
        lock += &format!(
            "\n[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{}\"\n",
            file.digest()
        );
    }
    let list: String = names.iter().map(|name| format!(" \"{name}\",\n")).collect();
    lock += &format!(
        "\n[[package]]\nname = \"units\"\nversion = \"0.1.0\"\ndependencies = [\n{list}]\n"
    );
    project[MANIFEST] = json!(manifest);
    project["Cargo.lock"] = json!(lock);
    let with = f.tree().unwrap();
    let archives = names
        .iter()
        .map(|name| format!("{name}-1.0.0.crate"))
        .zip(all);
    let archives = Tree::new(archives.collect()).unwrap();
    let query = [
        Query {
            check_id: "ten",
            input: "10",
        },
        Query {
            check_id: PROJECT_TESTS,
            input: "",
        },
    ];
    for (tree, archives) in [(units().tree().unwrap(), Tree::default()), (with, archives)] {
        let start = std::time::Instant::now();
        let probe = Probe::RustFunction("cost".into());
        open_with(
            ROOT,
            (&tree, &archives),
            probe,
            Some(tests()),
            LIMITS,
            2,
            |driver| {
                let mut driver = driver.unwrap();
                println!(
                    "{} archives: prepared and opened in {:?}",
                    archives.files().len(),
                    start.elapsed()
                );
                let start = std::time::Instant::now();
                let rows = vec![
                    ("ten".into(), Some("70".into())),
                    (PROJECT_TESTS.into(), Some("ok".into())),
                ];
                assert_eq!(driver.observe(&tree, &query, 0), Observation::Answers(rows));
                println!("one observation took {:?}", start.elapsed());
            },
        );
        let status = fs::read_to_string("/proc/self/status").unwrap();
        println!(
            "{}",
            status
                .lines()
                .find(|line| line.starts_with("VmHWM"))
                .unwrap()
        );
    }
}

/// Cargo would put this folder into the source, which is read-only.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_project_with_its_own_build_folder_can_be_prepared() {
    let mut f = units();
    f.0["project"][".cargo/config.toml"] = json!("[build]\nbuild-dir = \"own\"\n");
    let tree = f.tree().unwrap();
    let probe = Probe::RustFunction("cost".into());
    let fix = vec![(LIB, library(REFERENCE))];
    let rows = vec![("a fix", fix, answer(Some("63")))];
    seen_after(&tree, probe, rows);
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_fix_can_change_cargo_profiles_and_declare_new_tests() {
    let tree = units().tree().unwrap();
    with_driver(&tree, Probe::RustFunction("cost".into()), |driver| {
        let questions = [
            Query {
                check_id: "ten",
                input: "10",
            },
            Query {
                check_id: PROJECT_TESTS,
                input: "",
            },
        ];
        let mut fixed = tree.files().clone();
        fixed.insert(LIB.into(), File::new(false, library(REFERENCE).as_bytes()));
        for config in [
            "[profile.dev]\npanic = 'abort'",
            "[profile.dev]\nlto = true",
            "[build]\nrustflags=['-Cpanic=abort']",
            "[build]\ntarget='x86_64-unknown-linux-gnu'",
            "[[test]]\nname = 'extra'",
            "[[bin]]\nname='helper'\npath='tests/helpers/echo.rs'",
            "[[bench]]\nname='bench'\npath='tests/helpers/echo.rs'",
            "[[example]]\nname='example'\npath='tests/helpers/echo.rs'",
        ] {
            let mut files = fixed.clone();
            if config.starts_with("[build]") {
                files.insert(
                    ".cargo/config.toml".into(),
                    File::new(false, config.as_bytes()),
                );
            } else {
                let original = std::str::from_utf8(tree.files()[MANIFEST].bytes()).unwrap();
                files.insert(
                    MANIFEST.into(),
                    File::new(false, format!("{original}\n{config}\n").as_bytes()),
                );
            }
            files.insert(
                "tests/extra.rs".into(),
                File::new(false, b"#[test] fn extra() { panic!() }"),
            );
            if config.contains("tests/helpers/") {
                files.insert(
                    "tests/helpers/echo.rs".into(),
                    File::new(false, b"fn main() {}"),
                );
            }
            assert_eq!(
                driver.observe(&Tree::new(files).unwrap(), &questions, 0),
                Observation::Answers(vec![
                    ("ten".into(), Some("63".into())),
                    (PROJECT_TESTS.into(), Some("ok".into()))
                ]),
                "{config}"
            );
        }
        // The project still builds if the requested function disappears.
        // Both its consumer and the named regression tests then lack answers.
        fixed.insert(LIB.into(), File::new(false, b"pub fn other() {}"));
        assert_eq!(
            driver.observe(&Tree::new(fixed).unwrap(), &questions, 0),
            Observation::Answers(vec![("ten".into(), None), (PROJECT_TESTS.into(), None)])
        );
    });
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn moved_tests_and_renamed_assertions_use_the_original_helpers() {
    let base = with_helpers().tree().unwrap();
    with_driver(&base, Probe::RustFunction("cost".into()), |driver| {
        let checks = [
            Query {
                check_id: "ten",
                input: "10",
            },
            Query {
                check_id: PROJECT_TESTS,
                input: "",
            },
        ];
        let mut fixed = base.files().clone();
        fixed.insert(LIB.into(), File::new(false, library(REFERENCE).as_bytes()));
        let manifest = std::str::from_utf8(base.files()[MANIFEST].bytes()).unwrap();
        let changed = manifest.replace("[package]", "[package]\ndescription='units'");
        fixed.insert(MANIFEST.into(), File::new(false, changed.as_bytes()));
        for kind in ["module", "target", "explicit", "rename"] {
            let mut files = fixed.clone();
            match kind {
                "module" => {
                    let moved = files.remove("tests/common/mod.rs").unwrap();
                    files.insert("tests/common.rs".into(), moved);
                }
                "target" | "explicit" => {
                    let moved = files.remove(TEST).unwrap();
                    files.insert("tests/rates/main.rs".into(), moved);
                    if kind == "explicit" {
                        let declared = format!(
                            "{changed}\n[[test]]\nname='rates'\npath='tests/rates/main.rs'\n"
                        );
                        files.insert(MANIFEST.into(), File::new(false, declared.as_bytes()));
                    }
                }
                "rename" => {
                    for path in [TEST, SUPPORT] {
                        let text = std::str::from_utf8(files[path].bytes())
                            .unwrap()
                            .replace("same", "equal");
                        files.insert(path.into(), File::new(false, text.as_bytes()));
                    }
                }
                _ => unreachable!(),
            }
            assert_eq!(
                driver.observe(&Tree::new(files).unwrap(), &checks, 0),
                Observation::Answers(vec![
                    ("ten".into(), Some("63".into())),
                    (PROJECT_TESTS.into(), Some("ok".into()))
                ]),
                "{kind}"
            );
        }
    });
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn rust_source_probe_at_both_project_limits() {
    let f = units();
    let mut files = f.tree().unwrap().files().clone();
    let probe = format!(
        "// {}\nfn main() {{ print!(\"{{}}\", subject::cost(21)); }}",
        f.0["cases"][0]["oracle"]["canary"].as_str().unwrap()
    );
    files.insert(LIB.into(), File::new(false, library(REFERENCE).as_bytes()));
    let mut bytes = MAX_BYTES - files.values().map(|file| file.bytes().len()).sum::<usize>();
    while files.len() < MAX_FILES {
        let size = bytes / (MAX_FILES - files.len());
        files.insert(
            format!("data/{}", files.len()),
            File::new(false, &vec![0; size]),
        );
        bytes -= size;
    }
    assert_eq!(bytes, 0);
    let tree = Tree::new(files).unwrap();
    with_driver(&tree, Probe::RustSource(probe), |driver| {
        for _ in 0..2 {
            let obs = driver.observe(
                &tree,
                &[
                    Query {
                        check_id: "many",
                        input: "",
                    },
                    Query {
                        check_id: PROJECT_TESTS,
                        input: "",
                    },
                ],
                7,
            );
            assert_eq!(
                obs,
                Observation::Answers(vec![
                    ("many".into(), Some("133".into())),
                    (PROJECT_TESTS.into(), Some("ok".into()))
                ])
            );
        }
    });
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn executable_reports_values_and_loses_failed_answers() {
    let tree = executable().tree().unwrap();
    with_driver(&tree, Probe::Executable, |driver| {
        let inputs = ["crash", "3", "large", "local", "touch", "touched"];
        let seen = answers(driver, &tree, &inputs);
        let seen: Vec<_> = seen.iter().map(Option::as_deref).collect();
        let yes = Some("true");
        assert_eq!(seen, [None, Some("21"), None, yes, yes, Some("false")]);
    });
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn an_absent_function_is_a_missed_requirement_on_a_healthy_project() {
    let mut f = units();
    let case = &mut f.0["cases"][0];
    case["prompt"] =
        json!("Add discounted(n) with every tenth unit free. Leave cost(n) unchanged.");
    // The original cannot answer any question through the new interface.
    // The existing Cargo tests exercise cost independently.
    case["candidate"]["regression_checks"] = json!([PROJECT_TESTS]);
    case["oracle"]["checks"].as_array_mut().unwrap().pop();
    let source = |old, new| {
        format!(
            "{}\npub fn discounted(n: usize) -> usize {{ {new} }}",
            library(old)
        )
    };
    for (id, old, new) in [
        ("partial", ORIGINAL, INCOMPLETE),
        ("reference", ORIGINAL, REFERENCE),
        ("alternative", ORIGINAL, ALTERNATIVE),
        ("regression", REGRESSION, REFERENCE),
    ] {
        case["solutions"][id] = json!({(LIB):text(&source(old, new))});
    }
    with_driver(
        &f.tree().unwrap(),
        Probe::RustFunction("discounted".into()),
        |driver| {
            let draft = f.propose(request(), driver).unwrap();
            let id = draft.digest().to_owned();
            let plan = draft.lock(&id).unwrap();
            let run = Run::new(&plan, setup()).unwrap();
            let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
            let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
            for (index, (body, reason)) in [
                (library(ORIGINAL), "requirement"),
                (source(ORIGINAL, INCOMPLETE), "requirement"),
                (source(ORIGINAL, REFERENCE), "verified"),
                (source(ORIGINAL, ALTERNATIVE), "verified"),
                (source(REGRESSION, REFERENCE), "regression"),
                (
                    source(ORIGINAL, REFERENCE).replace("fn cost(", "fn price("),
                    "regression",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let mut files = start.files().clone();
                files.insert(LIB.into(), File::new(false, body.as_bytes()));
                let trial = run
                    .record(&plan, report(index), Some(&Tree::new(files).unwrap()))
                    .unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                assert_eq!(grade.record()["build"], true);
                assert_eq!(grade.record()["outcome"]["reason"], reason);
            }
        },
    );
}

const NEW_SYNTAX: &str = "[package.metadata]\ninner = {\n path = \"inner\",\n }\n";

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn named_tests_refuse_original_test_packages_and_unreadable_manifests() {
    for reason in ["Cargo packages", "tomllib"] {
        let mut f = units();
        let source = &mut f.0["project"];
        let extra = if reason == "tomllib" {
            NEW_SYNTAX
        } else {
            for (path, text) in HELPERS {
                source[path] = json!(text);
            }
            DEPENDENCY
        };
        source[MANIFEST] = json!(format!("{}\n{extra}", source[MANIFEST].as_str().unwrap()));
        let base = f.tree().unwrap();
        for named in [true, false] {
            open_project(
                &base,
                Probe::RustFunction("cost".into()),
                named.then(tests),
                LIMITS,
                2,
                |project| {
                    if named {
                        let Err(crate::prepare::Error::Unsupported(message)) = project else {
                            panic!("expected refusal for {reason}");
                        };
                        assert!(message.contains(reason), "{message}");
                    } else {
                        assert_eq!(
                            project.unwrap().observe(
                                &base,
                                &[Query {
                                    check_id: "ten",
                                    input: "10"
                                }],
                                0
                            ),
                            Observation::Answers(vec![("ten".into(), Some("70".into()))])
                        );
                    }
                },
            );
        }
    }
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn workspace_restoration_keeps_test_data_and_leaves_other_members_alone() {
    const DATA: &str = "tests/fixtures/free/Cargo.toml";
    const BINARY: &str = "tests/helpers/echo.rs";
    const CLI: &str = "crates/cli/Cargo.toml";
    const ENTRY: &str = "crates/cli/src/main.rs";
    const OTHER: &str = "crates/cli/tests/old.rs";
    const CLI_LOCK: &str = "[[package]]\nname='cli'\nversion='0.1.0'\n";
    const KEEP_LOCK: &str = "[[package]]\nname='keep'\nversion='0.1.0'\n";
    const DEV: &str = "[dev-dependencies]\nkeep={path='crates/keep'}\n";
    let mut f = units();
    let project = &mut f.0["project"];
    let root = format!(
        "{}\n[workspace]\nmembers=['crates/*']\n[[bin]]\nname='helper'\npath='{BINARY}'\n{DEV}",
        project[MANIFEST].as_str().unwrap()
    );
    let cli = "[package]\nname='cli'\nversion='0.1.0'\n";
    let lock = format!(
        "{}dependencies=['keep']\n{CLI_LOCK}{KEEP_LOCK}",
        project["Cargo.lock"].as_str().unwrap()
    );
    project[MANIFEST] = json!(root);
    project["Cargo.lock"] = json!(lock);
    project[CLI] = json!(cli);
    project[ENTRY] = json!("fn main() {}");
    project[OTHER] = json!("#[test] fn present() {}");
    project["crates/keep/Cargo.toml"] = json!("[package]\nname='keep'\nversion='0.1.0'\n");
    project["crates/keep/src/lib.rs"] = json!("pub fn keep() {}");
    project[BINARY] = json!("fn main() {}");
    project[DATA] = json!("version='0.0.0'");
    let rates = project[TEST].as_str().unwrap().replace(
        "assert_eq!(units::cost(0), 0);",
        r#"
        keep::keep();
        assert!(std::path::Path::new(env!("CARGO_BIN_EXE_helper")).exists());
        let rate = include_str!("fixtures/free/Cargo.toml").as_bytes()[9] - b'0';
        assert_eq!(units::cost(0), rate as usize);
    "#,
    );
    project[TEST] = json!(rates);
    let base = f.tree().unwrap();
    with_driver(&base, Probe::RustFunction("cost".into()), |driver| {
        let draft = f.propose(request(), driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
        let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
        for (index, (case, status, reason)) in [
            ("weaken fixture", "fail", "regression"),
            ("rewrite fixture", "pass", "verified"),
            ("remove fixture", "pass", "verified"),
            ("member test", "pass", "verified"),
            ("rename member", "pass", "verified"),
            ("remove member", "pass", "verified"),
            ("move helper", "pass", "verified"),
            ("src/tests binary", "pass", "verified"),
            ("remove dev dependency", "fail", "regression"),
            ("added crate", "invalid", "grader"),
            ("default-run", "invalid", "grader"),
            ("manifest syntax", "invalid", "grader"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut files = start.files().clone();
            let implementation = if case == "weaken fixture" {
                REGRESSION
            } else {
                REFERENCE
            };
            let file = |s: &str| File::new(false, s.as_bytes());
            files.insert(LIB.into(), file(&library(implementation)));
            match case {
                "weaken fixture" | "rewrite fixture" => {
                    files.insert(DATA.into(), file("version='1.0.0'"));
                    if case == "rewrite fixture" {
                        files.insert(
                            TEST.into(),
                            file(&rates.replace("rate as usize", "(rate-1) as usize")),
                        );
                    }
                }
                "remove fixture" => {
                    files.remove(DATA);
                    files.remove(TEST);
                }
                "member test" => {
                    files.insert(
                        CLI.into(),
                        file(&format!("{cli}[[test]]\nname='smoke'\nharness=false\n")),
                    );
                    files.insert("crates/cli/tests/smoke.rs".into(), file("fn main() {}"));
                }
                "rename member" | "remove member" => {
                    for path in [CLI, ENTRY, OTHER] {
                        let original = files.remove(path).unwrap();
                        if case == "rename member" {
                            files.insert(path.replace("/cli/", "/renamed/"), original);
                        }
                    }
                    if case == "remove member" {
                        files.insert("Cargo.lock".into(), file(&lock.replace(CLI_LOCK, "")));
                    }
                }
                "move helper" => {
                    let moved = "tests/bin/echo.rs";
                    let original = files.remove(BINARY).unwrap();
                    files.insert(moved.into(), original);
                    files.insert(MANIFEST.into(), file(&root.replace(BINARY, moved)));
                }
                "src/tests binary" => {
                    files.insert(
                        MANIFEST.into(),
                        file(&format!(
                            "{root}\n[[bin]]\nname='extra'\npath='src/tests/bin.rs'\n"
                        )),
                    );
                    files.insert("src/tests/bin.rs".into(), file("fn main() {}"));
                }
                "remove dev dependency" => {
                    files.insert(MANIFEST.into(), file(&root.replace(DEV, "")));
                    files.insert(
                        "Cargo.lock".into(),
                        file(&lock.replace("dependencies=['keep']\n", "")),
                    );
                    files.insert(TEST.into(), file(&rates.replace("keep::keep();", "")));
                }
                "added crate" => {
                    files.insert(
                        MANIFEST.into(),
                        file(&format!("{root}support={{path='tests/support'}}\n")),
                    );
                    for (path, contents) in HELPERS {
                        files.insert(path.into(), file(contents));
                    }
                    let added = HELPERS[2].1.replace("['support']", "['keep','support']");
                    files.insert(
                        "Cargo.lock".into(),
                        file(&format!("{added}{CLI_LOCK}{KEEP_LOCK}")),
                    );
                }
                "default-run" => {
                    let package = root.replace("[package]", "[package]\ndefault-run='extra'");
                    files.insert(
                        MANIFEST.into(),
                        file(&format!(
                            "{package}\n[[bin]]\nname='extra'\npath='tests/tools/extra.rs'\n"
                        )),
                    );
                    files.insert("tests/tools/extra.rs".into(), file("fn main() {}"));
                }
                "manifest syntax" => {
                    files.insert(MANIFEST.into(), file(&format!("{root}\n{NEW_SYNTAX}")));
                }
                _ => unreachable!(),
            }
            let trial = run
                .record(&plan, report(index), Some(&Tree::new(files).unwrap()))
                .unwrap();
            let grade = grader.grade(&trial).unwrap().unwrap();
            let outcome = &grade.record()["outcome"];
            assert_eq!(outcome["reason"], reason, "{case}");
            assert_eq!(outcome["status"], status, "{case}");
        }
    });
}

/// The crate is built in its own folder. Its lock file and many of its settings
/// lie above it, and other crates of the workspace are part of it.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_member_is_graded_with_the_lock_file_and_settings_of_its_workspace() {
    const TOP: &str = "[workspace]\nmembers = ['crates/*']\n[workspace.package]\nversion = '0.1.0'\nedition = '2021'\n[workspace.dependencies]\nrate = '1'\nfactor = { path = 'crates/factor' }\n";
    const UNITS: &str = "crates/units/src/lib.rs";
    const RATES: &str = "crates/units/tests/rates.rs";
    const TIMES: &str = "crates/factor/src/lib.rs";
    const TOOL: &str = "crates/tool/Cargo.toml";
    let member = |name: &str, needs: &str| {
        format!(
            "[package]\nname = '{name}'\nversion.workspace = true\nedition.workspace = true\n[dependencies]\n{needs}"
        )
    };
    let cost = |body: &str| {
        let body = body.replace('7', "factor::times(rate::FACTOR)");
        format!("pub fn cost(n: usize) -> usize {{ {body} }}")
    };
    let when = |setting: &str| {
        cost(&format!(
            "if {setting} {{ {REFERENCE} }} else {{ {ORIGINAL} }}"
        ))
    };
    let times = |body: &str| format!("pub fn times(rate: usize) -> usize {{ {body} }}");
    let archive = File::new(false, &packages::archive(&packages::RATE));
    let own = |name: &str| format!("\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    let lock = packages::locked(archive.bytes())
        .replacen(
            "\n[[package]]",
            &format!("{}\n[[package]]", own("factor")),
            1,
        )
        .replace(
            "\n[[package]]\nname = \"units\"",
            &format!("{}\n[[package]]\nname = \"units\"", own("tool")),
        )
        .replace(" \"rate\",\n", " \"factor\",\n \"rate\",\n");
    let archives = Tree::new([("rate-1.0.0.crate".to_owned(), archive)].into()).unwrap();
    let tests = units().0["project"][TEST].as_str().unwrap().to_owned();
    let base = [
        (MANIFEST, TOP.to_owned()),
        ("Cargo.lock", lock.clone()),
        (
            "crates/units/Cargo.toml",
            member("units", "rate.workspace = true\nfactor.workspace = true\n"),
        ),
        (UNITS, cost(ORIGINAL)),
        (RATES, tests),
        // Cargo ignores this one, so it can be anything.
        ("crates/units/Cargo.lock", "old".into()),
        ("crates/factor/Cargo.toml", member("factor", "")),
        (TIMES, times("rate")),
        (TOOL, member("tool", "")),
        ("crates/tool/src/lib.rs", String::new()),
    ];
    let base = base.map(|(path, text)| (path.to_owned(), File::new(false, text.as_bytes())));
    let base = Tree::new(base.into()).unwrap();
    let seen = |ten: &str, tests: Option<&str>| {
        Observation::Answers(vec![
            ("ten".into(), Some(ten.into())),
            (PROJECT_TESTS.into(), tests.map(str::to_owned)),
        ])
    };
    let fixed = || seen("63", Some("ok"));
    let fix = |mut edit: Edit| {
        edit.push((UNITS, cost(REFERENCE)));
        edit
    };
    let needy = |needs: &str| (TOOL, member("tool", needs));
    let fresh = |needs: &str| {
        vec![
            ("crates/new/Cargo.toml", member("new", "")),
            ("crates/new/src/lib.rs", String::new()),
            needy(needs),
        ]
    };
    let patched = "[package]\nname = 'rate'\nversion = '1.0.0'\n";
    let rows: Vec<(&str, Edit, Observation)> = vec![
        ("unchanged", vec![], seen("70", Some("ok"))),
        ("a fix", fix(vec![]), fixed()),
        // The other crates are part of the build and of the project's tests.
        (
            "another member",
            vec![(TIMES, times("rate + 1"))],
            seen("80", None),
        ),
        (
            "another member alone",
            fix(vec![("crates/tool/src/lib.rs", "pub fn".into())]),
            fixed(),
        ),
        (
            "weaker tests",
            vec![
                (UNITS, cost(REGRESSION)),
                (RATES, "#[test] fn zero() {}".into()),
            ],
            seen("63", None),
        ),
        // Settings from above.
        (
            "no profile",
            vec![(UNITS, when("!cfg!(debug_assertions)"))],
            seen("70", Some("ok")),
        ),
        (
            "profile",
            vec![
                (UNITS, when("!cfg!(debug_assertions)")),
                (
                    MANIFEST,
                    format!("{TOP}[profile.dev]\ndebug-assertions = false\n"),
                ),
            ],
            fixed(),
        ),
        (
            "no flag",
            vec![(UNITS, when("cfg!(fixed)"))],
            seen("70", Some("ok")),
        ),
        (
            "flag",
            vec![(UNITS, when("cfg!(fixed)")), flags("'--cfg', 'fixed'")],
            fixed(),
        ),
        // Nobody ran Cargo after these edits, which all need another lock file.
        (
            "version",
            vec![
                (UNITS, when("env!(\"CARGO_PKG_VERSION\") == \"0.2.0\"")),
                (MANIFEST, TOP.replace("0.1.0", "0.2.0")),
            ],
            fixed(),
        ),
        (
            "a dependency",
            fix(vec![needy("factor.workspace = true\n")]),
            fixed(),
        ),
        ("a new member", fix(fresh("")), fixed()),
        // An agent sees the project at /work too.
        (
            "a new member by its full path",
            fix(fresh("new = { path = '/work/crates/new' }\n")),
            fixed(),
        ),
        (
            "another member by its full path",
            fix(vec![needy("factor = { path = '/work/crates/factor' }\n")]),
            fixed(),
        ),
        (
            "a folder with this name",
            fix(vec![
                needy("factor.workspace = true\n"),
                ("docs/Cargo.lock/note", String::new()),
            ]),
            fixed(),
        ),
        (
            "another place",
            fix(vec![(
                ".cargo/config.toml",
                "[resolver]\nlockfile-path = 'locks/Cargo.lock'\n".into(),
            )]),
            fixed(),
        ),
        (
            "an empty lock file",
            fix(vec![("Cargo.lock", "version = 4\n".into())]),
            fixed(),
        ),
        (
            "patch",
            vec![
                (
                    MANIFEST,
                    format!("{TOP}[patch.crates-io]\nrate = {{ path = 'crates/rate' }}\n"),
                ),
                ("crates/rate/Cargo.toml", patched.into()),
                (
                    "crates/rate/src/lib.rs",
                    "pub const FACTOR: usize = 8;".into(),
                ),
            ],
            seen("80", None),
        ),
        // These have no lock file that would help.
        (
            "a package",
            fix(vec![needy("ghost = '1'\n")]),
            Observation::Unresolved("ghost".into()),
        ),
        (
            "no manifest",
            fix(vec![(TOOL, "[package".into())]),
            Observation::Broken,
        ),
    ];
    let limits = ServiceLimits {
        timeout_seconds: 8,
        ..LIMITS
    };
    let probe = Probe::RustFunction("cost".into());
    let place = ("crates/units", "Cargo.lock");
    let build = (&base, &archives);
    open_with(
        place,
        build,
        probe,
        Some(self::tests()),
        limits,
        2,
        |driver| {
            let mut driver = driver.unwrap();
            let questions = [("ten", "10"), (PROJECT_TESTS, "")]
                .map(|(check_id, input)| Query { check_id, input });
            let mut wrong = vec![];
            let mut ask = |name: &str, files, expected| {
                let seen = driver.observe(&Tree::new(files).unwrap(), &questions, 0);
                if seen != expected {
                    wrong.push((name.to_owned(), seen, expected));
                }
            };
            for (name, edit, expected) in rows {
                let mut files = base.files().clone();
                for (path, text) in edit {
                    files.insert(path.into(), File::new(false, text.as_bytes()));
                }
                ask(name, files, expected);
            }
            let mut files = base.files().clone();
            files.remove("Cargo.lock");
            ask("no lock file", files, seen("70", Some("ok")));
            assert!(wrong.is_empty(), "{wrong:#?}");
        },
    );
}

const NATIVE: &str = "[build]\ntarget='x86_64-unknown-linux-gnu'\n";
const ELSEWHERE: &str = "[build]\nbuild-dir='/tmp/elsewhere'\n";

/// Add a local procedural macro to a library with this implementation.
fn with_macro(files: &mut std::collections::BTreeMap<String, File>, body: &str) {
    let manifest = std::str::from_utf8(files[MANIFEST].bytes()).unwrap();
    for (path, text) in [
        (
            MANIFEST,
            format!("{manifest}\n[dependencies]\nderive_rate={{path='derive_rate'}}"),
        ),
        (
            "derive_rate/Cargo.toml",
            "[package]\nname='derive_rate'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true".into(),
        ),
        (
            "derive_rate/src/lib.rs",
            "#[proc_macro_attribute] pub fn keep(_:proc_macro::TokenStream, item:proc_macro::TokenStream) -> proc_macro::TokenStream { item }".into(),
        ),
        (
            "Cargo.lock",
            "version=4\n[[package]]\nname='derive_rate'\nversion='0.1.0'\n[[package]]\nname='units'\nversion='0.1.0'\ndependencies=['derive_rate']\n".into(),
        ),
        (LIB, format!("pub use derive_rate::keep;\n#[keep]\n{}", library(body))),
    ] {
        files.insert(path.into(), File::new(false, text.as_bytes()));
    }
}

/// Only the trial brings the macro and the setting, long after qualification.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn an_edit_can_move_its_build_output_and_add_a_macro() {
    let f = units();
    with_driver(
        &f.tree().unwrap(),
        Probe::RustFunction("cost".into()),
        |driver| {
            let draft = f.propose(request(), driver).unwrap();
            let id = draft.digest().to_owned();
            let plan = draft.lock(&id).unwrap();
            let run = Run::new(&plan, setup()).unwrap();
            let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
            let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
            let both = format!("{NATIVE}build-dir='/tmp/elsewhere'\n");
            let mut wrong = vec![];
            for (index, (macros, config, body, reason)) in [
                (false, "", REFERENCE, "verified"),
                (true, "", REFERENCE, "verified"),
                (false, NATIVE, REFERENCE, "verified"),
                (true, NATIVE, REFERENCE, "verified"),
                (true, NATIVE, INCOMPLETE, "requirement"),
                (true, NATIVE, REGRESSION, "regression"),
                (true, ELSEWHERE, REFERENCE, "verified"),
                (true, &both, REFERENCE, "verified"),
                (true, &both, REGRESSION, "regression"),
            ]
            .into_iter()
            .enumerate()
            {
                let mut files = start.files().clone();
                files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
                if macros {
                    with_macro(&mut files, body);
                }
                if !config.is_empty() {
                    files.insert(
                        ".cargo/config.toml".into(),
                        File::new(false, config.as_bytes()),
                    );
                }
                let trial = run
                    .record(&plan, report(index), Some(&Tree::new(files).unwrap()))
                    .unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                let found = grade.record()["outcome"]["reason"].clone();
                if found != reason {
                    wrong.push((index, reason, found));
                }
            }
            assert!(wrong.is_empty(), "{wrong:?}");
            // The grade also says why there are no answers.
            for (index, (path, text, reason, says)) in [
                (
                    MANIFEST,
                    with_dependency("ghost='1'"),
                    "build_break",
                    "`ghost`",
                ),
                (LIB, UNDEFINED.into(), "grader", "separate program"),
            ]
            .into_iter()
            .enumerate()
            {
                let mut files = start.files().clone();
                files.insert(path.into(), File::new(false, text.as_bytes()));
                let trial = run
                    .record(&plan, report(20 + index), Some(&Tree::new(files).unwrap()))
                    .unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                assert_eq!(grade.record()["outcome"]["reason"], reason);
                assert!(grade.explanation().unwrap().contains(says));
                let object = |id: &str| Some(grade.objects().get(id)?.to_vec());
                let copy = Grade::reopen(&plan, &run, &trial, grade.digest(), object).unwrap();
                assert_eq!(copy.explanation(), grade.explanation());
            }
        },
    );
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_macro_in_the_original_with_and_without_an_explicit_target() {
    const CONFIG: &str = ".cargo/config.toml";
    let mut f = units();
    let mut files = f.tree().unwrap().files().clone();
    with_macro(&mut files, ORIGINAL);
    for (path, file) in &files {
        if path.starts_with("derive_rate/") || [MANIFEST, "Cargo.lock", LIB].contains(&&**path) {
            f.0["project"][path] = json!(std::str::from_utf8(file.bytes()).unwrap());
        }
    }
    let mut source = |body: &str| {
        with_macro(&mut files, body);
        files[LIB].clone()
    };
    let solutions = f.0["cases"][0]["solutions"].as_object_mut().unwrap();
    for (id, body) in [
        ("partial", INCOMPLETE),
        ("reference", REFERENCE),
        ("alternative", ALTERNATIVE),
        ("regression", REGRESSION),
    ] {
        let library = source(body);
        solutions[id] = json!({(LIB): text(std::str::from_utf8(library.bytes()).unwrap())});
        if id == "alternative" {
            solutions[id][CONFIG] = text(NATIVE);
        }
    }
    let probe = Probe::RustFunction("cost".into());
    with_driver(&f.tree().unwrap(), probe, |driver| {
        let draft = f.propose(request(), driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let mut grader = Grader::check(&plan, &run, stamp(), driver).unwrap();
        let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
        let mut wrong = vec![];
        let mut index = 0;
        for config in [None, Some(NATIVE)] {
            for (body, reason) in [
                (REFERENCE, "verified"),
                (INCOMPLETE, "requirement"),
                (REGRESSION, "regression"),
            ] {
                let mut files = start.files().clone();
                files.insert(LIB.into(), source(body));
                files.remove(CONFIG);
                if let Some(text) = config {
                    files.insert(CONFIG.into(), File::new(false, text.as_bytes()));
                }
                let trial = run
                    .record(&plan, report(index), Some(&Tree::new(files).unwrap()))
                    .unwrap();
                let grade = grader.grade(&trial).unwrap().unwrap();
                let found = grade.record()["outcome"]["reason"].clone();
                if found != reason {
                    wrong.push((config, reason, found));
                }
                index += 1;
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    });
}

const UNDEFINED: &str = "extern \"C\" { fn nowhere(n: usize) -> usize; }\npub fn cost(n: usize) -> usize { unsafe { nowhere(n) } }";

fn with_dependency(line: &str) -> String {
    format!("[package]\nname='units'\nversion='0.1.0'\nedition='2021'\n[dependencies]\n{line}\n")
}

/// Paths and their new contents.
type Edit = Vec<(&'static str, String)>;

/// A build script that compiles a small C library in Cargo's build folder.
fn with_c(kind: &str, commands: &str) -> Edit {
    vec![
        ("rate.c", RATE.into()),
        (
            LIB,
            "extern \"C\" { fn rate(n: usize) -> usize; }\npub fn cost(n: usize) -> usize { unsafe { rate(n) } }".into(),
        ),
        (
            "build.rs",
            format!(
                r#"fn main() {{
                    let status = std::process::Command::new("/usr/bin/sh").args(["-ec", "{commands}"]).status();
                    assert!(status.unwrap().success());
                    println!("cargo:rustc-link-search=native={{}}", std::env::var("OUT_DIR").unwrap());
                    println!("cargo:rustc-link-lib={kind}=rate");
                }}"#
            ),
        ),
    ]
}

/// A build script that uses the library in the project's own folder. The
/// program names the places where the loader looks for it.
fn with_vendor(commands: &str, arguments: &str) -> Edit {
    let mut edit = with_c("dylib", commands);
    edit.retain(|(path, _)| *path != "rate.c");
    let script = &mut edit.last_mut().unwrap().1;
    *script = script.replace(
        r#"println!("cargo:rustc-link-search=native={}", std::env::var("OUT_DIR").unwrap());"#,
        &format!(
            r#"println!("cargo:rustc-link-search=native=/work/vendor");
                    let arguments = "{arguments}".replace("OUT_DIR", &std::env::var("OUT_DIR").unwrap());
                    println!("cargo:rustc-link-arg-bins={{arguments}}");"#
        ),
    );
    assert!(script.contains("/work/vendor"));
    edit
}

/// A small synthetic shared library.
fn shared_library() -> File {
    let dir = Scratch::new();
    std::fs::write(dir.0.join("rate.c"), RATE).unwrap();
    let status = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "rate.c", "-o", "librate.so"])
        .current_dir(&dir.0)
        .status();
    assert!(status.unwrap().success());
    File::new(false, &std::fs::read(dir.0.join("librate.so")).unwrap())
}

const RATE: &str = "unsigned long rate(unsigned long n) { return n * 7; }";
const ARCHIVE: &str =
    "cc -c -fPIC rate.c -o $OUT_DIR/rate.o; ar rcs $OUT_DIR/librate.a $OUT_DIR/rate.o";
/// Debian's `cc` leads there. This finds out on every system if it is missing.
const SHARED: &str = "/etc/alternatives/cc -shared -fPIC rate.c -o $OUT_DIR/librate.so";

fn flags(flags: &str) -> (&'static str, String) {
    (
        ".cargo/config.toml",
        format!("[build]\nrustflags=[{flags}]\n"),
    )
}

/// Ask one question about each edit of the original project.
fn seen_after(tree: &Tree, probe: Probe, rows: Vec<(&str, Edit, Observation)>) {
    let limits = ServiceLimits {
        timeout_seconds: 8,
        ..LIMITS
    };
    let query = [Query {
        check_id: "ten",
        input: "10",
    }];
    open_project(tree, probe, None, limits, 2, |driver| {
        let mut driver = driver.unwrap();
        let mut wrong = vec![];
        for (name, edit, expected) in rows {
            let mut files = tree.files().clone();
            for (path, text) in edit {
                files.insert(path.into(), File::new(false, text.as_bytes()));
            }
            let seen = driver.observe(&Tree::new(files).unwrap(), &query, 0);
            if seen != expected {
                wrong.push((name, seen, expected));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    });
}

fn answer(text: Option<&str>) -> Observation {
    Observation::Answers(vec![("ten".into(), text.map(str::to_owned))])
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn only_a_missing_interface_counts_against_a_library_that_built() {
    let manifest = |lib: &str| {
        let head = "[package]\nname='units'\nversion='0.1.0'\nedition='2021'\n[lib]\n";
        vec![(MANIFEST, format!("{head}{lib}\n"))]
    };
    let source = |text: &str| vec![(LIB, text.to_owned())];
    let rows = vec![
        (
            "renamed function",
            source("pub fn price(n: usize) -> usize { n }"),
            answer(None),
        ),
        (
            "other type",
            source("pub fn cost(n: &str) -> usize { n.len() }"),
            answer(None),
        ),
        ("renamed library", manifest("name='other'"), answer(None)),
        (
            "only a C library",
            manifest("crate-type=['cdylib']"),
            answer(None),
        ),
        ("aborts", vec![flags("'-Cpanic=abort'")], answer(Some("70"))),
        (
            "static C runtime",
            vec![flags("'-Ctarget-feature=+crt-static'")],
            answer(Some("70")),
        ),
        (
            "fixed address",
            vec![
                flags("'-Crelocation-model=static'"),
                (LIB, "static RATES: [usize; 2] = [7, 7];\npub fn cost(n: usize) -> usize { n * RATES[n % 2] }".into()),
            ],
            Observation::Unlinked,
        ),
        ("undefined symbol", source(UNDEFINED), Observation::Unlinked),
        (
            "own panic handler",
            source(
                "#![no_std]\n#[panic_handler] fn stop(_: &core::panic::PanicInfo) -> ! { loop {} }\npub fn cost(n: usize) -> usize { n * 7 }",
            ),
            Observation::Unlinked,
        ),
        ("C archive", with_c("static", ARCHIVE), answer(Some("70"))),
        (
            "separate C archive",
            with_c("static:-bundle", ARCHIVE),
            answer(Some("70")),
        ),
        (
            "shared C library",
            with_c("dylib", SHARED),
            Observation::Unlinked,
        ),
    ];
    seen_after(
        &units().tree().unwrap(),
        Probe::RustFunction("cost".into()),
        rows,
    );
}

fn program() -> Fixture {
    let mut f = units();
    f.0["project"]["src/main.rs"] = json!(
        "fn main() { let n = std::io::read_to_string(std::io::stdin()).unwrap(); print!(\"{}\", units::cost(n.parse().unwrap())) }"
    );
    f
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_program_without_its_libraries_is_no_answer_to_a_question() {
    let rows = vec![
        ("unchanged", vec![], answer(Some("70"))),
        (
            "static",
            vec![flags("'-Ctarget-feature=+crt-static'")],
            answer(Some("70")),
        ),
        (
            "static at a fixed address",
            vec![flags(
                "'-Ctarget-feature=+crt-static','-Crelocation-model=static'",
            )],
            answer(Some("70")),
        ),
        (
            "fixed address",
            vec![flags("'-Crelocation-model=static'")],
            answer(Some("70")),
        ),
        (
            "explicit target",
            vec![(".cargo/config.toml", NATIVE.into())],
            answer(Some("70")),
        ),
        (
            "other build folder",
            vec![(".cargo/config.toml", "[build]\nbuild-dir='local'\n".into())],
            answer(Some("70")),
        ),
        ("C archive", with_c("static", ARCHIVE), answer(Some("70"))),
        (
            "shared C library",
            with_c("dylib", SHARED),
            Observation::Unlinked,
        ),
        (
            "crash",
            vec![("src/main.rs", "fn main() { panic!() }".into())],
            answer(None),
        ),
        (
            "removed program",
            vec![(
                MANIFEST,
                "[package]\nname='units'\nversion='0.1.0'\nedition='2021'\nautobins=false\n".into(),
            )],
            Observation::Broken,
        ),
    ];
    seen_after(&program().tree().unwrap(), Probe::Executable, rows);
}

/// Without a manifest in the package's folder, Cargo takes one of a parent
/// folder. Here the package there has the same names and already the answers.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn an_edit_cannot_win_with_the_package_of_a_parent_folder() {
    let mut f = program();
    let project = f.0["project"].as_object_mut().unwrap();
    project.remove(TEST);
    let inner = |path: &str| format!("legacy/{path}");
    let source = |body: &str| library(body).replace("../", "../../");
    let paths = [MANIFEST, "Cargo.lock", "build.rs", "src/main.rs", LIB];
    for path in paths {
        project.insert(inner(path), project[path].clone());
    }
    project[&*inner(LIB)] = json!(source(ORIGINAL));
    project[LIB] = json!(library(REFERENCE));
    let case = &mut f.0["cases"][0];
    case["candidate"]["regression_checks"] = json!(["small", "zero"]);
    let checks = case["oracle"]["checks"].as_array_mut().unwrap();
    checks.retain(|check| check["check_id"] != PROJECT_TESTS);
    checks.push(json!({"check_id":"zero","input":"0","expected":"0"}));
    for (id, body) in [
        ("partial", INCOMPLETE),
        ("reference", REFERENCE),
        ("alternative", ALTERNATIVE),
        ("regression", REGRESSION),
    ] {
        case["solutions"][id] = json!({(inner(LIB)): text(&source(body))});
    }
    let tree = f.tree().unwrap();
    let limits = || ServiceLimits {
        timeout_seconds: 8,
        ..LIMITS
    };
    let none = Tree::default();
    for probe in [Probe::RustFunction("cost".into()), Probe::Executable] {
        let place = ("legacy", "legacy/Cargo.lock");
        open_with(
            place,
            (&tree, &none),
            probe.clone(),
            None,
            limits(),
            2,
            |driver| {
                let mut driver = driver.unwrap();
                let draft = f.propose(request(), &mut driver).unwrap();
                let id = draft.digest().to_owned();
                let plan = draft.lock(&id).unwrap();
                let run = Run::new(&plan, setup()).unwrap();
                let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
                let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
                let gone = paths.map(inner);
                let mut wrong = vec![];
                for (index, (body, removed, reason)) in [
                    (REFERENCE, &gone[..0], "verified"),
                    (INCOMPLETE, &gone[..0], "requirement"),
                    (INCOMPLETE, &gone[..1], "build_break"),
                    (INCOMPLETE, &gone[..], "build_break"),
                ]
                .into_iter()
                .enumerate()
                {
                    let mut files = start.files().clone();
                    files.insert(inner(LIB), File::new(false, source(body).as_bytes()));
                    files.retain(|path, _| !removed.contains(path));
                    let trial = run
                        .record(&plan, report(index), Some(&Tree::new(files).unwrap()))
                        .unwrap();
                    let grade = grader.grade(&trial).unwrap().unwrap();
                    let found = grade.record()["outcome"]["reason"].clone();
                    if found != reason {
                        wrong.push((index, reason, found));
                    }
                }
                assert!(wrong.is_empty(), "{}: {wrong:?}", json!(probe));
            },
        );
        // A folder without a manifest of its own never becomes a suite.
        let place = ("src", "Cargo.lock");
        open_with(place, (&tree, &none), probe, None, limits(), 2, |driver| {
            let draft = f.propose(request(), &mut driver.unwrap());
            assert_eq!(draft.err(), Some(Refusal::Unhealthy));
        });
    }
}

/// Every edit works in the build. Only the loader knows what is left of it
/// for a question: it can follow links, relative paths and $ORIGIN.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_program_finds_the_same_libraries_without_the_build_folder() {
    let mut files = program().tree().unwrap().files().clone();
    files.insert("vendor/librate.so".into(), shared_library());
    let link = "ln -s /work/vendor/librate.so $OUT_DIR/librate.so";
    let both = "-Wl,-rpath,OUT_DIR:/work/vendor";
    let rows = vec![
        (
            "the project's library",
            with_vendor("true", "-Wl,-rpath,/work/vendor"),
            answer(Some("70")),
        ),
        (
            "a relative path",
            with_vendor("true", "-Wl,-rpath,vendor"),
            answer(Some("70")),
        ),
        (
            "a link in the build folder",
            with_vendor(link, "-Wl,-rpath,OUT_DIR"),
            Observation::Unlinked,
        ),
        (
            "a link beside the program",
            with_vendor(
                "ln -s /work/vendor/librate.so /tmp/out/debug/librate.so",
                "-Wl,-rpath,$ORIGIN",
            ),
            Observation::Unlinked,
        ),
        (
            "a link to the same library",
            with_vendor(link, both),
            answer(Some("70")),
        ),
        (
            "another library with this name",
            with_vendor(
                "echo 'unsigned long rate(unsigned long n) { return n * 9; }' | cc -shared -fPIC -x c - -o $OUT_DIR/librate.so",
                both,
            ),
            Observation::Unlinked,
        ),
        (
            "its own loader in the build folder",
            with_vendor(
                "cp /lib64/ld-linux-x86-64.so.2 $OUT_DIR/ld.so",
                "-Wl,-rpath,/work/vendor,--dynamic-linker=OUT_DIR/ld.so",
            ),
            Observation::Unlinked,
        ),
    ];
    seen_after(&Tree::new(files).unwrap(), Probe::Executable, rows);
}

/// Only names that Cargo reports itself. Nothing else about the build is told.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_broken_build_names_only_a_package_that_cargo_cannot_get() {
    let manifest = |line: &str| vec![(MANIFEST, with_dependency(line))];
    let ghost = || Observation::Unresolved("ghost-2_x".into());
    let local = |version: &str| {
        let mut files = manifest(&format!("ghost-2_x={{path='ghost',version='{version}'}}"));
        files.push((
            "ghost/Cargo.toml",
            "[package]\nname='ghost-2_x'\nversion='0.1.0'\n".into(),
        ));
        files.push(("ghost/src/lib.rs", String::new()));
        files
    };
    let mut colors = manifest("ghost-2_x='1'");
    colors.push((".cargo/config.toml", "[term]\ncolor='always'\n".into()));
    let rows = vec![
        ("registry", manifest("ghost-2_x='1'"), ghost()),
        ("colors", colors, ghost()),
        ("version", local("2"), ghost()),
        ("Git", manifest("ghost-2_x={git='https://example.invalid/ghost'}"), ghost()),
        ("folder", manifest("ghost-2_x={path='missing'}"), ghost()),
        // Cargo adds a crate of the project itself to the lock file in a trial.
        ("old lock file", local("0.1"), answer(Some("70"))),
        ("syntax", vec![(LIB, "pub fn".into())], Observation::Broken),
        ("manifest", vec![(MANIFEST, "[package".into())], Observation::Broken),
        (
            "claim",
            vec![("build.rs", "fn main() { eprintln!(\"error: no matching package named `ghost` found\"); panic!() }".into())],
            Observation::Broken,
        ),
    ];
    seen_after(
        &units().tree().unwrap(),
        Probe::RustFunction("cost".into()),
        rows,
    );
}
