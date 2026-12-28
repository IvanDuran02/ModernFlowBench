use super::*;
use modernflowbench_core::inventory::worker;

fn mock(input: &[u8]) -> Result<Vec<u8>> {
    Ok(worker(input).unwrap())
}

#[test]
fn offline_replay() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    let demo = run(&mut db, "demo", mock)?;
    let expected: Value =
        serde_json::from_str(include_str!("../../../plan/m0/examples/report.json"))?;
    assert_eq!(demo.report, expected);
    for line in include_str!("../../../plan/m0/examples/local.jsonl").lines() {
        let present: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM objects WHERE body=?)",
            [line.as_bytes()],
            |r| r.get(0),
        )?;
        assert!(present, "{line}");
    }
    db.execute_batch("PRAGMA reverse_unordered_selects=ON; PRAGMA query_only=ON;")?;
    for _ in 0..2 {
        assert_eq!(replay(&mut db, "demo")?.report, expected);
    }
    Ok(())
}

#[test]
fn matrix_hole() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    let demo = run(&mut db, "demo", mock)?;
    let frozen = Candidate::load().unwrap().validate().unwrap().freeze();
    let design = Design::lock(
        &mut Journal::reopen(&mut db)?,
        &frozen,
        &Namespace::checked("demo")?,
    )?;
    let id = Namespace::checked("demo")?;
    let mut cells = demo.cells;
    cells.reverse();
    assert_eq!(analyze(&design, &id, &cells)?, demo.report);
    let mut drift = cells.clone();
    drift[0]["outcome"]["drift"] = json!("mismatch");
    let unmatched = analyze(&design, &id, &drift)?;
    assert_eq!(unmatched["classification"], "unmatched");
    assert!(unmatched["delta_ppm"].is_null());
    assert_eq!(
        unmatched["reason_codes"],
        json!(["synthetic", "one_family", "drift"])
    );
    let mismatch = Demo {
        report: unmatched,
        cells: drift,
    };
    assert!(render::html(&mismatch).contains("Unmatched workflows"));
    assert!(render::summary(&mismatch).contains("Unmatched workflows"));
    let mut missing = cells.clone();
    missing[0]["usage"]["cost_usd_micros"] = json!({"value":null,"reason":"missing"});
    assert!(analyze(&design, &id, &missing)?["arms"][0]["total_usd_micros"].is_null());
    missing[0]["run_id"] = json!("another_run");
    assert!(analyze(&design, &id, &missing).is_err());
    cells[0]["outcome"] = json!({"status":"invalid","strict_pass":null,"reason":"grader","drift":"matched","regression":"unknown"});
    let partial = analyze(&design, &id, &cells)?;
    assert_eq!(partial["evaluation_exit_code"], 3);
    assert_eq!(partial["classification"], "incomplete");
    assert_eq!(partial["arms"][0]["scheduled"], 2);
    assert!(partial["delta_ppm"].is_null());
    assert!(partial["arms"][0]["observed_per_delivery_usd_micros"].is_null());
    cells.push(cells[0].clone());
    assert!(analyze(&design, &id, &cells).is_err());
    cells.pop();
    cells[0]["cell"]["repetition"] = json!(3);
    assert!(analyze(&design, &id, &cells).is_err());
    cells.remove(0);
    assert!(analyze(&design, &id, &cells).is_err());
    Ok(())
}

#[test]
fn forged_frozen() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    let expected = run(&mut db, "demo", mock)?.report;
    for mutation in [
        "PRAGMA user_version=99",
        "ALTER TABLE events ADD COLUMN extra TEXT",
        "INSERT INTO objects VALUES('bad',x'7b7d')",
        "INSERT INTO events SELECT 'revision/report',record,manifest FROM events WHERE slot='run'",
        "INSERT INTO events SELECT 'extra',record,manifest FROM events WHERE slot='run'",
        "UPDATE events SET record=manifest WHERE slot='suite'",
        "UPDATE events SET manifest=(SELECT manifest FROM events WHERE slot='run') WHERE slot='plan'",
        "DELETE FROM events WHERE slot='validation'",
        "UPDATE objects SET body=x'7b7d' WHERE digest=(SELECT record FROM events WHERE slot='candidate')",
        "UPDATE dispatch SET output=NULL",
        "UPDATE events SET record=(SELECT record FROM events WHERE slot='run') WHERE slot='report'",
    ] {
        let mut copy = Connection::open_in_memory()?;
        run(&mut copy, "demo", mock)?;
        copy.execute_batch(mutation)?;
        assert!(replay(&mut copy, "demo").is_err(), "{mutation}");
    }
    assert_eq!(replay(&mut db, "demo")?.report, expected);
    Ok(())
}

#[test]
fn interrupted_after_dispatch() -> Result<()> {
    for failure in 1..=4 {
        let mut db = Connection::open_in_memory()?;
        let mut calls = 0;
        let demo = run(&mut db, "demo", |input| {
            calls += 1;
            if calls == failure {
                return Err("interrupted".into());
            }
            mock(input)
        })?;
        assert_eq!(calls, failure);
        assert_eq!(demo.cells.len(), 4);
        assert_eq!(demo.report["evaluation_exit_code"], 3);
        assert_eq!(
            demo.report["reason_codes"],
            json!(["synthetic", "one_family", "missing_grade"])
        );
        let interrupted = &demo.cells[failure - 1];
        assert_eq!(
            interrupted["outcome"],
            json!({"reason":"uncertain","status":"invalid","drift":"unknown","strict_pass":null,"regression":"unknown"})
        );
        assert_eq!(
            interrupted["usage"]["duration_ms"],
            json!({"value":null,"reason":"missing"})
        );
        let id = interrupted["attempt_ids"][0].as_str().unwrap();
        let record = |kind: &str| -> Result<Value> {
            let bytes: Vec<u8> = db.query_row(
                "SELECT body FROM events JOIN objects ON record=digest WHERE slot=?",
                [format!("{kind}/{id}")],
                |r| r.get(0),
            )?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let attempt = record("attempt")?;
        assert_eq!(attempt["phase"], "uncertain");
        assert_eq!(attempt["provenance"], "unknown");
        assert!(attempt["observed_controls_digest"].is_null());
        assert_eq!(attempt["usage"], interrupted["usage"]);
        let grade = record("grade")?;
        assert_eq!(grade["outcome"], interrupted["outcome"]);
        assert_eq!(grade["grade_id"], interrupted["grade_id"]);
        assert_eq!(grade["checks"], json!([]));
        assert!(
            grade["capture_digest"].is_null()
                && grade["build"].is_null()
                && grade["completion_ppm"].is_null()
        );
        assert!(grade["adjudication_digest"].is_string());
        for cell in &demo.cells[failure..] {
            assert_eq!(
                cell["outcome"],
                json!({"reason":"cancelled","status":"unrun","drift":"unknown","strict_pass":null,"regression":"unknown"})
            );
            assert_eq!(
                cell["usage"]["duration_ms"],
                json!({"value":null,"reason":"not_applicable"})
            );
            assert_eq!(cell["attempt_ids"], json!([]));
            assert!(cell["grade_id"].is_null());
        }
        assert_eq!(replay(&mut db, "demo")?.report, demo.report);
        assert_eq!(render::junit(&demo).matches("<error ").count(), 5 - failure);
        assert_eq!(
            db.query_row("SELECT count(*) FROM dispatch", [], |r| r
                .get::<_, usize>(0))?,
            failure
        );
    }
    Ok(())
}

#[test]
fn controls_through_storage_and_reports() -> Result<()> {
    let pack = Candidate::load().unwrap().validate().unwrap().freeze();
    for (case, expected) in pack.pack()["expected"].as_object().unwrap() {
        let frozen = Candidate::load()
            .unwrap()
            .validate()
            .unwrap()
            .freeze()
            .with_control(case);
        let id = Namespace::checked("demo")?;
        let mut db = Connection::open_in_memory()?;
        let demo = execute_fixture(Journal::create(&mut db)?, &id, mock, &frozen, false)?;
        let replayed = execute_fixture(
            Journal::reopen(&mut db)?,
            &id,
            |_| panic!("relaunched"),
            &frozen,
            false,
        )?;
        assert_eq!(demo.report, replayed.report);
        let cell = &demo.cells[0];
        assert_eq!(cell["outcome"]["status"], expected["status"], "{case}");
        let body: Vec<u8> = db.query_row(
            "SELECT body FROM events JOIN objects ON record=digest WHERE slot='grade/baseline1'",
            [],
            |r| r.get(0),
        )?;
        let grade: Value = serde_json::from_slice(&body)?;
        assert_eq!(grade["outcome"], cell["outcome"]);
        if expected["failed_checks"].is_null() {
            assert_eq!(grade["checks"], json!([]));
            assert!(grade["adjudication_digest"].is_string());
            if case == "malformed" {
                assert_eq!(grade["build"], false);
            } else {
                assert!(grade["build"].is_null());
            }
        }
        assert_eq!(
            grade["capture_digest"].is_null(),
            matches!(case.as_str(), "timeout" | "detached")
        );
        let xml = render::junit(&demo);
        assert_eq!(xml.contains("<error "), expected["status"] == "invalid");
        assert_eq!(xml.contains("<failure "), expected["status"] == "fail");
        assert!(render::html(&demo).contains(cell["outcome"]["reason"].as_str().unwrap()));
    }
    Ok(())
}

#[test]
fn malformed_transport_is_not_a_pass() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    let result = run(&mut db, "demo", |_| Ok(br#"{"strict_pass":true}"#.to_vec()))?;
    assert_eq!(result.report["evaluation_exit_code"], 3);
    assert_eq!(result.cells[0]["outcome"]["status"], "invalid");
    assert_eq!(result.report, replay(&mut db, "demo")?.report);
    Ok(())
}

#[test]
fn quarantine_keeps_only_a_bounded_private_prefix() -> Result<()> {
    for cause in ["spawn", "exit", "transport", "rejected"] {
        let mut db = Connection::open_in_memory()?;
        let demo = run(&mut db, "demo", |_| match cause {
            "spawn" => Err(WorkerFailure::Spawn.into()),
            "exit" => Err(WorkerFailure::Exit.into()),
            "rejected" => Ok(b"FORGED-OUTPUT".repeat(200)),
            _ => Err("private diagnostic".into()),
        })?;
        let bytes: Vec<u8> = db.query_row(
            "SELECT body FROM dispatch JOIN objects ON output=digest",
            [],
            |r| r.get(0),
        )?;
        let receipt: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(receipt["worker"]["cause"], cause);
        if cause == "rejected" {
            let prefix: Vec<u8> = serde_json::from_value(receipt["worker"]["prefix"].clone())?;
            assert_eq!(prefix, &b"FORGED-OUTPUT".repeat(200)[..1024]);
            assert_eq!(receipt["worker"]["truncated"], true);
        }
        assert_eq!(demo.report, replay(&mut db, "demo")?.report);
        assert!(!render::html(&demo).contains("FORGED-OUTPUT"));
    }
    Ok(())
}

#[test]
fn upgrade_preserves_original() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    let original = run(&mut db, "demo", mock)?;
    db.execute_batch("PRAGMA user_version=0")?;
    assert!(replay(&mut db, "demo").is_err());
    assert!(migrate_legacy(&mut db, "00000000000000000000000000000000").is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
        0
    );
    assert!(db.is_autocommit());
    migrate_legacy(&mut db, "demo")?;
    assert_eq!(replay(&mut db, "demo")?.report, original.report);
    assert!(migrate_legacy(&mut db, "demo").is_err());
    db.execute("UPDATE migration SET source_digest='wrong'", [])?;
    assert!(replay(&mut db, "demo").is_err());
    Ok(())
}
