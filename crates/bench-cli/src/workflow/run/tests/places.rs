//! A command that may use only the first places of a plan.
use super::*;

fn first(last: usize, mut visit: Visit) -> Visit {
    visit.stop_after = Some(last);
    visit
}

#[test]
fn nothing_is_sent_for_a_place_behind_the_last_one_of_the_command() {
    let Some(bench) = Bench::new() else { return };
    // Other programs disturb the first grade. It is made again once the plan has
    // no place left, and not by a command that ends before that.
    again::disturb(&bench, &[true]);
    let begin = ["controls", "checked"].map(String::from);
    let mut visit = first(1, Visit::saying(true));
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Enough), None));
    assert_eq!((places(shown.progress), visit.model.calls), ((1, 1), 1));
    assert_eq!(visit.events(), [begin.clone(), turn(1)].concat());
    for part in [
        "\nRuns       only the first of 6, for up to ",
        "\nAt most    100 calls in 50 min, plus the checks\n",
    ] {
        assert!(visit.asked[0].contains(part), "{}", visit.asked[0]);
    }

    // The same again, and nobody has to be there for it.
    for how in [How::First, How::Again] {
        let mut visit = first(1, Visit::alone());
        let shown = bench.go(how, &mut visit).unwrap();
        assert_eq!(shown.halt, Some(Halt::Enough));
        assert!(visit.log.is_empty() && visit.model.connected == 0);
    }
    // That yes was for one place only.
    let mut visit = Visit::saying(false);
    let stop = bench.go(How::Again, &mut visit).err();
    assert!(matches!(stop, Some(Stop::Declined)), "{stop:?}");
    assert!(visit.log.is_empty() && visit.model.connected == 0);

    // A limit of the provider ends the attempt at the last place. That one can
    // have another attempt, and the next place still has none, even if the last
    // answer gets lost.
    let mut visit = first(3, Visit::saying(true));
    visit.model.reply = Box::new(|n| if n == 2 { used_up() } else { accepted(n) });
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert!(matches!(shown.halt, Some(Halt::Provider(_))));
    assert_eq!((places(shown.progress), visit.asked.len()), ((3, 3), 1));
    // Without another attempt nothing else would say why this one ended.
    let [launch, graded] = turn(3);
    let ended = [launch, "Allowance".into(), graded, "again 3/6".into()];
    assert_eq!(visit.events(), [&begin[..], &turn(2), &ended].concat());
    let mut visit = first(3, Visit::alone());
    visit.model.window = 2;
    visit.model.reply = Box::new(|_| (Simulated::Lost { units: 1 }, String::new()));
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (Some(Halt::Enough), None));
    assert_eq!((places(shown.progress), visit.model.calls), ((3, 3), 1));
    let again = ["again 3/6", "lost at last", "graded 3"].map(String::from);
    assert_eq!(visit.events(), [&begin[..], &again].concat());

    // The last place of the plan is no limit, and the run gets closed.
    let mut visit = first(6, Visit::saying(true));
    visit.model.window = 2;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code.is_some()), (None, true));
    assert_eq!((places(shown.progress), visit.model.calls), ((6, 6), 3));
    assert!(visit.events().contains(&"repeats".into()));
    assert!(!visit.asked[0].contains("only the first"));
}
