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

/// Its place is lost as well, and the next one would probably be too.
#[test]
fn a_connection_that_did_not_come_in_time_stops_the_run() {
    let Some(bench) = Bench::within(2) else {
        return;
    };
    let mut visit = Visit::saying(true);
    visit.model.unconnected = Some(1);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Lost), 1));
    assert_eq!((places(shown.progress), visit.events()), ((1, 1), until(1)));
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

/// An agent that is done before the reply to its only request is there.
pub(super) fn hasty(worker: &mut Worker<'_>, _: &str) {
    worker.write("src/lib.rs", SOLVED);
    worker.request(1, &body());
    worker.answer();
    worker.stay();
}

fn early(seconds: Option<u64>) -> Option<Bench> {
    let mut desk = Desk::new()?;
    if let Some(seconds) = seconds {
        desk.selection.timeout_seconds = seconds;
    }
    Bench::at(desk, hasty)
}

/// Each launch with the message that only the bill is missing.
fn billed(places: std::ops::RangeInclusive<usize>) -> Vec<String> {
    let mut events = vec!["controls".to_owned(), "checked".into()];
    for place in places {
        let [launch, graded] = turn(place);
        events.extend([launch, "bill".into(), graded]);
    }
    events
}

/// The work of this agent is graded in any case, so every place gets its
/// verdict and passes.
fn goes_on(seconds: Option<u64>, change: impl FnOnce(&mut Model)) {
    let Some(bench) = early(seconds) else { return };
    let mut visit = Visit::saying(true);
    visit.model.after = true;
    change(&mut visit.model);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(places(shown.progress), (6, 6));
    assert_eq!((visit.events(), visit.model.calls), (billed(1..=6), 6));
}

#[test]
fn an_agent_that_was_done_before_a_reply_keeps_its_work() {
    goes_on(None, |_| ());
}

#[test]
fn an_agent_that_was_done_before_a_reply_broke_off_keeps_its_work() {
    goes_on(None, |model| model.breaks = vec![1]);
}

#[test]
fn an_agent_that_was_done_before_a_slow_reply_keeps_its_work() {
    goes_on(Some(3), |model| model.slow = Some(1));
}

/// Nobody knows whether the connection was still there, so the run stops as
/// after every lost answer.
#[test]
fn an_agent_that_was_done_before_a_lost_reply_keeps_its_work() {
    let Some(bench) = early(None) else { return };
    let mut visit = without(&[1]);
    visit.model.after = true;
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Lost), None));
    assert_eq!(places(shown.progress), (1, 1));
    assert_eq!((visit.events(), visit.model.calls), (billed(1..=1), 1));

    let mut visit = Visit::alone();
    visit.model.after = true;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!((visit.events(), visit.model.calls), (billed(2..=6), 5));
}

#[test]
fn ctrl_c_while_only_the_bill_is_missing_keeps_the_work() {
    let Some(bench) = early(None) else { return };
    let mut visit = without(&[1]);
    visit.model.after = true;
    let cancel = visit.cancel.clone();
    let mut lost = visit.model.reply;
    visit.model.reply = Box::new(move |n| {
        cancel.store(true, Ordering::Relaxed);
        lost(n)
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!(places(shown.progress).0, 1);
    assert_eq!(visit.model.calls, 1);

    let mut visit = Visit::alone();
    visit.model.after = true;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!((places(shown.progress), visit.model.calls), ((6, 6), 5));
    assert!(!visit.events().contains(&"launch 1/6".to_owned()));
}
