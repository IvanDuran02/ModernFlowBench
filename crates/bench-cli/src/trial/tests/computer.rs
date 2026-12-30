use super::{
    subscriptions::{accepted, limited, next, quota, signed_in},
    *,
};
use journal::computer::{note, noted};

pub(in crate::trial) fn computer(kernel: &str, bin_ns: i64, lib_ns: i64) -> Computer {
    let kernel = kernel.into();
    Computer {
        kernel,
        bin_ns,
        lib_ns,
    }
}

/// Leave a journal as an earlier build made it.
pub(in crate::trial) fn older(db: &Connection, version: u8) {
    if version == 1 {
        db.execute_batch("DROP TABLE activity").unwrap();
    }
    let sql = format!("DROP TABLE computer; PRAGMA user_version={version}");
    db.execute_batch(&sql).unwrap();
}

impl Fake {
    fn change(&self, now: &Computer) {
        *self.0.computer.lock().unwrap() = now.clone();
    }
}

#[test]
fn each_change_of_the_computer_is_noted_once_and_stops_nothing() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let [first, bin, lib, kernel] = [("one", 1, 1), ("one", 2, 1), ("one", 2, 2), ("two", 2, 2)]
        .map(|(kernel, bin, lib)| computer(kernel, bin, lib));
    fake.change(&first);
    let mut runner = fake.create(&plan).unwrap();
    let mut go = |now: &Computer| {
        fake.change(now);
        assert_eq!(run_next(&mut runner).unwrap().report().end, End::Collected);
        noted(&runner.database().unwrap()).unwrap().unwrap()
    };
    let mut expected = vec![(0, first.clone())];
    assert_eq!(go(&first), expected);
    for (cell, now) in [(1, &bin), (2, &lib), (3, &kernel), (4, &first)] {
        expected.push((cell, now.clone()));
        assert_eq!(go(now), expected);
    }
    // A restart alone changes nothing.
    drop(runner);
    let mut runner = fake.open(&plan).unwrap();
    run_next(&mut runner).unwrap();
    drop(runner);
    let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
    assert_eq!(grades.computers().unwrap(), Some(expected));
}

#[test]
fn a_repeated_place_can_follow_a_change() {
    let plan = fixture::subscription_plan();
    let fake = Fake::new(|worker, _| {
        if worker.ask(1).is_some() {
            worker.answer();
        }
    });
    *fake.0.exit.lock().unwrap() = (None, Some(0));
    let [first, second] = ["one", "two"].map(|kernel| computer(kernel, 1, 1));
    fake.change(&first);
    let runner = fake.create_with(&plan, WORKER, quota(&plan)).unwrap();
    let (mut runner, _ledger, broker, terms) = signed_in(runner);
    let trial = next(&mut runner, &broker, |_| limited()).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    fake.change(&second);
    broker.sign_out().unwrap();
    broker.sign_in(subscriptions::login(terms, b"two")).unwrap();
    let trial = next(&mut runner, &broker, |_| accepted(1)).unwrap();
    assert_eq!(
        (trial.report().cell, trial.report().end),
        (0, End::Collected)
    );
    let rows = noted(&runner.database().unwrap()).unwrap();
    assert_eq!(rows, Some(vec![(0, first), (0, second)]));
}

#[test]
fn older_journals_go_on_without_notes_and_unknown_ones_do_not() {
    for (plan, version) in [
        (fixture::unpinned(), 1),
        (locked(), 2),
        (fixture::subscription_plan(), 3),
    ] {
        let fake = Fake::new(|inside, _| inside.answer());
        let limits = match plan.subscription() {
            Some(_) => quota(&plan),
            None => setup().limits,
        };
        let runner = fake.create_with(&plan, WORKER, limits).unwrap();
        older(&runner.database().unwrap(), version);
        drop(runner);
        fake.change(&computer("later", 9, 9));
        let runner = fake.open(&plan).unwrap();
        let trial = if version == 3 {
            let (mut runner, _ledger, broker, _) = signed_in(runner);
            next(&mut runner, &broker, |_| panic!()).unwrap()
        } else {
            let mut runner = runner;
            run_next(&mut runner).unwrap()
        };
        assert_eq!(trial.report().end, End::Collected);
        let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
        assert_eq!(grades.computers(), Ok(None));
    }

    // The tables have to be those of the version, for either kind of plan.
    for (plan, other) in [
        (locked(), "DROP TABLE computer"),
        (locked(), "PRAGMA user_version=2"),
        (locked(), "PRAGMA user_version=5"),
        (fixture::subscription_plan(), "DROP VIEW next_turn"),
    ] {
        let fake = Fake::new(|_, _| {});
        let limits = plan.subscription().map(|_| quota(&plan));
        let limits = limits.unwrap_or(setup().limits);
        let runner = fake.create_with(&plan, WORKER, limits).unwrap();
        runner.database().unwrap().execute_batch(other).unwrap();
        drop(runner);
        assert_eq!(fake.open(&plan).err(), Some(Error::Version), "{other}");
    }
}

#[test]
fn a_journal_belongs_to_one_kind_of_plan() {
    let (free, paid) = (locked(), fixture::subscription_plan());
    let open = |fake: &Fake, plan: &Locked| journal::open_for(&fake.dir(), plan).err();
    let fake = Fake::new(|_, _| {});
    drop(fake.create(&free).unwrap());
    assert_eq!(open(&fake, &free), None);
    assert_eq!(open(&fake, &paid), Some(Error::Version));
    let fake = Fake::new(|_, _| {});
    drop(fake.create_with(&paid, WORKER, quota(&paid)).unwrap());
    assert_eq!(open(&fake, &paid), None);
    assert_eq!(open(&fake, &free), Some(Error::Version));
}

#[test]
fn notes_are_append_only_and_keep_their_order() {
    let plan = locked();
    let fake = Fake::new(|_, _| {});
    let runner = fake.create(&plan).unwrap();
    let db = runner.database().unwrap();
    let start = fake.computer().unwrap();
    let insert = "INSERT INTO computer VALUES(?,?,?,?)";
    let row = |cell: usize, now: &Computer| {
        db.execute(insert, (cell, &now.kernel, now.bin_ns, now.lib_ns))
    };
    assert!(row(1, &start).is_err());
    let later = computer("two", start.bin_ns, start.lib_ns);
    note(&db, 2, &start).unwrap();
    note(&db, 2, &later).unwrap();
    assert!(row(1, &start).is_err());
    row(2, &start).unwrap();
    for change in ["UPDATE computer SET cell=0", "DELETE FROM computer"] {
        assert!(db.execute_batch(change).is_err(), "{change}");
    }
    let rows = vec![(0, start.clone()), (2, later), (2, start)];
    assert_eq!(noted(&db), Ok(Some(rows)));
    // Nobody could say what the first trial ran on.
    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name='computer_delete'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    db.execute_batch("DROP TRIGGER computer_delete; DELETE FROM computer")
        .unwrap();
    db.execute_batch(&sql).unwrap();
    assert_eq!(noted(&db).err(), Some(Error::Storage));
}

#[test]
fn a_state_is_the_running_kernel_and_both_folders() {
    let read = |program: &str, args: &[&str]| {
        let out = std::process::Command::new(program).args(args).output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    let now = sandbox::Systemd.computer().unwrap();
    assert_eq!(now.kernel, read("/usr/bin/uname", &["-r"]).trim_end());
    for (folder, ns) in [("/usr/bin", now.bin_ns), ("/usr/lib", now.lib_ns)] {
        let time = read("/usr/bin/stat", &["-L", "--format=%.9Z", folder]);
        assert_eq!(ns.to_string(), time.trim_end().replace('.', ""));
    }
}
