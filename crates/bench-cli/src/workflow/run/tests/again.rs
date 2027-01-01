//! Other programs can get in the way of a grade. Then it is made again once
//! nothing more is launched.
use super::{
    report::{copy, counted, read},
    *,
};
use crate::report::Report;
use modernflowbench_core::suite::{Driver, Outside, Sha};

/// Graded for the first time, the first two after the controls.
fn first() -> Vec<String> {
    let start = ["controls", "checked"].map(String::from);
    start.into_iter().chain((1..=6).flat_map(turn)).collect()
}

/// A round looks at the controls itself.
const ROUND: [&str; 2] = ["controls", "checked"];

/// Whether other programs get in the way of each of the next grades. One grade
/// looks at an edit twice.
fn disturb(bench: &Bench, grades: &[bool]) {
    let busy = Some(Outside::Processors(40));
    let looks = grades.iter().flat_map(|grade| [busy.filter(|_| *grade); 2]);
    bench.verifier.borrow_mut().outside = looks.collect();
}

/// How many grades each place has, and the places in the order of all grades.
fn grades(bench: &Bench) -> (Vec<usize>, Vec<usize>) {
    let plan = stages::plan(bench.state(), &format!("plan_{}", &*bench.id)).unwrap();
    let grades = Grades::open_existing(&bench.dir(), &plan).unwrap().unwrap();
    let places = grades.receipts().unwrap();
    let place = |attempt: &str| places.iter().position(|row| row.attempt == attempt);
    let db = rusqlite::Connection::open(bench.dir().join("grades.sqlite3")).unwrap();
    let mut rows = db
        .prepare("SELECT attempt FROM grade ORDER BY rowid")
        .unwrap();
    let rows = rows.query_map([], |row| row.get::<_, String>(0)).unwrap();
    let order: Vec<_> = rows.map(|row| place(&row.unwrap()).unwrap() + 1).collect();
    let count = |place| order.iter().filter(|other| **other == place).count();
    ((1..=places.len()).map(count).collect(), order)
}

#[test]
fn a_busy_computer_costs_no_verdict_and_no_launch() {
    let Some(bench) = Bench::new() else { return };
    // The second and the fifth grade, and the second one again.
    disturb(
        &bench,
        &[false, true, false, false, true, false, true, false, false],
    );
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(places(shown.progress), (6, 6));
    // Until the last launch, nothing tells it from a quiet computer.
    let mut expected = first();
    expected.push("repeats".into());
    expected.extend([ROUND, ROUND].concat().into_iter().map(String::from));
    assert_eq!(visit.events(), expected);
    assert_eq!((visit.model.calls, bench.waits.get()), (6, 0));
    let order = vec![1, 2, 3, 4, 5, 6, 2, 5, 2];
    assert_eq!(grades(&bench), (vec![1, 3, 1, 1, 2, 1], order));
}

#[test]
fn nothing_is_graded_more_than_three_times() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true; 50]);
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(bench.verifier.borrow().outside.len(), 100 - 2 * 18);
    let order = [1, 2, 3, 4, 5, 6].repeat(3);
    assert_eq!(grades(&bench), (vec![3; 6], order));
    assert_eq!(visit.model.calls, 6);
}

#[test]
fn a_round_waits_for_other_programs_but_not_for_ever() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true, true, false, false, false, false, true]);
    bench.crowded.replace(vec![Some(true); 1000]);
    bench.pace.set(60_000);
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    // Ten minutes for both places of the second round, and for the third one.
    assert_eq!(bench.waits.get(), 20);
    let round = ["crowded 600", "controls", "checked"];
    let mut expected = first();
    expected.push("repeats".into());
    expected.extend([round, round].concat().into_iter().map(String::from));
    assert_eq!(visit.events(), expected);

    // Once it is quiet, nobody waits any longer.
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true, true]);
    bench
        .crowded
        .replace([vec![Some(true); 3], vec![Some(false)], vec![Some(true)]].concat());
    bench.pace.set(60_000);
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.code, Some(0));
    assert_eq!(bench.waits.get(), 4);
    assert_eq!(visit.events()[first().len() + 1..], round);
}

#[test]
fn a_repeat_waits_for_memory_before_it_looks_at_the_processors() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true]);
    bench.room(&[until(7), vec![LITTLE]].concat());
    bench.crowded.replace(vec![Some(true)]);
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.code, Some(0));
    let rest = ["RamBytes", "crowded 600", "controls", "checked"];
    assert_eq!(visit.events()[first().len() + 1..], rest);
}

#[test]
fn a_second_wait_in_a_round_is_told_and_makes_the_controls_old() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true, true]);
    // The first repeat finds a quiet computer. The second one waits almost an
    // hour for memory and then a while for the processors.
    bench.room(&[until(7), vec![MUCH; 2], vec![LITTLE; 6]].concat());
    bench
        .crowded
        .replace(vec![Some(false), Some(true), Some(false)]);
    bench.pace.set(9 * 60_000);
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(bench.waits.get(), 7);
    let rest = [ROUND.as_slice(), &["RamBytes", "crowded 599"], &ROUND].concat();
    assert_eq!(visit.events()[first().len() + 1..], rest);
}

#[test]
fn a_tool_that_changes_while_a_repeat_waits_is_named() {
    for memory in [true, false] {
        let Some(bench) = Bench::new() else { return };
        disturb(&bench, &[true]);
        match memory {
            true => bench.room(&[until(7), vec![LITTLE]].concat()),
            false => drop(bench.crowded.replace(vec![Some(true)])),
        }
        let cargo = bench.desk.lab.case.root.with_file_name("rust/bin/cargo");
        let (tool, file) = (fs::read(&cargo).unwrap(), cargo.clone());
        let change = move || {
            CHANGED.set(true);
            fs::write(file, "another tool").unwrap();
        };
        bench.waited.replace(Some(Box::new(change)));
        let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
        let Some(Halt::Tool(Some(name))) = &shown.halt else {
            panic!("{memory}: {:?}", shown.halt)
        };
        assert!(name.ends_with("cargo"), "{name}");
        assert_eq!((bench.waits.get(), grades(&bench).0), (1, vec![1; 6]));
        CHANGED.set(false);
        fs::write(&cargo, tool).unwrap();
        let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(0)));
        assert_eq!(grades(&bench).0, [2, 1, 1, 1, 1, 1]);
    }
}

#[test]
fn the_wait_can_be_stopped_and_the_run_goes_on_without_a_key() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[false, true]);
    bench.crowded.replace(vec![Some(true)]);
    let mut visit = Visit::saying(true);
    let cancel = visit.cancel.clone();
    let stop = move || cancel.store(true, Ordering::Relaxed);
    bench.waited.replace(Some(Box::new(stop)));
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Cancelled), None));
    assert_eq!(places(shown.progress), (6, 6));
    let shown = bench.go(How::First, &mut Visit::alone()).unwrap();
    assert_eq!(shown.halt, Some(Halt::Open));

    // Nobody knows how busy it is.
    bench.crowded.replace(vec![None]);
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!(shown.halt, Some(Halt::Unmeasured));
    assert_eq!(grades(&bench).0, [1; 6]);

    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    // The first look at the controls belongs to grades that are missing.
    let expected = [ROUND.as_slice(), &["repeats"], &ROUND].concat();
    assert_eq!(visit.events(), expected);
    assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
    assert_eq!(grades(&bench).0, [1, 2, 1, 1, 1, 1]);
}

#[test]
fn an_interrupted_round_ends_before_the_next_one() {
    let Some(bench) = Bench::new() else { return };
    // The second and the fifth place. The second one never gets a verdict.
    disturb(
        &bench,
        &[false, true, false, false, true, false, true, false, true],
    );
    bench.crowded.replace(vec![Some(false), Some(true)]);
    let mut visit = Visit::saying(true);
    let cancel = visit.cancel.clone();
    let stop = move || cancel.store(true, Ordering::Relaxed);
    bench.waited.replace(Some(Box::new(stop)));
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!(grades(&bench).0, [1, 2, 1, 1, 1, 1]);
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(grades(&bench).1, [1, 2, 3, 4, 5, 6, 2, 5, 2]);
}

#[test]
fn a_run_that_can_go_on_repeats_nothing_yet() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true]);
    let mut visit = Visit::saying(true);
    visit.model.ready = 2;
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert!(
        matches!(shown.halt, Some(Halt::Provider(_))),
        "{:?}",
        shown.halt
    );
    assert_eq!(places(shown.progress), (2, 2));
    assert!(!visit.events().contains(&"repeats".into()));
    assert_eq!(grades(&bench).0, [1, 1]);
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(
        grades(&bench),
        (vec![2, 1, 1, 1, 1, 1], vec![1, 2, 3, 4, 5, 6, 1])
    );
}

#[test]
fn a_run_that_launches_nothing_more_repeats_its_grades_first() {
    let Some(bench) = Bench::new() else { return };
    disturb(&bench, &[true]);
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| match n {
        2 => counted(n, other::LITE),
        _ => accepted(n),
    });
    bench.crowded.replace(vec![Some(true)]);
    let cancel = visit.cancel.clone();
    let stop = move || cancel.store(true, Ordering::Relaxed);
    bench.waited.replace(Some(Box::new(stop)));
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!((places(shown.progress), visit.model.calls), ((2, 2), 2));

    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert!(
        matches!(shown.halt, Some(Halt::Model { .. })),
        "{:?}",
        shown.halt
    );
    assert_eq!(visit.events().last().unwrap(), "checked");
    assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
    assert_eq!(grades(&bench), (vec![2, 1], vec![1, 2, 1]));
    // Now it is really over.
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert!(
        matches!(shown.halt, Some(Halt::Model { .. })),
        "{:?}",
        shown.halt
    );
    assert!(visit.log.is_empty());
}

#[test]
fn a_tool_that_changes_during_a_grade_costs_no_place() {
    let Some(bench) = Bench::new() else { return };
    let cargo = bench.desk.lab.case.root.with_file_name("rust/bin/cargo");
    let tool = fs::read(&cargo).unwrap();
    let change = || {
        let file = cargo.clone();
        bench.verifier.borrow_mut().during = Some(Box::new(move || {
            CHANGED.set(true);
            fs::write(file, "another tool").unwrap();
        }));
    };
    change();
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    let Some(Halt::Tool(Some(name))) = &shown.halt else {
        panic!("{:?}", shown.halt)
    };
    assert!(name.ends_with("cargo"), "{name}");
    assert_eq!((places(shown.progress), visit.model.calls), ((1, 0), 1));
    let restore = || {
        CHANGED.set(false);
        fs::write(&cargo, &tool).unwrap();
    };
    restore();
    let mut visit = Visit::alone();
    visit.model.ready = 0;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (1, 1));
    change();
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert!(
        matches!(shown.halt, Some(Halt::Tool(_))),
        "{:?}",
        shown.halt
    );
    assert_eq!(places(shown.progress), (2, 1));
    // Nobody needs the old tool to see the other results.
    let before = fs::read(bench.dir().join("grades.sqlite3")).unwrap();
    let text = read(&bench, None).text();
    let line = |start: &str| text.lines().find(|line| line.starts_with(start)).unwrap();
    // Each plan has its own order, and the agent solves only one of the tasks.
    let first = line("#1  ");
    let verdict = ["   pass (verified)   ", "   fail (regression)   "];
    assert!(verdict.iter().any(|end| first.contains(end)), "{text}");
    assert!(
        line("#2  ").contains("   invalid (grader, not final)   "),
        "{text}"
    );
    assert!(line("#3  ").contains("   not run yet   "), "{text}");
    let after = fs::read(bench.dir().join("grades.sqlite3")).unwrap();
    assert!(before == after, "a report saves nothing");
    restore();
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(grades(&bench).0, [1; 6]);
}

#[test]
fn a_report_compares_how_far_other_programs_got_in_the_way() {
    let Some(bench) = Bench::new() else { return };
    let id = format!("plan_{}", &*bench.id);
    let plan = stages::plan(bench.state(), &id).unwrap();
    let schedule = plan.schedule();
    let place = |arm| schedule.iter().position(|row| row.arm_id == arm).unwrap();
    // One place of each of these arms. The first one never gets a verdict.
    let (without, again) = (place("ordinary"), place("current"));
    let first = (0..6).map(|n| n == without || n == again);
    let second = (0..6).filter(|n| [without, again].contains(n));
    let second = second.map(|n| n == without);
    disturb(
        &bench,
        &first.chain(second).chain([true]).collect::<Vec<_>>(),
    );
    // And the last time in another way.
    for look in bench.verifier.borrow_mut().outside.iter_mut().rev().take(2) {
        *look = Some(Outside::Memory);
    }

    let scratch = bench.desk.lab.case.dir.0.join("kept");
    let kept = std::env::var_os("MFB_SUBSCRIPTION_EXAMPLE").map(PathBuf::from);
    let root = kept.unwrap_or(scratch).join("again");
    fs::create_dir_all(&root).unwrap();
    let export = |name: &str, arm| {
        let report = read(&bench, arm);
        // The scripts that calculate the report again keep all of this.
        report.export(&root.join(name)).unwrap();
        report.text()
    };
    bench.crowded.replace(vec![Some(true)]);
    let mut visit = Visit::saying(true);
    let cancel = visit.cancel.clone();
    let stop = move || cancel.store(true, Ordering::Relaxed);
    bench.waited.replace(Some(Box::new(stop)));
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    copy(&bench.dir(), &root.join("stopped"));
    // An open run only says that these two grades are not the last ones.
    let text = export("open", None);
    let ends = "   invalid (grader, not final)   ";
    let open: Vec<_> = text.lines().filter(|line| line.contains(ends)).collect();
    assert_eq!(open.len(), 2, "{text}");
    for place in [without, again] {
        let start = format!("#{}  ", place + 1);
        assert!(open.iter().any(|line| line.starts_with(&start)), "{text}");
    }
    assert!(!text.to_lowercase().contains("other programs"), "{text}");

    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    let text = export("closed", None);
    for line in [
        "Other programs on this computer got in the way of some grades. A slow solution then reaches a limit more often than a fast one, so missing verdicts are not spread by chance.",
        "ordinary   graded again 1 attempt   without a verdict because of other programs 1 attempt",
        "current   graded again 1 attempt   without a verdict because of other programs 0 attempts",
        "bare   graded again 0 attempts   without a verdict because of other programs 0 attempts",
        "  Graded 2 times, because other programs on the computer got in the way. The last grade counts.",
        "  Graded 3 times, because other programs on the computer got in the way. The last grade counts.",
        "  Other programs used up the memory during the last grade, so there is no verdict.",
    ] {
        let found = text.lines().filter(|found| *found == line).count();
        assert_eq!(found, 1, "{line}\n{text}");
    }
    assert!(!text.contains("not final"), "{text}");
    export("secondary", Some("bare"));

    let record = plan.objects().get(plan.draft().digest()).unwrap().to_vec();
    fs::write(root.join("plan.json"), record).unwrap();
    copy(bench.state(), &root.join("state"));

    // A regrade of all this says nothing about the grades of the run.
    let grades = Grades::open(&bench.dir(), &plan).unwrap();
    let mut driver = bench.verifier.borrow_mut();
    let mut checked = grades.check(stamp(fresh().unwrap()), &mut *driver).unwrap();
    for receipt in grades.receipts().unwrap() {
        let original = grades.lookup(&receipt, None).unwrap().unwrap();
        checked.regrade(original.digest()).unwrap();
    }
    drop(checked);
    let driver: Sha = driver.identity().try_into().unwrap();
    grades.close(Some(&driver)).unwrap();
    let agent = stages::launch(bench.state(), &id).unwrap().1.agent;
    let regrade = Report::read_subscription(&grades, &agent, Some(&driver), None).unwrap();
    let text = serde_json::to_string(&regrade).unwrap();
    assert!(text.contains("\"provisional\":false"), "{text}");
    assert!(!text.contains("\"grading\""), "{text}");
}
