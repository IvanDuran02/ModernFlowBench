//! An answer that names another model than the plan ends the run.
use super::{
    report::{copy, counted, read},
    *,
};

pub(super) const LITE: &str = "Model-1.5-lite";

fn over() -> Option<Halt> {
    Some(Halt::Model {
        asked: "example/Model-1.5".into(),
        named: [LITE.to_owned()].into(),
        paid: false,
    })
}

/// The answer with this number names another model.
fn other_at(place: usize) -> Visit {
    let mut visit = Visit::saying(true);
    let name = move |n| if n == place { LITE } else { "Model-1.5" };
    visit.model.reply = Box::new(move |n| counted(n, name(n)));
    visit
}

fn drifts(bench: &Bench) -> Vec<Value> {
    let id = format!("plan_{}", &*bench.id);
    let plan = stages::plan(bench.state(), &id).unwrap();
    let grades = Grades::open_existing(&bench.dir(), &plan).unwrap().unwrap();
    let cells = grades.snapshot(None).unwrap().cells;
    let drift =
        |cell: &modernflowbench_core::suite::CellRecord| cell.record()["outcome"]["drift"].clone();
    cells.iter().map(drift).collect()
}

#[test]
fn another_model_ends_the_run_in_every_arm() {
    for place in [1, 2] {
        let Some(bench) = Bench::new() else { return };
        let mut visit = other_at(place);
        let shown = bench.go(How::First, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (over(), None));
        assert_eq!(places(shown.progress), (place, place));
        let mut expected = vec!["controls".to_owned(), "checked".into()];
        expected.extend((1..=place).flat_map(turn));
        assert_eq!(visit.events(), expected);
        assert_eq!(visit.model.calls, place);

        // Nobody is asked again, and nothing is read or sent.
        bench.visible.borrow_mut().disks = vec!["another-name".into()];
        for how in [How::First, How::Again] {
            let mut visit = Visit::saying(true);
            let shown = bench.go(how, &mut visit).unwrap();
            assert_eq!((shown.halt, shown.code), (over(), None));
            assert_eq!(places(shown.progress), (place, place));
            assert!(visit.asked.is_empty() && visit.log.is_empty());
            assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
        }
        let mut expected = vec![json!("unknown"); 6];
        expected[place - 1] = json!("mismatch");
        assert_eq!(drifts(&bench), expected);
    }
}

#[test]
fn a_missing_grade_follows_without_a_question() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = other_at(1);
    bench.stop_before_grade(1, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!(places(shown.progress), (1, 0));
    let shown = bench.go(How::First, &mut Visit::alone()).unwrap();
    assert_eq!(shown.halt, Some(Halt::Open));

    // With another name of a disk, going on would need a new answer.
    bench.visible.borrow_mut().disks = vec!["another-name".into()];
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (over(), None));
    assert_eq!(places(shown.progress), (1, 1));
    assert_eq!(visit.events(), ["controls", "checked", "graded 1"]);
    assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
}

#[test]
fn an_attempt_that_a_crash_left_open_counts_as_well() {
    let Some(bench) = Bench::new() else { return };
    let agents = bench.agents.clone();
    // The first look belongs to the sign-in, the second one to the launch.
    let crash = move |n| {
        if n == 2 {
            agents.crash_next("stopped");
        }
    };
    bench.opened.replace(Some(Box::new(crash)));
    // Its place is used from the launch on, for every command.
    for _ in 0..2 {
        let shown = bench.go(How::First, &mut other_at(1)).unwrap();
        assert_eq!(places(shown.progress), (1, 0));
    }
    bench.opened.replace(None);

    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (over(), None));
    assert_eq!(places(shown.progress), (1, 1));
    assert_eq!(visit.events(), ["controls", "checked", "graded 1"]);
    assert_eq!(visit.model.calls, 0);
}

#[test]
fn a_limit_after_another_model_leads_to_no_second_attempt() {
    let twice = |worker: &mut Worker<'_>, _: &str| {
        let _ = worker.ask(1, &body()).and_then(|_| worker.ask(2, &body()));
    };
    let Some(bench) = Bench::with(twice) else {
        return;
    };
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| match n {
        1 => counted(n, LITE),
        _ => used_up(),
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (over(), 2));
    assert_eq!(places(shown.progress), (1, 1));
}

/// The place is used, but it could still get a second attempt.
#[test]
fn a_limit_after_another_model_in_the_last_place_says_the_same_each_time() {
    let twice = |worker: &mut Worker<'_>, _: &str| {
        let _ = worker.ask(1, &body()).and_then(|_| worker.ask(2, &body()));
    };
    let Some(bench) = Bench::with(twice) else {
        return;
    };
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| match n {
        11 => counted(n, LITE),
        12 => used_up(),
        _ => counted(n, "Model-1.5"),
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (over(), None));
    assert_eq!((places(shown.progress), visit.model.calls), ((6, 6), 12));
    for how in [How::First, How::Again] {
        let mut visit = Visit::alone();
        let shown = bench.go(how, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (over(), None));
        assert_eq!(places(shown.progress), (6, 6));
        assert!(visit.log.is_empty() && visit.model.connected == 0);
    }
}

/// Nothing is left to stop, so the run gets its evaluation.
#[test]
fn another_model_in_the_last_place_still_closes_the_run() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = other_at(6);
    bench.stop_before_grade(6, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (6, 5));
    assert_eq!(shown.halt, Some(Halt::Cancelled));

    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(visit.events(), ["controls", "checked", "graded 6"]);
    assert_eq!(visit.model.connected, 0);
    assert_eq!(drifts(&bench)[5], "mismatch");
}

/// Every place has its grade, but the command ended before it closed the run.
#[test]
fn a_run_that_only_has_to_be_closed_can_go_on() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = other_at(6);
    bench.stop_after_grade(6, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (6, 6));
    assert_eq!(shown.halt, Some(Halt::Cancelled));

    let shown = bench.go(How::First, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Open), None));
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(visit.model.connected, 0);
}

#[test]
fn a_report_says_that_another_model_answered() {
    let Some(bench) = Bench::new() else { return };
    let id = format!("plan_{}", &*bench.id);
    let plan = stages::plan(bench.state(), &id).unwrap();
    // Every report has this arm.
    let mut arms = plan.schedule().iter().map(|place| &place.arm_id);
    let place = arms.position(|arm| arm == "ordinary").unwrap() + 1;
    bench.go(How::First, &mut other_at(place)).unwrap();
    let scratch = bench.desk.lab.case.dir.0.join("kept");
    let kept = std::env::var_os("MFB_SUBSCRIPTION_EXAMPLE").map(PathBuf::from);
    let root = kept.unwrap_or(scratch).join("other");
    fs::create_dir_all(&root).unwrap();
    let report = read(&bench, None);
    let line = "At 1 place the answers name another model than the one that was asked for.";
    let text = report.text();
    assert!(text.lines().any(|found| found == line), "{text}");
    // The scripts that calculate the report again keep all of this.
    report.export(&root.join("open")).unwrap();
    let record = plan.objects().get(plan.draft().digest()).unwrap().to_vec();
    fs::write(root.join("plan.json"), record).unwrap();
    copy(bench.state(), &root.join("state"));
}
