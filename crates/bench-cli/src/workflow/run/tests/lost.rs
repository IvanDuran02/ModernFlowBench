//! A run stops after an attempt that ended because an answer did not arrive.
use super::*;

/// The answers to these calls get lost, and nobody knows why.
fn without(answers: &'static [usize]) -> Visit {
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| match answers.contains(&n) {
        true => (Simulated::Lost { units: 1 }, String::new()),
        false => accepted(n),
    });
    visit
}

fn until(place: usize) -> Vec<String> {
    let mut events = vec!["controls".to_owned(), "checked".into()];
    events.extend((1..=place).flat_map(turn));
    events
}

#[test]
fn a_lost_answer_stops_the_run_in_every_arm() {
    for (place, answers) in [(1, &[1]), (2, &[2])] {
        let Some(bench) = Bench::new() else { return };
        let mut visit = without(answers);
        let shown = bench.go(How::First, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (Some(Halt::Lost), None));
        assert_eq!(places(shown.progress), (place, place));
        assert_eq!((visit.events(), visit.model.calls), (until(place), place));

        // The next command goes on after that place without a question.
        let mut visit = Visit::alone();
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(3)));
        assert_eq!(
            (places(shown.progress), visit.model.calls),
            ((6, 6), 6 - place)
        );
        assert!(!visit.events().contains(&format!("launch {place}/6")));
    }
}

#[test]
fn replies_that_keep_breaking_off_stop_the_run() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    // Two at the first place, which then gets its answer, and three at the
    // second one.
    visit.model.breaks = vec![1, 2, 4, 5, 6];
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Lost), 6));
    assert_eq!((places(shown.progress), visit.events()), ((2, 2), until(2)));
}

/// Its place is lost, but nobody has to wait for the next one.
#[test]
fn a_model_that_was_provably_too_slow_does_not_stop_the_run() {
    let Some(bench) = Bench::within(3) else {
        return;
    };
    let mut visit = Visit::saying(true);
    (visit.model.slow, visit.model.ready) = (Some(1), 2);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(text(&shown), "The weekly limit is used up.");
    assert_eq!((places(shown.progress), visit.events()), ((2, 2), until(2)));
}

#[test]
fn a_connection_that_has_stopped_says_why() {
    let Some(bench) = Bench::new() else { return };
    // The agent had already finished with its answer.
    let mut visit = Visit::saying(true);
    visit.model.stuck = Some(1);
    let shown = bench.go(How::First, &mut visit).unwrap();
    let stuck = Some(Halt::Stuck(UNKNOWN.into()));
    assert_eq!(
        (shown.halt, places(shown.progress)),
        (stuck.clone(), (1, 1))
    );

    // The reason says more than the lost answer.
    let mut visit = without(&[1]);
    visit.model.stuck = Some(1);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, places(shown.progress)), (stuck, (2, 2)));
}

/// Nothing is left to stop, so the run gets its evaluation.
#[test]
fn a_lost_answer_in_the_last_place_still_closes_the_run() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = without(&[6]);
    visit.model.stuck = Some(6);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!((places(shown.progress), visit.events()), ((6, 6), until(6)));
}
