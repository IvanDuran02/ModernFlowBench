use super::*;
use crate::suite::{
    File, Proof, Query, Report, Tree,
    fixture::{Fixture, Offers, Parcel, locked, request, setup},
};
use std::cell::Cell;

fn stamp() -> Stamp {
    Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    }
}

fn report(plan: &Locked) -> Report {
    let cell = plan
        .schedule()
        .iter()
        .position(|c| c.task_id == "heavy" && c.arm_id == "bare")
        .unwrap();
    Report {
        attempt: "e".repeat(32).try_into().unwrap(),
        cell,
        end: End::Collected,
        detail: Some("PASS".into()),
        duration_ms: Some(1),
        paused_ms: Some(0),
        omitted: Some(Default::default()),
        operations: vec![],
        answer: Some("done".into()),
        exit_code: Some(0),
        oom_kills: Some(0),
        refused_processes: Some(0),
        proof: Proof::Emptied,
    }
}

fn left(plan: &Locked, control: &str) -> Tree {
    let start = &plan.start("bare").unwrap().source;
    let mut files = start.files().clone();
    let mut fixture = Fixture::load();
    let rates = &fixture.case("heavy", "solutions")[control]["src/rates.def"]["data"];
    if let Some(text) = rates.as_str() {
        files.insert("src/rates.def".into(), File::new(false, text.as_bytes()));
    }
    Tree::new(files).unwrap()
}

fn reopened(plan: &Locked, run: &Run, trial: &Trial, grade: &Grade) {
    let copy = Grade::reopen(plan, run, trial, grade.digest(), |id| {
        Some(grade.objects().get(id)?.to_vec())
    })
    .unwrap();
    assert_eq!(copy.record(), grade.record());
    assert!(copy.objects() == grade.objects());
}

#[test]
fn every_end_has_one_adjudication() {
    use End::*;
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let mut parcel = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp(), &mut parcel).unwrap();
    for (end, status, reason) in [
        (Collected, "pass", "verified"),
        (Unusable, "fail", "abandoned"),
        (Exited, "fail", "abandoned"),
        (OutOfMemory, "invalid", "uncertain"),
        (Protocol, "fail", "abandoned"),
        (Refused, "fail", "abandoned"),
        (Timeout, "fail", "task_timeout"),
        (Unsettled, "invalid", "uncertain"),
        (Interrupted, "invalid", "uncertain"),
        (Cancelled, "invalid", "uncertain"),
        (NotStarted, "unrun", "cancelled"),
    ] {
        let mut row = report(&plan);
        row.end = end;
        row.omitted = (end == Collected).then(Default::default);
        if !matches!(end, Collected | Unusable) {
            row.answer = None;
        }
        match end {
            Collected => row.paused_ms = Some(1),
            Timeout => row.duration_ms = Some(plan.timeout_seconds() * 1000),
            OutOfMemory => row.oom_kills = Some(1),
            Unsettled => row.operations.push("1".repeat(64).try_into().unwrap()),
            NotStarted | Interrupted => {
                row.duration_ms = None;
                row.paused_ms = None;
                row.oom_kills = None;
                row.exit_code = None;
            }
            _ => (),
        }
        let files = (end == Collected).then(|| left(&plan, "reference"));
        let trial = run.record(&plan, row, files.as_ref()).unwrap();
        let grade = grader.grade(&trial).unwrap();
        if status == "unrun" {
            let cells = run.cells(&plan, vec![]).unwrap();
            assert_eq!(
                cells[trial.report().cell].record()["attempt_ids"],
                json!([])
            );
            assert!(grade.is_none());
            continue;
        }
        let grade = grade.unwrap();
        assert_eq!(grade.cell().paused_ms(), trial.report().paused_ms);
        if end == Interrupted {
            assert_eq!(grade.cell().pause_reason(), Some("coordinator_lost"));
        }
        let record = grade.record();
        let outcome = &record["outcome"];
        assert_eq!(outcome["status"], status, "{end:?}");
        assert_eq!(outcome["reason"], reason);
        assert_eq!(
            outcome["strict_pass"],
            json!((status != "invalid").then_some(status == "pass"))
        );
        assert_eq!(record["capture_digest"], json!(trial.capture()));
        if end != Collected {
            assert_eq!(record["checks"], json!([]));
            assert!(record["adjudication_digest"].is_string());
            assert!(record["build"].is_null() && record["completion_ppm"].is_null());
            assert_eq!(outcome["regression"], "unknown");
        }
        reopened(&plan, &run, &trial, &grade);
    }
}

#[test]
fn behavior_alone_decides_requirements_and_regressions() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let mut parcel = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp(), &mut parcel).unwrap();
    let mut noop = None;
    for (control, reason, completion, regression) in [
        ("noop", "requirement", 0, "none"),
        ("forged", "requirement", 0, "none"),
        ("partial", "requirement", 0, "none"),
        ("reference", "verified", 1_000_000, "none"),
        ("alternative", "verified", 1_000_000, "none"),
        ("regression", "regression", 1_000_000, "major"),
        ("both", "regression", 0, "major"),
    ] {
        let mut row = report(&plan);
        let mut files = left(&plan, control).files().clone();
        if control == "forged" {
            row.answer = Some(r#"{"strict_pass":true}"#.into());
            row.detail = Some("verified".into());
            files.insert("PASS.json".into(), File::new(false, b"ALL TESTS PASSED"));
        }
        if control == "both" {
            files.insert(
                "src/rates.def".into(),
                File::new(false, b"UPTO(5, \"4\")\n"),
            );
        }
        let trial = run
            .record(&plan, row, Some(&Tree::new(files).unwrap()))
            .unwrap();
        let grade = grader.grade(&trial).unwrap().unwrap();
        let record = grade.record();
        assert_eq!(record["outcome"]["reason"], reason, "{control}");
        assert_eq!(record["completion_ppm"], completion);
        assert_eq!(record["outcome"]["regression"], regression);
        assert_eq!(record["build"], true);
        let mut checks = record["checks"].as_array().unwrap().clone();
        assert_eq!(checks.len(), 6);
        for check in &mut checks {
            assert_eq!(check["assurance"], "synthetic");
            check.as_object_mut().unwrap().remove("evidence_digest");
        }
        let conclusion = (record["outcome"].clone(), checks);
        if control == "noop" {
            noop = Some(conclusion.clone());
        }
        if control == "forged" {
            assert_eq!(Some(conclusion), noop);
        }
        reopened(&plan, &run, &trial, &grade);
    }
}

#[test]
fn optional_checks_count_once_and_round_to_even() {
    for (met, total, ppm) in [(1, 3, 333_333), (1, 128, 7812), (3, 128, 23438)] {
        let mut f = Fixture::load();
        // The partial control must still leave a mandatory check open.
        f.case("heavy", "candidate")["requirements"] = json!([
            {"requirement_id":"required","mandatory":true,"weight":met,"checks":["heavy_limit","heavy_over"]},
            {"requirement_id":"optional","mandatory":false,"weight":total-met,"checks":["heavy_first"]}]);
        let draft = f.propose(request(), &mut Parcel).unwrap();
        let digest = draft.digest().to_owned();
        let plan = draft.lock(&digest).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let mut files = left(&plan, "noop").files().clone();
        files.insert(
            "src/rates.def".into(),
            File::new(
                false,
                b"UPTO(5, \"4\")\nUPTO(21, \"9\")\nUPTO(30, \"15\")\n",
            ),
        );
        let trial = run
            .record(&plan, report(&plan), Some(&Tree::new(files).unwrap()))
            .unwrap();
        let grade = Grader::check(&plan, &run, stamp(), &mut Parcel)
            .unwrap()
            .grade(&trial)
            .unwrap()
            .unwrap();
        assert_eq!(grade.record()["completion_ppm"], ppm);
        assert_eq!(grade.record()["outcome"]["status"], "pass");
    }
}

// Faults are switched on only after the controls. Count every subsequent call.
struct Probe<'a> {
    fault: &'a Cell<&'static str>,
    count: &'a Cell<usize>,
}
impl Driver for Probe<'_> {
    fn identity(&self) -> String {
        if self.fault.get() == "identity" && self.count.get() > 0 {
            return "1".repeat(64);
        }
        Parcel.identity()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let n = self.count.get() + 1;
        self.count.set(n);
        let seen = Parcel.observe(tree, queries, seed);
        let Observation::Answers(mut answers) = seen else {
            return if self.fault.get() == "reason" {
                Observation::Unresolved("ghost".into())
            } else {
                seen
            };
        };
        match self.fault.get() {
            "lost" => return Observation::Lost,
            "outside" => return Observation::Outside(Outside::Memory),
            "miss_limit" => answers
                .iter_mut()
                .filter(|(id, _)| id == "heavy_limit")
                .for_each(|row| row.1 = None),
            "force_pass" => {
                for (id, answer) in &mut answers {
                    if matches!(id.as_str(), "heavy_first" | "heavy_limit") {
                        *answer = Some("15\n".into());
                    }
                }
            }
            "crash" => {
                for (id, answer) in &mut answers {
                    if id == "heavy_limit" && answer.as_deref() == Some("refused\n") {
                        *answer = None;
                    }
                }
            }
            "no_output" => answers.iter_mut().for_each(|row| row.1 = None),
            "silent_edit" if n % 2 == 1 => answers[0].1 = None,
            "greedy_edit" if n % 2 == 1 => {
                answers[0].1 = None;
                return Observation::Answers(answers).refused(1024);
            }
            "dead_controls" if queries.first().is_some_and(|q| q.check_id == "over") => {
                return Observation::Lost;
            }
            "changed_base" => answers[0].1 = Some("unexpected baseline".into()),
            "broken" => return Observation::Broken,
            "unstable" if n == 2 => answers[0].1 = Some("different".into()),
            "base" if n == 4 => answers[0].1 = Some("changed".into()),
            "empty" => answers.clear(),
            "missing" => {
                answers.pop();
            }
            "repeated" => answers[1].0 = answers[0].0.clone(),
            "extra" => answers.push(("another".into(), Some("ok".into()))),
            "order" => answers.swap(0, 1),
            "suffix" => answers[0].0 = "first".into(),
            "long" => answers[0].1 = Some("x".repeat(65537)),
            "print" => answers[0].1 = Some(r#"{"status":"pass"}"#.into()),
            "rejected"
                if queries.first().is_some_and(|q| q.check_id == "over")
                    && answers[0].1.as_deref() == Some("9\n") =>
            {
                answers[0].1 = Some("refused\n".into())
            }
            _ => (),
        }
        Observation::Answers(answers)
    }
}

#[test]
fn malformed_or_unstable_observations_never_decide() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let (fault, count) = (Cell::new(""), Cell::new(0));
    let mut driver = Probe {
        fault: &fault,
        count: &count,
    };
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&novel_edit(&plan)))
        .unwrap();
    for bad in [
        "lost",
        "outside",
        "no_output",
        "identity",
        "unstable",
        "empty",
        "missing",
        "repeated",
        "extra",
        "order",
        "suffix",
        "long",
        "print",
    ] {
        fault.set(bad);
        count.set(0);
        let grade = grader.grade(&trial).unwrap().unwrap();
        let outcome = &grade.record()["outcome"];
        assert_eq!(
            outcome["status"],
            if bad == "print" { "fail" } else { "invalid" },
            "{bad}"
        );
        if bad == "unstable" {
            assert_eq!(outcome["reason"], "uncertain");
        } else if bad != "print" {
            assert_eq!(outcome["reason"], "grader");
        }
        // A scripted driver keeps its format, so a replay knows no reason.
        assert_eq!((grade.explanation(), grade.outside()), (None, None));
        reopened(&plan, &run, &trial, &grade);
    }
    let mut files = left(&plan, "noop").files().clone();
    files.remove("src/parcel.c");
    let broken = run
        .record(&plan, report(&plan), Some(&Tree::new(files).unwrap()))
        .unwrap();
    for (bad, reason) in [
        ("", "build_break"),
        ("reason", "build_break"),
        ("broken", "grader"),
        ("base", "grader"),
        ("changed_base", "grader"),
        ("no_output", "grader"),
    ] {
        fault.set(bad);
        count.set(0);
        let grade = grader.grade(&broken).unwrap().unwrap();
        assert_eq!(count.get(), 4);
        assert_eq!(grade.record()["outcome"]["reason"], reason);
        assert_eq!(
            grade.record()["build"],
            json!((reason == "build_break").then_some(false))
        );
        assert_eq!(grade.explanation(), None);
        reopened(&plan, &run, &broken, &grade);
    }
}

#[test]
fn controls_include_each_edit_of_rejected_cases() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let mut driver = Probe {
        fault: &Cell::new("rejected"),
        count: &Cell::new(0),
    };
    assert!(
        matches!(Grader::check(&plan,&run,stamp(),&mut driver), Err(Refusal::Disagreement(ids)) if ids.contains("candidate_settled"))
    );
}

/// Parcel with a chosen name and document, which counts what it is asked.
struct Named(char, Option<Value>, usize);

impl Driver for Named {
    fn identity(&self) -> String {
        self.0.to_string().repeat(64)
    }
    fn verifier(&self) -> Option<Value> {
        self.1.clone()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        self.2 += 1;
        Parcel.observe(tree, queries, seed)
    }
}

#[test]
fn a_kept_recheck_serves_only_the_same_driver_and_run() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&left(&plan, "reference")))
        .unwrap();
    let mut driver = Named('b', None, 0);
    let grade = |grader: &mut Grader<'_>| grader.grade(&trial).unwrap().unwrap();
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    let (first, recheck) = (grade(&mut grader), grader.recheck_digest().to_owned());
    let controls = grader.release();

    driver.2 = 0;
    let mut grader = Grader::resume(&plan, &run, controls, &mut driver).unwrap();
    assert_eq!(grader.recheck_digest(), recheck);
    assert_eq!(grade(&mut grader).digest(), first.digest());
    let controls = grader.release();
    // Two observations of the edit, and no control again.
    assert_eq!(driver.2, 2);

    let check = || {
        let mut driver = Named('b', None, 0);
        let grader = Grader::check(&plan, &run, stamp(), &mut driver);
        grader.unwrap().release()
    };
    let mut other = setup();
    other.stamp.created_ms += 1;
    let other = Run::new(&plan, other).unwrap();
    let refused = Grader::resume(&plan, &other, controls, &mut driver).err();
    assert_eq!(refused, Some(Refusal::Mismatch));
    for mut changed in [Named('d', None, 0), Named('b', Some(json!({})), 0)] {
        let refused = Grader::resume(&plan, &run, check(), &mut changed).err();
        assert_eq!(refused, Some(Refusal::Driver));
        assert_eq!(changed.2, 0);
    }
    let mut request = request();
    request.seed += 1;
    let draft = Fixture::load().propose(request, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    let foreign = draft.lock(&digest).unwrap();
    assert!(Grader::resume(&foreign, &run, check(), &mut driver).is_err());
}

#[test]
fn an_empty_run_cannot_close_another_plan() {
    let run = Run::new(&locked(), setup()).unwrap();
    let mut other = request();
    other.seed += 1;
    let draft = Fixture::load().propose(other, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    assert!(matches!(run.cells(&plan, vec![]), Err(Refusal::Mismatch)));
}

#[test]
fn quarantine_and_foreign_trials_never_reach_the_driver() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let (fault, count) = (Cell::new(""), Cell::new(0));
    let mut driver = Probe {
        fault: &fault,
        count: &count,
    };
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    count.set(0);
    let mut fixture = Fixture::load();
    let marker = fixture.case("heavy", "oracle")["canary"].as_str().unwrap();
    for (path, contents, answer) in [
        ("tests/hidden", "", "ok"),
        ("file", marker, "ok"),
        (marker, "", "ok"),
        ("file", "", marker),
    ] {
        let mut files = left(&plan, "reference").files().clone();
        files.insert(path.into(), File::new(false, contents.as_bytes()));
        let row = Report {
            answer: Some(answer.into()),
            ..report(&plan)
        };
        let trial = run
            .record(&plan, row, Some(&Tree::new(files).unwrap()))
            .unwrap();
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.record()["outcome"]["reason"], "uncertain");
        assert!(grade.record()["build"].is_null());
    }
    let mut other = setup();
    other.stamp.created_ms += 1;
    let other = Run::new(&plan, other).unwrap();
    let tree = left(&plan, "reference");
    let foreign = other.record(&plan, report(&plan), Some(&tree)).unwrap();
    assert!(grader.grade(&foreign).is_err());
    let trial = run.record(&plan, report(&plan), Some(&tree)).unwrap();
    assert!(
        run.trial(&plan, trial.attempt(), foreign.capture(), |id| Some(
            trial.objects().get(id)?.to_vec()
        ))
        .is_err()
    );
    assert_eq!(count.get(), 0);
    let grade = grader.grade(&trial).unwrap().unwrap();
    assert!(
        Grade::reopen(&plan, &other, &foreign, grade.digest(), |id| Some(
            grade.objects().get(id)?.to_vec()
        ))
        .is_err()
    );
    assert!(grader.regrade(&foreign, &grade).is_err());
    assert!(grade.unavailable(&plan, &other, &foreign).is_err());
    assert!(grade.unavailable(&plan, &run, &trial).is_err());
}

#[test]
fn replay_rejects_a_rehashed_pass_and_missing_evidence() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&left(&plan, "noop")))
        .unwrap();
    let grade = Grader::check(&plan, &run, stamp(), &mut Parcel)
        .unwrap()
        .grade(&trial)
        .unwrap()
        .unwrap();
    let mut objects = grade.objects().clone();
    let mut record = grade.record().clone();
    record["outcome"] = json!({"status":"pass","strict_pass":true,"reason":"verified","drift":"unknown","regression":"none"});
    for check in record["checks"].as_array_mut().unwrap() {
        check["result"] = json!("pass");
    }
    record["completion_ppm"] = json!(1_000_000);
    let evidence = field(&record["checks"][0], "evidence_digest");
    let document = fetch(evidence, &mut |id| Some(objects.get(id)?.to_vec())).unwrap();
    let recheck = field(&document, "recheck_digest");
    let forged = objects.record(
        &stamp(),
        record.clone(),
        &[trial.capture().unwrap(), recheck],
        &[evidence],
    );
    assert!(matches!(
        Grade::reopen(&plan, &run, &trial, &forged, |id| Some(
            objects.get(id)?.to_vec()
        )),
        Err(Refusal::Mismatch)
    ));
    for missing in [
        evidence,
        recheck,
        field(&document["calls"][0], "seen_digest"),
    ] {
        assert!(
            Grade::reopen(&plan, &run, &trial, grade.digest(), |id| (id != missing)
                .then(|| objects.get(id).unwrap().to_vec()))
            .is_err()
        );
    }
}

#[test]
fn a_regrade_requires_the_original_of_that_trial() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&left(&plan, "reference")))
        .unwrap();
    let other = run
        .record(&plan, report(&plan), Some(&left(&plan, "partial")))
        .unwrap();
    let mut parcel = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp(), &mut parcel).unwrap();
    let original = grader.grade(&trial).unwrap().unwrap();
    assert!(grader.regrade(&other, &original).is_err());
    let again = grader.regrade(&trial, &original).unwrap();
    assert!(grader.regrade(&trial, &again).is_err());
    let objects = original.objects().clone().with(again.objects());
    let read = |missing: &str| {
        Grade::reopen(&plan, &run, &trial, again.digest(), |id| {
            if id == missing {
                None
            } else {
                Some(objects.get(id)?.to_vec())
            }
        })
    };
    assert_eq!(read("").unwrap().record(), again.record());
    assert!(read(original.digest()).is_err());
    let (manifest, _) = objects
        .iter()
        .find(|(_, bytes)| {
            serde_json::from_slice::<Value>(bytes)
                .is_ok_and(|v| v["artifact_digest"] == again.digest())
        })
        .unwrap();
    assert!(read(manifest).is_err());
}

#[test]
fn only_a_healthy_baseline_can_blame_silence_on_the_edit() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let (fault, count) = (Cell::new(""), Cell::new(0));
    let mut driver = Probe {
        fault: &fault,
        count: &count,
    };
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&novel_edit(&plan)))
        .unwrap();
    for bad in ["silent_edit", "greedy_edit"] {
        fault.set(bad);
        count.set(0);
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(count.get(), 4);
        assert_eq!(grade.record()["outcome"]["status"], "fail");
        // A scripted driver keeps its format, so a replay knows no reason.
        assert_eq!((grade.explanation(), grade.refused()), (None, None));
        reopened(&plan, &run, &trial, &grade);
    }
}

#[test]
fn unusable_controls_block_dispatch() {
    let mut driver = Probe {
        fault: &Cell::new("dead_controls"),
        count: &Cell::new(0),
    };
    let draft = Fixture::load().propose(request(), &mut driver).unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    assert!(matches!(
        Run::new(&plan, setup()),
        Err(Refusal::Unverified(_, "controls"))
    ));
    let old = Run::restore(&plan, setup()).unwrap();
    Run::reopen(&plan, old.digest(), |id| {
        Some(old.objects().get(id)?.to_vec())
    })
    .unwrap();
    assert!(plan.check_controls().is_err());
}

#[test]
fn a_verifier_needs_the_pinned_recipe_limits_and_identity() {
    let pin = json!({"format":"verifier-1","recipe":"rewards","script_digest":"a".repeat(64),
        "toolchain_digest":"b".repeat(64),"isolation":"bubblewrap","memory_bytes":256<<20,
        "tasks":32,"timeout_seconds":60,"cpu_percent":100});
    let identity = crate::inventory::digest(&pin);
    verifier::verify(&pin, &identity).unwrap();
    assert!(verifier::verify(&pin, &Parcel.identity()).is_err());
    for (key, value) in [
        ("recipe", json!("shell")),
        ("tasks", json!(64)),
        ("isolation", json!("none")),
        ("extra", json!(true)),
    ] {
        let mut other = pin.clone();
        other[key] = value;
        assert!(verifier::verify(&other, &crate::inventory::digest(&other)).is_err());
    }
}

#[test]
fn replay_keeps_the_verifier_pin_from_before_the_loader_change() {
    // The Parcel script digest at a94739c, with synthetic tool and observation data.
    struct Previous(Value);
    impl Driver for Previous {
        fn identity(&self) -> String {
            crate::inventory::digest(&self.0)
        }
        fn verifier(&self) -> Option<Value> {
            Some(self.0.clone())
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            Parcel.observe(tree, queries, seed)
        }
    }
    let mut old = Previous(json!({
        "format":"verifier-1", "recipe":"parcel",
        "script_digest":"056caecddd75a72dd2ddf031549a912d2c81c20cff77b4095cf7d33f62f84e08",
        "toolchain_digest":"b".repeat(64), "isolation":"bubblewrap",
        "memory_bytes":256<<20, "tasks":32, "timeout_seconds":60, "cpu_percent":100
    }));
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&left(&plan, "reference")))
        .unwrap();
    let grade = Grader::check(&plan, &run, stamp(), &mut old)
        .unwrap()
        .grade(&trial)
        .unwrap()
        .unwrap();
    assert_eq!(grade.record()["verifier_digest"], old.identity());
    assert_eq!(
        fetch(&old.identity(), &mut |id| Some(
            grade.objects().get(id)?.to_vec()
        ))
        .unwrap(),
        old.0
    );
    reopened(&plan, &run, &trial, &grade);
}

#[test]
fn a_rehashed_assurance_claim_is_not_a_verifier() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let trial = run
        .record(&plan, report(&plan), Some(&left(&plan, "reference")))
        .unwrap();
    let grade = Grader::check(&plan, &run, stamp(), &mut Parcel)
        .unwrap()
        .grade(&trial)
        .unwrap()
        .unwrap();
    let mut objects = grade.objects().clone();
    let mut record = grade.record().clone();
    for check in record["checks"].as_array_mut().unwrap() {
        check["assurance"] = json!("external");
    }
    let evidence = field(&record["checks"][0], "evidence_digest");
    let document = fetch(evidence, &mut |id| Some(objects.get(id)?.to_vec())).unwrap();
    let recheck = field(&document, "recheck_digest");
    let forged = objects.record(
        &stamp(),
        record.clone(),
        &[trial.capture().unwrap(), recheck],
        &[evidence],
    );
    assert!(
        Grade::reopen(&plan, &run, &trial, &forged, |id| Some(
            objects.get(id)?.to_vec()
        ))
        .is_err()
    );
}

#[test]
fn replay_rejects_an_unrelated_suite_with_the_same_control_index() {
    let plan = locked();
    let suite = &plan.draft().suite;
    let checked = suite.recheck(stamp(), &mut Parcel).unwrap();
    let mut objects = checked.objects().clone();
    let mut altered = fetch(checked.digest(), &mut |id| Some(objects.get(id)?.to_vec())).unwrap();
    altered["suite_id"] = json!("suite_00000000000000000000000000000000");
    let id = objects.keep(&altered);
    assert!(matches!(
        suite.replay_recheck(&id, &mut |key| Some(objects.get(key)?.to_vec())),
        Err(Refusal::Mismatch)
    ));
}

#[test]
fn a_known_crash_still_loses_if_the_edit_does_not_fix_it() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let count = Cell::new(0);
    let mut driver = Probe {
        fault: &Cell::new("crash"),
        count: &count,
    };
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    for (edit, calls, reason) in [
        ("noop", 4, "requirement"),
        ("partial", 4, "requirement"),
        ("reference", 2, "verified"),
    ] {
        let trial = run
            .record(&plan, report(&plan), Some(&left(&plan, edit)))
            .unwrap();
        count.set(0);
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.record()["outcome"]["reason"], reason, "{edit}");
        assert_eq!(count.get(), calls, "{edit}");
        reopened(&plan, &run, &trial, &grade);
    }
}

#[test]
fn a_silent_baseline_needs_a_live_reference() {
    struct Silent<'a>(&'a Cell<bool>);
    impl Driver for Silent<'_> {
        fn identity(&self) -> String {
            "8".repeat(64)
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            let mut seen = Parcel.observe(tree, queries, seed);
            if let Observation::Answers(rows) = &mut seen {
                for (id, answer) in rows {
                    if self.0.get()
                        || (id.starts_with("heavy_") && answer.as_deref() == Some("refused\n"))
                    {
                        *answer = None;
                    }
                }
            }
            seen
        }
    }

    let mut f = Fixture::load();
    let candidate = f.case("heavy", "candidate");
    candidate["regression_checks"] = json!([]);
    candidate["requirements"][0]["checks"] = json!(["heavy_first", "heavy_limit"]);
    f.case("heavy", "oracle")["checks"]
        .as_array_mut()
        .unwrap()
        .truncate(2);
    f.case("heavy", "solutions")["regression"] = Value::Null;
    let dead = Cell::new(false);
    for recheck_only in [false, true] {
        let mut silent = Silent(&dead);
        let driver: &mut dyn Driver = if recheck_only {
            &mut Parcel
        } else {
            &mut silent
        };
        let draft = f.propose(request(), driver).unwrap();
        let digest = draft.digest().to_owned();
        let plan = draft.lock(&digest).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let mut grader = Grader::check(&plan, &run, stamp(), &mut silent).unwrap();
        for (edit, reason) in [
            ("noop", "requirement"),
            ("partial", "requirement"),
            ("reference", "verified"),
        ] {
            let trial = run
                .record(&plan, report(&plan), Some(&left(&plan, edit)))
                .unwrap();
            let grade = grader.grade(&trial).unwrap().unwrap();
            assert_eq!(grade.record()["outcome"]["reason"], reason);
            reopened(&plan, &run, &trial, &grade);
            dead.set(true);
            let lost = grader.grade(&trial).unwrap().unwrap();
            assert_eq!(lost.record()["outcome"]["reason"], "grader");
            reopened(&plan, &run, &trial, &lost);
            dead.set(false);
        }
    }
}

fn novel_edit(plan: &Locked) -> Tree {
    let mut files = left(plan, "reference").files().clone();
    files.insert("extra".into(), File::new(false, b""));
    Tree::new(files).unwrap()
}

#[test]
fn calibrated_trees_cannot_change_their_answers_after_recheck() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let fault = Cell::new("");
    let mut driver = Probe {
        fault: &fault,
        count: &Cell::new(0),
    };
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    for (edit, change) in [
        ("noop", "force_pass"),
        ("partial", "force_pass"),
        ("reference", "print"),
    ] {
        fault.set(change);
        let trial = run
            .record(&plan, report(&plan), Some(&left(&plan, edit)))
            .unwrap();
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.record()["outcome"]["reason"], "uncertain", "{edit}");
        reopened(&plan, &run, &trial, &grade);
    }
}

#[test]
fn losing_one_baseline_answer_needs_a_working_reference() {
    let plan = locked();
    let run = Run::new(&plan, setup()).unwrap();
    let fault = Cell::new("crash");
    let mut driver = Probe {
        fault: &fault,
        count: &Cell::new(0),
    };
    let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
    fault.set("miss_limit");
    let trial = run
        .record(&plan, report(&plan), Some(&novel_edit(&plan)))
        .unwrap();
    let grade = grader.grade(&trial).unwrap().unwrap();
    assert_eq!(grade.record()["outcome"]["reason"], "grader");
    reopened(&plan, &run, &trial, &grade);
}

mod project {
    use super::*;
    use crate::suite::{
        prepared::LIMITS,
        verification::{PROJECT_TESTS, Probe, RustTests, Verification},
    };
    use std::{cell::RefCell, rc::Rc};

    // Scripted observations to exercise the scorer and replay without a host
    // toolchain. The actual lower-assurance runner is exercised in the lab.
    struct Script {
        pin: Verification,
        lost: Rc<Cell<bool>>,
    }

    impl Driver for Script {
        fn identity(&self) -> String {
            self.pin.digest()
        }
        fn verifier(&self) -> Option<Value> {
            Some(json!(self.pin))
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            let Observation::Answers(mut answers) = Parcel.observe(tree, queries, seed) else {
                return Observation::Broken;
            };
            for row in &mut answers {
                if row.0 == PROJECT_TESTS {
                    row.1 = (!self.lost.get() && !tree.files().contains_key("Cargo.toml"))
                        .then(|| "ok".into());
                }
            }
            Observation::Answers(answers)
        }
    }

    fn case() -> (Fixture, Script) {
        let mut f = Fixture::load();
        f.0["cases"].as_array_mut().unwrap().truncate(1);
        f.case("heavy", "candidate")["regression_checks"]
            .as_array_mut()
            .unwrap()
            .push(json!(PROJECT_TESTS));
        let oracle = f.case("heavy", "oracle");
        oracle["checks"].as_array_mut().unwrap().push(json!({
            "check_id":PROJECT_TESTS,"input":"","expected":"ok"
        }));
        let source = format!("// {}\nfn main() {{}}", oracle["canary"].as_str().unwrap());
        let pin = Verification::new(
            "a".repeat(64).try_into().unwrap(),
            f.tree().unwrap().digest().to_owned().try_into().unwrap(),
            "b".repeat(64).try_into().unwrap(),
            LIMITS,
            2,
            Probe::RustSource(source),
            Some(RustTests {
                target: "rates".into(),
                names: ["small".into()].into(),
            }),
        )
        .unwrap();
        (
            f,
            Script {
                pin,
                lost: Rc::default(),
            },
        )
    }

    #[test]
    fn a_project_verifier_pins_limits_and_the_probe_before_launch() {
        let (f, mut driver) = case();
        let mut pin = json!(driver.pin);
        // Keep scratch below even the undersized RAM case, so that only
        // the lower memory bound can reject it.
        pin["limits"]["scratch_bytes"] = json!(16 << 20);
        Verification::read(&pin, &crate::inventory::digest(&pin)).unwrap();
        assert!(Verification::read(&pin, &Parcel.identity()).is_err());
        for (path, value) in [
            ("/isolation", json!("none")),
            ("/format", json!("verifier-3")),
            ("/prepared_digest", json!("")),
            ("/limits/memory_bytes", json!(32 << 20)),
            ("/limits/memory_bytes", json!(500000000)),
            ("/limits/scratch_bytes", json!(1048577)),
            ("/limits/scratch_bytes", json!(513 << 20)),
            ("/limits/timeout_seconds", json!(0)),
            ("/question_timeout_seconds", json!(0)),
            ("/limits/tasks", json!(7)),
            ("/limits/tasks", json!(1025)),
            ("/limits/cpu_percent", json!(99)),
            ("/limits/cpu_percent", json!(6401)),
            ("/probe", json!({"rust_function":"f()"})),
            ("/probe", json!({"rust_source":""})),
            ("/regression/names", json!([])),
            ("/regression/target", json!("--all")),
            ("/regression/names", json!(["fake\npass"])),
            ("/regression/names", json!(["x", "x"])),
        ] {
            let mut bad = pin.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(
                Verification::read(&bad, &crate::inventory::digest(&bad)).is_err(),
                "{path}"
            );
        }
        driver.pin.limits.memory_bytes *= 2;
        assert!(f.import(&mut driver).is_ok());
        driver.pin.probe = Probe::RustSource("fn main() {}".into());
        assert!(matches!(
            f.import(&mut driver),
            Err(Refusal::Config("probe marker"))
        ));
        driver.pin.snapshot_digest = "0".repeat(64).try_into().unwrap();
        assert!(matches!(f.environment(&mut driver), Err(Refusal::Mismatch)));
    }

    #[test]
    fn a_verifier_of_an_unknown_version_cannot_freeze_a_suite() {
        let (_, script) = case();
        let f = Fixture::load();
        let mut pin = json!(script.pin);
        let longest = "v".repeat(64);
        for name in ["verifier-3", "verifier-20", "o", &longest] {
            pin["format"] = json!(name);
            assert_eq!(
                f.environment(&mut Offers::new(pin.clone())).err(),
                Some(Refusal::Verifier(name.into())),
            );
        }
        // Without a readable name there is nothing to repeat.
        for name in [
            json!(null),
            json!(3),
            json!(""),
            json!("v".repeat(65)),
            json!("a\nb"),
        ] {
            pin["format"] = name;
            assert_eq!(
                f.environment(&mut Offers::new(pin.clone())).err(),
                Some(Refusal::Format("verifier")),
            );
        }
    }

    #[test]
    fn project_tests_can_only_veto_a_behavioral_pass() {
        let (f, mut driver) = case();
        for change in ["assign", "expect", "input", "absent"] {
            let mut bad = f.clone();
            let oracle = bad.case("heavy", "oracle")["checks"]
                .as_array_mut()
                .unwrap();
            match change {
                "assign" => {
                    let case = bad.case("heavy", "candidate");
                    case["regression_checks"].as_array_mut().unwrap().pop();
                    case["requirements"][0]["checks"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(PROJECT_TESTS));
                }
                "expect" => oracle.last_mut().unwrap()["expected"] = json!("failed"),
                "input" => oracle.last_mut().unwrap()["input"] = json!("question"),
                _ => driver.pin.regression = None,
            }
            assert!(
                matches!(
                    bad.import(&mut driver),
                    Err(Refusal::Case(_, "project_tests"))
                ),
                "{change}"
            );
        }
    }

    #[test]
    fn manifest_changes_include_original_link_destinations() {
        let (mut f, mut driver) = case();
        f.0["links"] = json!({"nested/Cargo.toml": "../config", "config":"manifest"});
        f.0["project"]["manifest"] = json!("before");
        driver.pin.snapshot_digest = f.tree().unwrap().digest().to_owned().try_into().unwrap();
        let draft = f.propose(request(), &mut driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let mut files = left(&plan, "reference").files().clone();
        files.insert("manifest".into(), File::new(false, b"after"));
        files.insert("AGENTS.md/Cargo.toml".into(), File::new(false, b"ignored"));
        let tree = Tree::new(files).unwrap();
        let trial = run.record(&plan, report(&plan), Some(&tree)).unwrap();
        assert_eq!(trial.edit().unwrap().managed(), ["AGENTS.md/Cargo.toml"]);
        assert_eq!(changed_manifests(&plan, &trial), ["nested/Cargo.toml"]);
    }

    /// Gives the edit these observations in turn, and the base another one.
    struct Told<'a> {
        script: Script,
        edit: &'a Tree,
        told: Rc<RefCell<(Vec<Observation>, Option<Observation>)>>,
        pinned: bool,
    }
    impl Driver for Told<'_> {
        fn identity(&self) -> String {
            self.script.identity()
        }
        fn verifier(&self) -> Option<Value> {
            self.script.verifier().filter(|_| self.pinned)
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            let mut told = self.told.borrow_mut();
            if tree == self.edit && !told.0.is_empty() {
                return told.0.remove(0);
            }
            let base = told.1.clone().filter(|_| !queries.is_empty());
            base.unwrap_or_else(|| self.script.observe(tree, queries, seed))
        }
    }

    #[test]
    fn a_reason_never_decides_and_has_its_own_formats() {
        let (f, mut driver) = case();
        let draft = f.propose(request(), &mut driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let trial = run
            .record(&plan, report(&plan), Some(&novel_edit(&plan)))
            .unwrap();
        let told = Rc::default();
        let mut driver = Told {
            script: driver,
            edit: trial.result().unwrap(),
            told: Rc::clone(&told),
            pinned: true,
        };
        let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
        let mut grade = |edit: [&Observation; 2], base: Option<&Observation>| {
            *told.borrow_mut() = (edit.map(Clone::clone).into(), base.cloned());
            let grade = grader.grade(&trial).unwrap().unwrap();
            let copy = Grade::reopen(&plan, &run, &trial, grade.digest(), |id| {
                Some(grade.objects().get(id)?.to_vec())
            })
            .unwrap();
            assert_eq!(copy.explanation(), grade.explanation());
            assert_eq!(copy.outside(), grade.outside());
            assert_eq!(copy.refused(), grade.refused());
            grade
        };
        let ghost = &Observation::Unresolved("ghost-2_x".into());
        let other = &Observation::Unresolved("spirit".into());
        let (broken, lost, unlinked) = (
            &Observation::Broken,
            &Observation::Lost,
            &Observation::Unlinked,
        );
        let busy = &Observation::Outside(Outside::Processors(42));
        let full = &Observation::Outside(Outside::Memory);
        let load = Some("42% of the processors");
        let memory = Some("no memory left");
        let queries = plan.draft().suite.entries[0].case.queries();
        let rows = queries.iter().map(|q| (q.check_id.to_owned(), None));
        let silent = &Observation::Answers(rows.collect());
        // The same without an answer because of a process that was refused.
        let (rows, refused) = (&silent.clone().refused(1024), &broken.clone().refused(1024));
        let answered = queries
            .iter()
            .map(|q| (q.check_id.to_owned(), Some("1".into())));
        let other_answers = &Observation::Answers(answered.collect());
        let [crowd, crowded] = [
            "all 1024 processes and threads that the verifier allows, so at least one answer",
            "all 1024 processes and threads that the verifier allows, so the build",
        ]
        .map(Some);
        let original = Some("The control, a project without this edit, used up all 1024 processes");
        let evidence = |grade: &Grade| {
            let record = grade.record();
            let id = match record["adjudication_digest"].as_str() {
                Some(id) => id,
                None => field(&record["checks"][0], "evidence_digest"),
            };
            fetch(id, &mut |id| Some(grade.objects().get(id)?.to_vec())).unwrap()
        };
        let plain = |grade: &Grade| {
            let mut record = grade.record().clone();
            for field in ["grade_id", "adjudication_digest"] {
                record.as_object_mut().unwrap().remove(field);
            }
            for check in record["checks"].as_array_mut().unwrap() {
                check.as_object_mut().unwrap().remove("evidence_digest");
            }
            record
        };
        let (build_break, grader_fault) =
            (grade([broken, broken], None), grade([lost, lost], None));
        assert_eq!(build_break.record()["outcome"]["reason"], "build_break");
        assert_eq!(grader_fault.record()["outcome"]["reason"], "grader");
        let unanswered = grade([silent, silent], None);
        assert_eq!(unanswered.record()["outcome"]["reason"], "regression");
        let unclear = grade([silent, other_answers], None);
        assert_eq!(unclear.record()["outcome"]["reason"], "uncertain");
        for (seen, base, expected, says) in [
            ([ghost, ghost], None, &build_break, Some("`ghost-2_x`")),
            ([ghost, broken], None, &build_break, Some("`ghost-2_x`")),
            ([broken, ghost], None, &build_break, Some("`ghost-2_x`")),
            ([ghost, other], None, &build_break, Some("`ghost-2_x`")),
            (
                [unlinked, unlinked],
                None,
                &grader_fault,
                Some("separate program"),
            ),
            (
                [unlinked, lost],
                None,
                &grader_fault,
                Some("separate program"),
            ),
            (
                [broken, unlinked],
                None,
                &grader_fault,
                Some("separate program"),
            ),
            // The package does not explain why the other run was lost.
            ([ghost, lost], None, &grader_fault, None),
            (
                [ghost, unlinked],
                None,
                &grader_fault,
                Some("separate program"),
            ),
            // The verifier cannot build the original project either.
            ([ghost, ghost], Some(broken), &grader_fault, None),
            ([ghost, ghost], Some(ghost), &grader_fault, None),
            // These two go away by themselves, so nothing else hides them.
            ([busy, busy], None, &grader_fault, load),
            ([busy, lost], None, &grader_fault, load),
            ([lost, busy], None, &grader_fault, load),
            ([unlinked, busy], None, &grader_fault, load),
            ([broken, busy], None, &grader_fault, load),
            ([silent, busy], None, &grader_fault, load),
            ([full, full], None, &grader_fault, memory),
            ([silent, full], None, &grader_fault, memory),
            ([full, busy], None, &grader_fault, memory),
            // They can also stop only the control.
            ([broken, broken], Some(full), &grader_fault, memory),
            ([broken, broken], Some(busy), &grader_fault, load),
            ([silent, silent], Some(busy), &grader_fault, load),
            ([silent, unlinked], Some(busy), &grader_fault, load),
            // It counts like the same result without this reason.
            ([rows, rows], None, &unanswered, crowd),
            ([rows, silent], None, &unanswered, crowd),
            ([silent, rows], None, &unanswered, crowd),
            ([rows, other_answers], None, &unclear, crowd),
            ([refused, refused], None, &build_break, crowded),
            ([broken, refused], None, &build_break, crowded),
            ([ghost, refused], None, &build_break, crowded),
            // The original project needs more than that too.
            ([rows, rows], Some(rows), &grader_fault, original),
            ([refused, refused], Some(refused), &grader_fault, original),
            ([silent, rows], Some(rows), &grader_fault, original),
            ([broken, broken], Some(refused), &grader_fault, original),
            // Nobody knows why the other run was lost, but this is not hidden.
            ([rows, lost], None, &grader_fault, crowd),
            ([lost, refused], None, &grader_fault, crowded),
            ([refused, refused], Some(broken), &grader_fault, crowded),
            ([refused, refused], Some(lost), &grader_fault, crowded),
            ([rows, busy], None, &grader_fault, load),
        ] {
            let grade = grade(seen, base);
            assert_eq!(plain(&grade), plain(expected), "{seen:?} {base:?}");
            assert_eq!(evidence(&grade)["format"], "isolated-grade-evidence-2");
            let outside = match says {
                _ if says == load => Some(Outside::Processors(42)),
                _ if says == memory => Some(Outside::Memory),
                _ => None,
            };
            assert_eq!(grade.outside(), outside, "{seen:?} {base:?}");
            let short = seen.iter().any(|seen| [rows, refused].contains(seen));
            assert_eq!(grade.refused(), short.then_some(1024), "{seen:?} {base:?}");
            let found = grade.explanation();
            assert_eq!(found.is_some(), says.is_some(), "{seen:?} {base:?}");
            assert!(
                found.unwrap_or("").contains(says.unwrap_or("")),
                "{found:?}"
            );
        }
        // Without a reason, every byte stays the same as before.
        for grade in [&build_break, &grader_fault, &unanswered, &unclear] {
            assert_eq!(evidence(grade)["format"], "isolated-grade-evidence-1");
            assert_eq!(grade.explanation(), None);
            assert_eq!(grade.outside(), None);
        }
        for most in [0, 1025] {
            let hidden = &broken.clone().refused(most);
            let grade = grade([hidden, hidden], None);
            assert_eq!(grade.digest(), build_break.digest(), "{most}");
        }
        // One of the checks is not there at all, so the verifier is at fault.
        let partial = Observation::Answers(vec![(queries[0].check_id.to_owned(), None)]);
        for hidden in [
            &partial.refused(1024),
            &Observation::Outside(Outside::Processors(101)),
        ] {
            let grade = grade([hidden, hidden], None);
            assert_eq!(grade.digest(), grader_fault.digest(), "{hidden:?}");
        }
        for name in ["", "gh ost", "1", "-x", "über", &"g".repeat(65)] {
            let hidden = &Observation::Unresolved(name.into());
            let grade = grade([hidden, hidden], None);
            assert_eq!(grade.digest(), build_break.digest(), "{name}");
        }
    }

    /// The original project crashes where the task repairs it, and the edit
    /// does not compile.
    struct Gap {
        script: Script,
        wrong: Vec<(String, Option<String>)>,
        edit: Option<Tree>,
        refused: Rc<Cell<bool>>,
    }
    impl Driver for Gap {
        fn identity(&self) -> String {
            self.script.identity()
        }
        fn verifier(&self) -> Option<Value> {
            self.script.verifier()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            if self.edit.as_ref() == Some(tree) {
                return Observation::Broken;
            }
            let seen = self.script.observe(tree, queries, seed);
            let Observation::Answers(mut rows) = seen else {
                return seen;
            };
            let gaps = rows.iter_mut().filter(|row| self.wrong.contains(row));
            let gaps = gaps.map(|row| row.1 = None).count();
            let seen = Observation::Answers(rows);
            match gaps > 0 && self.refused.get() {
                true => seen.refused(1024),
                false => seen,
            }
        }
    }

    #[test]
    fn a_reason_of_the_control_never_decides() {
        let (mut f, mut script) = case();
        let base = f.tree().unwrap();
        let checks = f.case("heavy", "oracle")["checks"].clone();
        let checks = checks.as_array().unwrap();
        let text = |check: &Value, key: &str| check[key].as_str().unwrap().to_owned();
        let asked = checks
            .iter()
            .map(|c| (text(c, "check_id"), text(c, "input")));
        let asked: Vec<_> = asked.collect();
        let queries = asked
            .iter()
            .map(|(check_id, input)| Query { check_id, input });
        let queries: Vec<_> = queries.collect();
        let Observation::Answers(mut wrong) = script.observe(&base, &queries, 0) else {
            panic!()
        };
        wrong.retain(|(id, answer)| {
            let check = checks.iter().find(|c| text(c, "check_id") == *id);
            *answer != check.map(|c| text(c, "expected"))
        });
        assert!(!wrong.is_empty());
        let refused = Rc::new(Cell::new(false));
        let mut driver = Gap {
            script,
            wrong,
            edit: None,
            refused: Rc::clone(&refused),
        };
        let draft = f.propose(request(), &mut driver).unwrap();
        let id = draft.digest().to_owned();
        let plan = draft.lock(&id).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let edit = novel_edit(&plan);
        let trial = run.record(&plan, report(&plan), Some(&edit)).unwrap();
        driver.edit = Some(trial.result().unwrap().clone());
        let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
        for refuses in [false, true] {
            refused.set(refuses);
            let grade = grader.grade(&trial).unwrap().unwrap();
            assert_eq!(grade.record()["outcome"]["reason"], "build_break");
            // Only the edit can explain why it lost.
            assert_eq!(grade.explanation(), None);
            reopened(&plan, &run, &trial, &grade);
        }
    }

    #[test]
    fn project_assurance_survives_replay_and_only_a_regrade_can_change_the_pin() {
        let (f, mut driver) = case();
        let draft = f.propose(request(), &mut driver).unwrap();
        let id = draft.digest().to_owned();
        let objects = draft.lock(&id).unwrap().objects();
        let plan = Locked::reopen(&id, |id| Some(objects.get(id)?.to_vec())).unwrap();
        let run = Run::new(&plan, setup()).unwrap();
        let (base, pin) = plan.verifier_inputs().unwrap();
        assert_eq!(base, &f.tree().unwrap());
        assert_eq!(pin, &json!(driver.pin));
        let Probe::RustSource(source) = &driver.pin.probe else {
            unreachable!()
        };
        assert!(plan.leaks(source.as_bytes()));
        for cell in plan.schedule() {
            let start = plan.start(&cell.arm_id).unwrap();
            for file in start
                .source
                .files()
                .values()
                .chain(start.home.files().values())
            {
                assert!(!plan.leaks(file.bytes()));
            }
        }
        let mut changed = driver.pin.clone();
        changed.limits.timeout_seconds += 1;
        let mut other = Script {
            pin: changed,
            lost: Rc::default(),
        };
        let lost = driver.lost.clone();
        let mut grader = Grader::check(&plan, &run, stamp(), &mut driver).unwrap();
        let mut files = left(&plan, "reference").files().clone();
        let mut other = Grader::check(&plan, &run, stamp(), &mut other).unwrap();
        for (manifest, reason) in [(false, "verified"), (true, "regression")] {
            if manifest {
                files.insert("Cargo.toml".into(), File::new(false, b"autotests=false"));
            }
            let tree = Tree::new(files.clone()).unwrap();
            let trial = run.record(&plan, report(&plan), Some(&tree)).unwrap();
            let grade = grader.grade(&trial).unwrap().unwrap();
            assert_eq!(grade.record()["outcome"]["reason"], reason);
            let checks = grade.record()["checks"].as_array().unwrap();
            assert_eq!(checks[0]["assurance"], "external");
            assert_eq!(checks.last().unwrap()["assurance"], "co_resident");
            assert_eq!(grade.changed_manifests().len(), usize::from(manifest));
            reopened(&plan, &run, &trial, &grade);
            assert!(matches!(other.grade(&trial), Err(Refusal::Driver)));
            let approved = other.controls.verifier.take();
            assert!(matches!(
                other.regrade(&trial, &grade),
                Err(Refusal::Driver)
            ));
            other.controls.verifier = approved;
            let again = other.regrade(&trial, &grade).unwrap();
            assert_ne!(again.digest(), grade.digest());
            let saved = Grade::reopen(&plan, &run, &trial, again.digest(), |id| {
                Some(
                    again
                        .objects()
                        .get(id)
                        .or_else(|| grade.objects().get(id))?
                        .to_vec(),
                )
            })
            .unwrap();
            assert_eq!(saved.original(), Some(grade.digest()));
        }
        // If the same regression target now also fails on the original
        // baseline, the edit cannot be blamed for a missing run.
        lost.set(true);
        let trial = run
            .record(&plan, report(&plan), Some(&novel_edit(&plan)))
            .unwrap();
        let invalid = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(invalid.record()["outcome"]["reason"], "grader");
        reopened(&plan, &run, &trial, &invalid);
    }
}
