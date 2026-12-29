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
    prepared::LIMITS,
    verification::{PROJECT_TESTS, Probe, RustTests},
};
use std::path::Path;

const ORIGINAL: &str = "n * 7";
const INCOMPLETE: &str = "if n == 10 { 63 } else { n * 7 }";
const REFERENCE: &str = "(n - n / 10) * 7";
const ALTERNATIVE: &str = "7 * n - 7 * (n / 10)";
const REGRESSION: &str = "if n == 0 { 1 } else { (n - n / 10) * 7 }";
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
    project.insert(TEST.into(), json!("#[test] fn small() { assert_eq!(units::cost(3), 21); }\n#[test] fn zero() { assert_eq!(units::cost(0), 0); }"));
    f.0["links"] = json!({"manual/guide":"../guide","guide":"NOTICE"});
    f.0["project"]["NOTICE"] = json!("synthetic");
    f.0["recipe"] = json!({"language":"rust"});
    f.component("readme")["state"] = json!("essential");
    f.0["cases"].as_array_mut().unwrap().truncate(1);
    let case = &mut f.0["cases"][0];
    case["prompt"] = json!("Make every tenth unit free. Preserve the rate for smaller orders.");
    case["candidate"]["task_id"] = json!("units");
    case["candidate"]["requirements"] =
        json!([{"requirement_id":"discount","mandatory":true,"weight":1,"checks":["ten","many"]}]);
    case["candidate"]["regression_checks"] = json!(["small", PROJECT_TESTS]);
    case["oracle"]["task"]["family_id"] = json!("units");
    case["oracle"]["protected"] = json!([]);
    case["oracle"]["checks"] = json!([
        {"check_id":"ten","input":"10","expected":"63"},
        {"check_id":PROJECT_TESTS,"input":"","expected":"ok"},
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
            processes: 48,
        },
        committed: Limits::default(),
        emergency: Limits::default(),
        enforced: true,
    }
}

fn tests() -> RustTests {
    RustTests {
        target: "rates".into(),
        names: ["small".into(), "zero".into()].into(),
    }
}

fn with_driver(tree: &Tree, probe: Probe, run: impl FnOnce(&mut Project<'_>)) {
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
    let mut limits = LIMITS;
    if executable {
        limits.timeout_seconds = 5;
    }
    let pin = review(prepared.record(), probe, (!executable).then(tests), limits).unwrap();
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

fn stamp() -> Stamp {
    Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    }
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn rust_library_grades_twice_against_private_inputs_and_restored_tests() {
    const DISABLED: &str =
        "[package]\nname='units'\nversion='0.1.0'\nedition='2021'\nautotests=false\n";
    let f = units();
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
            let rows = [
                (ORIGINAL, None, "requirement"),
                (INCOMPLETE, None, "requirement"),
                (REFERENCE, None, "verified"),
                (ALTERNATIVE, None, "verified"),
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
                (REFERENCE, Some((MANIFEST, DISABLED)), "regression"),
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
                let report = Report {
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
                };
                let trial = run
                    .record(&plan, report, Some(&Tree::new(files).unwrap()))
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
        let inputs = ["crash", "large", "3", "slow"];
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
