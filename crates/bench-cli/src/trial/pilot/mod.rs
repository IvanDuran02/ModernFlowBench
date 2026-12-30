//! Opt-in synthetic pilot. No external service, repository or credentials.
mod output;
use super::{
    grading::Grades,
    tests::{Account, demand, never},
    *,
};
use crate::{
    admission::{Controller, worker::tests::pool},
    broker::{Charge, Entry},
    rewards::rewards,
    verifier::{Recipe, Verifier},
};
use modernflowbench_core::suite::{
    CellRecord, Driver, Grade,
    fixture::{Fixture, request},
};
use serde_json::json;
use std::{os::unix::fs::MetadataExt, time::Instant};

const WORKER: &[u8] = include_bytes!("worker.py");
const ARMS: [&str; 3] = ["bare", "ordinary", "current"];

fn stamp(n: u64) -> Stamp {
    Stamp {
        namespace: format!("{n:032x}").try_into().unwrap(),
        created_ms: n,
    }
}

fn lock_fixture(fixture: &Fixture, driver: &mut dyn Driver, id: u64) -> Locked {
    let mut config = request();
    config.stamp = stamp(id);
    config.portable = false;
    config.config.timeout_seconds = 15;
    let draft = fixture
        .without_material_gaps()
        .propose(config, driver)
        .unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    // Reopen through content addresses, without relying on a live driver.
    let objects = plan.objects();
    Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec())).unwrap()
}

fn expected(task: &str) -> (&'static str, &'static str, bool) {
    match task {
        "heavy" | "rewards" => ("pass", "verified", true),
        "zero" => ("fail", "requirement", false),
        _ => panic!("unexpected task"),
    }
}

fn check_grade(grade: &Grade, cell: &Cell) {
    let (status, reason, pass) = expected(&cell.task_id);
    let row = grade.record();
    assert_eq!(grade.cell().record()["cell"], json!(cell));
    assert_eq!(row["outcome"]["status"], status);
    assert_eq!(row["outcome"]["reason"], reason);
    assert_eq!(row["outcome"]["strict_pass"], pass);
    assert_eq!(row["outcome"]["drift"], "unknown");
    let checks = row["checks"].as_array().unwrap();
    let ids: &[&str] = match &*cell.task_id {
        "heavy" => &[
            "heavy_first",
            "heavy_limit",
            "heavy_over",
            "light",
            "medium_first",
            "medium",
        ],
        "zero" => &["zero", "one"],
        "rewards" => &["claim", "retry", "balance", "unavailable"],
        _ => unreachable!(),
    };
    assert_eq!(checks.len(), ids.len());
    for id in ids {
        let check = checks.iter().find(|c| c["check_id"] == *id).unwrap();
        assert_eq!(check["assurance"], "external");
        assert_eq!(check["result"], if *id == "zero" { "fail" } else { "pass" });
    }
}

fn reconcile(entries: &[Entry], operations: &BTreeSet<String>) {
    assert_eq!(entries.len(), operations.len());
    let mut left = operations.clone();
    for entry in entries {
        assert!(left.remove(&entry.operation.hex()));
        assert_eq!(entry.billing, Billing::Subscription);
        assert_eq!(entry.reserved_units, 1);
        assert_eq!(entry.status, Status::Settled(Charge::Included(1)));
        assert_eq!(entry.cost_usd_micros(), None);
    }
    assert!(left.is_empty());
}

// Compare the actual files the script saw, including the empty home on bare
// and ordinary starts. Only synthetic paths and content hashes cross the wire.
fn inventory(tree: &Tree) -> serde_json::Value {
    json!(
        tree.files()
            .iter()
            .map(|(name, file)| (name, file.digest()))
            .collect::<std::collections::BTreeMap<_, _>>()
    )
}

fn dispatch(base: &Path, dir: &Path, plan: &Locked, source: &Tree, run: u64) -> (u64, u64) {
    let count = plan.schedule().len();
    let account = Account::new(count as i64, 1);
    let mut runner =
        Runner::create_pooled(base, dir, plan, stamp(run), WORKER, account.limits()).unwrap();
    let controller = Controller::open(base).unwrap();
    let mut reclaimed = 0;
    let mut paused_ms = 0;
    let mut operations = BTreeSet::new();
    for (index, cell) in plan.schedule().iter().enumerate() {
        let turn = runner.turn().unwrap().unwrap();
        assert_eq!(turn.place(), cell);
        let mut script = |profile: &str| {
            let start = plan.start(&cell.arm_id).unwrap();
            let seen: serde_json::Value = serde_json::from_str(profile).unwrap();
            assert_eq!(
                seen,
                json!([
                    cell.arm_id,
                    inventory(&start.source),
                    inventory(&start.home)
                ])
            );
            (demand(), "continue".to_owned())
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let attempt = inference.lease.scope().attempt;
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        assert_eq!(report.cell, index);
        assert_eq!(report.end, End::Collected, "{:?}", report.detail);
        assert_eq!(report.proof, Proof::Emptied);
        paused_ms += report.paused_ms.unwrap();
        assert_eq!(report.operations.len(), 1);
        assert!(operations.insert(report.operations[0].to_string()));
        assert_eq!(report.answer.as_deref(), Some("PASS"));
        let patch = trial.edit().unwrap().patch();
        let paths = patch.paths().collect::<Vec<_>>();
        let expected: &[&str] = match &*cell.task_id {
            "heavy" => &["src/rates.def"],
            "zero" => &[],
            "rewards" => &["src/policy.h"],
            _ => unreachable!(),
        };
        assert_eq!(paths, expected);
        assert_eq!(trial.result(), Some(&patch.apply(source).unwrap()));
        let usage = controller.usage(attempt).unwrap().unwrap();
        assert!(usage.staged > 0);
        assert_eq!(usage.reclaimed, Some(usage.staged));
        assert_eq!(usage.retained, 0);
        reclaimed += usage.staged;
        assert!(controller.order().unwrap().is_empty());
        drop(runner);
        runner = Runner::open_pooled(base, dir, plan).unwrap();
        let receipts = runner.receipts().unwrap();
        assert_eq!(receipts.len(), index + 1);
        assert_eq!(
            runner.trial(&receipts[index]).unwrap().attempt(),
            trial.attempt()
        );
    }
    assert!(runner.turn().unwrap().is_none());
    let broker = &account.broker;
    assert_eq!(broker.calls(), Ok(count as u64));
    assert_eq!(operations.len(), count);
    reconcile(&broker.journal(None).unwrap(), &operations);
    broker.sign_out().unwrap();
    (reclaimed, paused_ms)
}

fn digests(rows: &[CellRecord]) -> Vec<&str> {
    rows.iter().map(CellRecord::digest).collect()
}

// No broker, inference approval or runner handle crosses this boundary.
fn verify(dir: &Path, plan: &Locked, driver: &mut dyn Driver, n: u64) {
    let journal = dir.join("run.sqlite3");
    let before = fs::read(&journal).unwrap();
    let store = Grades::open(dir, plan).unwrap();
    let receipts = store.receipts().unwrap();
    assert_eq!(receipts.len(), plan.schedule().len());
    let mut checked = store.check(stamp(n), driver).unwrap();
    for (receipt, cell) in receipts.iter().zip(plan.schedule()) {
        let grade = checked.grade(receipt).unwrap().unwrap();
        check_grade(&grade, cell);
        assert!(grade.original().is_none());
    }
    let original = store.close(None).unwrap();
    assert_eq!(original.len(), plan.schedule().len());
    let identity = driver.identity().try_into().unwrap();
    let mut second = store.check(stamp(n + 1), driver).unwrap();
    for (row, cell) in original.iter().zip(plan.schedule()) {
        let id = row.selected().unwrap();
        let grade = second.regrade(id).unwrap();
        assert_eq!(grade.original(), Some(id));
        assert_ne!(grade.digest(), id);
        check_grade(&grade, cell);
        assert_eq!(grade.record()["outcome"], row.record()["outcome"]);
    }
    let again = store.close(Some(&identity)).unwrap();
    assert_eq!(again.len(), plan.schedule().len());
    for (a, b) in original.iter().zip(&again) {
        assert_ne!(a.selected(), b.selected());
        for field in ["cell", "usage", "attempt_ids", "outcome"] {
            assert_eq!(a.record()[field], b.record()[field]);
        }
    }
    drop(store);
    let reopened = Grades::open(dir, plan).unwrap();
    assert_eq!(digests(&original), digests(&reopened.cells(None).unwrap()));
    assert_eq!(
        digests(&again),
        digests(&reopened.cells(Some(&identity)).unwrap())
    );
    assert_eq!(before, fs::read(journal).unwrap());
}

fn check_matrix(plan: &Locked, recipe: Recipe, tasks: &[&str]) {
    if matches!(recipe, Recipe::Parcel) {
        let excluded: Vec<_> = plan
            .draft()
            .excluded()
            .iter()
            .map(|e| (e.task_id.as_str(), e.arm_id.as_deref(), e.reason))
            .collect();
        assert_eq!(
            excluded,
            [
                ("bulk", Some("bare"), "baseline_changed"),
                ("letter", None, "managed_path")
            ]
        );
    }
    let expected: BTreeSet<_> = tasks
        .iter()
        .flat_map(|t| ARMS.map(|arm| (*t, arm, 1)))
        .collect();
    let seen: BTreeSet<_> = plan
        .schedule()
        .iter()
        .map(|c| (&*c.task_id, &*c.arm_id, c.repetition))
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(plan.schedule().len(), expected.len());
}

fn exercise(fixture: Fixture, recipe: Recipe, tasks: &[&str]) {
    let source = fixture.tree().unwrap();
    let scratch = pool();
    let mut plans = BTreeSet::new();
    let mut order = None;
    for cycle in 0..2 {
        let n = match recipe {
            Recipe::Parcel => 100,
            Recipe::Rewards => 300,
        } + cycle * 10;
        let started = Instant::now();
        // A fresh lock even on the same host. One original run per plan.
        let mut driver = Verifier::new(recipe).unwrap();
        let plan = lock_fixture(&fixture, &mut driver, n - 1);
        check_matrix(&plan, recipe, tasks);
        assert!(plans.insert(plan.draft().digest().to_owned()));
        assert_eq!(
            order.get_or_insert_with(|| plan.schedule().to_vec()),
            plan.schedule()
        );
        eprintln!(
            "tasks={tasks:?} setup_ms={} plan={} verifier={}",
            started.elapsed().as_millis(),
            plan.draft().digest(),
            driver.identity()
        );
        let began = Instant::now();
        let dir = scratch.0.join(format!("run-{cycle}"));
        let (reclaimed, paused_ms) = dispatch(&scratch.0, &dir, &plan, &source, n);
        let dispatch_ms = began.elapsed().as_millis();
        verify(&dir, &plan, &mut driver, n + 1);
        assert!(matches!(
            Runner::open_pooled(&scratch.0, &dir, &plan),
            Err(Error::Refused(Refusal::Config("closed run")))
        ));
        assert_eq!(fixture.tree().unwrap(), source);
        let bytes: u64 = ["run.sqlite3", "grades.sqlite3"]
            .iter()
            .map(|name| fs::metadata(dir.join(name)).unwrap().blocks() * 512)
            .sum();
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let peak = status
            .lines()
            .find(|line| line.starts_with("VmHWM:"))
            .unwrap();
        eprintln!(
            "controller {peak} cycle={cycle} cells={} dispatch_ms={dispatch_ms} total_ms={} trial_paused_ms={paused_ms} journal_bytes={bytes} reclaimed_bytes={reclaimed}",
            plan.schedule().len(),
            began.elapsed().as_millis()
        );
    }
    let base = scratch.0.clone();
    drop(scratch);
    assert!(!base.try_exists().unwrap());
}

#[test]
#[ignore = "dedicated Linux lab with systemd, Bubblewrap, GCC and SQLite"]
fn parcel_round_trip() {
    exercise(Fixture::load(), Recipe::Parcel, &["heavy", "zero"]);
}

#[test]
#[ignore = "dedicated Linux lab with systemd, Bubblewrap, GCC and SQLite"]
fn rewards_round_trip() {
    exercise(rewards(), Recipe::Rewards, &["rewards"]);
}

// The first request consumes the whole per-attempt allowance. A refusal
// during a trial, cancellation and a global stop must keep distinct outcomes.
#[test]
#[ignore = "dedicated Linux lab with systemd, Bubblewrap and GCC"]
fn incomplete_schedule() {
    let mut driver = Verifier::new(Recipe::Parcel).unwrap();
    let plan = lock_fixture(&Fixture::load(), &mut driver, 199);
    let scratch = pool();
    let base = &scratch.0;
    let dir = base.join("run");
    let account = Account::new(4, 1);
    let controller = Controller::open(base).unwrap();
    let mut runner =
        Runner::create_pooled(base, &dir, &plan, stamp(200), WORKER, account.limits()).unwrap();
    let cases = [
        (End::Refused, "fail", "abandoned"),
        (End::Cancelled, "invalid", "uncertain"),
        (End::Unusable, "fail", "abandoned"),
        (End::Unsettled, "invalid", "uncertain"),
    ];
    for (index, (end, _, _)) in cases.iter().copied().enumerate() {
        let turn = runner.turn().unwrap().unwrap();
        let cancel = never();
        // The provider never sees the request that exceeds the allowance.
        let mut script = |input: &str| {
            assert_ne!(input, "second");
            cancel.store(end == End::Cancelled, Ordering::Relaxed);
            match end {
                End::Unsettled => (Simulated::Lost { units: 1 }, String::new()),
                End::Unusable => (demand(), "oversize".into()),
                _ => (demand(), "again".into()),
            }
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &cancel).unwrap();
        let report = trial.report();
        assert_eq!(report.end, end, "{:?}", report.detail);
        assert_eq!(report.cell, index);
        assert_eq!(report.proof, Proof::Emptied);
        assert!(trial.result().is_none() && trial.edit().is_none());
        if end == End::Unusable {
            assert!(report.detail.as_deref().unwrap().contains("delta.bin"));
        }
        if end == End::Refused {
            assert_eq!(report.detail.as_deref(), Some("Exhausted"));
        }
        assert_eq!(
            report.operations.len(),
            1 + usize::from(end == End::Refused)
        );
        assert!(controller.order().unwrap().is_empty());
        drop(runner);
        runner = Runner::open_pooled(base, &dir, &plan).unwrap();
        let entries = account.broker.journal(None).unwrap();
        assert_eq!(entries.len(), index + 1);
        let first = entries
            .iter()
            .find(|e| e.operation.hex() == *report.operations[0])
            .unwrap();
        let expected = if end == End::Unsettled {
            Status::Uncertain
        } else {
            Status::Settled(Charge::Included(1))
        };
        assert_eq!(first.status, expected);
        assert_eq!(first.reserved_units, 1);
        assert_eq!(first.cost_usd_micros(), None);
    }
    let next = runner.turn().unwrap().unwrap();
    assert_eq!(next.place(), &plan.schedule()[4]);
    assert_eq!(
        account
            .inference(&next, &mut |_: &str| unreachable!())
            .err(),
        Some(broker::Error::Exhausted)
    );
    assert_eq!(account.broker.calls(), Ok(4));
    assert_eq!(runner.receipts().unwrap().len(), 4);
    drop(runner);

    let store = Grades::open(&dir, &plan).unwrap();
    let receipts = store.receipts().unwrap();
    let mut checked = store.check(stamp(201), &mut driver).unwrap();
    for receipt in &receipts {
        checked.grade(receipt).unwrap().unwrap();
    }
    let frozen = store.close(None).unwrap();
    assert_eq!(frozen.len(), 6);
    for (index, row) in frozen.iter().enumerate() {
        let record = row.record();
        assert_eq!(record["cell"], json!(plan.schedule()[index]));
        let (status, reason) = cases
            .get(index)
            .map_or(("unrun", "cancelled"), |&(_, s, r)| (s, r));
        assert_eq!(record["outcome"]["status"], status);
        assert_eq!(record["outcome"]["reason"], reason);
        assert_eq!(
            record["outcome"]["strict_pass"],
            json!((status == "fail").then_some(false))
        );
        assert_eq!(
            record["attempt_ids"].as_array().unwrap().len(),
            usize::from(index < 4)
        );
    }
    drop(store);
    for _ in 0..2 {
        let reopened = Grades::open(&dir, &plan).unwrap();
        assert_eq!(digests(&frozen), digests(&reopened.cells(None).unwrap()));
        assert_eq!(account.broker.calls(), Ok(4));
    }
}
