//! Attempts that reached a limit of their sandbox or of their plan, and an edit
//! that reached one of the verifier. The report has to say so next to the results.
use super::{
    report::{copy, keep_plan, read},
    *,
};
use std::sync::{OnceLock, atomic::AtomicUsize};

#[test]
fn a_report_names_every_limit_that_was_reached() {
    const GREEDY: &str = "// needs many threads\n";
    // The places of an edit, of an agent that only asks and of one that asks for
    // another model.
    let special = Arc::new(OnceLock::<[usize; 3]>::new());
    let (begun, at) = (AtomicUsize::new(0), special.clone());
    let bench = Bench::with(move |worker, _| {
        let place = Some(begun.fetch_add(1, Ordering::Relaxed));
        let [greedy, asking, other] = at.get().unwrap().map(Some);
        if place == asking {
            assert!(!(1..1000).all(|n| worker.ask(n, &body()).is_some()));
        } else if place == other {
            let mut body = body();
            body["model"] = json!("example/Other-2");
            assert!(worker.ask(1, &body).is_none());
        } else if worker.ask(1, &body()).is_some() {
            let more = place == greedy;
            let text = format!("{SOLVED}{}", if more { GREEDY } else { "" });
            worker.write("src/lib.rs", &text);
            worker.answer();
        }
    });
    let Some(bench) = bench else { return };
    let id = format!("plan_{}", &*bench.id);
    let plan = stages::plan(bench.state(), &id).unwrap();
    // Each plan has its own order.
    let places = |arm| {
        let schedule = plan.schedule().iter().enumerate();
        let own = schedule.filter(move |(_, row)| row.arm_id == arm);
        own.map(|(n, _)| n).collect::<Vec<_>>()
    };
    let [ordinary, current, bare] = ["ordinary", "current", "bare"].map(places);
    let mut counts = [(Some(0), Some(0)); 6];
    counts[ordinary[0]] = (Some(3), Some(0));
    counts[ordinary[1]] = (Some(0), Some(1));
    counts[current[0]] = (None, None);
    bench.agents.count_next(&counts);
    special.set([current[1], bare[0], bare[1]]).unwrap();
    bench.verifier.borrow_mut().greedy = Some(GREEDY);

    let shown = bench.go(How::First, &mut Visit::saying(true)).unwrap();
    assert_eq!((shown.halt, shown.code.is_some()), (None, true));

    let scratch = bench.desk.lab.case.dir.0.join("kept");
    let kept = std::env::var_os("MFB_SUBSCRIPTION_EXAMPLE").map(PathBuf::from);
    let root = kept.unwrap_or(scratch).join("limits");
    fs::create_dir_all(&root).unwrap();
    let report = read(&bench, None);
    // The scripts that calculate the report again keep all of this.
    report.export(&root.join("closed")).unwrap();
    let other = read(&bench, Some("bare"));
    other.export(&root.join("secondary")).unwrap();
    keep_plan(&plan, &root);
    copy(bench.state(), &root.join("state"));

    let text = report.text();
    let lines: Vec<_> = text.lines().collect();
    let end = lines
        .iter()
        .position(|line| line.starts_with("The difference (current minus ordinary)"));
    let why = "A command can have failed because of this limit, and not because of its work.";
    let expected = [
        "Agents wanted more than the 40 calls to the model that the plan allows: ordinary at 0 of 2 places, current at 0 of 2 places, bare at 1 of 2 places. That ended their work.".into(),
        format!("Agents reached their limit of 1024 processes and threads: ordinary at 1 of 2 places, current at 0 of 2 places, bare at 0 of 2 places. {why}"),
        format!("Agents reached their limit of 2048 MiB of memory: ordinary at 1 of 2 places, current at 0 of 2 places, bare at 0 of 2 places. {why}"),
        "Edits needed more than the 1000 processes and threads that the verifier allows: ordinary at 0 of 2 places, current at 1 of 2 places, bare at 0 of 2 places. What is missing because of that counts like any other missing answer.".into(),
        "The arms did not reach these limits equally often, so a difference between them can come from that.".into(),
        "Nobody could read whether the agent reached a limit: ordinary at 0 of 2 places, current at 1 of 2 places, bare at 0 of 2 places.".into(),
    ];
    assert_eq!(lines[end.unwrap() - 6..end.unwrap()], expected, "{text}");
    for line in [
        "  The agent wanted more than the 40 calls to the model that the plan allows. That ended its work.",
        "  The kernel refused the agent a process or thread 3 times, because it had reached its limit.",
        "  The memory of the agent was used up, and the kernel stopped one of its processes 1 time.",
        "  The edit needed more than the 1000 processes and threads that the verifier allows. What is missing because of that counts like any other missing answer.",
        "  Nobody could read whether the agent reached its limit on processes and memory.",
    ] {
        assert_eq!(text.matches(line).count(), 1, "{line}\n{text}");
    }
    let html = report.html();
    for line in &expected {
        assert!(html.contains(&format!("<p>{line}</p>")), "{html}");
    }
    // Only the limit on calls ends an attempt. Another one was refused as well.
    let rows = json!(other)["places"].clone();
    let rows = rows.as_array().unwrap().iter();
    let ends = rows.flat_map(|p| p["attempts"].as_array().unwrap());
    let mut ends: Vec<_> = ends
        .map(|a| (a["end"].as_str().unwrap(), a["limits"]["calls"].as_u64()))
        .collect();
    ends.sort_unstable();
    let collected = ("collected", None);
    let expected = [
        collected,
        collected,
        ("refused", None),
        ("refused", Some(40)),
    ];
    assert_eq!(ends, expected);
}
