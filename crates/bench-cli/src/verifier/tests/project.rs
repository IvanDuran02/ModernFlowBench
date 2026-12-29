use super::*;
use crate::{
    broker::tests::Scratch,
    prepare::{Proposal, rust},
    suite::Store,
    supervisor::{Capacity, Limits},
    verifier::project::{Project, review},
};
use modernflowbench_core::suite::{
    Locked, MAX_BYTES, MAX_FILES,
    fixture::{Fixture, text},
    prepared::{LIMITS, Limits as ServiceLimits},
    verification::{PROJECT_TESTS, Probe, RustTests},
};
use std::path::Path;

const ORIGINAL: &str = "n * 7";
const INCOMPLETE: &str = "if n == 10 { 63 } else { n * 7 }";
const REFERENCE: &str = "(n - n / 10) * 7";
const ALTERNATIVE: &str = "7 * n - 7 * (n / 10)";
const REGRESSION: &str = "if n == 0 { 1 } else { (n - n / 10) * 7 }";
const SLOW: &str =
    "if n == 1000 { std::thread::sleep(std::time::Duration::from_secs(60)); } (n - n / 10) * 7";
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
            ram_bytes: 512 << 20,
            scratch_bytes: 256 << 20,
            files: MAX_FILES as u64 + 1,
            processes: 256,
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
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("grading")).unwrap();
    let cargo = std::env::var_os("CARGO").unwrap();
    let root = Path::new(&cargo).parent().unwrap().parent().unwrap();
    let (mut recipe, tools) = rust::library(root, "units").unwrap();
    let executable = matches!(probe, Probe::Executable);
    if executable {
        recipe.argv.splice(3..4, ["--bin".into(), "units".into()]);
        recipe.artifact = "debug/units".into();
    }
    let proposal = Proposal::new(
        b"private inventory",
        tree.clone(),
        &["Cargo.lock".into()],
        recipe,
        tools,
    )
    .unwrap();
    let confirmed = proposal.review().digest();
    let prepared = proposal.build(&confirmed, &store, capacity()).unwrap();
    let pin = review(
        prepared.record(),
        probe,
        (!executable).then(tests),
        limits,
        question,
    )
    .unwrap();
    let confirmed = pin.digest();
    let mut driver = Project::open(
        &store,
        tree,
        prepared.record(),
        rust::library(root, "units").unwrap().1,
        pin,
        &confirmed,
        capacity(),
    )
    .unwrap();
    run(&mut driver);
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
            let Observation::Answers(rows) = driver.observe(&edited, &queries, 0) else {
                panic!("lost an observation under CPU pressure")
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
        for _ in 0..120 {
            std::thread::spawn(|| loop { std::hint::spin_loop() });
        }
        loop { std::thread::park() }
    "#;
    let mut files = base.files().clone();
    files.insert(LIB.into(), File::new(false, library(body).as_bytes()));
    let edited = Tree::new(files).unwrap();
    let limits = ServiceLimits {
        cpu_percent: 100,
        tasks: 128,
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

const SUPPORT: &str = "tests/support/src/lib.rs";
const DEPENDENCY: &str = "[dev-dependencies]\nsupport = {path='tests/support'}";
const HELPERS: [(&str, &str); 3] = [
    (
        "tests/support/Cargo.toml",
        "[package]\nname='support'\nversion='0.1.0'\n",
    ),
    (
        SUPPORT,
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
    for (path, text) in HELPERS {
        project[path] = json!(text);
    }
    let package = project[MANIFEST].as_str().unwrap();
    project[MANIFEST] = json!(format!("{package}\n{DEPENDENCY}\n"));
    project["tests/common/mod.rs"] = json!("pub use support::same;");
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
                (SLOW, None, "verified"),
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
                if body == SLOW {
                    assert_eq!(record["completion_ppm"], 500_000);
                    assert_eq!(record["checks"][0]["result"], "fail");
                }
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
            DEPENDENCY,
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
            if config == DEPENDENCY {
                for (path, source) in HELPERS {
                    files.insert(path.into(), File::new(false, source.as_bytes()));
                }
            }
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
        for kind in ["module", "target", "explicit", "version", "rename"] {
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
                "version" => {
                    for path in ["tests/support/Cargo.toml", "Cargo.lock"] {
                        let new = std::str::from_utf8(files[path].bytes()).unwrap().replace(
                            "name='support'\nversion='0.1.0'",
                            "name='support'\nversion='0.2.0'",
                        );
                        assert!(new.contains("0.2.0"));
                        files.insert(path.into(), File::new(false, new.as_bytes()));
                    }
                }
                "rename" => {
                    for path in [TEST, "tests/common/mod.rs", SUPPORT] {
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
fn executable_reports_values_and_loses_timed_out_or_failed_answers() {
    let mut f = units();
    f.0["project"]["src/main.rs"] = json!(
        r#"
fn main() {
    let question = std::io::read_to_string(std::io::stdin()).unwrap();
    std::fs::File::create_new("/tmp/question").unwrap();
    match question.as_str() {
        "slow" => std::thread::sleep(std::time::Duration::from_secs(60)),
        "crash" => { println!("PASS"); std::process::exit(2); }
        "large" => print!("{}", "x".repeat(65537)),
        _ => print!("{}", units::cost(question.parse().unwrap())),
    }
}"#
    );
    let tree = f.tree().unwrap();
    with_driver(&tree, Probe::Executable, |driver| {
        let inputs = ["slow", "crash", "3", "large"];
        let queries = inputs.map(|input| Query {
            check_id: input,
            input,
        });
        let seen = driver.observe(&tree, &queries, 7);
        let Observation::Answers(rows) = seen else {
            panic!("no program observation")
        };
        assert_eq!(rows.len(), 4);
        for (i, (id, text)) in rows.iter().enumerate() {
            assert_eq!(id, inputs[i]);
            assert_eq!(text.as_deref(), (i == 2).then_some("21"));
        }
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
