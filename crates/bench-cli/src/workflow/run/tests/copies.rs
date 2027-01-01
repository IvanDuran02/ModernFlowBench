//! Private state that somebody has moved away or replaced by an older copy.
//! The record of calls and the run then no longer fit together.
use super::{
    report::{copy, read},
    *,
};
use answer::refused;
use std::collections::BTreeMap;

const KNOWN: &str = "You have already allowed this plan, but it has no run here. If its run was
moved away or deleted, all of its calls are sent again.

";

/// Every file below this folder.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files(&path)),
            false => drop(found.insert(path.clone(), fs::read(path).unwrap())),
        }
    }
    found
}

/// Go on for one more place.
fn step(bench: &Bench, how: How, mut visit: Visit) -> Shown {
    visit.model.ready = 1;
    let shown = bench.go(how, &mut visit).unwrap();
    assert_eq!(text(&shown), "The weekly limit is used up.");
    shown
}

/// Calls and attempts, as the record has them.
fn recorded(bench: &Bench) -> Vec<(String, bool)> {
    let (plan, _) = stages::launch(bench.state(), &format!("plan_{}", &*bench.id)).unwrap();
    let record = ledger(bench.state()).unwrap();
    record
        .attempts(plan_id(&plan))
        .unwrap()
        .into_iter()
        .collect()
}

/// Neither command asks, sends, grades or changes anything.
fn stops(bench: &Bench, how: How, old: fn(&Stop) -> bool, folder: &str) {
    let before = (files(&bench.state().join(RUNS)), recorded(bench));
    let grants = bench.desk.lab.grants();
    let looks = bench.looks.get();
    let mut visit = Visit::saying(true);
    let stop = bench.go(how, &mut visit).err().unwrap();
    assert!(old(&stop), "{stop:?}");
    let (code, _, said) = refused(&stop);
    assert!(code == 2 && said.contains(folder), "{said}");
    assert!(visit.asked.is_empty() && visit.log.is_empty());
    assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
    // The person does not even wait for a look at the agent and its tools.
    assert_eq!(bench.looks.get(), looks);
    assert_eq!(bench.desk.lab.grants(), grants);
    let after = (files(&bench.state().join(RUNS)), recorded(bench));
    assert!(before == after, "something has changed");
}

/// Two places are used, with a copy of all private state from after the first.
fn copied() -> Option<(Bench, PathBuf)> {
    let bench = Bench::new()?;
    step(&bench, How::First, Visit::saying(true));
    let aside = bench.desk.lab.case.dir.0.join("aside");
    copy(bench.state(), &aside);
    step(&bench, How::Again, Visit::alone());
    Some((bench, aside))
}

/// Put the older copy of this folder in its place, and give back the newer one.
fn replace(bench: &Bench, aside: &Path, name: &str) -> impl Fn() {
    let place = bench.state().join(name);
    let newer = aside.join(format!("newer_{name}"));
    fs::rename(&place, &newer).unwrap();
    copy(&aside.join(name), &place);
    move || {
        fs::remove_dir_all(&place).unwrap();
        fs::rename(&newer, &place).unwrap();
    }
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

#[test]
fn an_older_copy_of_the_run_repeats_no_call() {
    let Some((bench, aside)) = copied() else {
        return;
    };
    let old = |stop: &Stop| matches!(stop, Stop::OldRun);
    let back = replace(&bench, &aside, RUNS);
    stops(&bench, How::Again, old, "the folder in runs");
    // It only launches nothing if the run is there.
    let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
    assert_eq!(places(shown.progress), (1, 1));
    let shown = read(&bench, None).text();
    assert!(shown.contains("not run yet"), "{shown}");

    // Without the folder nobody knows this run. The same goes for a new one in
    // which nothing has started yet.
    let gone = aside.join("gone");
    fs::rename(bench.dir(), &gone).unwrap();
    stops(&bench, How::First, old, "the folder in runs");
    let stop = bench.go(How::Again, &mut Visit::saying(true)).err();
    assert!(matches!(stop, Some(Stop::Unknown)), "{stop:?}");
    fs::rename(&gone, bench.dir()).unwrap();

    back();
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
}

#[test]
fn an_older_copy_of_the_record_forgets_no_call() {
    let Some((bench, aside)) = copied() else {
        return;
    };
    let old = |stop: &Stop| matches!(stop, Stop::OldLedger);
    let back = replace(&bench, &aside, LEDGER);
    stops(&bench, How::Again, old, "the folder named broker");
    let shown = read(&bench, None).text();
    assert!(shown.contains("not run yet"), "{shown}");
    back();
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
}

/// Everything that ends a command early leaves two records that fit. Nobody
/// has to answer anything because of it.
#[test]
fn a_command_that_ends_at_any_step_sets_off_no_alarm() {
    // The run keeps the place, the sandbox is open, the launch is kept, the
    // agent has answered, and its edit is taken.
    for (step, used) in [
        ("leased", 0),
        ("opened", 0),
        ("launched", 1),
        ("answered", 1),
        ("collected", 1),
    ] {
        let Some(bench) = Bench::new() else { return };
        let agents = bench.agents.clone();
        // The first opening only reads the terms.
        bench.opened.replace(Some(Box::new(move |opens| {
            if opens == 2 {
                agents.crash_next(step);
            }
        })));
        let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
        assert_eq!(shown.halt, Some(Halt::Storage), "{step}");
        let recorded = recorded(&bench);
        assert_eq!(recorded.len(), 1, "{step}");
        assert_eq!(recorded[0].1, ["answered", "collected"].contains(&step));
        let mut visit = Visit::alone();
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!(places(shown.progress), (6, 6), "{step}");
        assert_eq!(visit.events().contains(&"launch 1/6".into()), used == 0);
    }
}

/// Places that were only reserved, calls that never left and second attempts.
#[test]
fn the_record_and_the_run_agree_after_every_kind_of_attempt() {
    let Some(bench) = Bench::new() else { return };
    // The first sandbox does not start. Its attempt only has a place.
    bench.agents.break_next();
    let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
    assert!(shown.halt.is_some());
    let only: Vec<_> = recorded(&bench).iter().map(|row| row.1).collect();
    assert_eq!(only, [false]);

    // The first call never leaves, and the second place gets another attempt.
    let mut visit = Visit::alone();
    visit.model.unsent = vec![1];
    visit.model.reply = Box::new(|n| if n == 3 { used_up() } else { accepted(n) });
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert!(text(&shown).contains("allowance used up"));
    let mut visit = Visit::alone();
    visit.model.window = 2;
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert!(visit.events().contains(&"again 2/6".to_owned()));
    let recorded = recorded(&bench);
    assert_eq!(
        (recorded.len(), recorded.iter().filter(|row| row.1).count()),
        (8, 7)
    );
}

#[test]
fn a_record_that_appears_during_the_question_is_compared_too() {
    let Some(bench) = Bench::new() else { return };
    step(&bench, How::First, Visit::saying(true));
    let aside = bench.desk.lab.case.dir.0.join("aside");
    fs::create_dir(&aside).unwrap();
    for name in [LEDGER, RUNS] {
        fs::rename(bench.state().join(name), aside.join(name)).unwrap();
    }
    let (from, to) = (aside.join(LEDGER), bench.state().join(LEDGER));
    let mut visit = Visit::doing(move || {
        fs::rename(&from, &to).unwrap();
        true
    });
    let stop = bench.go(How::First, &mut visit).err();
    assert!(matches!(stop, Some(Stop::OldRun)), "{stop:?}");
    assert_eq!((visit.model.connected, visit.model.calls), (0, 0));
    assert!(missing(&bench.dir()));
}

#[test]
fn every_plan_is_compared_only_with_its_own_calls() {
    let Some(mut bench) = Bench::new() else {
        return;
    };
    step(&bench, How::First, Visit::saying(true));
    let first = bench.dir();
    let id = bench.desk.lock(&mut |_| true).unwrap();
    let other = id["plan_".len()..].to_owned().try_into().unwrap();
    let id = std::mem::replace(&mut bench.id, other);
    // The run of the first plan is gone. The second one does not miss it.
    let aside = bench.desk.lab.case.dir.0.join("aside");
    fs::rename(first, aside).unwrap();
    step(&bench, How::First, Visit::saying(true));
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    bench.id = id;
    let old = |stop: &Stop| matches!(stop, Stop::OldRun);
    stops(&bench, How::First, old, "the folder in runs");
}
