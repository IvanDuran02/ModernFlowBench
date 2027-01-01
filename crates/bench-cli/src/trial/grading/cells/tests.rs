use super::*;
use crate::trial::{
    Error, Runner,
    tests::{
        Fake,
        computer::{computer, older},
        never,
    },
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

    let mut runner = Runner::open_on(Box::new(host.clone()), &dir, &plan).unwrap();
    let job = runner.turn().unwrap().unwrap();
    assert_eq!(job.place(), &plan.schedule()[1]);
    runner.run(job, None, &never()).unwrap();
    drop(runner);
    // The view shows the second place as well, but nothing can close without
    // its grade, and a report of this kind has no mark for it.
    let store = Grades::open(&dir, &plan).unwrap();
    let before = bytes();
    let view = store.snapshot(None).unwrap();
    let marks: Vec<_> = (view.cells.iter().filter(|cell| cell.selected().is_some()))
        .flat_map(|cell| view.attempts(cell).unwrap())
        .map(|found| (found.grades, found.provisional))
        .collect();
    assert_eq!(marks, [(1, false), (0, true)]);
    let refused = |error| matches!(error, Error::Refused(Refusal::Config("not graded yet")));
    assert!(Report::read(&store, None, None).is_err_and(refused));
    assert!(store.close(None).is_err_and(refused));
    assert_eq!(bytes(), before);
    let receipt = &store.receipts().unwrap()[1];
    let mut driver = Parcel;
    let mut checked = store.check(setup().stamp, &mut driver).unwrap();
    checked.grade(receipt).unwrap().unwrap();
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
    fixture::{Fixture, legacy_plan, legacy_trial, request},
};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
enum Example {
    Original,
    Uneven,
    Ungated,
    Missing,
    Unrun,
    Timeout,
}

fn study(example: Example) -> Locked {
    let mut settings = request();
    settings.config.fail_on_new_regression = matches!(
        example,
        Example::Original | Example::Uneven | Example::Timeout
    );
    settings.config.repetitions = if example == Example::Uneven { 3 } else { 1 };
    settings.config.timeout_seconds = 2;
    let draft = Fixture::load().propose(settings, &mut Parcel).unwrap();
    let id = draft.digest().to_owned();
    draft.lock(&id).unwrap()
}

// Pilot with invented durations. Keep the two journals for the independent
// calculation. No sandbox, broker, worker file or verifier installation.
fn record(dir: &Path, plan: &Locked, count: usize, example: Example) {
    let run = Run::new(plan, setup()).unwrap();
    let _lock = journal::install(
        dir,
        run.digest(),
        run.objects(),
        None,
        false,
        &computer("one", 1, 1),
    )
    .unwrap();
    let mut db = journal::open(dir).unwrap();
    for (i, place) in plan.schedule().iter().take(count).enumerate() {
        let arm = place.arm_id.as_str();
        let heavy = place.task_id == "heavy";
        let round = place.repetition;
        let uneven = example == Example::Uneven;
        let lost =
            (matches!(example, Example::Original | Example::Missing) && arm == "bare" && !heavy)
                || (uneven && arm == "portable_current" && heavy && round > 1);
        let timeout = example == Example::Timeout && arm == "bare";
        let collected = !lost && !timeout;
        let duration = match (uneven, heavy, arm) {
            _ if timeout => 2_000,
            _ if example == Example::Missing => 100,
            (true, false, "ordinary") => 1_000,
            (true, false, _) => 850,
            (true, true, "portable_current") => 200,
            (_, true, _) => 100,
            _ => 200,
        };
        let paused = if heavy { 15 } else { 0 };
        let trial_report = TrialReport {
            cell: i,
            attempt: format!("{i:032x}").try_into().unwrap(),
            end: if lost {
                End::Interrupted
            } else if timeout {
                End::Timeout
            } else {
                End::Collected
            },
            detail: None,
            answer: collected.then(|| "<script>secret_worker_answer()</script>".into()),
            exit_code: collected.then_some(0),
            duration_ms: (!lost).then_some(duration),
            paused_ms: (!lost).then_some(paused),
            omitted: collected.then(Default::default),
            oom_kills: (!lost).then_some(0),
            refused_processes: (!lost).then_some(0),
            operations: vec![],
            proof: Proof::Emptied,
        };
        journal::lease(&db, &trial_report.attempt, i, "test").unwrap();
        journal::launch(&db, &trial_report.attempt).unwrap();
        let left = collected.then(|| {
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
        let mut report = json!({"commands":[{"start_ms":20,"end_ms":if arm=="ordinary" {40} else {50},
            "steps":[["cargo","test","private_argument"]],"cwd":"/work","status":"passed",
            "start_state":1,"end_state":1}],"final_state":1});
        if uneven && arm == "ordinary" && heavy {
            match round {
                1 => report["commands"][0]["status"] = json!("failed"),
                2 => report["final_state"] = json!(2),
                _ => report["commands"] = json!([]),
            }
        }
        if example == Example::Missing && arm == "ordinary" && heavy {
            // Repeat a check on unchanged files. A later step masks
            // the status both times.
            report["commands"][0]["steps"] = json!([["cargo", "test"], ["cargo", "build"]]);
            let mut repeat = report["commands"][0].clone();
            repeat["start_ms"] = json!(60);
            repeat["end_ms"] = json!(85);
            report["commands"].as_array_mut().unwrap().push(repeat);
        }
        if example == Example::Missing && arm == "portable_current" && !heavy {
            report["commands"][0]["status"] = json!("unfinished");
        }
        if example == Example::Missing && arm == "ordinary" && !heavy {
            // 20 ms for a completed check, 7 ms for mixed work and no
            // known end for the last command.
            report["commands"].as_array_mut().unwrap().extend([
                json!({"start_ms":40,"end_ms":47,"steps":[["pytest"],["cat","file"]],"cwd":"/work",
                    "status":"passed","start_state":1,"end_state":1}),
                json!({"start_ms":60,"end_ms":null,"steps":[["pytest"]],"cwd":"/work",
                    "status":"background","start_state":1,"end_state":null}),
            ]);
        }
        let reported = arm != "bare" && !(uneven && round == 3 && !heavy && arm != "ordinary");
        let activity = Activity::record(
            trial.attempt().to_owned().try_into().unwrap(),
            observed,
            reported.then_some(report.to_string().as_bytes()),
        )
        .unwrap();
        journal::finish(&mut db, &trial, Some(&activity), None).unwrap();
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

fn regrade(store: &Grades<'_>, cells: &[CellRecord]) -> Sha {
    let key = Later.identity().try_into().unwrap();
    let mut parcel = Later;
    let mut checked = store.check(setup().stamp, &mut parcel).unwrap();
    for cell in cells {
        checked.regrade(cell.selected().unwrap()).unwrap();
    }
    assert!(Report::read(store, Some(&key), None).is_err());
    store.close(Some(&key)).unwrap();
    key
}

fn check_timing(summary: &str, rows: &str, secondary: bool) {
    if secondary {
        assert!(summary.contains("Time covers 1 round on 1 task with verdicts in both arms. Check shares use 0 rounds with both reports."));
    } else {
        assert!(summary.contains("Time covers 2 rounds on 2 tasks with verdicts"));
        assert!(summary.contains(concat!(
            "ordinary   total 300 ms (includes pauses)   ",
            "weighted mean 133 ms (includes pauses)   ",
            "reported check share 11.2676%"
        )));
    }
    assert!(rows.contains("Harness checks 1 passed, 0 failed"));
}

fn check_results(text: &str, html: &str) {
    let row = text
        .lines()
        .find(|line| {
            line.starts_with("portable_current ")
                && line.split_whitespace().nth(1) == Some("passed")
        })
        .unwrap();
    assert_eq!(
        row.split_whitespace().collect::<Vec<_>>(),
        ["portable_current", "passed", "2", "0", "0"]
    );
    assert!(html.contains(
        "<th scope=row>portable_current</th><td>passed</td><td>2</td><td>0</td><td>0</td>"
    ));
    assert!(
        text.lines()
            .any(|line| line.starts_with('#') && line.contains("bare   fail (regression)"))
    );
    for output in [text, html] {
        assert!(
            output
                .contains("Ordinary got 1 of 2 scheduled task attempts right. 1 failed, 0 invalid")
        );
        assert!(output.contains("model 20 ms, provider limit 5 ms, paused 0 ms, unknown 0 ms, checks 20 ms, mixed 0 ms, other tools 0 ms, idle 155 ms"));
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
    let plan = study(Example::Original);
    let id = plan.draft().digest();
    fs::write(root.join("plan.json"), plan.objects().get(id).unwrap()).unwrap();
    let all = plan.schedule().len();
    assert_eq!(all, 6);
    for (name, count) in [("full", all), ("partial", 4), ("empty", 0)] {
        let dir = root.join(name);
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
            .create(&dir)
            .unwrap();
        record(&dir, &plan, count, Example::Original);
        let store = Grades::open(&dir, &plan).unwrap();
        let export =
            |name: &str, key: Option<&Sha>, arm: Option<&str>| {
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
                assert_eq!(doc["sealed"], name != "open");
                assert!(html.contains("default-src 'none'"));
                assert!(text.contains("Bare got "));
                for output in [&text, &html] {
                    let treatment = arm.unwrap_or("portable_current");
                    let direction = format!("The difference ({treatment} minus ordinary)");
                    assert!(output.contains(&direction));
                    assert!(output.contains("lies between -100 and 100 percentage points"));
                    assert_eq!(output.contains("Open run."), name == "open");
                    assert!(!output.contains("the run is still open"));
                    assert_eq!(
                        output.contains("Secondary comparison."),
                        name == "secondary"
                    );
                }
                if count == all {
                    assert!(text.contains("100 ms (includes 15 ms paused)"));
                    assert!(html.contains("20 ms (includes 5 ms paused)"));
                    assert!(xml.contains("100 ms (includes 15 ms paused)"));
                    assert!(xml.contains(r#"name="elapsed" value="unknown (coordinator lost)""#));
                    if arm.is_some() {
                        assert_eq!(doc["arms"][1]["p95"]["reason"], "coordinator_lost");
                    }
                    for output in [&text, &html] {
                        let (summary, rows) = output.split_once("Final check reported").unwrap();
                        check_timing(summary, rows, arm.is_some());
                        assert!(summary.contains(
                            "Cargo manifest changes unknown (not recorded by this version)"
                        ));
                        assert!(!rows.contains("Cargo manifest changes"));
                        // The lost third-arm attempt has its own reason. It
                        // cannot speak for the other five attempts.
                        assert!(!summary.contains("CPU unknown"));
                        assert_eq!(rows.matches("CPU unknown (unavailable)").count(), 5);
                        assert_eq!(rows.matches("CPU unknown (coordinator lost)").count(), 1);
                    }
                    let first = &doc["places"][0]["attempts"][0];
                    assert!(first["cargo_manifests"].is_null());
                    assert_eq!(first["cargo_manifests_reason"], "not_recorded");
                    assert!(text.contains("includes pauses"));
                    assert!(text.contains("The original run failed its regression gate."));
                    if key.is_some() {
                        assert!(html.contains("Exploratory regrade"));
                        assert_eq!(doc["arms"][0]["final_checks"]["passed"], json!([0, 2, 0]));
                    } else {
                        if arm.is_none() {
                            check_results(&text, &html);
                        }
                        assert!(html.contains("1 pass (synthetic)"));
                        assert_eq!(doc["arms"][0]["final_checks"]["passed"], json!([1, 1, 0]));
                    }
                    assert!(xml.contains("<error ") && xml.contains("<failure "));
                    assert!(text.contains(
                        "Bare got 0 of 2 scheduled task attempts right. 1 failed, 1 invalid"
                    ));
                    let losses = if key.is_some() { 5 } else { 2 };
                    assert!(xml.contains(&format!(r#"failures="{losses}" errors="1""#)));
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
                        for output in [&text, &html] {
                            assert!(output.contains("Time covers 0 rounds on 0 tasks"));
                            assert!(output.contains("Check shares use 0 rounds"));
                        }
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
        export("open", None, None);
        let cells = store.close(None).unwrap();
        export("closed", None, None);
        if count == all {
            export("secondary", None, Some("bare"));
            let key = regrade(&store, &cells);
            export("regrade", Some(&key), None);
        }
    }
}

#[test]
fn report_gate_and_task_weights() {
    let scratch = Scratch::new();
    let root = std::env::var_os("MFB_REPORT_EXAMPLES")
        .map(std::path::PathBuf::from)
        .unwrap_or(scratch.0.clone());
    for (name, example) in [
        ("uneven", Example::Uneven),
        ("ungated", Example::Ungated),
        ("missing", Example::Missing),
        ("unrun", Example::Unrun),
        ("timeout", Example::Timeout),
    ] {
        let plan = study(example);
        let dir = root.join(name);
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
            .create(&dir)
            .unwrap();
        let launched = if example == Example::Unrun {
            4
        } else {
            plan.schedule().len()
        };
        record(&dir, &plan, launched, example);
        fs::write(
            dir.join("plan.json"),
            plan.objects().get(plan.draft().digest()).unwrap(),
        )
        .unwrap();
        let store = Grades::open(&dir, &plan).unwrap();
        let read = |mode: &str, key: Option<&Sha>| {
            let report = Report::read(&store, key, None).unwrap();
            report.export(&dir.join(mode)).unwrap();
            let doc = serde_json::to_value(&report).unwrap();
            assert_eq!(doc["basis"], "synthetic");
            (doc, report)
        };
        if example == Example::Ungated {
            let (doc, report) = read("open", None);
            assert_eq!(doc["evaluation_exit_code"], 3);
            assert!(report.text().contains("Open run."));
            assert!(report.text().contains("incomplete (exit 3)"));
        }
        let cells = store.close(None).unwrap();
        let (doc, report) = read("closed", None);
        match example {
            Example::Ungated => {
                assert_eq!(doc["evaluation_exit_code"], 0);
                for output in [report.text(), report.html()] {
                    let (summary, rows) = output.split_once("Final check reported").unwrap();
                    for field in [
                        "CPU unknown (unavailable)",
                        "Peak memory unknown (unavailable)",
                        "Cargo manifest changes unknown",
                    ] {
                        assert_eq!(summary.matches(field).count(), 1);
                        assert!(!rows.contains(field));
                    }
                }
                assert!(!report.text().contains("failed its regression gate"));
                let key = regrade(&store, &cells);
                let (again, _) = read("regrade", Some(&key));
                assert_eq!(again["evaluation_exit_code"], 0);
                assert_eq!(again["sealed"], true);
                assert_ne!(again["arms"], doc["arms"]);
            }
            Example::Missing | Example::Unrun => {
                assert_eq!(doc["sealed"], true);
                assert_eq!(doc["evaluation_exit_code"], 3);
                for output in [report.text(), report.html()] {
                    assert!(output.contains("incomplete (exit 3) because a verdict is missing"));
                    assert!(!output.contains("failed its regression gate"));
                    if example == Example::Missing {
                        assert!(output.contains("Time (partly reported)"));
                        assert!(output.contains("checks 20 ms, mixed 7 ms"));
                        assert!(output.contains("model 15 ms, provider limit 5 ms, paused 15 ms, unknown 0 ms, checks 35 ms, mixed 0 ms, other tools 0 ms, idle 30 ms"));
                        assert!(output.contains("Check share 35 ms / 80 ms"));
                        assert!(output.contains("Repeats 1 (25 ms)"));
                        assert!(output.contains("0 passed, 0 failed, 0 unfinished, 2 unknown."));
                        assert!(output.contains("0 passed, 0 failed, 1 unfinished, 0 unknown."));
                    }
                }
                if example == Example::Missing {
                    // Tied durations keep the pause of the scheduled place at each rank.
                    let pauses: Vec<_> = plan
                        .schedule()
                        .iter()
                        .filter(|p| p.arm_id == "ordinary")
                        .map(|p| if p.task_id == "heavy" { 15 } else { 0 })
                        .collect();
                    let ordinary = &doc["arms"][0];
                    assert_eq!(ordinary["p50"]["ms"], 100);
                    assert_eq!(ordinary["p95"]["ms"], 100);
                    assert_eq!(ordinary["p50"]["paused_ms"], pauses[0]);
                    assert_eq!(ordinary["p95"]["paused_ms"], pauses[1]);
                }
            }
            Example::Timeout => {
                assert_eq!(doc["evaluation_exit_code"], 3);
                for output in [report.text(), report.html()] {
                    assert!(output.contains("required regression evidence is missing"));
                    assert!(output.contains("2 s (includes 0.015 s paused)"));
                }
            }
            Example::Uneven => {
                // One paired round on the task of weight 2, three on the
                // task of weight 1. Only two of those three have both reports.
                assert_eq!(doc["paired_rounds"], 4);
                assert_eq!(doc["reported_rounds"], 3);
                for output in [report.text(), report.html()] {
                    assert!(output.contains("Time covers 4 rounds on 2 tasks with verdicts in both arms. Check shares use 3 rounds with both reports."));
                    assert!(output.contains("Portable current got 4 of 6 scheduled task attempts right. 0 failed, 2 invalid"));
                }
                let [a, b] = [0, 1].map(|i| &doc["arms"][i]["paired"]);
                assert_eq!(a["total_ms"], 3100);
                assert_eq!(a["weighted_mean_ms"], 400);
                assert_eq!(b["weighted_mean_ms"], 417);
                assert_eq!(a["reported_share_ppm"], 34632); // 40 / 1155
                assert_eq!(b["reported_share_ppm"], 58091); // 70 / 1205
                for state in ["failed", "changed", "never_checked"] {
                    assert_eq!(doc["arms"][0]["final_checks"][state], json!([1, 0, 0]));
                }
            }
            Example::Original => unreachable!(),
        }
    }
}

#[test]
fn a_saved_report_outlives_the_tools_of_its_suite() {
    use crate::{
        prepare::tests::installation,
        trial::tests::{installed::executable, prepared::start},
    };
    use modernflowbench_core::suite::{
        Profile,
        fixture::{Offers, Prepared},
    };

    let origin = json!({"vcs":"git","source":"commit","history":"full"});
    let prepared = Prepared::of(Fixture::load(), &origin, Default::default(), None);
    let mut settings = request();
    settings.config.profiles = vec![Profile::Ordinary, Profile::Current];
    let draft = prepared.propose(settings).unwrap();
    let id = draft.digest().to_owned();
    let state = Scratch::new();
    let mut suites = crate::suite::Store::create(&state.0.join("suites")).unwrap();
    suites.save_plan(&draft.lock(&id).unwrap()).unwrap();

    let plan = suites.plan(&id).unwrap();
    let host = Fake::new(|worker, _| worker.answer());
    let tool = state.0.join("cargo");
    executable(&tool, b"tool");
    let places = ["/tools/bin/cargo", "/tools/bin/rustdoc"];
    let tools = installation(places.map(|place| (place, tool.clone())));
    let mut runner = start(&host, &plan, tools).unwrap();
    let dir = runner.dir.clone();
    let turn = runner.turn().unwrap().unwrap();
    runner.run(turn, None, &never()).unwrap();
    drop(runner);
    fs::remove_file(tool).unwrap();
    let store = Grades::open(&dir, &plan).unwrap();
    let mut driver = Offers::new(prepared.pin.clone());
    let receipt = &store.receipts().unwrap()[0];
    let mut checked = store.check(setup().stamp, &mut driver).unwrap();
    let grade = checked.grade(receipt).unwrap().unwrap();
    drop(checked);
    let text = |store: &Grades<'_>| {
        let report = Report::read(store, None, None).unwrap();
        serde_json::to_value(report).unwrap()
    };
    let before = text(&store);
    assert_eq!(before.to_string().matches("\"attempts\":[{").count(), 1);
    drop(store);
    drop(plan);

    // A pinned tool changed, so preparing again gives another record. That
    // verifier cannot regrade, but nothing saved needs the old tool.
    let mut updated = prepared;
    let tools = &mut updated.parts.record.tools;
    tools.get_mut("/tools/bin/cargo").unwrap().bytes += 1;
    let mut driver = Offers::new(updated.verifier(2));
    let plan = suites.plan(&id).unwrap();
    let store = Grades::open(&dir, &plan).unwrap();
    let refused = store.check(setup().stamp, &mut driver).err();
    assert!(
        matches!(&refused, Some(Error::Refused(Refusal::Prepared(why))) if why.contains("tool update")),
        "{refused:?}"
    );
    assert_eq!(driver.builds, 0);
    assert_eq!(
        store.reopen(grade.digest()).unwrap().record(),
        grade.record()
    );
    assert_eq!(text(&store), before);
}

#[test]
fn a_pending_attempt_needs_recovery() {
    let dir = Scratch::new();
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    {
        let _lock = journal::install(
            &dir.0,
            run.digest(),
            run.objects(),
            None,
            false,
            &computer("one", 1, 1),
        )
        .unwrap();
        let db = journal::open(&dir.0).unwrap();
        let id = "1".repeat(32);
        journal::lease(&db, &id, 0, "test").unwrap();
        journal::launch(&db, &id).unwrap();
    }
    let store = Grades::open(&dir.0, &plan).unwrap();
    assert!(matches!(
        Report::read(&store, None, None),
        Err(Error::Refused(Refusal::Config(
            "attempt still running or needs recovery"
        )))
    ));
}

#[test]
fn older_journals_keep_pause_warnings_on_both_summaries() {
    let dir = Scratch::new();
    let plan = legacy_plan();
    let run = Run::new(&plan, setup()).unwrap();
    {
        let _lock = journal::install(
            &dir.0,
            run.digest(),
            run.objects(),
            None,
            false,
            &computer("one", 1, 1),
        )
        .unwrap();
        let mut db = journal::open(&dir.0).unwrap();
        older(&db, 1);
        for cell in 0..plan.schedule().len() {
            let report = TrialReport {
                cell,
                attempt: format!("{cell:032x}").try_into().unwrap(),
                end: End::Exited,
                detail: None,
                answer: None,
                exit_code: Some(1),
                duration_ms: Some(850),
                paused_ms: None,
                omitted: None,
                oom_kills: Some(0),
                refused_processes: Some(0),
                operations: vec![],
                proof: Proof::Emptied,
            };
            journal::lease(&db, &report.attempt, cell, "test").unwrap();
            journal::launch(&db, &report.attempt).unwrap();
            let trial = legacy_trial(&run, &plan, report).unwrap();
            journal::finish(&mut db, &trial, None, None).unwrap();
            let read =
                |id| serde_json::from_slice::<Value>(&journal::object(&db, id).unwrap()).unwrap();
            let evidence = read(trial.attempt())["evidence_digest"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(read(&evidence)["format"], "trial-1");
        }
    }
    let store = Grades::open(&dir.0, &plan).unwrap();
    let mut parcel = Parcel;
    let mut checked = store.check(setup().stamp, &mut parcel).unwrap();
    for receipt in store.receipts().unwrap() {
        checked.grade(&receipt).unwrap();
    }
    store.close(None).unwrap();
    let report = Report::read(&store, None, None).unwrap();
    let doc = serde_json::to_value(&report).unwrap();
    assert_eq!(
        doc["places"][0]["attempts"][0]["activity_reason"],
        "not_recorded"
    );
    assert!(doc["system_changes"].is_null());
    assert_eq!(doc["system_changes_reason"], "not_recorded");
    for arm in doc["arms"].as_array().unwrap() {
        assert_eq!(arm["paired"]["pause_reason"], "not_recorded");
        assert!(arm["paired"]["includes_pause"].is_null());
    }
    for output in [report.text(), report.html()] {
        assert_eq!(output.matches("Activity unknown (not recorded)").count(), 1);
        assert_eq!(
            output.matches("Nobody looked whether the system").count(),
            1
        );
        let summaries: Vec<_> = output
            .lines()
            .filter(|l| l.contains("weighted mean"))
            .collect();
        assert_eq!(summaries.len(), 2);
        for summary in summaries {
            assert_eq!(summary.matches("(pause unknown, not recorded)").count(), 2);
        }
    }
}

// Build only offline examples for the end-to-end command check. A run
// created by the CLI shares its plan namespace.
#[test]
fn offline_command_examples() {
    let scratch = Scratch::new();
    let state = std::env::var_os("MFB_TEST_REPORT_STATE")
        .map(std::path::PathBuf::from)
        .unwrap_or(scratch.0.clone());
    let mut settings = request();
    settings.stamp.namespace = setup().stamp.namespace;
    settings.config.fail_on_new_regression = true;
    settings.config.timeout_seconds = 2;
    let draft = Fixture::load().propose(settings, &mut Parcel).unwrap();
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let frozen = Fixture::load().suite(&mut Parcel).unwrap();
    crate::stages::save_suite(&state, &frozen).unwrap();
    let plan_id = crate::stages::save_plan(&state, &plan).unwrap();
    let runs = state.join("runs");
    let dir = runs.join(plan_id.replacen("plan_", "run_", 1));
    for folder in [&runs, &dir] {
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
            .create(folder)
            .unwrap();
    }
    record(&dir, &plan, plan.schedule().len(), Example::Original);
    let store = Grades::open_existing(&dir, &plan).unwrap().unwrap();
    let open = Report::read(&store, None, None).unwrap();
    open.export(&state.join("open")).unwrap();
    let partial = state.join("partial");
    let mut published = Vec::new();
    let result = open.export_with(&partial, |file| {
        assert!(partial.join(file).is_file());
        published.push(file);
        if file == "report.json" {
            fs::create_dir(partial.join(".report.html.tmp")).unwrap();
        }
    });
    assert!(result.is_err());
    assert_eq!(published, ["report.json"]);
    assert!(partial.join("report.json").is_file());
    assert!(!partial.join("report.html").exists());
    fs::copy(dir.join("grades.sqlite3"), state.join("open.sqlite3")).unwrap();
    store.close(None).unwrap();
    for (name, arm) in [("closed", None), ("secondary", Some("bare"))] {
        Report::read(&store, None, arm)
            .unwrap()
            .export(&state.join(name))
            .unwrap();
    }
    drop(store);
    // An installed journal without grades for the same run.
    let empty = Scratch::new();
    record(&empty.0, &plan, 0, Example::Original);
    fs::copy(empty.0.join("grades.sqlite3"), state.join("empty.sqlite3")).unwrap();
    fs::copy(empty.0.join("run.sqlite3"), state.join("unstarted.sqlite3")).unwrap();

    // A valid run and corresponding plan, but with different namespaces.
    let other = Fixture::load().propose(request(), &mut Parcel).unwrap();
    let digest = other.digest().to_owned();
    let plan = other.lock(&digest).unwrap();
    let id = crate::stages::save_plan(&state, &plan).unwrap();
    let wrong = runs.join(id.replacen("plan_", "run_", 1));
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
        .create(&wrong)
        .unwrap();
    record(&wrong, &plan, 0, Example::Original);

    let mut settings = modernflowbench_core::suite::fixture::subscription_request();
    settings.stamp.namespace = "e".repeat(32).try_into().unwrap();
    let draft = Fixture::load().propose(settings, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    let id = crate::stages::save_plan(&state, &plan).unwrap();
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
        .create(runs.join(id.replacen("plan_", "run_", 1)))
        .unwrap();
}
