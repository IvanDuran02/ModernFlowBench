//! A project with registry packages, from its first question to its report.
use super::*;
use modernflowbench_core::suite::fixture::archives;

#[test]
fn a_locked_plan_never_reads_a_private_copy_again() {
    let Some(bench) = Desk::needing(&archives()).and_then(|desk| Bench::at(desk, solve)) else {
        return;
    };
    // Nothing brought this folder back since the suite was tried.
    let copies = bench.desk.lab.copies();
    assert!(!copies.exists());
    let mut visit = Visit::saying(true);
    bench.stop_before_grade(3, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (3, 2));
    let entry = "\nPackages   The 2 registry packages of the prepared project, read-only.\n           An agent has no network, so it cannot add others.\n";
    assert!(visit.asked[0].contains(entry), "{}", visit.asked[0]);
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    let report = report::read(&bench, None);
    assert_eq!(report.evaluation_exit_code(), 0);
    assert!(!copies.exists());
    // Somebody may pass a report on, so it never names a package.
    let folder = bench.desk.lab.case.dir.0.join("report");
    report.export(&folder).unwrap();
    let files: Vec<_> = fs::read_dir(folder).unwrap().collect();
    assert!(files.len() > 2);
    for file in files {
        let text = fs::read_to_string(file.unwrap().path()).unwrap();
        for name in ["rate-1", "zone-0", "registry"] {
            assert!(!text.contains(name), "{text}");
        }
    }
}

#[test]
fn unpacked_packages_need_room_on_their_own_disk() {
    let Some(bench) = Desk::needing(&archives()).and_then(|desk| Bench::at(desk, solve)) else {
        return;
    };
    // Little room now would only make the person wait after the yes.
    bench.elsewhere.replace(vec![0]);
    let mut visit = Visit::saying(true);
    let refused = bench.go(How::First, &mut visit).err();
    let Some(Stop::Suite(suite::Stop::Room(Some(_)))) = refused else {
        panic!("{refused:?}");
    };
    assert!(visit.asked.is_empty() && missing(&bench.dir()));

    // Later the run waits for it and says so once: before it opens the run
    // again, and with a free place before the next launch.
    bench.stop_before_grade(3, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(places(shown.progress), (3, 2));
    bench.elsewhere.replace(vec![MUCH, 0, 0, MUCH, MUCH, 0]);
    bench.pace.set(OLD_MS);
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    // After an hour the verifier has to agree with the examples again.
    let expected = [
        "ScratchBytes",
        "controls",
        "checked",
        "graded 3",
        "ScratchBytes",
        "controls",
        "checked",
        "launch 4/6",
    ];
    assert_eq!(visit.events()[..8], expected);
}

#[test]
fn memory_that_runs_out_during_another_wait_delays_the_launch() {
    // Two looks at the start, one before the run opens and one before the
    // sign-in. Then there is exactly one for each launch, so nothing can wait
    // between the last look at everything and the agent.
    for place in [1, 2] {
        let Some(bench) = Desk::needing(&archives()).and_then(|desk| Bench::at(desk, solve)) else {
            return;
        };
        let bench = std::rc::Rc::new(bench);
        bench
            .elsewhere
            .replace([vec![MUCH; 3 + place], vec![0]].concat());
        let inside = bench.clone();
        let full = move || inside.room(&[LITTLE]);
        bench.waited.replace(Some(Box::new(full)));
        let mut visit = Visit::saying(true);
        let shown = bench.go(How::First, &mut visit).unwrap();
        assert_eq!((shown.halt, shown.code), (None, Some(0)));
        let events = visit.events();
        let first = events.iter().position(|event| event == "ScratchBytes");
        let launch = format!("launch {place}/6");
        let expected = ["ScratchBytes", "RamBytes", &launch];
        assert_eq!(events[first.unwrap()..][..3], expected);
    }
}

#[test]
fn a_launch_claims_the_space_of_the_packages_as_well() {
    for (archives, more) in [
        (archives(), true),
        (std::collections::BTreeMap::new(), false),
    ] {
        let Some(bench) = Desk::needing(&archives).and_then(|desk| Bench::at(desk, solve)) else {
            return;
        };
        let job = Job::read(&bench, bench.state(), &bench.id).unwrap();
        let agent = trial::demand(&job.agent.limits()).unwrap();
        let both = job.trial().unwrap();
        assert_eq!(both.scratch_bytes > agent.scratch_bytes, more);
        assert_eq!(both.files > agent.files, more);
    }
}

#[test]
fn a_plan_names_the_packages_of_its_agents() {
    let Some(desk) = Desk::needing(&archives()) else {
        return;
    };
    let mut seen = String::new();
    let locked = desk.lock(&mut |screen| {
        seen = screen.to_owned();
        true
    });
    assert!(locked.is_ok());
    let entry = "\nPackages   The 2 registry packages of the prepared project, read-only.\n           An agent has no network, so it cannot add others.\n";
    assert!(seen.contains(entry), "{seen}");
}
