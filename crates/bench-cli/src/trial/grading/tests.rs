use super::*;
use crate::{broker::tests::Scratch, trial::tests::computer::computer};
use modernflowbench_core::suite::{
    File, Observation, Outside, Proof, Query, Report, Tree,
    fixture::{Fixture, Parcel, locked, request, setup},
    prepared::LIMITS,
    verification::{Probe, Verification},
};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

fn stamp(n: u64) -> Stamp {
    Stamp {
        namespace: format!("{n:032x}").try_into().unwrap(),
        created_ms: n,
    }
}

// Real run journal and an operation receipt, but no worker file, sandbox
// implementation, account or broker. Even opening Runner would fail.
fn stored(plan: &Locked, n: u64) -> Scratch {
    let dir = Scratch::new();
    let mut setup = setup();
    setup.stamp = stamp(n);
    let run = Run::new(plan, setup).unwrap();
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
    for (i, end) in [
        (0_usize, End::NotStarted),
        (1, End::Collected),
        (2, End::Exited),
    ] {
        let cell = i.saturating_sub(1);
        let place = &plan.schedule()[cell];
        let mut report = Report {
            cell,
            attempt: format!("{i:032x}").try_into().unwrap(),
            end,
            detail: None,
            answer: None,
            exit_code: None,
            duration_ms: None,
            paused_ms: None,
            omitted: (end == End::Collected).then(Default::default),
            oom_kills: None,
            refused_processes: None,
            operations: vec![],
            proof: Proof::Emptied,
        };
        journal::lease(&db, &report.attempt, cell, "test").unwrap();
        if end != End::NotStarted {
            journal::launch(&db, &report.attempt).unwrap();
            report.duration_ms = Some(12);
            report.paused_ms = Some(if end == End::Collected { 7 } else { 0 });
            report.exit_code = Some(1);
            report.oom_kills = Some(0);
        }
        let left = (end == End::Collected).then(|| {
            report.answer = Some("no".into());
            report.operations.push("a".repeat(64).try_into().unwrap());
            journal::operation(&db, &report.attempt, &report.operations[0]).unwrap();
            let mut files = plan.start(&place.arm_id).unwrap().source.files().clone();
            let mut fixture = Fixture::load();
            let text =
                fixture.case(&place.task_id, "solutions")["reference"]["src/rates.def"]["data"]
                    .as_str()
                    .unwrap();
            files.insert("src/rates.def".into(), File::new(false, text.as_bytes()));
            files.insert("extra".into(), File::new(false, b""));
            Tree::new(files).unwrap()
        });
        let trial = run.record(plan, report, left.as_ref()).unwrap();
        journal::finish(&mut db, &trial, None, None).unwrap();
    }
    dir
}

// This driver agrees on every control but observes different behavior
// on the captured project.
struct Later;
impl Driver for Later {
    fn identity(&self) -> String {
        "f".repeat(64)
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        if tree.files().contains_key("extra") {
            return Observation::Answers(
                queries
                    .iter()
                    .map(|q| (q.check_id.into(), Some("wrong".into())))
                    .collect(),
            );
        }
        Parcel.observe(tree, queries, seed)
    }
}

fn original(grades: &Grades<'_>) -> Grade {
    let receipt = &grades.receipts().unwrap()[1];
    grades
        .check(stamp(4), &mut Parcel)
        .unwrap()
        .grade(receipt)
        .unwrap()
        .unwrap()
}

#[test]
fn inspecting_grades_never_installs_a_missing_or_empty_journal() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let path = dir.0.join(NAME);
    let existing = || Grades::open_existing(&dir.0, &plan);
    let lock = storage::lock(&dir.0).unwrap();
    assert!(matches!(existing(), Err(Error::Busy)));
    drop(lock);
    let other = modernflowbench_core::suite::fixture::unpinned();
    assert!(Grades::open_existing(&dir.0, &other).is_err());
    assert!(existing().unwrap().is_none());
    assert!(!path.exists());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    drop(file);
    assert!(existing().unwrap().is_none());
    assert_eq!(fs::read(&path).unwrap(), b"");

    let store = Grades::open(&dir.0, &plan).unwrap();
    assert!(matches!(existing(), Err(Error::Busy)));
    drop(store);
    let before = fs::read(&path).unwrap();
    let store = existing().unwrap().unwrap();
    assert!(store.digests().unwrap().is_empty());
    assert!(matches!(Grades::open(&dir.0, &plan), Err(Error::Busy)));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn inspecting_grades_refuses_unknown_damaged_and_foreign_journals() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let path = dir.0.join(NAME);
    let existing = || Grades::open_existing(&dir.0, &plan);
    let other = stored(&plan, 4);
    drop(Grades::open(&other.0, &plan).unwrap());
    fs::rename(other.0.join(NAME), &path).unwrap();
    assert!(matches!(existing(), Err(Error::Refused(Refusal::Mismatch))));

    let db = storage::connect(&path).unwrap();
    db.execute_batch("PRAGMA user_version=0").unwrap();
    assert!(matches!(existing(), Err(Error::Version)));
    drop(db);
    fs::write(&path, []).unwrap();
    storage::connect(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version=9")
        .unwrap();
    assert!(matches!(existing(), Err(Error::Version)));
    fs::write(&path, b"damaged").unwrap();
    assert!(matches!(existing(), Err(Error::Storage)));
    assert_eq!(fs::read(&path).unwrap(), b"damaged");
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("missing", &path).unwrap();
    assert!(matches!(existing(), Err(Error::Storage)));
}

#[test]
fn inspecting_grades_rolls_back_an_interrupted_sqlite_transaction() {
    let plan = locked();
    let source = stored(&plan, 3);
    let copy = stored(&plan, 3);
    let grades = Grades::open(&source.0, &plan).unwrap();
    let grade = original(&grades);
    let before = fs::read(source.0.join(NAME)).unwrap();
    // Copy the files after dirty pages have reached disk, before commit.
    // The copy has no writer, as if the process had ended here.
    let db = grades.database().unwrap();
    db.execute_batch(
        "PRAGMA cache_size=4; BEGIN IMMEDIATE; PRAGMA user_version=9;
         INSERT INTO object VALUES(hex(zeroblob(32)), zeroblob(262144));",
    )
    .unwrap();
    let journal = "grades.sqlite3-journal";
    for name in [NAME, journal] {
        fs::copy(source.0.join(name), copy.0.join(name)).unwrap();
    }
    drop(db);
    let file = copy.0.join(NAME);
    assert_ne!(fs::metadata(&file).unwrap().len(), before.len() as u64);
    let store = Grades::open_existing(&copy.0, &plan).unwrap().unwrap();
    assert_eq!(store.digests().unwrap(), [grade.digest()]);
    assert!(!copy.0.join(journal).exists());
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn offline_regrades_preserve_every_original_byte() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let run = dir.0.join("run.sqlite3");
    let before = fs::read(&run).unwrap();
    let grades = Grades::open(&dir.0, &plan).unwrap();
    let receipts = grades.receipts().unwrap();
    assert!(
        grades
            .check(stamp(4), &mut Parcel)
            .unwrap()
            .grade(&receipts[0])
            .unwrap()
            .is_none()
    );
    assert!(grades.digests().unwrap().is_empty());
    let first = original(&grades);
    assert_eq!(first.record()["outcome"]["status"], "pass");
    let bytes = fs::read(dir.0.join(NAME)).unwrap();
    assert_eq!(original(&grades).digest(), first.digest());
    assert_eq!(fs::read(dir.0.join(NAME)).unwrap(), bytes);
    let same = grades
        .check(stamp(5), &mut Parcel)
        .unwrap()
        .regrade(first.digest())
        .unwrap();
    assert_eq!(same.record()["outcome"], first.record()["outcome"]);
    assert_eq!(same.original(), Some(first.digest()));
    let mut later = Later;
    let mut checked = grades.check(stamp(6), &mut later).unwrap();
    let second = checked.regrade(first.digest()).unwrap();
    assert_eq!(second.original(), Some(first.digest()));
    assert_eq!(second.record()["outcome"]["status"], "fail");
    assert_eq!(second.record()["verifier_digest"], Later.identity());
    assert_eq!(
        checked.regrade(first.digest()).unwrap().digest(),
        second.digest()
    );
    assert!(checked.regrade(second.digest()).is_err());
    assert!(checked.grade(&receipts[1]).is_err());
    assert!(checked.grade(&receipts[2]).is_err());
    assert!(checked.retry(second.digest()).is_err());
    let mut parcel = Parcel;
    let mut resumed = grades.check(stamp(99), &mut parcel).unwrap();
    assert_eq!(
        resumed.grade(&receipts[1]).unwrap().unwrap().digest(),
        first.digest()
    );
    assert_eq!(
        resumed.regrade(first.digest()).unwrap().digest(),
        same.digest()
    );
    let failed = resumed.grade(&receipts[2]).unwrap().unwrap();
    assert!(failed.record()["capture_digest"].is_null());
    drop(grades);
    let grades = Grades::open(&dir.0, &plan).unwrap();
    let versions = [first, same, second, failed];
    assert_eq!(
        grades.digests().unwrap(),
        versions.each_ref().map(Grade::digest)
    );
    for grade in versions {
        let read = grades.reopen(grade.digest()).unwrap();
        assert!(read.objects() == grade.objects());
    }
    assert_eq!(before, fs::read(run).unwrap());
}

#[test]
fn a_grade_journal_belongs_to_one_run() {
    let plan = locked();
    let (one, two) = (stored(&plan, 3), stored(&plan, 4));
    let a = Grades::open(&one.0, &plan).unwrap();
    let b = Grades::open(&two.0, &plan).unwrap();
    let ga = original(&a);
    let gb = original(&b);
    assert!(b.reopen(ga.digest()).is_err());
    let mut receipt = b.receipts().unwrap()[1].clone();
    receipt.capture = a.receipts().unwrap()[1].capture.clone();
    assert!(
        b.check(stamp(4), &mut Parcel)
            .unwrap()
            .grade(&receipt)
            .is_err()
    );
    assert!(
        b.check(stamp(4), &mut Parcel)
            .unwrap()
            .regrade(ga.digest())
            .is_err()
    );
    assert_eq!(b.digests().unwrap(), [gb.digest()]);
    fs::rename(one.0.join(NAME), two.0.join(NAME)).unwrap();
    assert!(matches!(
        b.reopen(ga.digest()),
        Err(Error::Refused(Refusal::Mismatch))
    ));
    assert!(b.digests().is_err());
    assert!(a.digests().is_err());
}

#[test]
fn grade_storage_is_private_versioned_and_append_only() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let grade = original(&store);
    assert!(matches!(Grades::open(&dir.0, &plan), Err(Error::Busy)));
    let db = store.database().unwrap();
    for table in ["grade", "object", "run"] {
        for sql in [
            format!("DELETE FROM {table}"),
            format!("UPDATE {table} SET rowid=rowid"),
            format!("INSERT OR REPLACE INTO {table} SELECT * FROM {table}"),
        ] {
            assert!(db.execute(&sql, []).is_err(), "{sql}");
        }
    }
    let file = dir.0.join(NAME);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(store.digests(), Err(Error::Storage)));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    db.execute_batch("PRAGMA user_version=9").unwrap();
    assert!(matches!(store.digests(), Err(Error::Version)));
    db.execute_batch("PRAGMA user_version=3").unwrap();
    assert_eq!(
        store.reopen(grade.digest()).unwrap().record(),
        grade.record()
    );
}

#[test]
fn a_process_lost_at_each_grade_step_leaves_all_or_nothing() {
    let plan = locked();
    if let Some(path) = std::env::var_os("MFB_GRADE_RUN") {
        let store = Grades::open(Path::new(&path), &plan).unwrap();
        original(&store);
        panic!("missed crash point");
    }
    for step in [
        "created",
        "schema",
        "bound",
        "installed",
        "begin",
        "objects",
        "indexed",
        "committed",
    ] {
        let dir = stored(&plan, 3);
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "trial::grading::tests::a_process_lost_at_each_grade_step_leaves_all_or_nothing",
            ])
            .env("MFB_GRADE_RUN", &dir.0)
            .env("MFB_GRADE_CRASH", step)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(77), "{step}");
        for replay in 0..2 {
            let store = Grades::open(&dir.0, &plan).unwrap();
            let digests = store.digests().unwrap();
            if replay == 0 && step != "committed" {
                assert!(digests.is_empty(), "{step}");
                assert!(
                    !store
                        .database()
                        .unwrap()
                        .prepare("SELECT 1 FROM object")
                        .unwrap()
                        .exists([])
                        .unwrap()
                );
            } else {
                assert_eq!(digests.len(), 1);
                assert_eq!(
                    store.reopen(&digests[0]).unwrap().record()["outcome"]["status"],
                    "pass"
                );
            }
            let grade = original(&store);
            assert_eq!(store.digests().unwrap(), [grade.digest()]);
        }
    }
}

#[test]
fn cells_keep_the_schedule_and_never_mix_versions() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let grades = Grades::open(&dir.0, &plan).unwrap();
    let first = original(&grades);
    assert!(grades.close(None).is_err());
    let other = grades
        .check(stamp(4), &mut Parcel)
        .unwrap()
        .grade(&grades.receipts().unwrap()[2])
        .unwrap()
        .unwrap();
    assert!(grades.cells(None).is_err());
    let rows = grades.close(None).unwrap();
    assert_eq!(rows.len(), plan.schedule().len());
    for (index, row) in rows.iter().enumerate() {
        let record = row.record();
        assert_eq!(record["cell"], serde_json::json!(plan.schedule()[index]));
        if index >= 2 {
            assert_eq!(row.paused_ms(), None);
            assert_eq!(row.pause_reason(), Some("not_applicable"));
            assert_eq!(record["outcome"]["status"], "unrun");
            assert!(record["grade_id"].is_null());
            assert_eq!(record["attempt_ids"], serde_json::json!([]));
        } else {
            assert_eq!(record["attempt_ids"].as_array().unwrap().len(), 1);
            assert_eq!(record["usage"]["duration_ms"]["value"], 12);
            assert_eq!(row.paused_ms(), Some([7, 0][index]));
            assert_eq!(row.pause_reason(), None);
        }
    }
    assert_eq!(rows[0].digest(), first.cell().digest());
    assert_eq!(rows[1].digest(), other.cell().digest());
    let driver = Later.identity().try_into().unwrap();
    let mut later = Later;
    let mut checked = grades.check(stamp(6), &mut later).unwrap();
    checked.regrade(first.digest()).unwrap();
    assert!(grades.close(Some(&driver)).is_err());
    checked.regrade(other.digest()).unwrap();
    let again = grades.close(Some(&driver)).unwrap();
    assert_eq!(
        grades.cells(Some(&driver)).unwrap()[0].digest(),
        again[0].digest()
    );
    assert_eq!(again[0].record()["outcome"]["status"], "fail");
    assert_eq!(again[0].record()["usage"], rows[0].record()["usage"]);
    assert_eq!(grades.cells(Some(&driver)).unwrap()[0].paused_ms(), Some(7));
    assert_eq!(
        grades.cells(None).unwrap()[0].digest(),
        first.cell().digest()
    );
    let db = journal::open(&dir.0).unwrap();
    journal::lease(&db, &"f".repeat(32), 2, "test").unwrap();
    journal::launch(&db, &"f".repeat(32)).unwrap();
    assert!(grades.cells(None).is_err());
}

#[test]
fn only_a_lost_exploratory_driver_can_retry() {
    struct Lost;
    impl Driver for Lost {
        fn identity(&self) -> String {
            Later.identity()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            if tree.files().contains_key("extra") {
                Observation::Lost
            } else {
                Parcel.observe(tree, queries, seed)
            }
        }
    }
    let plan = locked();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let first = original(&store);
    let receipt = &store.receipts().unwrap()[1];
    assert_eq!(
        store.lookup(receipt, None).unwrap().unwrap().digest(),
        first.digest()
    );
    let lost = store
        .check(stamp(5), &mut Lost)
        .unwrap()
        .regrade(first.digest())
        .unwrap();
    assert_eq!(lost.record()["outcome"]["reason"], "grader");
    assert!(
        store
            .check(stamp(6), &mut Parcel)
            .unwrap()
            .retry(lost.digest())
            .is_err()
    );
    let mut lost_driver = Lost;
    let mut same = store.check(stamp(5), &mut lost_driver).unwrap();
    assert!(matches!(
        same.retry(lost.digest()),
        Err(Error::Refused(Refusal::Config("retry recheck")))
    ));
    let lost_again = store
        .check(stamp(6), &mut Lost)
        .unwrap()
        .retry(lost.digest())
        .unwrap();
    assert_ne!(lost_again.digest(), lost.digest());
    assert_eq!(
        store
            .check(stamp(7), &mut Lost)
            .unwrap()
            .retry(lost.digest())
            .unwrap()
            .digest(),
        lost_again.digest()
    );
    assert!(matches!(
        same.retry(lost_again.digest()),
        Err(Error::Refused(Refusal::Config("retry recheck")))
    ));
    let mut later = Later;
    let mut checked = store.check(stamp(7), &mut later).unwrap();
    assert_eq!(
        checked.regrade(first.digest()).unwrap().digest(),
        lost_again.digest()
    );
    let done = checked.retry(lost_again.digest()).unwrap();
    assert_eq!(done.record()["outcome"]["status"], "fail");
    assert_eq!(done.original(), Some(first.digest()));
    assert_eq!(
        checked.retry(lost_again.digest()).unwrap().digest(),
        done.digest()
    );
    assert!(matches!(
        store
            .check(stamp(8), &mut Later)
            .unwrap()
            .retry(done.digest()),
        Err(Error::Refused(Refusal::Mismatch))
    ));
    assert_eq!(
        store
            .lookup(receipt, Some(&Later.identity()))
            .unwrap()
            .unwrap()
            .digest(),
        done.digest()
    );
    assert_eq!(
        store.digests().unwrap(),
        [
            first.digest(),
            lost.digest(),
            lost_again.digest(),
            done.digest()
        ]
    );
}

#[test]
fn journal_membership_and_lineage_are_checked_independently() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let first = original(&store);
    let db = store.database().unwrap();
    let receipt = &store.receipts().unwrap()[1];
    let insert = "INSERT INTO grade VALUES(?, ?, NULL, ?, ?, NULL)";
    assert!(
        db.execute(
            insert,
            params![
                first.record()["checks"][0]["evidence_digest"]
                    .as_str()
                    .unwrap(),
                receipt.attempt,
                Later.identity(),
                first.digest()
            ]
        )
        .is_err()
    );
    let grade = store
        .check(stamp(6), &mut Later)
        .unwrap()
        .regrade(first.digest())
        .unwrap();
    db.execute_batch("DROP TRIGGER grade_update; UPDATE grade SET driver='bad' WHERE original IS NOT NULL;
        CREATE TRIGGER grade_update BEFORE UPDATE ON grade BEGIN SELECT RAISE(ABORT,'append only'); END;").unwrap();
    store.database().unwrap();
    assert!(store.reopen(grade.digest()).is_err());
    let run = journal::open(&dir.0).unwrap();
    let sql: String = run
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name='result_delete'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    run.execute_batch("DROP TRIGGER result_delete").unwrap();
    run.execute("DELETE FROM result WHERE record=?", [&receipt.attempt])
        .unwrap();
    run.execute_batch(&sql).unwrap();
    store.trials().unwrap();
    assert!(store.reopen(first.digest()).is_err());
}

#[test]
fn a_regrade_crash_preserves_the_original() {
    let plan = locked();
    if let Some(path) = std::env::var_os("MFB_REGRADE_RUN") {
        let store = Grades::open(Path::new(&path), &plan).unwrap();
        let first = &store.digests().unwrap()[0];
        store
            .check(stamp(6), &mut Later)
            .unwrap()
            .regrade(first)
            .unwrap();
        panic!("missed crash point");
    }
    for step in ["begin", "objects", "indexed", "committed"] {
        let dir = stored(&plan, 3);
        let first = original(&Grades::open(&dir.0, &plan).unwrap());
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "trial::grading::tests::a_regrade_crash_preserves_the_original",
            ])
            .env("MFB_REGRADE_RUN", &dir.0)
            .env("MFB_GRADE_CRASH", step)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(77));
        let store = Grades::open(&dir.0, &plan).unwrap();
        assert_eq!(
            store.digests().unwrap().len(),
            if step == "committed" { 2 } else { 1 }
        );
        assert!(store.reopen(first.digest()).unwrap().objects() == first.objects());
        let again = store
            .check(stamp(7), &mut Later)
            .unwrap()
            .regrade(first.digest())
            .unwrap();
        assert_eq!(store.digests().unwrap(), [first.digest(), again.digest()]);
    }
}

#[test]
fn closing_is_atomic_and_cells_are_append_only() {
    let plan = locked();
    if let Some(path) = std::env::var_os("MFB_CLOSE_RUN") {
        let store = Grades::open(Path::new(&path), &plan).unwrap();
        store.close(None).unwrap();
        panic!("missed crash point");
    }
    for step in ["cell", "closed"] {
        let dir = stored(&plan, 3);
        let store = Grades::open(&dir.0, &plan).unwrap();
        let mut parcel = Parcel;
        let mut batch = store.check(stamp(4), &mut parcel).unwrap();
        for receipt in store.receipts().unwrap() {
            batch.grade(&receipt).unwrap();
        }
        drop(store);
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "trial::grading::tests::closing_is_atomic_and_cells_are_append_only",
            ])
            .env("MFB_CLOSE_RUN", &dir.0)
            .env("MFB_GRADE_CRASH", step)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(77));
        let store = Grades::open(&dir.0, &plan).unwrap();
        assert_eq!(store.cells(None).is_ok(), step == "closed");
        assert_eq!(require_open(&dir.0, &store.run).is_ok(), step != "closed");
        let rows = store.close(None).unwrap();
        assert_eq!(store.close(None).unwrap()[0].digest(), rows[0].digest());
        let db = store.database().unwrap();
        assert!(db.execute("DELETE FROM cell", []).is_err());
        assert!(db.execute("UPDATE cell SET digest=digest", []).is_err());
        db.execute_batch("DROP TRIGGER cell_update; UPDATE cell SET selected=NULL;
            CREATE TRIGGER cell_update BEFORE UPDATE ON cell BEGIN SELECT RAISE(ABORT,'append only'); END;").unwrap();
        store.database().unwrap();
        assert!(store.cells(None).is_err());
    }
}

#[test]
fn a_closed_schedule_never_launches_again() {
    use crate::trial::{Runner, tests::Fake};
    let plan = locked();
    let host = Fake::new(|_, _| panic!("closed"));
    let dir = host.create(&plan).unwrap().dir.clone();
    let open = || Runner::open_on(Box::new(host.clone()), &dir, &plan);
    drop(Grades::open(&dir, &plan).unwrap());
    drop(open().unwrap());
    let store = Grades::open(&dir, &plan).unwrap();
    let rows = store.close(None).unwrap();
    assert!(rows.iter().all(|cell| cell.selected().is_none()));
    drop(store);
    assert!(matches!(
        open(),
        Err(Error::Refused(Refusal::Config("closed run")))
    ));
}

#[test]
#[ignore = "requires the dedicated Linux verifier lab"]
fn sealed_trials_regrade_with_the_isolated_compiler() {
    use crate::verifier::{Recipe, Verifier};
    let plan = locked();
    let dir = stored(&plan, 3);
    let run_bytes = fs::read(dir.0.join("run.sqlite3")).unwrap();
    let store = Grades::open(&dir.0, &plan).unwrap();
    let mut parcel = Parcel;
    let mut scripted = store.check(stamp(4), &mut parcel).unwrap();
    for receipt in store.receipts().unwrap() {
        scripted.grade(&receipt).unwrap();
    }
    let original = store.close(None).unwrap();
    let mut verifier = Verifier::new(Recipe::Parcel).unwrap();
    let identity = verifier.identity().try_into().unwrap();
    let mut checked = store.check(stamp(5), &mut verifier).unwrap();
    for id in original.iter().filter_map(|row| row.selected()) {
        let grade = checked.regrade(id).unwrap();
        let first = store.reopen(id).unwrap();
        assert_eq!(grade.record()["outcome"], first.record()["outcome"]);
        if grade.record()["checks"][0].is_object() {
            assert_eq!(grade.record()["checks"][0]["assurance"], "external");
            assert_eq!(first.record()["checks"][0]["assurance"], "synthetic");
        }
    }
    drop(verifier);
    let second = store.close(Some(&identity)).unwrap();
    assert_ne!(original[0].digest(), second[0].digest());
    drop(store);
    let store = Grades::open(&dir.0, &plan).unwrap();
    assert_eq!(store.cells(None).unwrap()[0].digest(), original[0].digest());
    assert_eq!(
        store.cells(Some(&identity)).unwrap()[0].digest(),
        second[0].digest()
    );
    assert_eq!(run_bytes, fs::read(dir.0.join("run.sqlite3")).unwrap());
    let db = store.database().unwrap();
    db.execute_batch("DROP TRIGGER object_delete").unwrap();
    assert_eq!(
        db.execute("DELETE FROM object WHERE id=?", [&*identity])
            .unwrap(),
        1
    );
    db.execute_batch("CREATE TRIGGER object_delete BEFORE DELETE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;").unwrap();
    assert!(store.cells(Some(&identity)).is_err());
    assert!(store.cells(None).is_ok());
}

#[test]
fn disagreements_are_not_retryable_driver_losses() {
    struct Vary(u64);
    impl Driver for Vary {
        fn identity(&self) -> String {
            Later.identity()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            let mut seen = Parcel.observe(tree, queries, seed);
            if tree.files().contains_key("extra")
                && let Observation::Answers(rows) = &mut seen
            {
                self.0 += 1;
                rows[0].1 = Some(self.0.to_string());
            }
            seen
        }
    }
    let plan = locked();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let first = original(&store);
    let mut driver = Vary(0);
    let mut checked = store.check(stamp(6), &mut driver).unwrap();
    let grade = checked.regrade(first.digest()).unwrap();
    assert_eq!(grade.record()["outcome"]["reason"], "uncertain");
    assert!(checked.retry(grade.digest()).is_err());
    assert_eq!(driver.0, 2);
}

#[test]
fn a_retired_toolchain_never_strands_a_run() {
    let plan = locked();
    for order in [[1, 2], [2, 1]] {
        let dir = stored(&plan, 3);
        let store = Grades::open(&dir.0, &plan).unwrap();
        let receipts = store.receipts().unwrap();
        let [first, missing] = order.map(|n| &receipts[n]);
        assert!(store.unavailable(first).is_err());
        let original = store
            .check(stamp(5), &mut Parcel)
            .unwrap()
            .grade(first)
            .unwrap()
            .unwrap();
        let mut later = Later;
        let mut batch = store.check(stamp(6), &mut later).unwrap();
        assert!(batch.grade(missing).is_err());
        assert!(store.unavailable(&receipts[0]).unwrap().is_none());
        let saved = store.unavailable(missing).unwrap().unwrap();
        assert_eq!(saved.record()["verifier_digest"], Parcel.identity());
        assert_eq!(
            saved.record()["outcome"]["reason"],
            if missing.capture.is_some() {
                "grader"
            } else {
                "abandoned"
            }
        );
        assert_eq!(saved.record()["checks"], serde_json::json!([]));
        assert_eq!(
            store.unavailable(first).unwrap().unwrap().digest(),
            original.digest()
        );
        assert_eq!(
            store.unavailable(missing).unwrap().unwrap().digest(),
            saved.digest()
        );
        let cells = store.close(None).unwrap();
        for id in cells.iter().filter_map(|cell| cell.selected()) {
            batch.regrade(id).unwrap();
        }
        let key = Later.identity().try_into().unwrap();
        let rows = store.close(Some(&key)).unwrap();
        assert_eq!(rows[0].record()["outcome"]["status"], "fail");
        assert_eq!(rows[1].record()["outcome"]["reason"], "abandoned");
    }
}

#[test]
fn incomplete_installation_does_not_block_recovery() {
    use crate::trial::{Runner, tests::Fake};
    let plan = locked();
    for step in ["created", "schema", "bound"] {
        let host = Fake::new(|_, _| panic!("no launch"));
        let dir = host.create(&plan).unwrap().dir.clone();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "trial::grading::tests::a_process_lost_at_each_grade_step_leaves_all_or_nothing",
            ])
            .env("MFB_GRADE_RUN", &dir)
            .env("MFB_GRADE_CRASH", step)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(77));
        drop(Runner::open_on(Box::new(host.clone()), &dir, &plan).unwrap());
        assert!(
            Grades::open(&dir, &plan)
                .unwrap()
                .digests()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn a_retry_cannot_replace_a_conclusive_failure_even_with_fresh_evidence() {
    struct Changed;
    impl Driver for Changed {
        fn identity(&self) -> String {
            Later.identity()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            Parcel.observe(tree, queries, seed)
        }
    }
    let plan = locked();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let first = original(&store);
    let receipt = &store.receipts().unwrap()[1];
    let failed = store
        .check(stamp(5), &mut Later)
        .unwrap()
        .regrade(first.digest())
        .unwrap();
    let trial = store.trial(receipt).unwrap();
    let pass = Grader::check(&plan, &store.run, stamp(6), &mut Changed)
        .unwrap()
        .regrade(&trial, &first)
        .unwrap();
    assert_eq!(failed.record()["outcome"]["status"], "fail");
    assert_eq!(pass.record()["outcome"]["status"], "pass");
    // A second grade can have internally consistent evidence yet be
    // ineligible for selection because the first verdict was conclusive.
    let mut db = store.database().unwrap();
    let tx = db.transaction().unwrap();
    journal::keep(&tx, pass.objects()).unwrap();
    tx.execute(
        "INSERT INTO grade VALUES(?,?,?,?,?,?)",
        params![
            pass.digest(),
            trial.attempt(),
            trial.capture(),
            Later.identity(),
            first.digest(),
            failed.digest()
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    assert!(store.reopen(pass.digest()).is_err());
    assert!(store.lookup(receipt, Some(&Later.identity())).is_err());
    assert!(store.reopen(failed.digest()).is_ok());
}

#[test]
fn a_missing_launch_cannot_turn_a_failure_into_an_unrun_cell() {
    let plan = locked();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let mut parcel = Parcel;
    let mut batch = store.check(stamp(4), &mut parcel).unwrap();
    for receipt in store.receipts().unwrap() {
        batch.grade(&receipt).unwrap();
    }
    let db = journal::open(&dir.0).unwrap();
    db.execute_batch("DROP TRIGGER launch_delete; DELETE FROM launch WHERE cell=1;
        CREATE TRIGGER launch_delete BEFORE DELETE ON launch BEGIN SELECT RAISE(ABORT,'append only'); END;").unwrap();
    store.trials().unwrap();
    assert!(store.close(None).is_err());
}

/// A pinned verifier that needs no Linux lab. Its tools and the computer can
/// get in the way while it looks at the result of an agent, never at a control.
struct Script {
    pin: Verification,
    seen: Option<Observation>,
    /// A tool changes during the next look.
    breaks: bool,
    broken: bool,
}

impl Script {
    fn new() -> Self {
        let tree = Fixture::load().tree().unwrap().digest().to_owned();
        let pin = Verification::new(
            "a".repeat(64).try_into().unwrap(),
            tree.try_into().unwrap(),
            "b".repeat(64).try_into().unwrap(),
            LIMITS,
            2,
            Probe::Executable,
            None,
        );
        Self {
            pin: pin.unwrap(),
            seen: None,
            breaks: false,
            broken: false,
        }
    }

    fn plan(&mut self) -> Locked {
        let draft = Fixture::load().propose(request(), self).unwrap();
        let id = draft.digest().to_owned();
        draft.lock(&id).unwrap()
    }
}

impl Driver for Script {
    fn identity(&self) -> String {
        if self.broken {
            return String::new();
        }
        self.pin.digest()
    }
    fn verifier(&self) -> Option<serde_json::Value> {
        Some(serde_json::json!(self.pin))
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        if tree.files().contains_key("extra") {
            self.broken |= self.breaks;
            if let Some(seen) = &self.seen {
                return seen.clone();
            }
        }
        Parcel.observe(tree, queries, seed)
    }
}

const BUSY: Observation = Observation::Outside(Outside::Processors(42));

/// Refused before any work, and not only by the database at its end.
fn mismatch<T>(result: Result<T>) -> bool {
    matches!(result, Err(Error::Refused(Refusal::Mismatch)))
}

#[test]
fn other_programs_leave_room_for_two_more_grades() {
    let mut driver = Script::new();
    let plan = driver.plan();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let receipts = store.receipts().unwrap();
    let receipt = &receipts[1];
    driver.seen = Some(BUSY);
    let mut checked = store.check(stamp(4), &mut driver).unwrap();
    assert!(checked.repeat(receipt).is_err(), "nothing to repeat");
    let first = checked.grade(receipt).unwrap().unwrap();
    checked.grade(&receipts[2]).unwrap().unwrap();
    assert_eq!(first.outside(), Some(Outside::Processors(42)));
    // For everybody who looks at the run this place has its grade.
    assert_eq!(store.pending().unwrap(), None);
    assert_eq!(store.progress().unwrap().graded, 2);
    assert_eq!(store.disturbed().unwrap(), [(receipt.clone(), 1)]);
    // A regrade now would be in the way of the repeat.
    let refused = checked.regrade(first.digest()).err();
    let open = |error: &Error| {
        let why = Refusal::Config("grade can be repeated");
        matches!(error, Error::Refused(found) if *found == why)
    };
    assert!(refused.as_ref().is_some_and(open), "{refused:?}");
    // An agent without a result did not meet the verifier.
    assert!(checked.repeat(&receipts[2]).is_err());
    // The same controls would only show the same observation again.
    let refused = checked.repeat(receipt).err();
    let same = |error: &Error| matches!(error, Error::Refused(Refusal::Config("retry recheck")));
    assert!(refused.as_ref().is_some_and(same), "{refused:?}");
    let mut checked = store.check(stamp(5), &mut driver).unwrap();
    let second = checked.repeat(receipt).unwrap();
    assert_eq!(store.disturbed().unwrap(), [(receipt.clone(), 2)]);
    assert!(checked.repeat(receipt).is_err());
    assert_eq!(store.progress().unwrap().graded, 2);

    // The verdict of a quiet computer stays.
    driver.seen = None;
    let mut checked = store.check(stamp(6), &mut driver).unwrap();
    assert!(mismatch(checked.regrade(first.digest())));
    let last = checked.repeat(receipt).unwrap();
    assert_eq!(last.record()["outcome"]["status"], "pass");
    assert_eq!(last.original(), None);
    assert!(store.disturbed().unwrap().is_empty());
    let mut checked = store.check(stamp(7), &mut driver).unwrap();
    assert!(mismatch(checked.repeat(receipt)));
    assert_eq!(
        checked.grade(receipt).unwrap().unwrap().digest(),
        last.digest()
    );
    drop(store);
    let store = Grades::open(&dir.0, &plan).unwrap();
    for grade in [&first, &second, &last] {
        let read = store.reopen(grade.digest()).unwrap();
        assert!(read.objects() == grade.objects());
    }
    let found = store.lookup(receipt, None).unwrap().unwrap();
    assert_eq!(found.digest(), last.digest());
    let cells = store.close(None).unwrap();
    assert_eq!(cells[0].selected(), Some(last.digest()));
    let mut checked = store.check(stamp(8), &mut driver).unwrap();
    assert!(checked.regrade(first.digest()).is_err());
    assert!(checked.regrade(second.digest()).is_err());
    checked.regrade(last.digest()).unwrap();
}

/// Add a grade as something else than this program could.
fn forced(
    store: &Grades<'_>,
    trial: &Trial,
    grade: &Grade,
    previous: Option<&Grade>,
) -> Option<String> {
    let mut db = store.database().unwrap();
    let tx = db.transaction().unwrap();
    journal::keep(&tx, grade.objects()).unwrap();
    let row = params![
        grade.digest(),
        trial.attempt(),
        trial.capture(),
        grade.record()["verifier_digest"].as_str(),
        grade.original(),
        previous.map(Grade::digest)
    ];
    let added = tx.execute("INSERT INTO grade VALUES(?,?,?,?,?,?)", row);
    tx.commit().unwrap();
    added.err().map(|error| error.to_string())
}

#[test]
fn nothing_else_replaces_an_original_grade() {
    let mut driver = Script::new();
    let plan = driver.plan();
    let grade = |store: &Grades<'_>, driver: &mut Script, n| {
        let trial = store.trial(&store.receipts().unwrap()[1]).unwrap();
        let grader = Grader::check(&plan, &store.run, stamp(n), driver);
        (grader.unwrap().grade(&trial).unwrap().unwrap(), trial)
    };
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let receipt = &store.receipts().unwrap()[1];
    // Three times is the end, even if the computer is quiet now.
    driver.seen = Some(BUSY);
    let mut checked = store.check(stamp(4), &mut driver).unwrap();
    checked.grade(receipt).unwrap().unwrap();
    let mut last = None;
    for n in [5, 6] {
        let mut checked = store.check(stamp(n), &mut driver).unwrap();
        last = Some(checked.repeat(receipt).unwrap());
    }
    let last = last.unwrap();
    driver.seen = None;
    assert!(store.disturbed().unwrap().is_empty());
    let mut checked = store.check(stamp(7), &mut driver).unwrap();
    assert!(checked.repeat(receipt).is_err());
    let (pass, trial) = grade(&store, &mut driver, 7);
    assert_eq!(pass.record()["outcome"]["status"], "pass");
    let refused = forced(&store, &trial, &pass, Some(&last));
    assert_eq!(refused.as_deref(), Some("graded three times"));
    let found = store.lookup(receipt, None).unwrap().unwrap();
    assert_eq!(found.digest(), last.digest());

    // A closed run never changes.
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    driver.seen = Some(BUSY);
    let mut checked = store.check(stamp(4), &mut driver).unwrap();
    for receipt in store.receipts().unwrap() {
        checked.grade(&receipt).unwrap();
    }
    assert_eq!(store.disturbed().unwrap().len(), 1);
    store.close(None).unwrap();
    driver.seen = None;
    assert!(store.disturbed().unwrap().is_empty());
    let mut checked = store.check(stamp(5), &mut driver).unwrap();
    assert!(mismatch(checked.repeat(receipt)));

    // A conclusive grade is final.
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let mut checked = store.check(stamp(4), &mut driver).unwrap();
    let first = checked.grade(receipt).unwrap().unwrap();
    let (again, trial) = grade(&store, &mut driver, 5);
    let refused = forced(&store, &trial, &again, Some(&first));
    assert_eq!(refused.as_deref(), Some("conclusive grade"));

    // Any other reason for a lost answer stays as well. The database does not
    // know it, so the reader refuses both.
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    driver.seen = Some(Observation::Lost);
    let mut checked = store.check(stamp(4), &mut driver).unwrap();
    let first = checked.grade(receipt).unwrap().unwrap();
    assert!(store.disturbed().unwrap().is_empty());
    let mut checked = store.check(stamp(5), &mut driver).unwrap();
    assert!(checked.repeat(receipt).is_err());
    driver.seen = None;
    let (again, trial) = grade(&store, &mut driver, 5);
    assert_eq!(forced(&store, &trial, &again, Some(&first)), None);
    assert!(store.reopen(again.digest()).is_err());
    assert!(store.lookup(receipt, None).is_err());
}

/// This program checks it before. The database does as well, for whatever else
/// writes to it.
#[test]
fn a_regrade_belongs_to_the_grade_that_counts() {
    let mut driver = Script::new();
    let plan = driver.plan();
    for repeated in [false, true] {
        let dir = stored(&plan, 3);
        let store = Grades::open(&dir.0, &plan).unwrap();
        let receipt = &store.receipts().unwrap()[1];
        driver.seen = Some(BUSY);
        let mut checked = store.check(stamp(4), &mut driver).unwrap();
        let first = checked.grade(receipt).unwrap().unwrap();
        driver.seen = None;
        let trial = store.trial(receipt).unwrap();
        let mut look = |n, regrade| {
            let mut grader = Grader::check(&plan, &store.run, stamp(n), &mut driver).unwrap();
            match regrade {
                true => grader.regrade(&trial, &first).unwrap(),
                false => grader.grade(&trial).unwrap().unwrap(),
            }
        };
        let (again, regrade) = (look(5, false), look(6, true));
        let mut rows = [(&again, Some(&first)), (&regrade, None)];
        if !repeated {
            rows.reverse();
        }
        let added = rows.map(|(grade, previous)| forced(&store, &trial, grade, previous));
        assert_eq!(added, [None, Some("another grade counts".into())]);
    }
}

#[test]
fn a_tool_that_changes_during_a_grade_costs_nothing() {
    let mut driver = Script::new();
    let plan = driver.plan();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let receipt = &store.receipts().unwrap()[1];
    for (n, load) in [(4, false), (5, true)] {
        // The second time, other programs get in the way first.
        if load {
            driver.seen = Some(BUSY);
            let mut checked = store.check(stamp(9), &mut driver).unwrap();
            checked.grade(receipt).unwrap().unwrap();
            driver.seen = None;
        }
        let before = store.digests().unwrap();
        driver.breaks = true;
        let mut checked = store.check(stamp(n), &mut driver).unwrap();
        let refused = match load {
            true => checked.repeat(receipt).map(Some),
            false => checked.grade(receipt),
        };
        assert!(matches!(refused, Err(Error::Refused(Refusal::Driver))));
        assert_eq!(store.digests().unwrap(), before);
        (driver.breaks, driver.broken) = (false, false);
    }
    assert_eq!(store.disturbed().unwrap(), [(receipt.clone(), 1)]);
    let mut checked = store.check(stamp(6), &mut driver).unwrap();
    let grade = checked.repeat(receipt).unwrap();
    assert_eq!(grade.record()["outcome"]["status"], "pass");
}

#[test]
fn a_journal_of_version_2_still_works_but_repeats_nothing() {
    let mut driver = Script::new();
    let plan = driver.plan();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let setup = store.run.digest().to_owned();
    drop(store);
    let path = dir.0.join(NAME);
    fs::write(&path, []).unwrap();
    let db = storage::connect(&path).unwrap();
    db.execute_batch(V2).unwrap();
    db.execute("INSERT INTO run VALUES(1,?)", [setup]).unwrap();
    drop(db);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let receipts = store.receipts().unwrap();
    driver.seen = Some(BUSY);
    let mut checked = store.check(stamp(4), &mut driver).unwrap();
    for receipt in &receipts {
        checked.grade(receipt).unwrap();
    }
    assert!(store.disturbed().unwrap().is_empty());
    let mut checked = store.check(stamp(5), &mut driver).unwrap();
    assert!(checked.repeat(&receipts[1]).is_err());
    let first = store.digests().unwrap().remove(0);
    assert!(store.reopen(&first).unwrap().outside().is_some());
    require_open(&dir.0, &store.run).unwrap();
    store.close(None).unwrap();
    assert!(require_open(&dir.0, &store.run).is_err());
    driver.seen = None;
    let mut checked = store.check(stamp(6), &mut driver).unwrap();
    checked.regrade(&first).unwrap();
}

#[test]
fn journal_reopens_original_and_regrade_with_distinct_project_pins() {
    let fixture = Fixture::load();
    let mut driver = Script::new();
    let draft = fixture.propose(request(), &mut driver).unwrap();
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let dir = stored(&plan, 3);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let receipt = &store.receipts().unwrap()[1];
    let first = store
        .check(stamp(4), &mut driver)
        .unwrap()
        .grade(receipt)
        .unwrap()
        .unwrap();
    assert_eq!(first.record()["verifier_digest"], driver.identity());
    driver.pin.limits.timeout_seconds += 1;
    let next = store
        .check(stamp(5), &mut driver)
        .unwrap()
        .regrade(first.digest())
        .unwrap();
    assert_eq!(next.record()["verifier_digest"], driver.identity());
    drop(store);
    let store = Grades::open(&dir.0, &plan).unwrap();
    let original = store.lookup(receipt, None).unwrap().unwrap();
    let again = store
        .lookup(receipt, Some(&driver.identity()))
        .unwrap()
        .unwrap();
    assert_eq!(original.record(), first.record());
    assert_eq!(again.record(), next.record());
    assert_eq!(again.original(), Some(original.digest()));
}
