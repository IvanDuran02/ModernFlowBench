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
