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
        lib64_ns: None,
        multiarch_ns: None,
    }
}

fn before(cell: usize, computer: &Computer) -> Noted {
    Noted {
        cell,
        attempt: None,
        computer: computer.clone(),
    }
}

fn during(trial: &Trial, computer: &Computer) -> Noted {
    let report = trial.report();
    let attempt = Some(report.attempt.to_string());
    Noted {
        attempt,
        ..before(report.cell, computer)
    }
}

fn notes(runner: &Runner<'_>) -> Vec<Noted> {
    noted(&runner.database().unwrap()).unwrap().unwrap()
}

/// Leave a journal as an earlier build made it.
pub(in crate::trial) fn older(db: &Connection, version: u8) {
    let start = noted(db).unwrap().unwrap().remove(0).computer;
    if version == 1 {
        db.execute_batch("DROP TABLE activity").unwrap();
    }
    let sql = format!(
        "DROP TABLE computer; ALTER TABLE run DROP COLUMN installed; PRAGMA user_version={version}"
    );
    db.execute_batch(&sql).unwrap();
    if version == 4 {
        db.execute_batch(include_str!("../v4.sql")).unwrap();
        let row = (start.kernel, start.bin_ns, start.lib_ns);
        let insert = "INSERT INTO computer VALUES(0,?,?,?)";
        db.execute(insert, row).unwrap();
    }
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
        notes(&runner)
    };
    let mut expected = vec![before(0, &first)];
    assert_eq!(go(&first), expected);
    for (cell, now) in [(1, &bin), (2, &lib), (3, &kernel), (4, &first)] {
        expected.push(before(cell, now));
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
    assert_eq!(rows, Some(vec![before(0, &first), before(0, &second)]));
}

/// Nothing launches after the last trial, so only a look after the stop can
/// tell that it may have seen two states.
#[test]
fn a_change_during_a_trial_names_its_attempt() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let state = |n| computer("one", n, 1);
    let mut runner = fake.create(&plan).unwrap();
    let mut expected = vec![before(0, &state(1))];
    let stopping = |now: Option<Computer>| {
        let shared = Arc::downgrade(&fake.0);
        let change = move || {
            if let Some(now) = &now {
                *shared.upgrade().unwrap().computer.lock().unwrap() = now.clone();
            }
        };
        *fake.0.stopping.lock().unwrap() = Some(Box::new(change));
    };
    stopping(Some(state(2)));
    let trial = run_next(&mut runner).unwrap();
    expected.push(during(&trial, &state(2)));
    assert_eq!(notes(&runner), expected);
    // The next launch has nothing to add.
    stopping(None);
    run_next(&mut runner).unwrap();
    assert_eq!(notes(&runner), expected);

    // No worker saw this change. It counts for the launch that follows.
    stopping(Some(state(3)));
    let turn = runner.turn().unwrap().unwrap();
    let cancelled = runner.run(turn, None, &AtomicBool::new(true)).unwrap();
    assert_eq!(cancelled.report().end, End::NotStarted);
    assert_eq!(notes(&runner), expected);
    stopping(None);
    run_next(&mut runner).unwrap();
    expected.push(before(2, &state(3)));
    assert_eq!(notes(&runner), expected);

    // A lost worker could have run until somebody found it.
    runner.crash = Some("answered");
    assert!(run_next(&mut runner).is_err());
    assert_eq!(notes(&runner), expected);
    drop(runner);
    fake.change(&state(4));
    let mut runner = fake.open(&plan).unwrap();
    let receipt = runner.receipts().unwrap().pop().unwrap();
    let lost = runner.trial(&receipt).unwrap();
    assert_eq!(lost.report().end, End::Interrupted);
    expected.push(during(&lost, &state(4)));
    assert_eq!(notes(&runner), expected);

    let places = plan.schedule().len();
    while runner.turn().unwrap().unwrap().cell + 1 < places {
        run_next(&mut runner).unwrap();
    }
    stopping(Some(state(5)));
    let last = run_next(&mut runner).unwrap();
    assert!(runner.turn().unwrap().is_none());
    expected.push(during(&last, &state(5)));
    drop(runner);
    let grades = grading::Grades::open(&fake.dir(), &plan).unwrap();
    assert_eq!(grades.computers().unwrap(), Some(expected));
}

#[test]
fn version_4_goes_on_without_later_kinds_of_notes() {
    let plan = locked();
    let fake = Fake::new(|inside, _| inside.answer());
    let start = fake.computer().unwrap();
    let runner = fake.create(&plan).unwrap();
    older(&runner.database().unwrap(), 4);
    drop(runner);
    let mut runner = fake.open(&plan).unwrap();
    // Its rows have no place for this folder.
    let more = Computer {
        lib64_ns: Some(1),
        multiarch_ns: Some(1),
        ..start.clone()
    };
    fake.change(&more);
    run_next(&mut runner).unwrap();
    assert_eq!(notes(&runner), [before(0, &start)]);
    // It only knows changes that somebody noticed before a launch.
    let later = Computer {
        bin_ns: 2,
        ..more.clone()
    };
    let (shared, now) = (Arc::downgrade(&fake.0), later.clone());
    let change = move || *shared.upgrade().unwrap().computer.lock().unwrap() = now.clone();
    *fake.0.stopping.lock().unwrap() = Some(Box::new(change));
    run_next(&mut runner).unwrap();
    assert_eq!(notes(&runner), [before(0, &start)]);
    run_next(&mut runner).unwrap();
    let kept = computer(&later.kernel, later.bin_ns, later.lib_ns);
    assert_eq!(notes(&runner), [before(0, &start), before(2, &kept)]);

    let plan = fixture::subscription_plan();
    let fake = Fake::new(|_, _| {});
    let runner = fake.create_with(&plan, WORKER, quota(&plan)).unwrap();
    older(&runner.database().unwrap(), 4);
    drop(runner);
    assert_eq!(notes(&fake.open(&plan).unwrap()), [before(0, &start)]);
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
        (locked(), "PRAGMA user_version=4"),
        (locked(), "PRAGMA user_version=6"),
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
fn attempts_of_an_older_journal_fit_to_their_record() {
    for version in [3, 4] {
        let plan = fixture::subscription_plan();
        let fake = Fake::new(|inside, _| {
            if inside.ask(1).is_some() {
                inside.answer();
            }
        });
        let runner = fake.create_with(&plan, WORKER, quota(&plan)).unwrap();
        let (mut runner, _ledger, broker, _) = signed_in(runner);
        let trial = next(&mut runner, &broker, |_| accepted(1)).unwrap();
        // Earlier builds have given it this name.
        let name = json!(["trial", trial.report().attempt]).to_string();
        let name = format!("{:x}", Sha256::digest(name));
        older(&runner.database().unwrap(), version);
        drop(runner);
        let mut runner = fake.open(&plan).unwrap();
        next(&mut runner, &broker, |_| accepted(2)).unwrap();
        drop(runner);
        let started = grading::Grades::started(&fake.dir(), &plan).unwrap();
        let attempts = broker.attempts(plan_id(&plan)).unwrap();
        assert_eq!((started.len(), attempts.len()), (2, 2));
        assert!(started.iter().all(|attempt| attempts[attempt]));
        assert!(started.contains(&name));
    }
}

/// A run can only go on if its journal has exactly the tables of its version.
#[test]
fn the_tables_of_a_version_never_change() {
    let digests = [
        include_str!("../v1.sql"),
        include_str!("../v2.sql"),
        include_str!("../v3.sql"),
        include_str!("../v4.sql"),
        include_str!("../v5.sql"),
    ]
    .map(|text| format!("{:x}", Sha256::digest(text)));
    let known = [
        "0fa8826e3dfff8983788cd4ba1753f47087bb4a469f945b5d259a8ef5452d04f",
        "1752e768882042b0805bdda2ad10cb93a7001b269bc335fd8d52725478d71b5e",
        "e7b9ebd6ad97eb18bbe1f0cdf18d1065521dc86d666a1c7fbd92f54acc2aafda",
        "50444a1a3b08f0376e36db3b2de5f38b18cde3250cb76e4cd5363079976dcc3c",
        "1840a73732f85f8a0a42c764af980fe6747373359c0af587ee086c9c12c641c5",
    ];
    assert_eq!(digests, known);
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
    let insert = "INSERT INTO computer VALUES(?,?,?,?,?,?,?)";
    let row = |cell: usize, attempt: Option<&str>, now: &Computer| {
        let (lib64, multiarch) = (now.lib64_ns, now.multiarch_ns);
        let row = (
            cell,
            attempt,
            &now.kernel,
            now.bin_ns,
            now.lib_ns,
            lib64,
            multiarch,
        );
        db.execute(insert, row)
    };
    assert!(row(1, None, &start).is_err());
    let later = computer("two", start.bin_ns, start.lib_ns);
    note(&db, 2, None, &start).unwrap();
    note(&db, 2, None, &later).unwrap();
    assert!(row(1, None, &start).is_err());
    row(2, None, &start).unwrap();
    // A folder that appears is a change, and so is one that disappears.
    let lib64 = Computer {
        lib64_ns: Some(1),
        ..start.clone()
    };
    let both = Computer {
        multiarch_ns: Some(1),
        ..lib64.clone()
    };
    for state in [&lib64, &both, &lib64] {
        assert!(row(2, None, state).is_ok() && row(2, None, state).is_err());
    }
    for change in ["UPDATE computer SET cell=0", "DELETE FROM computer"] {
        assert!(db.execute_batch(change).is_err(), "{change}");
    }
    let mut rows = vec![before(0, &start), before(2, &later), before(2, &start)];
    rows.extend([&lib64, &both, &lib64].map(|state| before(2, state)));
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
fn a_note_names_only_a_launched_attempt_at_its_own_place() {
    let plan = locked();
    let fake = Fake::new(|_, _| {});
    let runner = fake.create(&plan).unwrap();
    let db = runner.database().unwrap();
    let start = fake.computer().unwrap();
    let later = computer("two", 1, 1);
    let attempt = "1".repeat(32);
    let note = |cell, attempt: &str| note(&db, cell, Some(attempt), &later);
    assert_eq!(note(0, &attempt), Err(Error::Storage));
    journal::lease(&db, &attempt, 0, "boot").unwrap();
    // Its worker has not got the task yet.
    assert_eq!(note(0, &attempt), Err(Error::Storage));
    journal::launch(&db, &attempt).unwrap();
    assert_eq!(note(1, &attempt), Err(Error::Storage));
    assert_eq!(note(0, &"2".repeat(32)), Err(Error::Storage));
    assert_eq!(notes(&runner), [before(0, &start)]);
    note(0, &attempt).unwrap();
    let named = Noted {
        attempt: Some(attempt),
        ..before(0, &later)
    };
    assert_eq!(notes(&runner), [before(0, &start), named]);
}

#[test]
fn a_state_is_the_running_kernel_and_the_folders_of_the_system() {
    let read = |program: &str, args: &[&str]| {
        let out = std::process::Command::new(program).args(args).output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    let now = sandbox::Systemd.computer().unwrap();
    assert_eq!(now.kernel, read("/usr/bin/uname", &["-r"]).trim_end());
    for (folder, ns) in [
        ("/usr/bin", Some(now.bin_ns)),
        ("/usr/lib", Some(now.lib_ns)),
        ("/usr/lib64", now.lib64_ns),
        ("/usr/lib/x86_64-linux-gnu", now.multiarch_ns),
    ] {
        // Not every system has the last two.
        let time = Path::new(folder).exists().then(|| {
            let time = read("/usr/bin/stat", &["-L", "--format=%.9Z", folder]);
            time.trim_end().replace('.', "")
        });
        assert_eq!(ns.map(|ns| ns.to_string()), time, "{folder}");
    }
}

/// Debian has its libraries in a folder below `/usr/lib`, Fedora beside it.
#[test]
fn an_update_shows_wherever_a_system_has_its_libraries() {
    let scratch = Scratch::new();
    let usr = &scratch.0;
    let (debian, fedora) = (usr.join("lib/x86_64-linux-gnu"), usr.join("lib64"));
    let read = || Computer::of(usr);
    fs::create_dir(usr.join("bin")).unwrap();
    // No system works without these two.
    assert_eq!(read(), Err(Error::Storage));
    fs::create_dir(usr.join("lib")).unwrap();
    let plain = read().unwrap();
    assert_eq!((plain.lib64_ns, plain.multiarch_ns), (None, None));
    for folder in [&debian, &fedora] {
        fs::create_dir(folder).unwrap();
    }
    let start = read().unwrap();
    assert!(start.lib64_ns.is_some() && start.multiarch_ns.is_some());
    let update = |folder: &Path| {
        // Some file systems count time in steps of a few milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(folder.join("libc.so.new"), "").unwrap();
        fs::rename(folder.join("libc.so.new"), folder.join("libc.so.6")).unwrap();
        read().unwrap()
    };
    let first = update(&debian);
    let changed = first.multiarch_ns;
    assert_ne!(changed, start.multiarch_ns);
    assert_eq!(
        first,
        Computer {
            multiarch_ns: changed,
            ..start
        }
    );
    let second = update(&fedora);
    assert_ne!(second.lib64_ns, first.lib64_ns);
    assert_eq!(
        second,
        Computer {
            lib64_ns: second.lib64_ns,
            ..first
        }
    );
    // A folder that nobody can read is not a missing one.
    fs::remove_dir_all(&fedora).unwrap();
    std::os::unix::fs::symlink("lib64", &fedora).unwrap();
    assert_eq!(read(), Err(Error::Storage));
}
