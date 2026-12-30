//! Grading a finished attempt before the next launch. The runner and the
//! grade journal hold the same lock, so they take turns.
use super::*;
use grading::Grades;
use modernflowbench_core::suite::{Driver, Observation, Query, Tree};

/// Agrees on every control. It can call each edit of a worker wrong, and it
/// counts what it sees.
struct Judge {
    harsh: bool,
    asked: usize,
    changed: bool,
}

impl Driver for Judge {
    fn identity(&self) -> String {
        if self.changed {
            return String::new();
        }
        Parcel.identity()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        self.asked += 1;
        if self.harsh && tree.files().contains_key("extra") {
            let wrong = |q: &Query<'_>| (q.check_id.into(), Some("wrong".into()));
            return Observation::Answers(queries.iter().map(wrong).collect());
        }
        Parcel.observe(tree, queries, seed)
    }
}

fn judge(harsh: bool) -> Judge {
    Judge {
        harsh,
        asked: 0,
        changed: false,
    }
}

/// Leaves the reference solution of one task and a file that marks the edit.
fn solver() -> Fake {
    let solution = Fixture::load().case("heavy", "solutions")["reference"]["src/rates.def"]["data"]
        .as_str()
        .unwrap()
        .to_owned();
    Fake::new(move |inside, _| {
        fs::write(inside.project.join("src/rates.def"), &solution).unwrap();
        fs::write(inside.project.join("extra"), "").unwrap();
        inside.answer();
    })
}

#[test]
fn verdicts_between_launches_change_neither_the_order_nor_the_controls() {
    let plan = locked();
    let [kind, harsh] = [false, true].map(|harsh| {
        let fake = solver();
        drop(fake.create(&plan).unwrap());
        let mut judge = judge(harsh);
        let mut controls = None;
        let mut launches = Vec::new();
        let mut verdicts = Vec::new();
        loop {
            // The full recheck comes before the first launch.
            let grades = Grades::open(&fake.dir(), &plan).unwrap();
            assert!(matches!(fake.open(&plan), Err(Error::Busy)));
            let before = judge.asked;
            let first = controls.is_none();
            let mut checked = match controls.take() {
                None => grades.check(fixture::setup().stamp, &mut judge).unwrap(),
                Some(controls) => grades.again(controls, &mut judge).unwrap(),
            };
            if let Some(receipt) = grades.receipts().unwrap().last() {
                let grade = checked.grade(receipt).unwrap().unwrap();
                verdicts.push(grade.record()["outcome"]["status"].clone());
            }
            controls = Some(checked.release());
            // After that, only the two observations of one edit.
            let asked = judge.asked - before;
            assert!(if first { asked > 2 } else { asked == 2 }, "{asked}");
            drop(grades);

            let mut runner = fake.open(&plan).unwrap();
            let Some(turn) = runner.turn().unwrap() else {
                break;
            };
            let trial = runner.run(turn, None, &never()).unwrap();
            assert_eq!(trial.report().end, End::Collected);
            launches.push(trial.report().cell);
        }
        let grades = Grades::open(&fake.dir(), &plan).unwrap();
        grades.close(None).unwrap();
        (launches, verdicts)
    });
    assert_eq!(kind.0, (0..plan.schedule().len()).collect::<Vec<_>>());
    assert_eq!(harsh.0, kind.0);
    assert!(kind.1.contains(&json!("pass")), "{:?}", kind.1);
    assert_eq!(harsh.1, vec![json!("fail"); plan.schedule().len()]);
}

#[test]
fn a_tool_that_changed_after_the_recheck_grades_nothing() {
    let plan = locked();
    let fake = solver();
    let mut runner = fake.create(&plan).unwrap();
    run_next(&mut runner).unwrap();
    drop(runner);
    let grades = Grades::open(&fake.dir(), &plan).unwrap();
    let mut judge = judge(false);
    let checked = grades.check(fixture::setup().stamp, &mut judge).unwrap();
    let controls = checked.release();
    let asked = judge.asked;
    judge.changed = true;
    let refused = grades.again(controls, &mut judge).err();
    assert!(matches!(refused, Some(Error::Refused(Refusal::Driver))));
    assert_eq!(judge.asked, asked);
    assert!(grades.digests().unwrap().is_empty());
}
