//! A run goes on after one attempt whose last answer did not arrive, and stops
//! after two in a row.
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

/// Everything from the start to the grade of this place. At `lost` the command
/// says that an answer is missing. It goes on, except after the last place.
fn until(place: usize, lost: &[usize]) -> Vec<String> {
    let mut events = vec!["controls".to_owned(), "checked".into()];
    for place in 1..=place {
        let [launch, graded] = turn(place);
        events.push(launch);
        let said = if place == 6 { "lost at last" } else { "lost" };
        events.extend(lost.contains(&place).then(|| said.to_owned()));
        events.push(graded);
    }
    events
}

#[test]
fn one_lost_answer_costs_only_its_own_place() {
    let Some(bench) = Bench::new() else { return };
    // Never two in a row, and none that could stop anything after the last.
    let mut visit = without(&[1, 3, 6]);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!((places(shown.progress), visit.model.calls), ((6, 6), 6));
    assert_eq!(visit.events(), until(6, &[1, 3, 6]));
}

#[test]
fn a_second_lost_answer_in_a_row_stops_the_run_in_every_arm() {
    for (place, answers, last) in [
        (2, &[1, 2], Some(2)),
        (3, &[2, 3], None),
        (5, &[4, 5], None),
    ] {
        let Some(bench) = Bench::new() else { return };
        let mut visit = without(answers);
        visit.stop_after = last;
        let shown = bench.go(How::First, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (Some(Halt::Lost), None));
        assert_eq!(places(shown.progress), (place, place));
        assert_eq!(visit.events(), until(place, &[place - 1]));
        assert_eq!(visit.model.calls, place);

        // The reason is not that this command ends here. The same one again does.
        if last.is_some() {
            let mut visit = Visit::alone();
            visit.stop_after = last;
            let shown = bench.go(How::Again, &mut visit).unwrap();
            assert_eq!(shown.halt, Some(Halt::Enough));
            assert!(visit.log.is_empty() && visit.model.connected == 0);
        }

        // The next command needs no other yes for the same places and counts
        // anew, so its first lost answer does not stop it.
        let mut visit = without(&[1]);
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(3)));
        let calls = visit.model.calls;
        assert_eq!((places(shown.progress), calls), ((6, 6), 6 - place));
        let next = format!("launch {}/6", place + 1);
        let events = visit.events();
        assert!(events.contains(&next));
        assert_eq!(visit.asked.len(), usize::from(last.is_some()));
        let said = ["lost", "lost at last"].map(|said| events.contains(&said.to_owned()));
        assert_eq!(said, [place < 5, place == 5]);
    }
}

/// Nobody has heard yet that two answers in a row are missing.
#[test]
fn a_stop_before_the_grade_does_not_hide_the_second_lost_answer() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = without(&[1, 2]);
    bench.stop_before_grade(2, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!(places(shown.progress), (2, 1));

    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Lost), None));
    assert_eq!(places(shown.progress), (2, 2));
    assert_eq!(visit.events(), ["controls", "checked", "graded 2"]);
    assert_eq!((visit.model.connected, visit.model.calls), (0, 0));

    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
}

/// It says nothing about the provider.
#[test]
fn a_crash_between_two_lost_answers_does_not_start_the_count_again() {
    let Some(bench) = Bench::new() else { return };
    let agents = bench.agents.clone();
    // The first look belongs to the sign-in, and then there is one per launch.
    let crash = move |n| {
        if n == 3 {
            agents.crash_next("stopped");
        }
    };
    bench.opened.replace(Some(Box::new(crash)));
    let shown = bench.go(How::First, &mut without(&[1])).unwrap();
    assert_eq!(places(shown.progress), (2, 1));
    bench.opened.replace(None);

    let mut visit = without(&[1]);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Lost), None));
    assert_eq!((places(shown.progress), visit.model.calls), ((3, 3), 1));
}

#[test]
fn replies_that_keep_breaking_off_in_two_places_stop_the_run() {
    let Some(bench) = Bench::new() else { return };
    trial::tests::RESEND_MS.set([10, 20]);
    let mut visit = Visit::saying(true);
    // Two at the first place, which then gets its answer, and three at each of
    // the next ones.
    visit.model.breaks = vec![1, 2, 4, 5, 6, 7, 8, 9];
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Lost), 9));
    assert_eq!(places(shown.progress), (3, 3));
    assert_eq!(visit.events(), until(3, &[2]));
}

/// Its place is lost, but the provider was there.
#[test]
fn a_model_that_was_provably_too_slow_starts_the_count_again() {
    let Some(bench) = Bench::within(3) else {
        return;
    };
    let mut visit = without(&[1, 3]);
    visit.model.slow = Some(2);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(places(shown.progress), (6, 6));
    assert_eq!(visit.events(), until(6, &[1, 3]));
}

/// These places are lost as well, and the next one would probably be too.
#[test]
fn a_connection_that_twice_did_not_come_in_time_stops_the_run() {
    let Some(bench) = Bench::within(2) else {
        return;
    };
    let mut visit = Visit::saying(true);
    visit.model.unconnected = vec![1, 2];
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Lost), 2));
    assert_eq!(places(shown.progress), (2, 2));
    assert_eq!(visit.events(), until(2, &[1]));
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

    // It stops at once, so nobody hears that the next agent starts.
    let mut visit = without(&[1]);
    visit.model.stuck = Some(1);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((&shown.halt, places(shown.progress)), (&stuck, (2, 2)));
    assert!(!visit.events().contains(&"lost".to_owned()));

    // Now it is the second one in a row, but the reason says more.
    let mut visit = without(&[1]);
    visit.model.stuck = Some(1);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, places(shown.progress)), (stuck, (3, 3)));
}

/// Nothing is left to stop, so the run gets its evaluation.
#[test]
fn two_lost_answers_in_the_last_places_still_close_the_run() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = without(&[5, 6]);
    visit.model.stuck = Some(6);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(places(shown.progress), (6, 6));
    assert_eq!(visit.events(), until(6, &[5, 6]));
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

/// Each launch with the message that only the bill is missing, and for this
/// place the one that it never came.
fn billed(places: std::ops::RangeInclusive<usize>, lost: Option<usize>) -> Vec<String> {
    let mut events = vec!["controls".to_owned(), "checked".into()];
    for place in places {
        let [launch, graded] = turn(place);
        events.extend([launch, "bill".into()]);
        events.extend((lost == Some(place)).then(|| "lost".to_owned()));
        events.push(graded);
    }
    events
}

/// The work of this agent is graded in any case, so every place gets its
/// verdict and passes.
fn goes_on(
    seconds: Option<u64>,
    mut visit: Visit,
    lost: Option<usize>,
    change: impl FnOnce(&mut Model),
) {
    let Some(bench) = early(seconds) else { return };
    visit.model.after = true;
    change(&mut visit.model);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(places(shown.progress), (6, 6));
    assert_eq!(visit.events(), billed(1..=6, lost));
    assert_eq!(visit.model.calls, 6);
}

#[test]
fn an_agent_that_was_done_before_a_reply_keeps_its_work() {
    goes_on(None, Visit::saying(true), None, |_| ());
}

#[test]
fn an_agent_that_was_done_before_a_reply_broke_off_keeps_its_work() {
    goes_on(None, Visit::saying(true), None, |model| {
        model.breaks = vec![1]
    });
}

/// The record does not say that the model was only slow.
#[test]
fn an_agent_that_was_done_before_a_slow_reply_keeps_its_work() {
    goes_on(Some(3), Visit::saying(true), Some(1), |model| {
        model.slow = Some(1)
    });
}

/// Nobody knows whether the connection was still there, so it counts like every
/// other lost answer.
#[test]
fn an_agent_that_was_done_before_a_lost_reply_keeps_its_work() {
    goes_on(None, without(&[1]), Some(1), |_| ());

    let Some(bench) = early(None) else { return };
    let mut visit = without(&[1, 2]);
    visit.model.after = true;
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Lost), None));
    assert_eq!(places(shown.progress), (2, 2));
    assert_eq!(visit.events(), billed(1..=2, Some(1)));

    let mut visit = Visit::alone();
    visit.model.after = true;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(visit.events(), billed(3..=6, None));
    assert_eq!(visit.model.calls, 4);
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
    // No other agent starts now, so nobody announces one.
    assert_eq!(visit.events(), billed(1..=1, None)[..4]);

    let mut visit = Visit::alone();
    visit.model.after = true;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!((places(shown.progress), visit.model.calls), ((6, 6), 5));
    assert!(!visit.events().contains(&"launch 1/6".to_owned()));
}
