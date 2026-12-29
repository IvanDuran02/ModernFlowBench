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
        operations: vec!["a".repeat(64).try_into().unwrap()],
        answer: Some("done".into()),
        exit_code: None,
        oom_kills: Some(0),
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
    let files = (0..4).map(|n| (format!("f{n}"), large.clone()));
    let left = Tree::new(files.collect()).unwrap();
    let n = cell(&plan, "heavy", "bare");
    let refused = Some(Refusal::Limit("tree"));
    assert_eq!(plan.judge(n, &left).err(), refused);
    assert_eq!(run.record(&plan, report(n), Some(&left)).err(), refused);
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
    for wrong in [0, 1 << 53] {
        let mut setup = setup();
        setup.limits.tasks = wrong;
        let limits = Refusal::Config("limits");
        assert_eq!(Run::new(&plan, setup).err(), Some(limits));
    }
    for (ms, expected) in [((1 << 53) - 1, None), (1 << 53, wrong.clone())] {
        let endless = Report {
            duration_ms: Some(ms),
            ..report(0)
        };
        assert_eq!(refused(endless, Some(&left)), expected);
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
    // Without this evidence, somebody else could have ended the worker.
    for (end, code) in [
        (End::Exited, None),
        (End::Exited, Some(137)),
        (End::Exited, Some(143)),
        (End::OutOfMemory, Some(1)),
    ] {
        let guess = Report {
            end,
            exit_code: code,
            ..report(0)
        };
        assert_eq!(refused(guess, None), wrong);
    }
    let missing = refused(report(plan.schedule().len()), Some(&left));
    assert_eq!(missing, Some(Refusal::Format("cell")));

    for (end, phase) in [
        (End::Unusable, "failed"),
        (End::Exited, "failed"),
        (End::OutOfMemory, "uncertain"),
        (End::Protocol, "failed"),
        (End::Refused, "failed"),
        (End::Timeout, "failed"),
        (End::Unsettled, "uncertain"),
        (End::Interrupted, "uncertain"),
        (End::Cancelled, "cancelled"),
        (End::NotStarted, "cancelled"),
    ] {
        let other = Report {
            end,
            exit_code: Some(1),
            oom_kills: Some(1),
            ..report(0)
        };
        assert_eq!(refused(other.clone(), Some(&left)), wrong);
        let trial = run.record(&plan, other, None).unwrap();
        assert_eq!(document(trial.objects(), trial.attempt())["phase"], phase);
        assert!(trial.capture().is_none() && trial.result().is_none());
    }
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
    let changes: [(Change, Refusal); 7] = [
        (&|d| d["protected"] = json!([]), Refusal::Mismatch),
        (&|d| d["managed"] = json!(["a"]), Refusal::Mismatch),
        (&|d| d["marked"] = json!("answer"), Refusal::Mismatch),
        (&|d| d["end"] = json!("timeout"), Refusal::Format("report")),
        (
            &|d| d["edit_digest"] = json!(null),
            Refusal::Format("report"),
        ),
        (&|d| d["format"] = json!("trial-2"), Refusal::Mismatch),
        (&|d| d["extra"] = json!(1), Refusal::Format("trial")),
    ];
    for (n, (change, refusal)) in changes.into_iter().enumerate() {
        assert_eq!(forge(change), Some(refusal), "{n}");
    }

    // Without a capture, only the attempt itself can show it.
    let late = Report {
        end: End::Timeout,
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
