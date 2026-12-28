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
    let mut db = Connection::open_in_memory()?;
    let mut calls = 0;
    assert!(
        run(&mut db, "demo", |_| {
            calls += 1;
            Err("interrupted".into())
        })
        .is_err()
    );
    assert!(replay(&mut db, "demo").is_err());
    assert_eq!(calls, 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM dispatch WHERE output IS NULL",
            [],
            |r| r.get::<_, usize>(0)
        )?,
        1
    );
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
