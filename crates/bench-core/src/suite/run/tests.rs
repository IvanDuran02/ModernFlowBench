use super::*;
use crate::suite::fixture::{Fixture, Parcel, locked, setup};

const RATES: &str = "src/rates.def";

/// Place of the first trial of a task in an arm.
fn cell(plan: &Locked, task: &str, arm: &str) -> usize {
    let mut cells = plan.schedule().iter();
    let found = cells.position(|cell| cell.task_id == task && cell.arm_id == arm);
    found.unwrap()
}

fn report(cell: usize) -> Report {
    Report {
        attempt: format!("{cell:032x}").try_into().unwrap(),
        cell,
        end: End::Collected,
        detail: None,
        duration_ms: Some(12),
        paused_ms: Some(0),
        omitted: Some(Omitted::default()),
        operations: vec!["a".repeat(64).try_into().unwrap()],
        answer: Some("done".into()),
        exit_code: None,
        oom_kills: Some(0),
        refused_processes: None,
        proof: Proof::Emptied,
    }
}

/// The start of a trial after its worker wrote and deleted some files.
fn after(plan: &Locked, cell: usize, changes: &[(&str, Option<&str>)]) -> Tree {
    let start = plan.start(&plan.schedule()[cell].arm_id).unwrap();
    let mut files = start.source.files().clone();
    for (path, text) in changes {
        match text {
            Some(text) => files.insert((*path).into(), File::new(false, text.as_bytes())),
            None => files.remove(*path),
        };
    }
    Tree::new(files).unwrap()
}

fn document(objects: &Objects, id: &str) -> Value {
    serde_json::from_slice(objects.get(id).unwrap()).unwrap()
}

#[test]
fn original_plans_capture_all_files_and_reproduce_the_original_grade() {
    use crate::suite::{Grade, Grader, Stamp, plan::legacy_plan};
    let plan = legacy_plan();
    assert!(plan.generated_dirs().is_none());
    let run = Run::new(&plan, setup()).unwrap();
    let files = after(&plan, 0, &[("target/output", Some("kept"))]);
    let row = Report {
        omitted: None,
        ..report(0)
    };
    let trial = run.record(&plan, row, Some(&files)).unwrap();
    let attempt = document(trial.objects(), trial.attempt());
    let seen = document(trial.objects(), field(&attempt, "evidence_digest"));
    assert!(seen.get("omitted").is_none());
    assert_eq!(seen["omitted_reason"], "legacy_plan");
    let reopened = run
        .trial(&plan, trial.attempt(), trial.capture(), |id| {
            Some(trial.objects().get(id)?.to_vec())
        })
        .unwrap();
    assert_eq!(reopened.report().omitted_reason(), Some("legacy_plan"));
    assert!(
        trial
            .result()
            .unwrap()
            .files()
            .contains_key("target/output")
    );

    // Addresses from lock_suite at 695d02b and fdf08b5. The latter had
    // trial-2 with pause information but neither of the output fields.
    let fixture = Fixture::load();
    let first = fixture.trials(&plan, &run).unwrap().remove(0);
    let mut old = first.report().clone();
    old.paused_ms = None;
    let start = &plan.start("bare").unwrap().source;
    let left = first.edit().unwrap().patch().apply(start).unwrap();
    let original = run
        .derive(
            &plan,
            old,
            Some(left.files()),
            TrialFormat::Legacy,
            Protection::All,
        )
        .unwrap();
    let early = run
        .record_current(
            &plan,
            first.report().clone(),
            Some(left.files()),
            false,
            Protection::All,
        )
        .unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut driver = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp, &mut driver).unwrap();
    for (example, attempt, capture, id) in [
        (
            original,
            "c8219b72d8ac566be74b2390602e9722c2c10cb4bedfd2e877aac9c9b9b968ed",
            "f8bfaa8f0e64929a3b073c6eb64b2c33c5f3ca79495a05fbe0c0541f3c18d553",
            "687b0e22db28c18d9f58dfc5e72f97f80890d3013ad6a22909b81a6b7da6f576",
        ),
        (
            early,
            "473d72a99bee5f9bf3f948c2f8cc9e0170c1d24459b422460ca704ff0e1b4189",
            "8f7d160365ef7c09f4a4e008713ef26d4aac1782f1d5c5a080a4376438361d01",
            "8212a25aa7f4fcb563eccebe440834dc64772583930047f4e5876a4ae47d9282",
        ),
    ] {
        let trial = run
            .trial(&plan, attempt, Some(capture), |key| {
                Some(example.objects().get(key)?.to_vec())
            })
            .unwrap();
        assert_eq!(trial.report(), example.report());
        assert_eq!(trial.report().omitted, None);
        assert_eq!(trial.report().omitted_reason(), Some("legacy_plan"));
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.digest(), id);
        let again = Grade::reopen(&plan, &run, &trial, id, |key| {
            Some(grade.objects().get(key)?.to_vec())
        })
        .unwrap();
        assert_eq!(again.record()["outcome"]["status"], "pass");
    }
}

#[test]
fn totals_only_records_keep_their_original_policy_and_grade() {
    use crate::suite::{Grader, Stamp, plan::totals_plan};
    // Exported by lock_suite at e2f5c11.
    let plan = totals_plan();
    let policy = plan.generated_dirs().unwrap();
    assert!(policy.matches("target"));
    assert!(!policy.matches(".git") && !policy.matches("pkg/.tox"));
    let mut counts = Omitted::for_policy(Some(policy));
    counts.add(4).unwrap();
    let mut roots = OutputRoots::default();
    roots.finish_root(&mut counts, "target", (0, 0));
    let counts = roots.finish(counts);
    assert_eq!(json!(counts), json!({"files":1,"bytes":4}));
    let run = Run::new(&plan, setup()).unwrap();
    let mut fixture = Fixture::load();
    for row in fixture.0["trials"].as_array_mut().unwrap() {
        if let Some(total) = row["omitted"].as_object_mut() {
            total.remove("folders");
        }
    }
    let trial = fixture.trials(&plan, &run).unwrap().remove(0);
    let again = run
        .trial(
            &plan,
            "5e2245adecef6a99934dc481605c30425c289601786941bc45d92933c50d48d2",
            Some("7ee8df906b64a3acf393ec1331b89dc6168a57c70d83841e6b33e10a48658e38"),
            |id| Some(trial.objects().get(id)?.to_vec()),
        )
        .unwrap();
    assert_eq!(json!(again.report().omitted), json!({"files":2,"bytes":15}));
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut driver = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp, &mut driver).unwrap();
    let grade = grader.grade(&again).unwrap().unwrap();
    assert_eq!(
        grade.digest(),
        "8b1ce78222bfa12520abb94356129dee142d0fa091fbdebf05566b1a996d75ab"
    );
    assert_eq!(
        run.record(&plan, report(0), Some(&after(&plan, 0, &[])))
            .err(),
        Some(Refusal::Format("report"))
    );
}

#[test]
fn private_folder_rows_must_agree_with_counts_and_policy() {
    let mut fixture = Fixture::load();
    fixture.0["project"]["src/dist/tracked"] = json!("original");
    let draft = fixture
        .propose(crate::suite::fixture::request(), &mut Parcel)
        .unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[]);
    let record = |total| {
        run.record(
            &plan,
            Report {
                omitted: Some(total),
                ..report(0)
            },
            Some(&left),
        )
    };
    let mut total = Omitted::default();
    total.add(9).unwrap();
    let mut roots = OutputRoots::default();
    roots.finish_root(&mut total, "src/build", (0, 0));
    total.add(1).unwrap();
    roots.finish_root(&mut total, "tests/.tox", (1, 9));
    let total = roots.finish(total);
    let trial = record(total.clone()).unwrap();
    let attempt = document(trial.objects(), trial.attempt());
    let capture = document(trial.objects(), trial.capture().unwrap());
    for record in [attempt, capture] {
        assert!(!record.to_string().contains("src/build"));
        assert!(record.get("omitted").is_none());
    }
    let again = run
        .trial(&plan, trial.attempt(), trial.capture(), |k| {
            Some(trial.objects().get(k)?.to_vec())
        })
        .unwrap();
    assert_eq!(again.report().omitted.as_ref(), Some(&total));
    let reject = |bad| assert_eq!(record(bad).err(), Some(Refusal::Format("report")));
    for path in [
        "src/dist",
        "src/build/dist",
        "../build",
        ".git/dist",
        "x/.tox",
        "src/bin",
        "src/\nt/venv",
    ] {
        let mut bad = total.clone();
        let paths = &mut bad.folders.as_mut().unwrap().paths;
        let row = paths.remove("src/build").unwrap();
        paths.insert(path.into(), row);
        reject(bad);
    }
    for name in ["other", "tests/.tox", "build"] {
        let mut bad = total.clone();
        let caches = &mut bad.folders.as_mut().unwrap().caches;
        let row = caches.remove(".tox").unwrap();
        caches.insert(name.into(), row);
        reject(bad);
    }
    let mut excess = Omitted::default();
    for i in 0..17 {
        excess
            .folders
            .as_mut()
            .unwrap()
            .paths
            .insert(format!("{i}/build"), Default::default());
    }
    reject(excess);
    for (files, bytes, unlisted) in [
        (2, 11, 0),
        (3, 10, 0),
        (2, 9, 0),
        (1, 10, 0),
        (2, 11, 1),
        (2, 10, 1 << 53),
    ] {
        let mut bad = Omitted {
            files,
            bytes,
            ..total.clone()
        };
        bad.folders.as_mut().unwrap().unlisted = unlisted;
        reject(bad);
    }
    let mut bad = total;
    bad.files = 1;
    bad.folders
        .as_mut()
        .unwrap()
        .paths
        .get_mut("src/build")
        .unwrap()
        .files = 0;
    reject(bad);
}

#[test]
fn all_five_source_like_names_get_individual_paths() {
    let mut total = Omitted::default();
    let mut roots = OutputRoots::default();
    let names = ["build", "dist", "target", "venv", "node_modules"];
    for name in names {
        let before = (total.files, total.bytes);
        total.add(3).unwrap();
        roots.finish_root(&mut total, &format!("src/{name}"), before);
    }
    let rows = roots.finish(total).folders.unwrap();
    assert!(rows.caches.is_empty());
    assert_eq!(rows.unlisted, 0);
    for name in names {
        let row = &rows.paths[&format!("src/{name}")];
        assert_eq!((row.files, row.bytes), (1, 3));
    }
}

#[test]
fn bounded_folder_rows_do_not_depend_on_iteration_order() {
    let collect = |indices: Vec<u64>| {
        let mut total = Omitted::default();
        let mut roots = OutputRoots::default();
        roots.finish_root(&mut total, "a/dist", (0, 0));
        for path in ["a/.nox", "b/.nox", "bad\nname/build", "z/build"] {
            let before = (total.files, total.bytes);
            total.add(2).unwrap();
            roots.finish_root(&mut total, path, before);
        }
        for n in indices {
            let before = (total.files, total.bytes);
            total.add(n).unwrap();
            roots.finish_root(&mut total, &format!("src/{n:02}/target"), before);
            let empty = (total.files, total.bytes);
            roots.finish_root(&mut total, &format!("a/{n:02}/target"), empty);
        }
        roots.finish(total)
    };
    let total = collect((0..20).collect());
    assert_eq!(total, collect((0..20).rev().collect()));
    let rows = total.folders.as_ref().unwrap();
    assert_eq!((total.files, total.bytes), (24, 198));
    assert_eq!(json!(rows.caches), json!({".nox":{"files":2,"bytes":4}}));
    assert_eq!(rows.unlisted, 27);
    let paths = &rows.paths;
    assert_eq!(paths.len(), 16);
    assert_eq!(paths["z/build"].bytes, 2);
    assert_eq!(paths["src/00/target"].files, 1);
    assert_eq!(paths["src/14/target"].bytes, 14);
    assert!(!paths.contains_key("src/15/target"));
    assert!(total.consistent(locked().generated_dirs().unwrap()));
}

#[test]
fn a_missing_capture_explains_why_there_are_no_counts() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let row = Report {
        end: End::Unusable,
        omitted: None,
        ..report(0)
    };
    let trial = run.record(&plan, row.clone(), None).unwrap();
    let attempt = document(trial.objects(), trial.attempt());
    let seen = document(trial.objects(), field(&attempt, "evidence_digest"));
    assert_eq!(seen["omitted_reason"], "no_capture");
    assert!(seen.get("omitted").is_none());
    let reopen = |t: &Trial| {
        run.trial(&plan, t.attempt(), None, |id| {
            Some(t.objects().get(id)?.to_vec())
        })
    };
    assert_eq!(
        reopen(&trial).unwrap().report().omitted_reason(),
        Some("no_capture")
    );
    // Missing both fields is only possible under a legacy plan.
    let forged = run
        .record_current(&plan, row, None, false, Protection::All)
        .unwrap();
    assert_eq!(reopen(&forged).err(), Some(Refusal::Mismatch));
}

#[test]
fn counts_belong_to_captures_with_a_policy() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[]);
    let wrong = Some(Refusal::Format("report"));
    let missing = Report {
        omitted: None,
        ..report(0)
    };
    assert_eq!(run.record(&plan, missing, Some(&left)).err(), wrong);
    // Totals must be checked even when there are no folder rows.
    let old = crate::suite::plan::totals_plan();
    let first = Run::new(&old, setup()).unwrap();
    for (files, bytes) in [(0, 1), (1, 1 << 53), (100_001, 0)] {
        let row = Report {
            omitted: Some(Omitted {
                files,
                bytes,
                folders: None,
            }),
            ..report(0)
        };
        assert_eq!(
            first.record(&old, row, Some(&after(&old, 0, &[]))).err(),
            wrong
        );
    }
    let row = Report {
        end: End::Unusable,
        ..report(0)
    };
    assert_eq!(run.record(&plan, row, None).err(), wrong);
    let row = Report {
        omitted: None,
        paused_ms: None,
        ..report(0)
    };
    assert_eq!(
        run.derive(
            &plan,
            row,
            Some(left.files()),
            TrialFormat::Legacy,
            Protection::All
        )
        .err(),
        Some(Refusal::Format("trial"))
    );
    let mut full = Omitted {
        files: 10_001,
        bytes: 9 << 20,
        ..Default::default()
    };
    let mut roots = OutputRoots::default();
    roots.finish_root(&mut full, "target", (0, 0));
    let full = roots.finish(full);
    for omitted in [Omitted::default(), full] {
        let row = Report {
            omitted: Some(omitted.clone()),
            ..report(0)
        };
        let trial = run.record(&plan, row, Some(&left)).unwrap();
        let attempt = document(trial.objects(), trial.attempt());
        let seen = document(trial.objects(), field(&attempt, "evidence_digest"));
        assert_eq!(seen["omitted"], json!(omitted));
        assert!(seen.get("omitted_reason").is_none());
        let again = run
            .trial(&plan, trial.attempt(), trial.capture(), |id| {
                Some(trial.objects().get(id)?.to_vec())
            })
            .unwrap();
        assert_eq!(again.report().omitted, Some(omitted));
        assert_eq!(again.report().omitted_reason(), None);
        assert!(again.edit().unwrap().patch().is_empty());
    }
}

#[test]
fn sparse_output_counters_never_wrap() {
    let mut total = Omitted::default();
    total.add(strict::SAFE - 1).unwrap();
    total.add(1).unwrap();
    assert_eq!(
        total,
        Omitted {
            files: 2,
            bytes: strict::SAFE,
            ..Default::default()
        }
    );
    assert_eq!(total.add(1), Err(Refusal::Limit("omitted")));
    assert_eq!(total.add(u64::MAX), Err(Refusal::Limit("omitted")));
    let mut full = Omitted {
        files: Omitted::MAX_ENTRIES as u64,
        bytes: 0,
        ..Default::default()
    };
    assert_eq!(full.add(0), Err(Refusal::Limit("omitted")));
}

#[test]
fn a_submitted_edit_cannot_reintroduce_generated_output() {
    let mut fixture = Fixture::load();
    fixture.0["project"]["a/dist/source"] = json!("old");
    fixture.0["project"]["tests/target/original"] = json!("protected source");
    let draft = fixture
        .propose(crate::suite::fixture::request(), &mut Parcel)
        .unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    let run = Run::new(&plan, setup()).unwrap();
    for n in 0..plan.schedule().len() {
        for path in [
            "b/dist/file",
            "target/tool",
            "src/pkg/__pycache__/a.pyc",
            "a/node_modules/bin/b",
            "tests/__pycache__/test.pyc",
            "a/dist/__pycache__/injected.pyc",
            "tests/e2e/node_modules/bin/tool",
        ] {
            let left = after(&plan, n, &[(path, Some("planted"))]);
            assert_eq!(
                run.record(&plan, report(n), Some(&left)).err(),
                Some(Refusal::Format("edit"))
            );
        }
        // Files named like a directory, unexpected leftovers and real changes
        // under a tracked dist/ are all part of the submitted edit.
        for value in [None, Some("changed")] {
            let changes = [
                ("a/dist/source", value),
                ("a/dist/new", Some("new")),
                ("build", Some("script")),
                ("build2/left", Some("unknown")),
            ];
            let left = after(&plan, n, &changes);
            let trial = run.record(&plan, report(n), Some(&left)).unwrap();
            let result = trial.result().unwrap().files();
            for (path, text) in changes {
                assert_eq!(result.get(path).map(File::bytes), text.map(str::as_bytes));
            }
        }
        let left = after(&plan, n, &[("tests/target/trick", Some("bad"))]);
        let trial = run.record(&plan, report(n), Some(&left)).unwrap();
        assert_eq!(trial.edit().unwrap().protected(), ["tests/target/trick"]);
        assert!(trial.result().is_none());
    }
}

#[test]
fn every_arm_is_graded_on_the_complete_project() {
    let fixture = Fixture::load();
    let (base, plan) = (fixture.tree().unwrap(), locked());
    let run = Run::new(&plan, setup()).unwrap();
    for (n, place) in plan.schedule().iter().enumerate() {
        // Files that a profile left out do not look deleted.
        let start = after(&plan, n, &[]);
        let trial = run.record(&plan, report(n), Some(&start)).unwrap();
        assert!(trial.edit().unwrap().patch().is_empty());
        assert_eq!(trial.result(), Some(&base), "{place:?}");

        let entries = &plan.draft().suite.entries;
        let mut cases = entries.iter().map(|entry| &entry.case);
        let case = cases.find(|c| *c.task == *place.task_id).unwrap();
        let left = case.reference().apply(&start).unwrap();
        let trial = run.record(&plan, report(n), Some(&left)).unwrap();
        assert_eq!(trial.edit().unwrap().patch(), case.reference());
        assert_eq!(trial.result(), case.reference().apply(&base).ok().as_ref());
    }
}

#[test]
fn an_edit_shows_what_it_touched() {
    let fixture = Fixture::load();
    let (base, plan) = (fixture.tree().unwrap(), locked());
    let run = Run::new(&plan, setup()).unwrap();
    let rates = (RATES, Some("UPTO(5, \"4\")\n"));
    let only = [(RATES, rates.1.map(|text| File::new(false, text.as_bytes())))];
    let only = Patch::between(
        &Tree::default(),
        &Tree::new(only.map(|(p, f)| (p.into(), f.unwrap())).into()).unwrap(),
    );
    let expected = only.apply(&base).unwrap();
    type Row<'a> = (&'a str, &'a [(&'a str, Option<&'a str>)], &'a [&'a str]);
    // Some arm lacks these, so no arm is graded on them.
    let table: [Row; 7] = [
        ("bare", &[("README.md", Some("Mine\n"))], &["README.md"]),
        ("bare", &[("docs/new.md", Some(""))], &["docs/new.md"]),
        ("bare", &[("docs", Some("A file\n"))], &["docs"]),
        ("bare", &[(".agents", Some("A file\n"))], &[".agents"]),
        ("ordinary", &[("README.md", None)], &["README.md"]),
        ("ordinary", &[(".mcp.json", Some("{}"))], &[".mcp.json"]),
        (
            "portable_current",
            &[("AGENTS.md", Some("New\n")), ("docs/pricing.md", None)],
            &["AGENTS.md", "docs/pricing.md"],
        ),
    ];
    for (arm, changes, managed) in table {
        let n = cell(&plan, "heavy", arm);
        let left = after(&plan, n, &[changes, &[rates]].concat());
        let trial = run.record(&plan, report(n), Some(&left)).unwrap();
        let edit = trial.edit().unwrap();
        assert_eq!(edit.managed(), managed);
        assert_eq!(edit.protected(), [""; 0]);
        assert_eq!(edit.patch().paths().count(), changes.len() + 1);
        assert_eq!(trial.result(), Some(&expected), "{managed:?}");
    }

    // An edit of protected files is kept, but nobody can grade it.
    let n = cell(&plan, "heavy", "ordinary");
    for path in ["tests", "tests/hidden.c", "tests/a/b"] {
        let left = after(&plan, n, &[rates, (path, Some(""))]);
        let trial = run.record(&plan, report(n), Some(&left)).unwrap();
        assert_eq!(trial.edit().unwrap().protected(), [path]);
        assert_eq!((trial.result(), trial.marked()), (None, None));
        assert!(trial.capture().is_some());
    }
    // `tests` does not protect a file that only starts like it.
    let left = after(&plan, n, &[("tests.md", Some(""))]);
    let trial = run.record(&plan, report(n), Some(&left)).unwrap();
    assert!(trial.edit().unwrap().protected().is_empty() && trial.result().is_some());

    // The same goes for anything that only the grader knows, in every case.
    let marker = fixture.clone().case("settled", "oracle")["canary"].clone();
    let marker = marker.as_str().unwrap();
    let copied = format!("{marker}.txt");
    for (path, text) in [("a.txt", marker), (&*copied, "")] {
        let left = after(&plan, n, &[(path, Some(text))]);
        let trial = run.record(&plan, report(n), Some(&left)).unwrap();
        assert_eq!((trial.marked(), trial.result()), (Some(path), None));
    }
    let answer = Report {
        answer: Some(format!("I found {marker}")),
        ..report(n)
    };
    let left = after(&plan, n, &[]);
    let trial = run.record(&plan, answer, Some(&left)).unwrap();
    assert_eq!((trial.marked(), trial.result()), (Some("answer"), None));
}

#[test]
fn files_that_do_not_fit_into_the_project_are_no_edit() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    // Alone they fit, but not next to the documentation that this arm lacks.
    let large = File::new(false, &vec![0; crate::suite::MAX_FILE]);
    let files = (0..6).map(|n| (format!("f{n}"), large.clone()));
    let left = Tree::new(files.collect()).unwrap();
    let n = cell(&plan, "heavy", "bare");
    let refused = Tree::size_limit(6, (96 << 20) + 1).map(Refusal::Limit);
    assert!(refused.is_some());
    assert_eq!(plan.judge(n, &left).err(), refused);
    assert_eq!(run.record(&plan, report(n), Some(&left)).err(), refused);
}

#[test]
fn the_setup_bounds_every_trials_requests() {
    let plan = locked();
    let left = after(&plan, 0, &[]);
    let mut config = setup();
    let quota = Quota {
        requests: 1,
        units: 2,
        units_per_request: 2,
    };
    for bad in [
        Quota {
            requests: 0,
            ..quota
        },
        Quota {
            requests: MAX_OPERATIONS as u64 + 1,
            ..quota
        },
        Quota {
            units: 1 << 53,
            ..quota
        },
        Quota {
            units_per_request: 0,
            ..quota
        },
        Quota {
            units_per_request: 3,
            ..quota
        },
    ] {
        config.limits.inference = Some(bad);
        assert_eq!(
            Run::new(&plan, config.clone()).err(),
            Some(Refusal::Config("limits"))
        );
    }
    for allowance in [None, Some(quota)] {
        config.limits.inference = allowance;
        let run = Run::new(&plan, config.clone()).unwrap();
        for n in 0..=2 {
            let mut row = report(0);
            row.operations = vec![row.operations[0].clone(); n];
            let expected = n <= usize::from(allowance.is_some());
            assert_eq!(run.record(&plan, row, Some(&left)).is_ok(), expected);
        }
    }
}

#[test]
fn a_report_has_to_be_consistent() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[]);
    let refused = |report: Report, left: Option<&Tree>| run.record(&plan, report, left).err();
    let wrong = Some(Refusal::Format("report"));
    assert_eq!(refused(report(0), Some(&left)), None);
    assert_eq!(refused(report(0), None), wrong);
    let silent = Report {
        answer: None,
        ..report(0)
    };
    assert_eq!(refused(silent, Some(&left)), wrong);
    // JSON readers keep whole numbers up to here.
    for (kills, expected) in [((1 << 53) - 1, None), (1 << 53, wrong.clone())] {
        let many = Report {
            oom_kills: Some(kills),
            ..report(0)
        };
        assert_eq!(refused(many, Some(&left)), expected);
    }
    for wrong in [0, 1 << 53] {
        let mut setup = setup();
        setup.limits.tasks = wrong;
        let limits = Refusal::Config("limits");
        assert_eq!(Run::new(&plan, setup).err(), Some(limits));
    }
    let id = "a".repeat(64);
    for (requests, code, expected) in [
        (MAX_OPERATIONS, 255, None),
        (MAX_OPERATIONS + 1, 0, wrong.clone()),
        (0, 256, wrong.clone()),
    ] {
        let extreme = Report {
            operations: vec![id.clone().try_into().unwrap(); requests],
            exit_code: Some(code),
            ..report(0)
        };
        assert_eq!(refused(extreme, Some(&left)), expected);
    }
    let missing = refused(report(plan.schedule().len()), Some(&left));
    assert_eq!(missing, Some(Refusal::Format("cell")));
}

/// Every end needs its own evidence, and nothing may contradict it.
#[test]
fn an_end_has_to_fit_what_was_seen() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[]);
    let limit = 1000 * plan.timeout_seconds();
    let silent = Report {
        answer: None,
        ..report(0)
    };
    // A successor only has the journal.
    let lost = Report {
        duration_ms: None,
        paused_ms: None,
        oom_kills: None,
        refused_processes: None,
        proof: Proof::Absent,
        ..silent.clone()
    };
    let with = |change: &dyn Fn(&mut Report), report: &Report| {
        let mut report = report.clone();
        change(&mut report);
        report
    };
    let own = with(&|r| r.exit_code = Some(1), &silent);
    let killed = with(&|r| r.oom_kills = Some(1), &silent);
    let late = with(&|r| r.duration_ms = Some(limit), &silent);
    let idle = with(&|r| r.operations.clear(), &lost);
    let ends = [
        (End::Unusable, "failed", &report(0)),
        (End::Exited, "failed", &own),
        (End::OutOfMemory, "uncertain", &killed),
        (End::Protocol, "failed", &silent),
        (End::Refused, "failed", &silent),
        (End::Timeout, "failed", &late),
        (End::Unsettled, "uncertain", &silent),
        (End::Interrupted, "uncertain", &lost),
        (End::Interrupted, "uncertain", &report(0)),
        (End::Cancelled, "cancelled", &silent),
        (End::NotStarted, "cancelled", &idle),
    ];
    let wrong = Some(Refusal::Format("report"));
    let record = |end, report: &Report| {
        let row = Report {
            end,
            omitted: None,
            ..report.clone()
        };
        run.record(&plan, row, None)
    };
    for (end, phase, report) in ends {
        let trial = record(end, report).unwrap();
        assert_eq!(document(trial.objects(), trial.attempt())["phase"], phase);
        assert!(trial.capture().is_none() && trial.result().is_none());
        let edited = trial.report().clone();
        assert_eq!(run.record(&plan, edited, Some(&left)).err(), wrong);
    }

    type Change<'a> = &'a dyn Fn(&mut Report);
    let answer: Change = &|r| r.answer = Some("done".into());
    let unseen: Change = &|r| r.duration_ms = None;
    let changes: [(End, &Report, &[Change]); 11] = [
        (
            End::Unusable,
            &report(0),
            &[
                &|r| r.answer = None,
                &|r| r.duration_ms = Some(limit),
                unseen,
            ],
        ),
        (
            End::Exited,
            &own,
            &[
                &|r| r.exit_code = None,
                &|r| r.exit_code = Some(126),
                &|r| r.exit_code = Some(127),
                &|r| r.exit_code = Some(129),
                &|r| r.exit_code = Some(192),
                &|r| r.oom_kills = Some(1),
                &|r| r.oom_kills = None,
                answer,
                unseen,
            ],
        ),
        (
            End::OutOfMemory,
            &killed,
            &[&|r| r.oom_kills = Some(0), &|r| r.oom_kills = None, answer],
        ),
        (End::Protocol, &silent, &[answer, unseen]),
        (End::Refused, &silent, &[answer, unseen]),
        (
            End::Timeout,
            &late,
            &[
                &|r| r.duration_ms = Some(limit - 1),
                &|r| r.duration_ms = Some(1 << 53),
                &|r| r.exit_code = Some(127),
                &|r| r.exit_code = Some(129),
                &|r| r.oom_kills = Some(1),
                &|r| r.oom_kills = None,
                answer,
                unseen,
            ],
        ),
        (
            End::Unsettled,
            &silent,
            &[&|r| r.operations.clear(), answer, unseen],
        ),
        (
            End::Interrupted,
            &lost,
            &[
                answer,
                &|r| r.exit_code = Some(0),
                &|r| r.oom_kills = Some(0),
                // Whoever talked to the worker has stopped it as well.
                &|r| r.duration_ms = Some(1),
            ],
        ),
        (
            End::Cancelled,
            &silent,
            &[answer, unseen, &|r| r.proof = Proof::Restarted],
        ),
        (
            End::NotStarted,
            &idle,
            &[answer, &|r| r.operations = report(0).operations],
        ),
        (End::NotStarted, &silent, &[&|_| ()]),
    ];
    for (n, (end, report, changes)) in changes.into_iter().enumerate() {
        for (m, change) in changes.iter().enumerate() {
            let refused = record(end, &with(*change, report)).err();
            assert_eq!(refused, wrong, "{n} {m}");
        }
    }
    // It gave up while the coordinator was busy with its last request.
    let gone = with(&|r| r.exit_code = Some(1), &late);
    assert!(record(End::Timeout, &gone).is_ok());
    let slow = with(&|r| r.duration_ms = Some(limit), &report(0));
    assert_eq!(run.record(&plan, slow, Some(&left)).err(), wrong);
}

#[test]
fn pauses_are_part_of_the_measured_duration() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[]);
    for paused_ms in [None, Some(0), Some(7), Some(12), Some(13)] {
        let row = Report {
            paused_ms,
            ..report(0)
        };
        let trial = run.record(&plan, row, Some(&left));
        if matches!(paused_ms, None | Some(13)) {
            assert_eq!(trial.err(), Some(Refusal::Format("report")));
            continue;
        }
        let trial = trial.unwrap();
        let attempt = document(trial.objects(), trial.attempt());
        let seen = document(trial.objects(), field(&attempt, "evidence_digest"));
        assert_eq!(attempt["usage"]["duration_ms"]["value"], 12);
        assert_eq!(seen["format"], "trial-2");
        assert_eq!(seen["duration_ms"], 12);
        assert_eq!(seen["paused_ms"], json!(paused_ms));
        assert_eq!(seen.get("pause_reason"), Some(&Value::Null));
        let again = run
            .trial(&plan, trial.attempt(), trial.capture(), |id| {
                Some(trial.objects().get(id)?.to_vec())
            })
            .unwrap();
        assert_eq!(again.report(), trial.report());
    }
    let mut lost = Report {
        end: End::Interrupted,
        omitted: None,
        answer: None,
        duration_ms: None,
        paused_ms: None,
        oom_kills: None,
        refused_processes: None,
        ..report(0)
    };
    let trial = run.record(&plan, lost.clone(), None).unwrap();
    let attempt = document(trial.objects(), trial.attempt());
    let seen = document(trial.objects(), field(&attempt, "evidence_digest"));
    assert_eq!(seen.get("paused_ms"), Some(&Value::Null));
    assert_eq!(seen["pause_reason"], "coordinator_lost");
    lost.paused_ms = Some(0);
    assert_eq!(
        run.record(&plan, lost, None).err(),
        Some(Refusal::Format("report"))
    );
}

#[test]
fn original_trials_reopen_without_inventing_a_pause_measurement() {
    let plan = crate::suite::plan::legacy_plan();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[]);
    let old = Report {
        paused_ms: None,
        omitted: None,
        ..report(0)
    };
    let trial = run
        .derive(
            &plan,
            old.clone(),
            Some(left.files()),
            TrialFormat::Legacy,
            Protection::All,
        )
        .unwrap();
    let attempt = document(trial.objects(), trial.attempt());
    let seen = document(trial.objects(), field(&attempt, "evidence_digest"));
    assert_eq!(seen["format"], "trial-1");
    assert!(seen.get("paused_ms").is_none() && seen.get("pause_reason").is_none());
    let again = run
        .trial(&plan, trial.attempt(), trial.capture(), |id| {
            Some(trial.objects().get(id)?.to_vec())
        })
        .unwrap();
    assert!(again.objects() == trial.objects());
    assert_eq!(again.report(), &old);
    assert_eq!(again.report().pause_reason(), Some("not_recorded"));
    assert_eq!(again.result(), trial.result());
}

#[test]
fn a_trial_reopens_from_its_digests_alone() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let record = |n, text| {
        let left = after(&plan, n, &[(RATES, Some(text)), ("src/new.def", Some("x"))]);
        run.record(&plan, report(n), Some(&left)).unwrap()
    };
    let (trial, other) = (record(0, "UPTO(1, \"1\")\n"), record(1, "UPTO(2, \"2\")\n"));
    let same = record(0, "UPTO(2, \"2\")\n");
    let all = [&trial, &other, &same].map(Trial::objects).into_iter();
    let all = all.fold(run.objects().clone(), Objects::with);
    let get = |id: &str| all.get(id).map(<[u8]>::to_vec);

    let again = Run::reopen(&plan, run.digest(), get).unwrap();
    assert_eq!((again.digest(), again.setup()), (run.digest(), run.setup()));
    for (id, _) in run.objects().iter() {
        let missing = Run::reopen(&plan, run.digest(), |other| {
            get(other).filter(|_| other != id)
        });
        assert_eq!(missing.err(), Some(Refusal::Blob(id.into())));
    }
    let reopen = |run: &Run, attempt, capture| run.trial(&plan, attempt, capture, get);
    let again = reopen(&again, trial.attempt(), trial.capture()).unwrap();
    assert!(again.objects() == trial.objects());
    assert_eq!(again.edit(), trial.edit());
    assert_eq!(again.report(), trial.report());
    for (id, _) in trial.objects().iter() {
        let missing = run.trial(&plan, trial.attempt(), trial.capture(), |other| {
            get(other).filter(|_| other != id)
        });
        assert_eq!(missing.err(), Some(Refusal::Blob(id.into())));
    }

    // A capture counts for its own attempt, run and plan only.
    let mismatch = Some(Refusal::Mismatch);
    for capture in [other.capture(), same.capture(), None] {
        assert_eq!(reopen(&run, trial.attempt(), capture).err(), mismatch);
    }
    let mut later = setup();
    later.stamp.created_ms += 1;
    let later = Run::new(&plan, later).unwrap();
    let foreign = reopen(&later, trial.attempt(), trial.capture());
    assert_eq!(foreign.err(), mismatch);
    let mut two = crate::suite::fixture::request();
    two.seed += 1;
    let two = Fixture::load().propose(two, &mut Parcel).unwrap();
    let digest = two.digest().to_owned();
    let two = two.lock(&digest).unwrap();
    let foreign = Run::reopen(&two, run.digest(), get);
    assert_eq!(foreign.err(), mismatch);
    // A run cannot change its plan either, even if both have this place.
    let left = after(&two, 0, &[]);
    let foreign = run.record(&two, report(0), Some(&left));
    assert_eq!(foreign.err(), mismatch);
}

/// Someone who can write to the store changes a conclusion and every digest
/// that leads to it. Deriving it again gives other records.
#[test]
fn a_forged_conclusion_is_noticed() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let left = after(&plan, 0, &[("tests/a", Some(""))]);
    let trial = run.record(&plan, report(0), Some(&left)).unwrap();
    assert_eq!(trial.result(), None);
    let forge = |change: &dyn Fn(&mut Value)| {
        let mut objects = trial.objects().clone().with(run.objects());
        let mut attempt = document(&objects, trial.attempt());
        let mut capture = document(&objects, trial.capture().unwrap());
        let mut evidence = document(&objects, field(&attempt, "evidence_digest"));
        change(&mut evidence);
        let evidence = objects.keep(&evidence);
        attempt["evidence_digest"] = json!(evidence);
        capture["cleanup_digest"] = json!(evidence);
        let [attempt, capture] = [&attempt, &capture].map(|record| objects.keep(record));
        let get = |id: &str| objects.get(id).map(<[u8]>::to_vec);
        run.trial(&plan, &attempt, Some(&capture), get).err()
    };
    assert_eq!(forge(&|_| ()), None);
    type Change<'a> = &'a dyn Fn(&mut Value);
    let changes: &[(Change, Refusal)] = &[
        (&|d| d["protected"] = json!([]), Refusal::Mismatch),
        (&|d| d["managed"] = json!(["a"]), Refusal::Mismatch),
        (&|d| d["managed"] = json!(["tests/a"]), Refusal::Mismatch),
        (&|d| d["marked"] = json!("answer"), Refusal::Mismatch),
        (&|d| d["end"] = json!("timeout"), Refusal::Format("report")),
        (
            &|d| d["edit_digest"] = json!(null),
            Refusal::Format("report"),
        ),
        (
            &|d| d["format"] = json!("trial-3"),
            Refusal::Format("trial"),
        ),
        (
            &|d| d["format"] = json!("trial-1"),
            Refusal::Format("trial"),
        ),
        (
            &|d| {
                d["omitted"].as_object_mut().unwrap().remove("folders");
            },
            Refusal::Format("report"),
        ),
        (&|d| d["paused_ms"] = json!(13), Refusal::Format("report")),
        (
            &|d| d["omitted_reason"] = json!("legacy_plan"),
            Refusal::Mismatch,
        ),
        (
            &|d| {
                d.as_object_mut().unwrap().remove("omitted");
            },
            Refusal::Format("report"),
        ),
        (
            &|d| d["omitted"]["bytes"] = json!(1),
            Refusal::Format("report"),
        ),
        (&|d| d["paused_ms"] = json!(null), Refusal::Format("report")),
        (
            &|d| d["pause_reason"] = json!("not_applicable"),
            Refusal::Mismatch,
        ),
        (
            &|d| {
                d.as_object_mut().unwrap().remove("pause_reason");
            },
            Refusal::Format("trial"),
        ),
        (&|d| d["extra"] = json!(1), Refusal::Format("trial")),
    ];
    for (n, (change, refusal)) in changes.iter().enumerate() {
        assert_eq!(forge(*change), Some(refusal.clone()), "{n}");
    }

    // Without a capture, only the attempt itself can show it.
    let late = Report {
        end: End::Timeout,
        omitted: None,
        duration_ms: Some(1000 * plan.timeout_seconds()),
        answer: None,
        ..report(0)
    };
    let trial = run.record(&plan, late, None).unwrap();
    let mut objects = trial.objects().clone().with(run.objects());
    let mut attempt = document(&objects, trial.attempt());
    attempt["phase"] = json!("cancelled");
    let attempt = objects.keep(&attempt);
    let get = |id: &str| objects.get(id).map(<[u8]>::to_vec);
    let reopen = |attempt| run.trial(&plan, attempt, None, get).err();
    assert_eq!(reopen(trial.attempt()), None);
    assert_eq!(reopen(&attempt), Some(Refusal::Mismatch));
}

#[test]
fn source_links_must_belong_to_the_arm_and_managed_links_are_evidence() {
    let mut fixture = Fixture::load();
    fixture.0["links"] = json!({"rates":"src/rates.def", "CLAUDE.md":"AGENTS.md"});
    fixture.component("project_rules")["paths"] = json!(["AGENTS.md", "CLAUDE.md"]);
    let draft = fixture
        .propose(crate::suite::fixture::request(), &mut Parcel)
        .unwrap();
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let run = Run::new(&plan, setup()).unwrap();
    for arm in ["bare", "ordinary", "portable_current"] {
        let n = cell(&plan, "heavy", arm);
        let start = &plan.start(arm).unwrap().source;
        let record = |files| run.record(&plan, report(n), Some(&Tree::new(files).unwrap()));
        let mut files = start.files().clone();
        let same = record(files.clone()).unwrap();
        assert!(same.edit().unwrap().patch().is_empty());
        assert_eq!(same.result(), Some(&fixture.tree().unwrap()));

        let target = "./src/parcel.c";
        files.insert("rates".into(), File::link(target));
        let trial = record(files.clone()).unwrap();
        let objects = trial.objects();
        let capture = document(objects, trial.capture().unwrap());
        let edit = document(objects, field(&capture, "patch_digest"));
        let digest = crate::suite::hash(target.as_bytes());
        assert_eq!(
            edit,
            json!({"format":"edit-2","files":{"rates":format!("link {digest}")}})
        );
        assert_eq!(objects.get(&digest), Some(target.as_bytes()));
        let reopened = run
            .trial(&plan, trial.attempt(), trial.capture(), |id| {
                objects.get(id).map(<[u8]>::to_vec)
            })
            .unwrap();
        assert_eq!(
            reopened.result().unwrap().files()["rates"].target(),
            Some(target)
        );
        assert_eq!(reopened.edit(), trial.edit());
        assert_eq!(
            run.trial(&plan, trial.attempt(), trial.capture(), |id| {
                if id == digest {
                    Some(b"src/parcel.c".to_vec())
                } else {
                    objects.get(id).map(<[u8]>::to_vec)
                }
            })
            .err(),
            Some(Refusal::Blob(digest))
        );

        files.remove("rates");
        let gone = record(files.clone()).unwrap();
        assert!(!gone.result().unwrap().files().contains_key("rates"));
        files.insert("rates".into(), File::new(false, target.as_bytes()));
        for trial in [gone, record(files).unwrap()] {
            let capture = document(trial.objects(), trial.capture().unwrap());
            assert_eq!(
                document(trial.objects(), field(&capture, "patch_digest"))["format"],
                "edit-1"
            );
            assert!(!trial.result().unwrap().is_link("rates"));
        }

        for (path, target) in [
            ("unexpected", target),
            ("src/rates.def", "parcel.c"),
            ("CLAUDE.md", target),
        ] {
            let mut files = start.files().clone();
            files.insert(path.into(), File::link(target));
            if path == "CLAUDE.md" {
                let trial = record(files).unwrap();
                assert_eq!(trial.edit().unwrap().managed(), ["CLAUDE.md"]);
                assert_eq!(trial.result(), Some(&fixture.tree().unwrap()));
            } else {
                assert!(matches!(record(files), Err(Refusal::Link(..))));
            }
        }
        // Even if an arm restores a missing instruction itself, the graded
        // version of that file would be different.
        let mut files = start.files().clone();
        files.insert("AGENTS.md".into(), File::new(false, b"new rules"));
        files.insert("rates".into(), File::link("AGENTS.md"));
        let missing = Some(Refusal::Link(
            "rates".into(),
            "A source link is missing its target.",
        ));
        assert_eq!(record(files.clone()).err(), missing);
        // A missing destination cannot become valid through restoration.
        files.remove("AGENTS.md");
        let stopped = |files: &_| run.record_files(&plan, report(n), Some(files));
        assert_eq!(stopped(&files).err(), missing);
        files.insert("rates".into(), File::link("private-missing-target"));
        assert_eq!(stopped(&files).err(), missing);

        let mut files = start.files().clone();
        // The same text is evidence on a managed path, never a source link.
        for target in [
            "missing",
            "/outside",
            "../outside",
            "CLAUDE.md",
            "src",
            "rates/.",
            &("./".repeat(1024) + "src/parcel.c"),
            &"x".repeat(4095),
        ] {
            files.insert("CLAUDE.md".into(), File::link(target));
            let trial = stopped(&files).unwrap();
            let reopened = run
                .trial(&plan, trial.attempt(), trial.capture(), |id| {
                    trial.objects().get(id).map(<[u8]>::to_vec)
                })
                .unwrap();
            assert_eq!(reopened.result(), Some(&fixture.tree().unwrap()));
            assert_eq!(reopened.edit(), trial.edit());
            let mut rows = reopened.edit().unwrap().patch().files();
            assert_eq!(rows.next(), Some(("CLAUDE.md", Some(&File::link(target)))));
            assert_eq!(rows.next(), None);
            assert!(reopened.report().detail.is_none());
            assert!(Tree::new(files.clone()).is_err());

            let mut source = start.files().clone();
            source.insert("rates".into(), File::link(target));
            assert!(matches!(stopped(&source), Err(Refusal::Link(..))));
        }
        // Name, conflict and recording limits still apply to evidence.
        files.insert("CLAUDE.md".into(), File::link(&"x".repeat(4096)));
        assert!(matches!(stopped(&files), Err(Refusal::Link(..))));
        files.insert("CLAUDE.md".into(), File::link("anything"));
        for path in ["CLAUDE.md/child", "docs/../rules"] {
            files.insert(path.into(), File::new(false, b"text"));
            assert_eq!(stopped(&files).err(), Some(Refusal::Path(path.into())));
            files.remove(path);
        }
    }
}

#[test]
fn replay_keeps_the_original_decision_on_protected_context() {
    use crate::suite::{Grade, Grader, Stamp};
    let mut fixture = Fixture::load();
    fixture.case("heavy", "oracle")["protected"] = json!(["AGENTS.md", "docs/", "tests/"]);
    let draft = fixture
        .propose(crate::suite::fixture::request(), &mut Parcel)
        .unwrap();
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let run = Run::new(&plan, setup()).unwrap();
    let n = cell(&plan, "heavy", "portable_current");
    let left = after(&plan, n, &[("AGENTS.md", None), ("docs/pricing.md", None)]);
    let old = run
        .record_current(&plan, report(n), Some(left.files()), true, Protection::All)
        .unwrap();
    let new = run.record(&plan, report(n), Some(&left)).unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut driver = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp, &mut driver).unwrap();
    for (trial, protected) in [(&old, true), (&new, false)] {
        let reopened = run
            .trial(&plan, trial.attempt(), trial.capture(), |key| {
                Some(trial.objects().get(key)?.to_vec())
            })
            .unwrap();
        let edit = reopened.edit().unwrap();
        assert_eq!(edit.managed(), ["AGENTS.md", "docs/pricing.md"]);
        assert_eq!(
            edit.protected(),
            if protected { edit.managed() } else { &[] }
        );
        assert_eq!(reopened.result().is_none(), protected);
        let grade = grader.grade(trial).unwrap().unwrap();
        let again = Grade::reopen(&plan, &run, &reopened, grade.digest(), |key| {
            Some(grade.objects().get(key)?.to_vec())
        })
        .unwrap();
        assert_eq!(
            again.record()["outcome"]["reason"] == "uncertain",
            protected
        );
    }
}

#[test]
fn managed_edits_leave_the_same_result_in_every_arm() {
    let mut seed = 0x001e_af52_u32;
    let mut pick = |count: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as usize % count
    };
    let text = || Some(File::new(false, b"new"));
    let link = |target| Some(File::link(target));
    let managed = [
        ("AGENTS.md", None),
        ("AGENTS.md", link("CLAUDE.md")),
        ("CLAUDE.md", link("AGENTS.md")),
        ("AGENTS.md/child", text()),
        ("CLAUDE.md", link("/outside")),
        ("README.md", link("docs")),
        ("docs", text()),
        ("docs", link("README.md")),
        ("docs/pricing.md", link("../README.md")),
        ("docs/pricing.md", text()),
        (".agents/skills/rates/private/note", text()),
        (".agents/skills/rates", text()),
    ];
    let source = [
        (RATES, text()),
        (RATES, None),
        ("rates", text()),
        ("rates", link("AGENTS.md")),
        ("rates", link("docs/pricing.md")),
        ("rates", link("src/parcel.c")),
        ("rates", link("price")),
        ("new", link("missing")),
        ("docs/api.md", text()),
        ("tests/hidden.c", text()),
    ];
    // Replace a file or a whole directory, just as a worker could on disk.
    let apply = |files: &mut BTreeMap<String, File>, (path, file): &(&str, Option<File>)| {
        files.retain(|name, _| !collides(name, path));
        if let Some(file) = file {
            files.insert((*path).into(), file.clone());
        }
    };
    for linked in [false, true] {
        let mut fixture = Fixture::load();
        fixture.component("pricing_docs")["paths"] = json!(["docs/pricing.md"]);
        // Protect a managed file, a parent folder, and a folder inside
        // a managed directory. Ordinary siblings remain protected.
        fixture.case("heavy", "oracle")["protected"] = json!([
            "AGENTS.md",
            "docs/",
            ".agents/skills/rates/private/",
            "tests/"
        ]);
        fixture.component("project_rules")["paths"] = json!(["AGENTS.md", "CLAUDE.md"]);
        if linked {
            fixture.0["links"] = json!({"CLAUDE.md":"AGENTS.md", "price":"rates", "rates":RATES});
        } else {
            fixture.0["project"]["CLAUDE.md"] = json!("rules");
        }
        let draft = fixture
            .propose(crate::suite::fixture::request(), &mut Parcel)
            .unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let arms = ["bare", "ordinary", "portable_current"].map(|arm| {
            (
                cell(&plan, "heavy", arm),
                plan.start(arm).unwrap().source.files(),
            )
        });
        // Compare both the full tree and the decision to withhold it.
        let judge = |n, files: &_| {
            plan.judge_files(n, files, Protection::Unmanaged)
                .map(|edit| (edit.result, edit.protected))
        };
        let unchanged = judge(arms[0].0, arms[0].1).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let marker = fixture.case("heavy", "oracle")["canary"].as_str().unwrap();
        for (n, _) in arms {
            let changes = [
                ("AGENTS.md", Some("changed")),
                ("docs/api.md", Some("changed")),
            ];
            let left = after(&plan, n, &changes);
            let edit = plan.judge(n, &left).unwrap();
            assert_eq!(edit.managed(), ["AGENTS.md"]);
            assert_eq!(edit.protected(), ["docs/api.md"]);
            assert!(
                run.record(&plan, report(n), Some(&left))
                    .unwrap()
                    .result()
                    .is_none()
            );
            let left = after(&plan, n, &[("AGENTS.md", Some(marker))]);
            let trial = run.record(&plan, report(n), Some(&left)).unwrap();
            assert_eq!((trial.marked(), trial.result()), (Some("AGENTS.md"), None));
        }
        for _ in 0..512 {
            let edits = (0..=pick(3))
                .map(|_| &managed[pick(managed.len())])
                .collect::<Vec<_>>();
            let mixed = &source[pick(source.len())];
            let mut ordinary = arms[0].1.clone();
            apply(&mut ordinary, mixed);
            let expected = judge(arms[0].0, &ordinary);
            for (n, start) in arms {
                let mut left = start.clone();
                for change in &edits {
                    apply(&mut left, change);
                }
                assert_eq!(judge(n, &left).as_ref(), Ok(&unchanged), "{n} {edits:?}");
                apply(&mut left, mixed);
                assert_eq!(judge(n, &left), expected, "{n} {edits:?} {mixed:?}");
            }
        }
    }
}

#[test]
fn edit_revisions_distinguish_link_text_from_regular_bytes() {
    for (format, mode, bytes) in [
        ("edit-1", "link", b"target".as_slice()),
        ("edit-2", "0", b"target"),
        ("edit-3", "link", b"target"),
        ("edit-1", "other", b"target"),
        ("edit-2", "link", b"\xff"),
    ] {
        let rows = BTreeMap::from([(
            "alias".into(),
            Some(format!("{mode} {}", crate::suite::hash(bytes))),
        )]);
        assert!(matches!(
            Patch::load(format, &rows, &mut |_| Ok(bytes.to_vec())),
            Err(Refusal::Format(_))
        ));
    }
}

mod subscriptions {
    use super::*;
    use crate::suite::{Grade, Grader, Locked, fixture::subscription_plan};

    fn setup_for_plan() -> Setup {
        let mut settings = setup();
        settings.limits.inference = Some(Quota::calls(3));
        settings
    }
    fn attempted() -> (Report, ProviderReport) {
        let mut r = report(0);
        r.end = End::Interrupted;
        r.answer = None;
        r.omitted = None;
        r.refused_processes = Some(0);
        let id = r.operations[0].clone();
        let provider = ProviderReport {
            window_digest: "d".repeat(64).try_into().unwrap(),
            retry_of: None,
            gap_ms: Measure::unknown(Missing::NotApplicable),
            allowance_wait_ms: Measure::known(0),
            provider_limit: Some(ProviderLimit::Rate),
            observed: ObservedControls::default(),
            calls: vec![ProviderCall::unreported(
                id,
                CallOutcome::Refused,
                Measure::known(0),
            )],
        };
        (r, provider)
    }
    #[test]
    fn subscription_setup_matches_the_locked_program_and_calls() {
        let plan = subscription_plan();
        let mut settings = setup_for_plan();
        let run = Run::new(&plan, settings.clone()).unwrap();
        assert_eq!(
            document(run.objects(), run.digest())["format"],
            "run-setup-3"
        );
        let stored = |id: &str| Some(run.objects().get(id)?.to_vec());
        Run::reopen(&plan, run.digest(), stored).unwrap();
        settings.worker_digest = "a".repeat(64).try_into().unwrap();
        assert!(Run::new(&plan, settings).is_err());
        for quota in [None, Some(Quota::calls(4)), Some(Quota::calls(2))] {
            let mut settings = setup_for_plan();
            settings.limits.inference = quota;
            assert!(Run::new(&plan, settings).is_err());
        }
        let (row, provider) = attempted();
        assert!(run.record(&plan, row.clone(), None).is_err());
        let old = locked();
        let original = Run::new(&old, setup()).unwrap();
        assert!(
            original
                .record_subscription(&old, row, None, provider)
                .is_err()
        );
    }

    fn earlier_plan() -> Locked {
        let request = crate::suite::fixture::subscription_request();
        crate::suite::fixture::earlier_subscription_plan(request)
    }

    #[test]
    fn only_an_observed_limit_can_end_a_trial_for_a_repeat() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        for (end, limit, wait, status, reason) in [
            (
                End::Interrupted,
                Some(ProviderLimit::Rate),
                0,
                "invalid",
                "infra",
            ),
            (
                End::Interrupted,
                Some(ProviderLimit::Allowance),
                0,
                "invalid",
                "infra",
            ),
            (End::Interrupted, None, 0, "invalid", "uncertain"),
            (End::Timeout, None, 0, "fail", "task_timeout"),
            // It got this time back, up to ten minutes.
            (End::Timeout, None, 1, "fail", "task_timeout"),
            (End::Timeout, None, 600_000, "fail", "task_timeout"),
            (End::Timeout, None, 600_001, "invalid", "infra"),
            (End::Refused, None, 1, "fail", "abandoned"),
            (End::Refused, None, 600_001, "fail", "abandoned"),
        ] {
            let (mut row, mut provider) = attempted();
            // Nobody knows what the last call used. The model was still too slow.
            if end == End::Timeout {
                let (id, lost) = (
                    row.operations[0].clone(),
                    Measure::unknown(Missing::Missing),
                );
                provider.calls = vec![ProviderCall::unreported(id, CallOutcome::Uncertain, lost)];
            }
            row.end = end;
            row.duration_ms = Some(plan.timeout_seconds() * 1000 + wait.min(600_000));
            provider.provider_limit = limit;
            provider.allowance_wait_ms = Measure::known(wait);
            let trial = run
                .record_subscription(&plan, row, None, provider.clone())
                .unwrap();
            let read = run
                .trial(&plan, trial.attempt(), None, |id| {
                    Some(trial.objects().get(id)?.to_vec())
                })
                .unwrap();
            assert_eq!(read.provider(), Some(&provider));
            let grade = grader.grade(&read).unwrap().unwrap();
            let outcome = &grade.record()["outcome"];
            assert_eq!(outcome["reason"], reason);
            assert_eq!(outcome["status"], status);
            assert_eq!(outcome["strict_pass"].is_null(), status == "invalid");
        }
    }

    #[test]
    fn a_wait_moves_the_deadline_only_if_the_plan_says_so() {
        let (new, old) = (subscription_plan(), earlier_plan());
        assert_eq!(new.timeout_seconds(), old.timeout_seconds());
        assert_eq!(new.longest_seconds(), new.timeout_seconds() + 600);
        assert_eq!(old.longest_seconds(), old.timeout_seconds());
        let given = 1000 * new.timeout_seconds();
        let left = after(&new, 0, &[(RATES, Some("UPTO(5, \"4\")\n"))]);
        for (plan, waited, moved) in [
            (&new, 0, 0),
            (&new, 1, 1),
            (&new, 600_000, 600_000),
            (&new, 600_001, 600_000),
            (&old, 0, 0),
            (&old, 1, 0),
            (&old, 600_001, 0),
        ] {
            let run = Run::new(plan, setup_for_plan()).unwrap();
            let record = |end, ms| {
                let (mut row, mut provider) = attempted();
                (row.end, row.duration_ms) = (end, Some(ms));
                provider.provider_limit = None;
                provider.calls[0].outcome = CallOutcome::Accepted;
                provider.allowance_wait_ms = Measure::known(waited);
                let collected = end == End::Collected;
                row.answer = collected.then(|| "done".into());
                row.omitted = collected.then(Omitted::default);
                let files = collected.then(|| left.files());
                run.record_subscription(plan, row, files, provider).is_ok()
            };
            // In plans of earlier versions, any wait excuses a timeout.
            assert_eq!(plan.excuses(waited), waited > moved, "{waited}");
            let deadline = given + moved;
            // Nobody is too slow before it, and no answer counts after it.
            assert!(!record(End::Timeout, deadline - 1), "{waited}");
            assert!(record(End::Timeout, deadline), "{waited}");
            assert!(record(End::Collected, deadline - 1), "{waited}");
            assert!(!record(End::Collected, deadline), "{waited}");
        }
    }

    #[test]
    fn a_collected_repeat_keeps_observed_controls_and_grades_only_source() {
        let mut fixture = Fixture::load();
        fixture.0["cases"].as_array_mut().unwrap().truncate(1);
        fixture.case("heavy", "oracle")["protected"] = json!(["AGENTS.md", "tests/"]);
        let draft = fixture
            .propose(crate::suite::fixture::subscription_request(), &mut Parcel)
            .unwrap();
        let digest = draft.digest().to_owned();
        let plan = draft.lock(&digest).unwrap();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        let (first, mut provider) = attempted();
        let limited = run
            .record_subscription(&plan, first.clone(), None, provider.clone())
            .unwrap();
        let original = grader.grade(&limited).unwrap().unwrap();

        let mut repeat = report(0);
        repeat.attempt = "1".repeat(32).try_into().unwrap();
        repeat.operations = vec!["b".repeat(64).try_into().unwrap()];
        provider.calls = vec![ProviderCall::unreported(
            repeat.operations[0].clone(),
            CallOutcome::Accepted,
            Measure::known(1),
        )];
        provider.retry_of = Some(first.attempt);
        provider.gap_ms = Measure::known(10);
        provider.provider_limit = None;
        provider.observed = ObservedControls {
            harness_build_digest: Measure::known("d".repeat(64).try_into().unwrap()),
            settings_digest: Measure::known("e".repeat(64).try_into().unwrap()),
            model_id: Measure::known("seen_model".to_owned().try_into().unwrap()),
            model_release: Measure::known("seen_release".to_owned().try_into().unwrap()),
            effort: Measure::known("medium".to_owned().try_into().unwrap()),
        };
        let left = after(
            &plan,
            0,
            &[
                (
                    RATES,
                    Some("UPTO(5, \"4\")\nUPTO(20, \"9\")\nUPTO(30, \"15\")\n"),
                ),
                ("AGENTS.md", Some("managed change")),
            ],
        );
        let trial = run
            .record_subscription(&plan, repeat, Some(left.files()), provider.clone())
            .unwrap();
        let read = run
            .trial(&plan, trial.attempt(), trial.capture(), |id| {
                Some(trial.objects().get(id)?.to_vec())
            })
            .unwrap();
        assert_eq!(read.provider(), Some(&provider));
        assert_eq!(read.report().answer.as_deref(), Some("done"));
        assert_eq!(read.edit().unwrap().managed(), ["AGENTS.md"]);
        assert!(read.edit().unwrap().protected().is_empty());
        let attempt = document(read.objects(), read.attempt());
        assert_eq!(attempt["observed"]["model_id"], "seen_model");
        assert_eq!(attempt["observed"]["model_release"], "seen_release");
        assert_eq!(attempt["observed"]["effort"], "medium");
        assert_eq!(attempt["observed_controls_digest"], "e".repeat(64));
        assert_eq!(attempt["provenance"], "unknown");
        let passed = grader.grade(&read).unwrap().unwrap();
        let cells = run
            .cells(&plan, vec![original.cell().clone(), passed.cell().clone()])
            .unwrap();
        let place = cells[0].record();
        assert_eq!(place["attempt_ids"].as_array().unwrap().len(), 2);
        assert_eq!(place["grade_id"], passed.record()["grade_id"]);
        assert_eq!(place["outcome"]["status"], "pass");
    }

    /// An attempt whose accepted calls got these names in their answers.
    fn answered(names: &[Option<&str>]) -> (Report, ProviderReport) {
        let (mut row, mut provider) = attempted();
        row.end = End::Refused;
        provider.provider_limit = None;
        let calls = names.iter().enumerate().map(|(n, name)| {
            let id = format!("{n:064x}").try_into().unwrap();
            let mut call = ProviderCall::unreported(id, CallOutcome::Accepted, Measure::known(1));
            if let Some(name) = name {
                call.model = Measure::known((*name).to_owned());
            }
            call
        });
        provider.calls = calls.collect();
        let ids = provider.calls.iter().map(|call| call.operation.clone());
        row.operations = ids.collect();
        (row, provider)
    }

    #[test]
    fn one_answer_of_another_model_is_a_mismatch() {
        let mut request = crate::suite::fixture::subscription_request();
        let route = request.config.subscription.as_mut().unwrap();
        route.model = Some("vendor/Model-5".into());
        let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
        let digest = draft.digest().to_owned();
        let objects = draft.lock(&digest).unwrap().objects();
        let stored = |id: &str| Some(objects.get(id)?.to_vec());
        let plan = Locked::reopen(&digest, stored).unwrap();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        let mut drift = |(row, provider): (Report, ProviderReport)| {
            let trial = run.record_subscription(&plan, row, None, provider).unwrap();
            let grade = grader.grade(&trial).unwrap().unwrap();
            let read = |id: &str| {
                let own = grade.objects().get(id).or(trial.objects().get(id));
                Some(own?.to_vec())
            };
            let again = Grade::reopen(&plan, &run, &trial, grade.digest(), read).unwrap();
            assert_eq!(again.record(), grade.record());
            let other: Vec<_> = trial.other_models(&plan).into_iter().collect();
            let drift = again.record()["outcome"]["drift"].clone();
            assert_eq!(drift == "mismatch", !other.is_empty());
            assert!(other.is_empty() || other == ["Model-5-lite"]);
            drift
        };
        let [same, other] = [Some("Model-5-20261120"), Some("Model-5-lite")];
        for (names, expected) in [
            (vec![], "unknown"),
            (vec![same, same], "unknown"),
            (vec![same, None], "unknown"),
            (vec![None, None], "unknown"),
            (vec![other, same], "mismatch"),
            (vec![same, other], "mismatch"),
            (vec![other, None], "mismatch"),
            (vec![None, other], "mismatch"),
        ] {
            assert_eq!(drift(answered(&names)), expected, "{names:?}");
        }
        // Whoever refuses a request has not answered it.
        let (row, mut provider) = answered(&[other, same]);
        let refused = &mut provider.calls[0];
        (refused.outcome, refused.quota_units) = (CallOutcome::Refused, Measure::known(0));
        assert_eq!(drift((row, provider)), "unknown");
        // A reply that broke off has no name, which says nothing about others.
        for (name, expected) in [(None, "unknown"), (same, "unknown"), (other, "mismatch")] {
            let (row, mut provider) = answered(&[None, name]);
            let id = provider.calls[0].operation.clone();
            let used = Measure::unknown(Missing::Missing);
            provider.calls[0] = ProviderCall::unreported(id, CallOutcome::Broken, used);
            assert_eq!(drift((row, provider)), expected, "{name:?}");
        }
    }

    /// These digests are from before a plan had the exact name of its model,
    /// before the second activity rules, and before a wait moved a deadline. Only
    /// the number of refused processes is new in the records.
    #[test]
    fn old_plans_and_grades_keep_their_bytes() {
        let plan = crate::suite::plan::first_subscription();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        let (row, provider) = answered(&[Some("other"), None]);
        let trial = run.record_subscription(&plan, row, None, provider).unwrap();
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.record()["outcome"]["drift"], "unknown");
        assert_eq!(
            [plan.draft().digest(), trial.attempt(), grade.digest()],
            [
                "d10c31bb57c17f8173786e388f935ec4f3e707e524baacea191cb261c0014a2a",
                "39d95e821da812bbba977db3b68489d4ffac53d063d6a74e213d721ba091906f",
                "e0d2dedb8397a92010e3697366570c70a30ee1634c01fd325f2d4349b3bcb1ab",
            ]
        );
        // Any wait excuses a timeout there, and the deadline stays where it was.
        for (waited_ms, reason, digests) in [
            (
                0,
                "task_timeout",
                [
                    "960bc7add2d5bf3e824635122077f2298af3f098fa26779c8df95f6c1568234a",
                    "d6058073c21cb6613d2cf733fcfc955eed24b914b986ae95aa836eab7f1e672e",
                ],
            ),
            (
                1,
                "infra",
                [
                    "2c8b2a3cfaaab781c38283da33d5ca0d9326513a0609b2341fc3f57470d52109",
                    "a6d610c06a2ac91f910a07457fc153575d474e87279cd635471a970e93c9a750",
                ],
            ),
            (
                600_001,
                "infra",
                [
                    "15a00d70a1cdbb94f18344b7c1dfdcda4f4cc37586dea4fe7e23ee7a056d14dd",
                    "37ddb1939db82d1be0e4371770a91f3bb293d460e0a37165e135b1c210f7c711",
                ],
            ),
        ] {
            let calls = [CallOutcome::Accepted];
            let trial = with_calls(&plan, &run, &calls, End::Timeout, None, waited_ms);
            let trial = trial.unwrap();
            let grade = grader.grade(&trial).unwrap().unwrap();
            assert_eq!(grade.record()["outcome"]["reason"], reason);
            assert_eq!([trial.attempt(), grade.digest()], digests, "{waited_ms}");
            let read = |id: &str| {
                let own = grade.objects().get(id).or(trial.objects().get(id));
                Some(own?.to_vec())
            };
            Grade::reopen(&plan, &run, &trial, grade.digest(), read).unwrap();
        }
    }

    #[test]
    fn subscription_evidence_is_bounded_and_cannot_excuse_an_unknown_send() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let reject = |change: fn(&mut Report, &mut ProviderReport)| {
            let (mut r, mut p) = attempted();
            change(&mut r, &mut p);
            assert!(run.record_subscription(&plan, r, None, p).is_err());
        };
        reject(|r, _| r.exit_code = Some(0));
        reject(|r, _| r.exit_code = Some(1));
        reject(|r, _| r.oom_kills = Some(1));
        reject(|r, _| r.oom_kills = None);
        // The provider evidence needs its own elapsed time check even
        // before the general report checks for a lost coordinator.
        let (mut row, mut observed) = attempted();
        row.duration_ms = None;
        observed.allowance_wait_ms = Measure::unknown(Missing::Missing);
        assert!(!observed.valid(plan.subscription().unwrap(), &row));
        reject(|r, _| r.end = End::Cancelled);
        reject(|r, _| r.end = End::Refused);
        reject(|r, p| {
            r.duration_ms = None;
            r.paused_ms = None;
            r.oom_kills = None;
            r.refused_processes = None;
            p.allowance_wait_ms = Measure::unknown(Missing::Missing);
        });
        reject(|r, _| r.answer = Some("answer".into()));
        reject(|_, p| p.allowance_wait_ms = Measure::known(13));
        reject(|_, p| p.gap_ms = Measure::known(5));
        reject(|r, p| {
            p.retry_of = Some(r.attempt.clone());
            p.gap_ms = Measure::known(0);
        });
        reject(|_, p| p.calls[0].outcome = CallOutcome::Uncertain);
        reject(|_, p| p.calls[0].quota_units = Measure::known(1));
        reject(|_, p| p.calls[0].operation = "b".repeat(64).try_into().unwrap());
        reject(|r, p| {
            r.operations.push(r.operations[0].clone());
            p.calls.push(p.calls[0].clone());
        });
        reject(|_, p| p.calls[0].model = Measure::known("bad\nname".into()));
        reject(|_, p| {
            p.calls[0].outcome = CallOutcome::Accepted;
            p.calls[0].quota_units = Measure::known(strict::SAFE + 1);
        });
        reject(|_, p| {
            let call = &mut p.calls[0];
            call.outcome = CallOutcome::Accepted;
            call.input_tokens = Measure::known(4);
            call.cached_input_tokens = Measure::known(5);
        });
        reject(|_, p| {
            let call = &mut p.calls[0];
            call.outcome = CallOutcome::Accepted;
            call.output_tokens = Measure::known(4);
            call.reasoning_tokens = Measure::known(5);
        });
    }

    #[test]
    fn a_repeat_needs_the_locked_retry_budget() {
        let mut request = crate::suite::fixture::subscription_request();
        request.config.subscription.as_mut().unwrap().max_retries = 0;
        let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
        let digest = draft.digest().to_owned();
        let plan = draft.lock(&digest).unwrap();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let (r, mut p) = attempted();
        assert!(
            run.record_subscription(&plan, r.clone(), None, p.clone())
                .is_ok()
        );
        p.retry_of = Some("1".repeat(32).try_into().unwrap());
        p.gap_ms = Measure::known(0);
        assert!(run.record_subscription(&plan, r, None, p).is_err());
    }

    /// An attempt with these calls, if its record is allowed.
    fn with_calls(
        plan: &Locked,
        run: &Run,
        outcomes: &[CallOutcome],
        end: End,
        limit: Option<ProviderLimit>,
        waited_ms: u64,
    ) -> Result<Trial> {
        let (r, p) = calls_of(plan, outcomes, end, limit, waited_ms);
        run.record_subscription(plan, r, None, p)
    }

    fn calls_of(
        plan: &Locked,
        outcomes: &[CallOutcome],
        end: End,
        limit: Option<ProviderLimit>,
        waited_ms: u64,
    ) -> (Report, ProviderReport) {
        let (mut r, mut p) = attempted();
        r.end = end;
        r.duration_ms = Some(plan.timeout_seconds() * 1000 + plan.given_back_ms(waited_ms));
        r.exit_code = (end == End::Exited).then_some(1);
        r.oom_kills = Some(u64::from(end == End::OutOfMemory));
        p.provider_limit = limit;
        p.allowance_wait_ms = Measure::known(waited_ms);
        p.calls = outcomes
            .iter()
            .enumerate()
            .map(|(i, &outcome)| {
                let operation = format!("{i:064x}").try_into().unwrap();
                let units = Measure::known(u64::from(outcome == CallOutcome::Accepted));
                ProviderCall::unreported(operation, outcome, units)
            })
            .collect();
        r.operations = p.calls.iter().map(|c| c.operation.clone()).collect();
        (r, p)
    }

    #[test]
    fn subscription_calls_stop_at_the_first_terminal_event() {
        use CallOutcome::{Accepted as A, Refused as R, Uncertain as U, Unsent as N};
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let record =
            |outcomes: &[CallOutcome], end, limit| with_calls(&plan, &run, outcomes, end, limit, 0);
        let limit = Some(ProviderLimit::Rate);
        assert!(record(&[R, R, R, A, R, R, R, A, R, R, R, A], End::Refused, None).is_ok());
        assert!(record(&[N, N, N, A], End::Interrupted, limit).is_ok());
        assert!(record(&[A, A, A, R], End::Interrupted, None).is_err());
        assert!(record(&[A, A, A], End::Interrupted, limit).is_err());
        assert!(record(&[R, R, R, R], End::Interrupted, limit).is_ok());
        assert!(record(&[R, R, R, N, R, A], End::Interrupted, None).is_err());
        assert!(record(&[R, U], End::Unsettled, None).is_ok());
        assert!(record(&[R, U, A], End::Interrupted, None).is_err());
        for end in [
            End::Unsettled,
            End::Timeout,
            End::Cancelled,
            End::Interrupted,
        ] {
            assert!(record(&[A, U], end, None).is_ok(), "{end:?}");
            assert!(record(&[U, A], end, None).is_err(), "{end:?}");
        }
        // A worker that answered does not need the reply to its last call any
        // more. That the work counts says nothing about what the call used.
        let left = after(&plan, 0, &[(RATES, Some("UPTO(5, \"4\")\n"))]);
        for (end, left) in [(End::Collected, Some(left.files())), (End::Unusable, None)] {
            let record = |outcomes: &[CallOutcome]| {
                let (mut r, p) = calls_of(&plan, outcomes, end, None, 0);
                // The time of the attempt ends before anybody waits for the bill.
                (r.duration_ms, r.answer) = (Some(12), Some("done".into()));
                r.omitted = left.is_some().then(Omitted::default);
                run.record_subscription(&plan, r, left, p)
            };
            for (outcomes, allowed) in [
                (&[A, U][..], true),
                (&[U], true),
                (&[A, A], true),
                (&[U, A], false),
                (&[U, U], false),
                (&[U, N], false),
            ] {
                let trial = record(outcomes);
                assert_eq!(trial.is_ok(), allowed, "{end:?} {outcomes:?}");
                if let Ok(trial) = trial {
                    // The attempt has a result, but what became of this call?
                    let open = outcomes.last() == Some(&U);
                    assert_eq!(trial.cut_off(), Some(open), "{end:?} {outcomes:?}");
                    assert!(!trial.unanswered(), "{end:?} {outcomes:?}");
                }
            }
        }
        for end in [End::Refused, End::Protocol, End::Exited, End::OutOfMemory] {
            assert!(record(&[A, A], end, None).is_ok(), "{end:?}");
            assert!(record(&[A, U], end, None).is_err(), "{end:?}");
        }
        let mut paused = vec![N; 15];
        paused.push(A);
        assert!(record(&paused, End::Interrupted, None).is_ok());
        // Three calls allow twelve sends and a reserve for unsent operations.
        assert!(record(&[N; 4108], End::Interrupted, None).is_ok());
        assert!(record(&[N; 4109], End::Interrupted, None).is_err());
    }

    #[test]
    fn only_an_answer_that_did_not_arrive_cuts_an_attempt_off() {
        use CallOutcome::{Accepted as A, Broken as B, Refused as R, Uncertain as U, Unsent as N};
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let limit = Some(ProviderLimit::Allowance);
        // Without an answer there is no verdict. A timeout has its own rule.
        for (outcomes, end, limit, waited_ms, cut, lost) in [
            (&[A, U][..], End::Unsettled, None, 0, true, true),
            (&[B, B, B], End::Unsettled, None, 9, true, true),
            // There was no connection for too long, or when the time ran out.
            (&[A, N], End::Interrupted, None, 9, true, true),
            (&[A, N], End::Timeout, None, 9, true, false),
            (&[N, N], End::Timeout, None, 9, true, false),
            // The provider said that it does not go on for now.
            (&[A, R], End::Interrupted, limit, 9, false, false),
            (&[A, N], End::Interrupted, limit, 9, false, false),
            (&[A, R], End::Timeout, None, 9, false, false),
            // Something on this computer went wrong, in one case after the
            // worker had its answer, and during its last call.
            (&[A], End::Interrupted, None, 0, false, false),
            (&[A, U], End::Interrupted, None, 0, true, false),
            // The model was provably still at work, also after a connection
            // that had been missing for a while.
            (&[A, U], End::Timeout, None, 0, false, false),
            (&[N, U], End::Timeout, None, 9, false, false),
            (&[N, A], End::Timeout, None, 9, false, false),
            // Its last call had no connection, or no time left to go.
            (&[A, N], End::Timeout, None, 0, true, false),
            // It was up to the user or the worker.
            (&[A, U], End::Cancelled, None, 0, false, false),
            (&[A, N], End::Cancelled, None, 9, false, false),
            (&[A, N], End::Exited, None, 9, false, false),
        ] {
            let trial = with_calls(&plan, &run, outcomes, end, limit, waited_ms).unwrap();
            let row = format!("{outcomes:?} {end:?} {limit:?} {waited_ms}");
            assert_eq!(trial.cut_off(), Some(cut), "{row}");
            assert_eq!(trial.unanswered(), lost, "{row}");
            assert!(!trial.paid_outside());
        }
        // Without its coordinator, or without its task, an attempt says nothing.
        for (outcomes, end) in [
            (&[A, U][..], End::Interrupted),
            (&[A, N], End::Interrupted),
            (&[], End::NotStarted),
        ] {
            let (mut r, mut p) = calls_of(&plan, outcomes, end, None, 0);
            (r.duration_ms, r.paused_ms) = (None, None);
            (r.oom_kills, r.refused_processes) = (None, None);
            p.allowance_wait_ms = Measure::unknown(match end {
                End::NotStarted => Missing::NotApplicable,
                _ => Missing::Missing,
            });
            let trial = run.record_subscription(&plan, r, None, p).unwrap();
            assert_eq!(trial.cut_off(), None, "{outcomes:?} {end:?}");
            assert!(!trial.unanswered(), "{outcomes:?} {end:?}");
        }
    }

    #[test]
    fn a_disputed_bill_says_that_a_call_was_paid_outside() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let disputed = Measure::unknown(Missing::Disputed);
        for (units, tokens, paid) in [
            (disputed, Measure::known(20), true),
            // The numbers of a reply can contradict each other as well.
            (Measure::known(1), disputed, false),
        ] {
            let (mut row, mut provider) = attempted();
            provider.provider_limit = None;
            let next = "e".repeat(64).try_into().unwrap();
            let last = ProviderCall::unreported(next, CallOutcome::Accepted, Measure::known(1));
            let first = &mut provider.calls[0];
            first.outcome = CallOutcome::Accepted;
            (first.quota_units, first.input_tokens) = (units, tokens);
            row.operations.push(last.operation.clone());
            provider.calls.push(last);
            let trial = run.record_subscription(&plan, row, None, provider);
            assert_eq!(trial.unwrap().paid_outside(), paid);
        }
    }

    #[test]
    fn replies_that_break_off_have_limits_of_their_own() {
        use CallOutcome::{Accepted as A, Broken as B, Refused as R, Uncertain as U, Unsent as N};
        let mut request = crate::suite::fixture::subscription_request();
        let terms = request.config.subscription.as_mut().unwrap();
        terms.calls_per_attempt = 5;
        let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
        let digest = draft.digest().to_owned();
        let plan = draft.lock(&digest).unwrap();
        let mut settings = setup();
        settings.limits.inference = Some(Quota::calls(5));
        let run = Run::new(&plan, settings).unwrap();
        let record =
            |outcomes: &[CallOutcome], end, limit| with_calls(&plan, &run, outcomes, end, limit, 0);
        let limit = Some(ProviderLimit::Rate);
        // Only an accepted reply starts the count of broken ones again.
        let four = [B, B, A, B, B, A, B, B, A, B, B, A];
        let ten = [&four[..], &[B, B]].concat();
        for (last, kept) in [
            (&[B][..], false),
            (&[B, B], false),
            (&[B, B, A], false),
            (&[B, B, A, B], false),
            (&[B, B, A, A, A, A, A], false),
            (&[B, B, B], true),
            (&[B, N, B, R, B], true),
            (&[A, A, A, A, B, B, B], true),
            (&ten[..13], false),
            (&ten, true),
        ] {
            let trial = record(last, End::Unsettled, None).unwrap();
            let provider = trial.provider().unwrap();
            assert_eq!(provider.replies_kept_breaking(), kept, "{last:?}");
            let done = last.iter().filter(|&&o| o == A).count() == 5;
            for next in [A, B, R, N, U] {
                let more = record(&[last, &[next]].concat(), End::Unsettled, None);
                assert_eq!(more.is_ok(), !kept && !done, "{last:?} {next:?}");
            }
        }
        // They neither end nor extend a row of refusals.
        assert!(record(&[R, R, B, R, R], End::Interrupted, limit).is_ok());
        assert!(record(&[R, R, B, R, R, A], End::Interrupted, None).is_err());
        assert!(record(&[B, R, B, R, R, A], End::Interrupted, None).is_ok());
        // Without a complete reply nobody can call the model too slow.
        for last in [&[B][..], &[B, N]] {
            assert!(record(last, End::Timeout, None).is_err(), "{last:?}");
            for end in [
                End::Unsettled,
                End::Cancelled,
                End::Interrupted,
                End::Refused,
                End::Protocol,
                End::Exited,
                End::OutOfMemory,
            ] {
                assert!(record(last, end, None).is_ok(), "{last:?} {end:?}");
            }
        }
        for last in [&[B, A][..], &[B, R], &[B, U], &[B, A, N]] {
            assert!(record(last, End::Timeout, None).is_ok(), "{last:?}");
        }
        // Even the largest plan has room for all of them.
        let mut largest = plan.subscription().unwrap().clone();
        largest.calls_per_attempt = MAX_OPERATIONS as u64;
        let sent = 4 * largest.calls_per_attempt + 3 + MAX_BROKEN_REPLIES;
        assert!(largest.operation_limit() > sent);
    }

    #[test]
    fn a_peer_pause_leaves_space_for_three_refusals_and_a_call() {
        use CallOutcome::{Accepted, Refused, Unsent};
        let mut request = crate::suite::fixture::subscription_request();
        request
            .config
            .subscription
            .as_mut()
            .unwrap()
            .calls_per_attempt = 1;
        let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
        let digest = draft.digest().to_owned();
        let plan = draft.lock(&digest).unwrap();
        let mut settings = setup();
        settings.limits.inference = Some(Quota::calls(1));
        let run = Run::new(&plan, settings).unwrap();
        let (mut r, mut p) = attempted();
        p.provider_limit = None;
        r.operations.clear();
        p.calls.clear();
        for (i, outcome) in [Unsent, Refused, Refused, Refused, Accepted]
            .into_iter()
            .enumerate()
        {
            let operation: Sha = format!("{i:064x}").try_into().unwrap();
            r.operations.push(operation.clone());
            p.calls.push(ProviderCall::unreported(
                operation,
                outcome,
                Measure::known(u64::from(outcome == Accepted)),
            ));
        }
        let trial = run.record_subscription(&plan, r, None, p.clone()).unwrap();
        let again = run
            .trial(&plan, trial.attempt(), None, |key| {
                Some(trial.objects().get(key)?.to_vec())
            })
            .unwrap();
        assert_eq!(again.provider(), Some(&p));
    }

    #[test]
    fn a_record_counts_refused_processes_or_says_that_nobody_did() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let record = |refused| {
            let (mut r, p) = attempted();
            r.refused_processes = refused;
            run.record_subscription(&plan, r, None, p)
        };
        for refused in [None, Some(0), Some(3), Some(strict::SAFE)] {
            let trial = record(refused).unwrap();
            let evidence = document(trial.objects(), trial.attempt())["evidence_digest"].clone();
            let evidence = document(trial.objects(), evidence.as_str().unwrap());
            assert_eq!(evidence["refused_processes"], json!(refused));
            let read = |key: &str| Some(trial.objects().get(key)?.to_vec());
            let again = run.trial(&plan, trial.attempt(), None, read).unwrap();
            assert_eq!(again.report(), trial.report());
            assert_eq!(again.report().refused_processes, refused);
        }
        assert!(record(Some(strict::SAFE + 1)).is_err());
        // Whoever lost the worker has not counted anything.
        let (mut r, mut p) = attempted();
        (r.duration_ms, r.paused_ms, r.oom_kills) = (None, None, None);
        p.allowance_wait_ms = Measure::unknown(Missing::Missing);
        p.provider_limit = None;
        for (refused, allowed) in [(Some(0), false), (None, true)] {
            r.refused_processes = refused;
            let trial = run.record_subscription(&plan, r.clone(), None, p.clone());
            assert_eq!(trial.is_ok(), allowed, "{refused:?}");
        }
    }

    #[test]
    fn a_record_without_a_subscription_has_no_place_for_refused_processes() {
        let plan = locked();
        let run = Run::new(&plan, setup()).unwrap();
        let left = after(&plan, 0, &[]);
        let record = |refused_processes| {
            let row = Report {
                refused_processes,
                ..report(0)
            };
            run.record(&plan, row, Some(&left)).unwrap()
        };
        let (none, some) = (record(None), record(Some(3)));
        assert_eq!(none.attempt(), some.attempt());
        assert_eq!(some.report().refused_processes, None);
    }

    #[test]
    fn subscription_timing_distinguishes_missing_and_inapplicable() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let (mut report, mut provider) = attempted();
        provider.retry_of = Some("1".repeat(32).try_into().unwrap());
        provider.gap_ms = Measure::unknown(Missing::Missing);
        provider.provider_limit = None;
        report.duration_ms = None;
        report.paused_ms = None;
        report.oom_kills = None;
        report.refused_processes = None;
        let record = |r: &Report, p: &ProviderReport| {
            run.record_subscription(&plan, r.clone(), None, p.clone())
        };
        assert!(record(&report, &provider).is_err());
        provider.allowance_wait_ms = Measure::unknown(Missing::Missing);
        assert!(record(&report, &provider).is_ok());
        provider.gap_ms = Measure::known(strict::SAFE);
        assert!(record(&report, &provider).is_ok());
        provider.gap_ms = Measure::known(strict::SAFE + 1);
        assert!(record(&report, &provider).is_err());
        provider.gap_ms = Measure::unknown(Missing::NotApplicable);
        assert!(record(&report, &provider).is_err());
        provider.retry_of = None;
        report.end = End::NotStarted;
        report.operations.clear();
        provider.calls.clear();
        assert!(record(&report, &provider).is_err());
        provider.allowance_wait_ms = Measure::unknown(Missing::NotApplicable);
        assert!(record(&report, &provider).is_ok());
    }

    #[test]
    fn one_place_keeps_both_attempts_and_excludes_the_reset_gap() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        let mut grade = |r, p| {
            let trial = run.record_subscription(&plan, r, None, p).unwrap();
            grader.grade(&trial).unwrap().unwrap().cell().clone()
        };
        let (mut row, mut provider) = attempted();
        row.duration_ms = Some(2000);
        row.paused_ms = Some(100);
        provider.allowance_wait_ms = Measure::known(1000);
        provider.calls[0].outcome = CallOutcome::Accepted;
        provider.calls[0].input_tokens = Measure::known(20);
        provider.calls[0].output_tokens = Measure::unknown(Missing::Unsupported);
        let first = grade(row.clone(), provider.clone());
        let mut repeat = row.clone();
        repeat.attempt = "1".repeat(32).try_into().unwrap();
        repeat.duration_ms = Some(3000);
        repeat.paused_ms = Some(250);
        repeat.end = End::Refused;
        let mut second = provider.clone();
        second.retry_of = Some(row.attempt.clone());
        second.gap_ms = Measure::known(60_000);
        second.provider_limit = None;
        second.calls[0].input_tokens = Measure::known(10);
        second.calls[0].output_tokens = Measure::known(5);
        second.calls[0].operation = "c".repeat(64).try_into().unwrap();
        repeat.operations = vec![second.calls[0].operation.clone()];
        let last = grade(repeat.clone(), second.clone());
        let close = |launched| run.cells(&plan, launched);
        let closed = close(vec![first.clone(), last.clone()]).unwrap();
        assert_eq!(closed.len(), plan.schedule().len());
        let cell = closed[0].record();
        assert_eq!(
            cell["attempt_ids"],
            json!([
                format!("attempt_{}", "0".repeat(32)),
                format!("attempt_{}", "1".repeat(32))
            ])
        );
        assert_eq!(cell["outcome"]["reason"], "abandoned");
        assert_eq!(cell["grade_id"], last.record()["grade_id"]);
        let grades: Vec<_> = closed[0].grades().collect();
        assert_eq!(grades, [&first, &last].map(|cell| cell.selected().unwrap()));
        assert_eq!(closed[1].grades().count(), 0);
        assert_eq!(closed[0].selected(), last.selected());
        assert_eq!(closed[0].paused_ms(), Some(350));
        assert_eq!(cell["usage"]["duration_ms"]["value"], 5000);
        assert_eq!(cell["usage"]["input_tokens"]["value"], 30);
        assert_eq!(cell["usage"]["output_tokens"]["reason"], "partial");
        assert_eq!(cell["usage"]["cost_usd_micros"]["reason"], "unsupported");
        assert_eq!(closed[1].record()["outcome"]["status"], "unrun");
        assert_eq!(closed[1].record()["usage"]["basis"], "subscription");
        assert_eq!(
            close(vec![first.clone()]).unwrap()[0].record()["outcome"]["reason"],
            "infra"
        );
        assert!(close(vec![last.clone()]).is_err());
        assert!(close(vec![first.clone(), closed[0].clone()]).is_err());
        let mut wrong = second.clone();
        wrong.retry_of = Some("2".repeat(32).try_into().unwrap());
        assert!(close(vec![first.clone(), grade(repeat.clone(), wrong)]).is_err());
        let mut next = repeat.clone();
        next.cell = 1;
        assert!(close(vec![first.clone(), grade(next.clone(), second.clone())]).is_err());
        let mut regular = second.clone();
        regular.retry_of = None;
        regular.gap_ms = Measure::unknown(Missing::NotApplicable);
        let later = grade(next.clone(), regular.clone());
        assert!(close(vec![first.clone(), later.clone()]).is_err());
        assert!(close(vec![first.clone(), last.clone(), later]).is_err());
        next.attempt = "2".repeat(32).try_into().unwrap();
        assert!(close(vec![first.clone(), last.clone(), grade(next, regular)]).is_ok());

        let mut allowance = provider.clone();
        allowance.provider_limit = Some(ProviderLimit::Allowance);
        let exhausted = grade(row.clone(), allowance);
        assert!(close(vec![exhausted.clone(), last.clone()]).is_err());
        let mut reset = second.clone();
        reset.window_digest = "e".repeat(64).try_into().unwrap();
        assert!(close(vec![exhausted, grade(repeat.clone(), reset)]).is_ok());

        // A second limit closes the cell. A third launch cannot replace it.
        repeat.end = End::Interrupted;
        second.provider_limit = Some(ProviderLimit::Rate);
        let again = grade(repeat.clone(), second.clone());
        assert_eq!(
            close(vec![first.clone(), again.clone()]).unwrap()[0].record()["outcome"]["reason"],
            "infra"
        );
        second.retry_of = Some(repeat.attempt.clone());
        repeat.attempt = "3".repeat(32).try_into().unwrap();
        assert!(close(vec![first, again, grade(repeat, second)]).is_err());

        // The same verdict for another reason does not allow a repeat.
        provider.provider_limit = None;
        provider.allowance_wait_ms = Measure::known(600_001);
        row.duration_ms = Some(plan.longest_seconds() * 1000);
        for end in [End::Refused, End::Cancelled, End::Interrupted, End::Timeout] {
            row.end = end;
            assert!(close(vec![grade(row.clone(), provider.clone()), last.clone()]).is_err());
        }
    }

    #[test]
    fn proven_non_work_preserves_token_totals_across_a_repeat() {
        use CallOutcome::{Accepted, Broken, Refused, Uncertain, Unsent};
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        let mut grade = |outcomes: &[CallOutcome], repeat: bool| {
            let (mut r, mut p) = attempted();
            if repeat {
                p.retry_of = Some(r.attempt.clone());
                p.gap_ms = Measure::known(10);
                p.provider_limit = None;
                r.attempt = "1".repeat(32).try_into().unwrap();
                r.end = End::Exited;
                r.exit_code = Some(1);
            } else if outcomes.last() == Some(&Uncertain) {
                p.provider_limit = None;
                r.end = End::Unsettled;
            }
            r.operations.clear();
            p.calls.clear();
            for (i, &outcome) in outcomes.iter().enumerate() {
                let op: Sha = format!("{:064x}", i + if repeat { 10 } else { 0 })
                    .try_into()
                    .unwrap();
                r.operations.push(op.clone());
                let mut call = ProviderCall::unreported(
                    op,
                    outcome,
                    Measure::known(u64::from(outcome == Accepted)),
                );
                if outcome == Accepted {
                    call.input_tokens = Measure::known(80);
                }
                p.calls.push(call);
            }
            let trial = run.record_subscription(&plan, r, None, p).unwrap();
            grader.grade(&trial).unwrap().unwrap().cell().clone()
        };
        let repeat = grade(&[Accepted, Accepted], true);
        for rows in [&[][..], &[Refused], &[Unsent]] {
            let first = grade(rows, false);
            assert_eq!(
                first.record()["usage"]["input_tokens"],
                json!(Measure::known(0))
            );
            let cells = run.cells(&plan, vec![first, repeat.clone()]).unwrap();
            assert_eq!(cells[0].record()["usage"]["input_tokens"]["value"], 160);
        }
        for outcome in [Refused, Unsent] {
            let first = grade(&[outcome, Accepted], false);
            let usage = &first.record()["usage"];
            assert_eq!(usage["input_tokens"]["value"], 80);
            assert_eq!(usage["cached_input_tokens"]["reason"], "unsupported");
        }
        for outcome in [Uncertain, Broken] {
            let lost = grade(&[Accepted, outcome], false);
            let usage = &lost.record()["usage"];
            assert_eq!(usage["input_tokens"]["reason"], "partial", "{outcome:?}");
            assert_eq!(usage["output_tokens"]["reason"], "missing", "{outcome:?}");
        }
    }

    #[test]
    fn token_absence_reasons_survive_a_repeat() {
        use CallOutcome::{Accepted, Refused, Uncertain};
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let stamp = Stamp {
            namespace: "c".repeat(32).try_into().unwrap(),
            created_ms: 4,
        };
        let mut parcel = Parcel;
        let mut grader = Grader::check(&plan, &run, stamp, &mut parcel).unwrap();
        let mut grade = |rows: &[(CallOutcome, Option<u64>)], repeat: bool| {
            let (mut r, mut p) = attempted();
            if repeat {
                p.retry_of = Some(r.attempt.clone());
                p.gap_ms = Measure::known(10);
                p.provider_limit = None;
                r.attempt = "1".repeat(32).try_into().unwrap();
            }
            r.operations.clear();
            p.calls.clear();
            for (i, &(outcome, count)) in rows.iter().enumerate() {
                let op: Sha = format!("{:064x}", i + if repeat { 10 } else { 0 })
                    .try_into()
                    .unwrap();
                r.operations.push(op.clone());
                let mut call = ProviderCall::unreported(op, outcome, Measure::known(0));
                if let Some(n) = count {
                    call.input_tokens = Measure::known(n);
                    call.cached_input_tokens = Measure::known(n);
                    call.output_tokens = Measure::known(n);
                    call.reasoning_tokens = Measure::known(n);
                }
                p.calls.push(call);
            }
            let trial = run.record_subscription(&plan, r, None, p).unwrap();
            grader.grade(&trial).unwrap().unwrap().cell().clone()
        };
        let unsupported = (Accepted, None);
        let zero = (Accepted, Some(0));
        let partial = &[(Accepted, Some(80)), unsupported][..];
        for (first, second, expected) in [
            (partial, &[unsupported][..], Missing::Partial),
            (partial, &[(Uncertain, None)], Missing::Partial),
            (&[], &[unsupported, unsupported], Missing::Unsupported),
            (&[(Refused, None)], &[unsupported], Missing::Unsupported),
            (&[unsupported], &[], Missing::Unsupported),
            (&[zero], &[unsupported], Missing::Partial),
            (&[unsupported], &[zero], Missing::Partial),
            (&[unsupported], &[(Uncertain, None)], Missing::Missing),
        ] {
            let cells = run
                .cells(&plan, vec![grade(first, false), grade(second, true)])
                .unwrap();
            let usage = &cells[0].record()["usage"];
            assert_eq!(usage["duration_ms"]["value"], 24);
            for key in [
                "input_tokens",
                "cached_input_tokens",
                "output_tokens",
                "reasoning_tokens",
            ] {
                assert_eq!(
                    usage[key],
                    json!(Measure::<u64>::unknown(expected)),
                    "{first:?} {second:?} {key}"
                );
            }
        }
    }

    #[test]
    fn per_call_totals_keep_unknown_parts_and_the_original_attempt() {
        let plan = subscription_plan();
        let run = Run::new(&plan, setup_for_plan()).unwrap();
        let (mut r, mut p) = attempted();
        r.end = End::Refused;
        p.retry_of = Some("1".repeat(32).try_into().unwrap());
        p.gap_ms = Measure::known(33_000);
        p.provider_limit = None;
        p.calls[0].outcome = CallOutcome::Accepted;
        p.calls[0].model = Measure::known("model-1.2".into());
        p.calls[0].input_tokens = Measure::known(8);
        p.calls[0].output_tokens = Measure::known(4);
        let mut second = p.calls[0].clone();
        second.operation = "c".repeat(64).try_into().unwrap();
        r.operations.push(second.operation.clone());
        second.output_tokens = Measure::unknown(Missing::Missing);
        p.calls.push(second);
        let trial = run
            .record_subscription(&plan, r.clone(), None, p.clone())
            .unwrap();
        let attempt = document(trial.objects(), trial.attempt());
        assert_eq!(attempt["retry_of"], format!("attempt_{}", "1".repeat(32)));
        assert_eq!(attempt["usage"]["input_tokens"]["value"], 16);
        assert_eq!(
            attempt["usage"]["output_tokens"],
            json!({"value": null,"reason":"partial"})
        );
        assert_eq!(attempt["usage"]["duration_ms"]["value"], 12);
        assert_eq!(
            attempt["usage"]["cost_usd_micros"],
            json!({"value": null,"reason":"unsupported"})
        );
        assert_eq!(attempt["usage"]["basis"], "subscription");
        assert_eq!(attempt["provenance"], "unknown");
        assert!(attempt["observed"]["model_release"].is_null());
        let reload = run
            .trial(&plan, trial.attempt(), None, |id| {
                Some(trial.objects().get(id)?.to_vec())
            })
            .unwrap();
        assert_eq!(reload.provider(), Some(&p));
        p.calls[0].input_tokens = Measure::known(strict::SAFE);
        assert!(run.record_subscription(&plan, r, None, p).is_err());
    }
}
