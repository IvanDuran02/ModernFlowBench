//! Private state that somebody has moved away.
use super::*;

const KNOWN: &str = "You have already allowed this plan, but it has no run here. If its run was
moved away or deleted, all of its calls are sent again.

";

/// Go on for one more place.
fn step(bench: &Bench, how: How, mut visit: Visit) -> Shown {
    visit.model.ready = 1;
    let shown = bench.go(how, &mut visit).unwrap();
    assert_eq!(text(&shown), "The weekly limit is used up.");
    shown
}

#[test]
fn an_old_yes_never_sends_the_calls_of_a_plan_again() {
    let Some(bench) = Bench::new() else { return };
    step(&bench, How::First, Visit::saying(true));
    // The way out for somebody who has lost the record.
    let aside = bench.desk.lab.case.dir.0.join("aside");
    fs::create_dir(&aside).unwrap();
    for name in [LEDGER, RUNS] {
        fs::rename(bench.state().join(name), aside.join(name)).unwrap();
    }
    let before = traces(&bench);
    for (mut visit, unattended) in [(Visit::alone(), true), (Visit::saying(false), false)] {
        let stop = bench.go(How::First, &mut visit).err().unwrap();
        let expected = match unattended {
            true => matches!(stop, Stop::Unattended),
            false => matches!(stop, Stop::Declined),
        };
        assert!(expected, "{stop:?}");
        assert_eq!(visit.asked.len(), usize::from(!unattended));
        assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
        assert_eq!(traces(&bench), before);
    }

    let mut visit = Visit::saying(true);
    visit.model.ready = 1;
    bench.go(How::First, &mut visit).unwrap();
    assert_eq!((visit.asked.len(), visit.model.calls), (1, 1));
    let screen = visit.asked[0].strip_prefix(KNOWN).unwrap();
    assert!(screen.starts_with("Plan       plan_"), "{screen}");
    // This text is no part of what the yes belongs to.
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
}

#[test]
fn a_command_that_ends_before_it_has_made_the_run_asks_again() {
    let Some(bench) = Bench::new() else { return };
    bench.missing.replace(Some(trial::Error::Space));
    let mut visit = Visit::saying(true);
    let stop = bench.go(How::First, &mut visit).err().unwrap();
    assert!(matches!(stop, Stop::Early(Halt::Space(None))), "{stop:?}");
    assert!(!visit.asked[0].contains("already"));
    let first = visit.asked.remove(0);
    let stop = bench.go(How::First, &mut Visit::alone()).err().unwrap();
    assert!(matches!(stop, Stop::Unattended), "{stop:?}");
    let mut visit = Visit::saying(true);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(visit.asked, [format!("{KNOWN}{first}")]);
}
