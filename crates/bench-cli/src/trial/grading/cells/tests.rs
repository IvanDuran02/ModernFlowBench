use super::*;
use crate::trial::{
    Error, Runner,
    tests::{Fake, never},
};
use modernflowbench_core::suite::{
    Driver,
    fixture::{Parcel, locked, setup},
};
use std::fs;

#[test]
fn a_snapshot_does_not_close_or_skip_a_place() {
    let plan = locked();
    let host = Fake::new(|worker, _| worker.answer());
    let mut runner = host.create(&plan).unwrap();
    let dir = runner.dir.clone();
    runner
        .run(runner.turn().unwrap().unwrap(), None, &never())
        .unwrap();
    drop(runner);

    let store = Grades::open(&dir, &plan).unwrap();
    assert!(matches!(
        store.snapshot(None),
        Err(Error::Refused(Refusal::Config("not graded yet")))
    ));
    let receipt = &store.receipts().unwrap()[0];
    let grade = store
        .check(setup().stamp, &mut Parcel)
        .unwrap()
        .grade(receipt)
        .unwrap()
        .unwrap();
    let bytes = || ["run.sqlite3", "grades.sqlite3"].map(|name| fs::read(dir.join(name)).unwrap());
    let before = bytes();
    let view = store.snapshot(None).unwrap();
    assert!(!view.sealed);
    assert_eq!(view.plan.schedule(), plan.schedule());
    assert_eq!(view.cells.len(), plan.schedule().len());
    assert_eq!(view.cells[0].selected(), Some(grade.digest()));
    assert!(view.cells[1..].iter().all(|cell| cell.selected().is_none()));
    let key = Parcel.identity().try_into().unwrap();
    assert!(store.snapshot(Some(&key)).is_err());
    assert_eq!(bytes(), before);
    drop(store);

    let runner = Runner::open_on(Box::new(host.clone()), &dir, &plan).unwrap();
    assert_eq!(runner.turn().unwrap().unwrap().place(), &plan.schedule()[1]);
    drop(runner);
    let store = Grades::open(&dir, &plan).unwrap();
    store.close(None).unwrap();
    assert!(store.snapshot(None).unwrap().sealed);
    assert!(store.snapshot(Some(&key)).is_err());
    let db = store.database().unwrap();
    db.execute_batch("DROP TRIGGER cell_update; UPDATE cell SET selected=NULL;
        CREATE TRIGGER cell_update BEFORE UPDATE ON cell BEGIN SELECT RAISE(ABORT,'append only'); END;").unwrap();
    store.database().unwrap();
    assert!(store.snapshot(None).is_err());
}

use crate::{broker::tests::Scratch, report::Report};
use modernflowbench_core::suite::{
    File, Observation, Proof, Query, Report as TrialReport, Run, Tree,
    activity::{Activity, Observed, Reading, Reason},
    fixture::{Fixture, request},
};
use serde_json::{Value, json};
use std::path::Path;

fn study() -> Locked {
    let mut settings = request();
    settings.config.fail_on_new_regression = true;
    let draft = Fixture::load().propose(settings, &mut Parcel).unwrap();
    let id = draft.digest().to_owned();
    draft.lock(&id).unwrap()
}

// Pilot with invented durations. Keep the two journals for the independent
// calculation. No sandbox, broker, worker file or verifier installation.
fn record(dir: &Path, plan: &Locked, count: usize) {
    let run = Run::new(plan, setup()).unwrap();
    let _lock = journal::install(dir, run.digest(), run.objects()).unwrap();
    let mut db = journal::open(dir).unwrap();
    for (i, place) in plan.schedule().iter().take(count).enumerate() {
        let arm = place.arm_id.as_str();
        let heavy = place.task_id == "heavy";
        let lost = arm == "bare" && !heavy;
        let duration = if heavy { 100 } else { 200 };
        let paused = if heavy { 15 } else { 0 };
        let trial_report = TrialReport {
            cell: i,
            attempt: format!("{i:032x}").try_into().unwrap(),
            end: if lost {
                End::Interrupted
            } else {
                End::Collected
            },
            detail: None,
            answer: (!lost).then(|| "<script>secret_worker_answer()</script>".into()),
            exit_code: (!lost).then_some(0),
            duration_ms: (!lost).then_some(duration),
            paused_ms: (!lost).then_some(paused),
            omitted: (!lost).then(Default::default),
            oom_kills: (!lost).then_some(0),
            operations: vec![],
            proof: Proof::Emptied,
        };
        journal::lease(&db, &trial_report.attempt, i, "test").unwrap();
        journal::launch(&db, &trial_report.attempt).unwrap();
        let left = (!lost).then(|| {
            let mut files = plan.start(arm).unwrap().source.files().clone();
            let mut fixture = Fixture::load();
            let reference =
                &fixture.case(&place.task_id, "solutions")["reference"]["src/rates.def"]["data"];
            let edit = match (arm, heavy) {
                ("bare", _) => Some("UPTO(30, \"15\")\n"),
                ("ordinary", false) => None,
                _ => reference.as_str(),
            };
            if let Some(text) = edit {
                files.insert("src/rates.def".into(), File::new(false, text.as_bytes()));
            }
            for name in ["private_z/Cargo.toml", "private_a/Cargo.toml"] {
                if !name.starts_with("private_a") || arm == "ordinary" {
                    files.insert(name.into(), File::new(false, b"secret_manifest"));
                }
            }
            Tree::new(files).unwrap()
        });
        let trial = run.record(plan, trial_report, left.as_ref()).unwrap();
        let observed = if lost {
            Reading::missing(Reason::CoordinatorLost)
        } else {
            Reading::known(Observed {
                duration_ms: duration,
                pauses: if heavy {
                    vec![[5, 10], [25, 35]]
                } else {
                    vec![]
                },
                provider_limit: vec![[50, 55]],
                model: vec![[0, 20]],
                between_calls: vec![[20, 60]],
                cutoff_ms: None,
                file_states: vec![],
                cpu_ms: Reading::missing(Reason::Unavailable),
                peak_memory_bytes: Reading::missing(Reason::Unavailable),
            })
        };
        let report = json!({"commands":[{"start_ms":20,"end_ms":if arm=="ordinary" {40} else {50},
            "steps":[["cargo","test","private_argument"]],"cwd":"/work","status":"passed",
            "start_state":1,"end_state":1}],"final_state":1});
        let activity = Activity::record(
            trial.attempt().to_owned().try_into().unwrap(),
            observed,
            (arm != "bare").then_some(report.to_string().as_bytes()),
        )
        .unwrap();
        journal::finish(&mut db, &trial, Some(&activity)).unwrap();
    }
    drop(_lock);
    let store = Grades::open(dir, plan).unwrap();
    let mut parcel = Parcel;
    let mut checked = store.check(setup().stamp, &mut parcel).unwrap();
    for receipt in store.receipts().unwrap() {
        checked.grade(&receipt).unwrap();
    }
}

// Agrees on every frozen control, then rejects all captured edits.
// Its grade set must not overwrite the original regression gate.
struct Later;
impl Driver for Later {
    fn identity(&self) -> String {
        "f".repeat(64)
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        if tree.files().contains_key("private_z/Cargo.toml") {
            Observation::Broken
        } else {
            Parcel.observe(tree, queries, seed)
        }
    }
}

#[test]
fn report_from_private_journals() {
    let scratch = Scratch::new();
    let root = std::env::var_os("MFB_REPORT_EXAMPLES")
        .map(std::path::PathBuf::from)
        .unwrap_or(scratch.0.clone())
        .join("examples");
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
        .create(&root)
        .unwrap();
    let plan = study();
    let id = plan.draft().digest();
    fs::write(root.join("plan.json"), plan.objects().get(id).unwrap()).unwrap();
    let all = plan.schedule().len();
    assert_eq!(all, 6);
    for (name, count) in [("full", all), ("partial", 4), ("empty", 0)] {
        let dir = root.join(name);
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
            .create(&dir)
            .unwrap();
        record(&dir, &plan, count);
        let store = Grades::open(&dir, &plan).unwrap();
        let export = |name: &str, key: Option<&Sha>, arm: Option<&str>| {
            let report = Report::read(&store, key, arm).unwrap();
            let out = dir.join(name);
            report.export(&out).unwrap();
            assert!(report.export(&out).is_err());
            let text = report.text();
            let html = report.html();
            let xml = report.junit();
            let json = serde_json::to_string(&report).unwrap();
            for file in [&text, &html, &xml, &json] {
                for secret in [
                    "private_",
                    "secret_",
                    "heavy_limit",
                    "mfb-canary",
                    "src/rates",
                    "evidence_digest",
                ] {
                    assert!(!file.contains(secret), "{secret}");
                }
            }
            assert_eq!(xml.matches("<testcase ").count(), all);
            assert_eq!(html.matches("<tr><th scope=row>").count(), all + 10);
            assert_eq!(text.matches("  Task ").count(), all);
            assert_eq!(fs::read_to_string(out.join("report.json")).unwrap(), json);
            assert_eq!(
                serde_json::to_string(&Report::read(&store, key, arm).unwrap()).unwrap(),
                json
            );
            let doc: Value = serde_json::from_str(&json).unwrap();
            assert_eq!(doc["places"].as_array().unwrap().len(), 4);
            assert_eq!(doc["delta_ppm"], Value::Null);
            assert_eq!(doc["lower_ppm"], -1_000_000);
            assert_eq!(doc["upper_ppm"], 1_000_000);
            assert_eq!(doc["arms"][1]["name"], arm.unwrap_or("portable_current"));
            assert!(html.contains("default-src 'none'"));
            assert!(text.contains("Bare got "));
            if count == all {
                assert!(text.contains("100 ms (includes 15 ms paused)"));
                assert!(html.contains("20 ms (includes 5 ms paused)"));
                assert!(xml.contains("100 ms (includes 15 ms paused)"));
                assert!(xml.contains(r#"name="elapsed" value="unknown (coordinator lost)""#));
                if arm.is_some() {
                    assert_eq!(doc["arms"][1]["p95"]["reason"], "coordinator_lost");
                }
                assert!(
                    text.contains("Cargo manifest changes unknown (not recorded by this version)")
                );
                let first = &doc["places"][0]["attempts"][0];
                assert!(first["cargo_manifests"].is_null());
                assert_eq!(first["cargo_manifests_reason"], "not_recorded");
                assert!(text.contains("includes pauses"));
                assert!(text.contains("The original run failed its regression gate."));
                if key.is_some() {
                    assert!(html.contains("Exploratory regrade"));
                    assert_eq!(doc["arms"][0]["final_checks"]["passed"], json!([0, 2, 0]));
                } else {
                    assert!(html.contains("1 pass (synthetic)"));
                    assert_eq!(doc["arms"][0]["final_checks"]["passed"], json!([1, 1, 0]));
                }
                assert!(xml.contains("<error ") && xml.contains("<failure "));
                assert_eq!(doc["evaluation_exit_code"], 1);
                assert_eq!(doc["arms"][0]["p50"]["paused_ms"], 15);
                assert_eq!(doc["arms"][0]["p95"]["paused_ms"], 0);
                assert_eq!(doc["arms"][0]["paired"]["includes_pause"], true);
                assert_eq!(doc["paired_rounds"], if arm.is_none() { 2 } else { 1 });
                assert_eq!(doc["reported_rounds"], if arm.is_none() { 2 } else { 0 });
                assert_eq!(
                    doc["arms"][0]["paired"]["total_ms"],
                    if arm.is_none() { 300 } else { 100 }
                );
                assert_eq!(
                    doc["arms"][0]["paired"]["weighted_mean_ms"],
                    if arm.is_none() { 133 } else { 100 }
                );
                assert_eq!(
                    doc["arms"][0]["paired"]["reported_share_ppm"],
                    if arm.is_none() {
                        json!(112676)
                    } else {
                        Value::Null
                    }
                );
            } else if name == "open" {
                assert!(text.contains("not run yet") && !text.contains("unrun"));
                assert!(xml.contains("not run yet"));
                assert_eq!(doc["sealed"], false);
                assert_eq!(doc["arms"][0]["unrun"], 0);
                if count == 0 {
                    assert_eq!(doc["arms"][0]["not_run_yet"], 2);
                    assert_eq!(doc["arms"][0]["paired"]["total_ms"], Value::Null);
                    assert_eq!(doc["arms"][0]["paired"]["reason"], "no_pairs");
                }
            } else {
                assert!(text.contains("unrun") && !text.contains("not run yet"));
                assert_eq!(doc["sealed"], true);
            }
        };
        for arm in ["ordinary", "absent"] {
            assert!(matches!(
                Report::read(&store, None, Some(arm)),
                Err(Error::Refused(Refusal::Config("treatment")))
            ));
        }
        if count < all {
            export("open", None, None);
        }
        let cells = store.close(None).unwrap();
        export("closed", None, None);
        if count == all {
            export("secondary", None, Some("bare"));
            let key = Later.identity().try_into().unwrap();
            let mut parcel = Later;
            let mut checked = store.check(setup().stamp, &mut parcel).unwrap();
            for cell in &cells {
                checked.regrade(cell.selected().unwrap()).unwrap();
            }
            assert!(Report::read(&store, Some(&key), None).is_err());
            store.close(Some(&key)).unwrap();
            export("regrade", Some(&key), None);
        }
    }
}
