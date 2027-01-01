//! The provider still asks to wait when the next agent could start.
use super::*;

const HOUR_MS: i64 = 60 * 60 * 1000;

fn slower(ms: i64) -> (Simulated, String) {
    let retry_at_boot_ms = Some(boot_ms() + ms);
    let limit = Declined::Rate { retry_at_boot_ms };
    (Simulated::Refused(limit), String::new())
}

/// The provider asks for this pause at the second place, and somebody stops.
fn paused(ms: i64) -> Option<Rc<Bench>> {
    let bench = Bench::new()?;
    let mut visit = Visit::saying(true);
    let cancel = visit.cancel.clone();
    visit.model.reply = Box::new(move |n| {
        if n < 2 {
            return accepted(n);
        }
        cancel.store(true, Ordering::Relaxed);
        slower(ms)
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Cancelled), 2));
    assert_eq!(places(shown.progress).0, 2);
    Some(Rc::new(bench))
}

/// Only the clock of the command is ahead. The ledger has to forget the pause
/// before the launch, or an attempt would really wait for it.
fn patient(bench: &Bench, mut visit: Visit) -> Visit {
    let file = bench.state().join(LEDGER).join("runner.sqlite3");
    visit.model.before = Box::new(move |_, _| {
        let db = rusqlite::Connection::open(&file).unwrap();
        db.execute("DELETE FROM pause", []).unwrap();
    });
    visit
}

/// What a command shows that goes on after the second place.
fn expected(between: &[&str]) -> Vec<String> {
    let first = ["controls", "checked", "graded 2", "pause"];
    let mut events: Vec<_> = first.iter().chain(between).map(|e| (*e).into()).collect();
    events.extend((3..=6).flat_map(turn));
    events
}

#[test]
fn a_known_pause_ends_before_the_last_look_at_the_memory() {
    let Some(bench) = paused(60_000) else { return };
    let inside = bench.clone();
    let less = move || inside.room(&[LITTLE]);
    bench.waited.replace(Some(Box::new(less)));
    let mut visit = patient(&bench, Visit::alone());
    let shown = bench.go(How::Again, &mut visit).unwrap();
    // The second place has no verdict.
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(visit.events(), expected(&["RamBytes"]));
}

/// The second place still gets its grade, and that needs no question, no key and
/// no wait.
#[test]
fn nobody_waits_for_a_place_that_is_not_used() {
    let Some(bench) = paused(2 * HOUR_MS) else {
        return;
    };
    let mut visit = Visit::alone();
    visit.stop_after = Some(1);
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Enough), None));
    assert_eq!((places(shown.progress), visit.model.connected), ((2, 2), 0));
    assert_eq!(visit.events(), ["controls", "checked", "graded 2"]);
}

#[test]
fn a_known_pause_of_hours_makes_the_controls_old() {
    let Some(bench) = paused(2 * HOUR_MS) else {
        return;
    };
    bench.pace.set(HOUR_MS / 2);
    let mut visit = patient(&bench, Visit::alone());
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(visit.events(), expected(&["controls", "checked"]));
    assert_eq!(bench.waits.get(), 4);
}

#[test]
fn nobody_has_to_sit_out_a_known_pause() {
    let Some(bench) = paused(HOUR_MS) else { return };
    let mut visit = patient(&bench, Visit::alone());
    let cancel = visit.cancel.clone();
    let stop = move || cancel.store(true, Ordering::Relaxed);
    bench.waited.replace(Some(Box::new(stop)));
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!((places(shown.progress), visit.model.calls), ((2, 2), 0));
    assert_eq!(visit.events(), expected(&[])[..4]);
    assert_eq!(bench.waits.get(), 1);
}

/// A reason to end at once comes first, also if the record knows a pause.
#[test]
fn lost_answers_end_the_command_without_a_known_pause() {
    let Some(bench) = paused(60_000) else { return };
    let file = bench.state().join(LEDGER).join("runner.sqlite3");
    let open = move || rusqlite::Connection::open(&file).unwrap();
    let account: (String, String) = open()
        .query_row("SELECT account_pool, boot_id FROM pause", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    let mut visit = patient(&bench, Visit::alone());
    visit.model.reply = Box::new(move |n| {
        let (pool, boot) = &account;
        let row = rusqlite::params![pool, boot_ms() + 2 * HOUR_MS, boot];
        if n == 2 {
            open()
                .execute("INSERT INTO pause VALUES(?,?,?)", row)
                .unwrap();
        }
        (Simulated::Lost { units: 1 }, String::new())
    });
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, visit.model.calls), (Some(Halt::Lost), 2));
    // Only the pause from before these two attempts.
    let mut events = expected(&[]);
    events.truncate(4);
    events.extend(turn(3));
    events.insert(5, "lost".into());
    events.extend(turn(4));
    assert_eq!(visit.events(), events);
}

/// Each agent is done before the provider answers its only request.
#[test]
fn a_pause_after_the_last_place_ends_nothing() {
    let Some(bench) = Bench::with(lost::hasty) else {
        return;
    };
    let mut visit = patient(&bench, Visit::saying(true));
    visit.model.after = true;
    visit.model.reply = Box::new(|n| match n {
        3 => slower(60_000),
        // The first wait has moved the clock of the command. A pause as long as
        // the time of an attempt would stop the plan.
        6 => slower(10 * 60_000),
        _ => accepted(n),
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    let mut events = vec!["controls".to_owned(), "checked".into()];
    for place in 1..=6 {
        if place == 4 {
            events.push("pause".into());
        }
        let [launch, graded] = turn(place);
        events.extend([launch, "bill".into(), graded]);
    }
    assert_eq!(visit.events(), events);
}
