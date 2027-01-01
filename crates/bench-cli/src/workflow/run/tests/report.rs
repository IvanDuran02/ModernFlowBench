//! The report of a run whose third place needed a second attempt.
use super::*;
use crate::report::Report;

/// Two calls for each task, so that a limit can end an attempt that has
/// already used tokens.
pub(super) fn twice(worker: &mut Worker<'_>, _: &str) {
    if worker.ask(1, &body()).is_none() {
        return;
    }
    worker.write("src/lib.rs", SOLVED);
    // As if the window of the model was full.
    let mut summary = body();
    let ask = "You MUST summarize the conversation above into a structured summary.";
    let ask = json!({"role":"user","content":ask});
    summary["messages"].as_array_mut().unwrap().push(ask);
    if worker.ask(2, &summary).is_some() {
        worker.answer();
    }
}

pub(super) fn counted(n: usize, model: &str) -> (Simulated, String) {
    let (demand, text) = accepted(n);
    let mut reply: Value = serde_json::from_str(&text).unwrap();
    reply["model"] = json!(model);
    reply["usage"] = json!({"prompt_tokens":100 * n,"completion_tokens":10,
        "prompt_tokens_details":{"cached_tokens":n},
        "completion_tokens_details":{"reasoning_tokens":3}});
    (demand, reply.to_string())
}

/// Read it as `bench report` does.
pub(super) fn read(bench: &Bench, arm: Option<&str>) -> Report {
    let id = format!("plan_{}", &*bench.id);
    let (plan, launch) = stages::launch(bench.state(), &id).unwrap();
    let grades = Grades::open_existing(&bench.dir(), &plan).unwrap();
    let grades = grades.unwrap();
    // Without the names behind it nobody could read such a report.
    let unnamed = Report::read(&grades, None, arm).err();
    assert_eq!(unnamed, Some(trial::Error::Version));
    Report::read_subscription(&grades, &launch.agent, None, arm).unwrap()
}

/// The plan and its settings, which only its digest leads to.
pub(super) fn keep_plan(plan: &Locked, root: &Path) {
    let objects = plan.objects();
    let record = objects.get(plan.draft().digest()).unwrap();
    fs::write(root.join("plan.json"), record).unwrap();
    let record: Value = serde_json::from_slice(record).unwrap();
    let policy = objects.get(record["policy_digest"].as_str().unwrap());
    fs::write(root.join("policy.json"), policy.unwrap()).unwrap();
}

pub(super) fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let to = to.join(entry.file_name());
        if kind.is_dir() {
            copy(&entry.path(), &to);
        } else if kind.is_file() {
            fs::copy(entry.path(), to).unwrap();
        }
    }
    fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
}

/// The window of the model is missing there. Such a run keeps its report, and
/// only the version that started it can go on.
#[test]
fn a_run_of_an_earlier_version_can_be_read_but_not_resumed() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| if n == 2 { used_up() } else { accepted(n) });
    bench.go(How::First, &mut visit).unwrap();
    let mut report = json!(read(&bench, None));
    assert_eq!(report["agent"]["context_tokens"], 200_000);

    let name = format!("stage_launch_{}.json", &*bench.id);
    let path = bench.state().join(name);
    let mut entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let agent = entry["record"]["agent"].as_object_mut().unwrap();
    assert!(agent.remove("context_tokens").is_some());
    entry["digest"] = json!(digest(&entry["record"]));
    fs::write(&path, entry.to_string()).unwrap();
    report["agent"]["context_tokens"] = Value::Null;
    assert_eq!(json!(read(&bench, None)), report);
    let mut visit = Visit::alone();
    visit.model.window = 2;
    let stopped = bench.go(How::Again, &mut visit).err();
    assert!(matches!(stopped, Some(Stop::Version)), "{stopped:?}");
    assert_eq!((visit.model.calls, visit.model.connected), (0, 0));
}

#[test]
fn a_report_counts_both_attempts_and_names_both_models() {
    let Some(bench) = Bench::with(twice) else {
        return;
    };
    let id = format!("plan_{}", &*bench.id);
    let plan = stages::plan(bench.state(), &id).unwrap();
    // Each plan has its own order, but the next place has the same arm.
    let arm = plan.schedule()[2].arm_id.clone();
    // The scripts that calculate the report again keep all of this.
    let scratch = bench.desk.lab.case.dir.0.join("kept");
    let kept = std::env::var_os("MFB_SUBSCRIPTION_EXAMPLE").map(PathBuf::from);
    let root = kept.unwrap_or(scratch);
    fs::create_dir_all(&root).unwrap();
    let export = |name: &str, arm| {
        let report = read(&bench, arm);
        report.export(&root.join(name)).unwrap();
        let json = fs::read(root.join(name).join("report.json")).unwrap();
        let json: Value = serde_json::from_slice(&json).unwrap();
        (report.text(), json)
    };

    let mut visit = Visit::saying(true);
    visit.model.reply = Box::new(|n| match n {
        6 => used_up(),
        // One arm gets a release that no other has.
        1 => counted(n, "Model-1.5-20261101"),
        _ => counted(n, "Model-1.5-20261102"),
    });
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert!(text(&shown).contains("allowance used up"));
    copy(&bench.dir(), &root.join("stopped"));
    let (text, open) = export("open", None);
    assert_eq!(open["format"], "private-report-2");
    assert_eq!(open["evaluation_exit_code"], 3);
    for line in [
        "Open run. The original evaluation is incomplete (exit 3).",
        "Every request asks for the model example/Model-1.5, effort high. The agent is opencode, version unknown.",
        "Provider Example Provider, account personal, as you named them. Nobody has checked the account.",
        "The model can hold 200000 tokens. Close to that OpenCode asks for a summary of the conversation and goes on with it.",
        "If an attempt has to wait for the provider, it gets up to 10 min back. A timeout after a longer wait is excused, so it has no verdict.",
        "There is no sign that the system of this computer changed before the last attempt ended. A file that was rewritten in place leaves none, and nobody looks after that attempt.",
        "  Trial ended interrupted. The allowance was used up.",
        "The allowance is in the provider's own units.",
        "  Calls to the model   1 accepted, 1 refused   model in the answers Model-1.5-20261102 (1 call)",
        "  Allowance used   300 units",
        "  Used   tokens in 500, cached 5, out 10, reasoning 3",
    ] {
        assert!(text.lines().any(|found| found == line), "{line}\n{text}");
    }

    let mut visit = Visit::alone();
    visit.model.window = 2;
    // The same request is sent again.
    visit.model.breaks = vec![4];
    visit.model.reply = Box::new(|n| match n {
        // Neither a name nor a number.
        5 => accepted(n),
        _ => counted(n, "Model-1.5-20261103"),
    });
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    export("closed", None);
    export("secondary", Some("bare"));
    let (text, closed) = export("limited", Some(&*arm).filter(|arm| *arm != "ordinary"));
    let find = |rows: &Value, key: &str, value: &Value| {
        let mut rows = rows.as_array().unwrap().iter();
        rows.find(|row| row[key] == *value).unwrap().clone()
    };
    let place = find(&closed["places"], "position", &json!(3));
    let [first, second] = [0, 1].map(|n| &place["attempts"][n]["provider"]);
    assert_eq!(first["limit"], "allowance");
    assert_eq!(second["limit"], Value::Null);
    assert_eq!(first["gap_ms"]["reason"], "not_applicable");
    assert!(second["gap_ms"]["value"].is_u64());
    let ms = |time: &Value| time["elapsed"]["ms"].as_u64().unwrap();
    assert_eq!(ms(&place), ms(first) + ms(second));
    assert_eq!(place["tokens"]["input_tokens"]["value"], 500 + 100 + 200);
    assert_eq!((&open["tasks"], &closed["tasks"]), (&json!(2), &json!(2)));
    assert_eq!(first["quota_units"]["value"], 300);
    assert_eq!(second["quota_units"]["value"], 600);
    // Without the one that the provider refused.
    assert_eq!(first["summary_calls"]["value"], 0);
    assert_eq!(second["summary_calls"]["value"], 1);
    // The reply that broke off did not say what it used.
    let places = closed["places"].as_array().unwrap().iter();
    let mut broken = places
        .map(|place| &place["attempts"][0]["provider"])
        .filter(|provider| provider["calls"]["broken"] == 1);
    assert_eq!(broken.next().unwrap()["quota_units"]["reason"], "partial");
    assert!(broken.next().is_none());
    let used = find(&closed["arms"], "name", &json!(arm));
    assert_eq!(used["provider"]["second_attempts"], 1);
    assert_eq!(used["provider"]["quota_units"]["reason"], "partial");
    let models =
        json!([{"name":"Model-1.5-20261102","calls":1},{"name":"Model-1.5-20261103","calls":3}]);
    assert_eq!(used["provider"]["models"], models);
    assert_eq!(used["provider"]["unnamed_calls"], 2);
    assert_eq!(used["provider"]["summary_calls"]["value"], 2);
    let calls = json!({"accepted":5,"refused":1,"unsent":0,"broken":1,"uncertain":0});
    assert_eq!(used["provider"]["calls"], calls);
    // The pause before the second request.
    let waited = used["provider"]["waiting_ms"]["value"].as_u64().unwrap();
    assert!((1000..60_000).contains(&waited), "{waited}");
    let models = "Model-1.5-20261102 (1 call), Model-1.5-20261103 (3 calls), no name (2 calls)";
    let models = format!("{arm}   model in the answers {models}");
    let lost = "time lost to limits, missing connections and broken replies";
    let partial = format!(
        "{arm}   tokens in at least 1100, cached at least 11, out at least 40, reasoning at least 12 (2 of 6 calls unknown)   allowance used at least 1500 units (1 of 6 calls unknown)   calls for a summary 2   {lost} "
    );
    let found = |line: &&str| line.starts_with(&partial) && line.ends_with("   1 second attempt");
    assert_eq!(text.lines().filter(found).count(), 1, "{text}");
    assert!(text.contains("is only the known part and not a total"));
    for line in [
        &*models,
        "  Calls to the model   2 accepted, 1 with a reply that broke off   model in the answers Model-1.5-20261103 (1 call), no name (2 calls)",
        "  Attempt 1 of 2 ended interrupted. The allowance was used up. The next attempt decides the result.",
        "  Attempt 2 of 2 ended collected.",
        "  Calls for a summary of the conversation   1",
        "  Both attempts   tokens in 800, cached 8, out 30, reasoning 9",
    ] {
        assert!(text.lines().any(|found| found == line), "{line}\n{text}");
    }
    // The arms that are not compared are there as well.
    let count = |end: &str| text.lines().filter(|line| line.ends_with(end)).count();
    let models = "Model-1.5-20261102 (2 calls), Model-1.5-20261103 (2 calls)";
    assert_eq!(
        count(&format!("model in the answers {models}")),
        1,
        "{text}"
    );
    let models =
        "Model-1.5-20261101 (1 call), Model-1.5-20261102 (1 call), Model-1.5-20261103 (2 calls)";
    assert_eq!(
        count(&format!("model in the answers {models}")),
        1,
        "{text}"
    );
    assert_eq!(
        count("A difference between the arms can come from that."),
        1
    );
    let tokens = "tokens in 2000, cached 20, out 40, reasoning 12";
    let rest = format!(
        "allowance used 1200 units   calls for a summary 2   {lost} 0 ms   0 second attempts"
    );
    assert_eq!(count(&format!("{tokens}   {rest}")), 2, "{text}");
    assert!(!text.contains("Synthetic run"));

    keep_plan(&plan, &root);
    copy(bench.state(), &root.join("state"));
}

/// Things that the other examples do not have: a pause, calls that never left,
/// a lost reply, another model in the arm that is not compared, a hostile name
/// and a system that changed twice.
#[test]
fn a_report_shows_what_went_wrong_on_the_way() {
    let Some(bench) = Bench::with(twice) else {
        return;
    };
    let id = format!("plan_{}", &*bench.id);
    let plan = stages::plan(bench.state(), &id).unwrap();
    let arms: Vec<_> = plan.schedule().iter().map(|place| &*place.arm_id).collect();
    let troubled = arms.iter().position(|arm| *arm == "ordinary").unwrap();
    let last = arms.iter().rposition(|arm| *arm == "bare").unwrap();
    assert!(troubled < 3 && last >= 3);

    // Each place before it makes two calls.
    let first = 2 * troubled + 1;
    const HOSTILE: &str = "</li><script>alert(1)</script>/Model-1.5";
    let mut visit = Visit::saying(true);
    visit.model.unsent = vec![first, first + 1];
    visit.stall = Duration::from_millis(1200);
    let agents = bench.agents.clone();
    agents.change("6.98.0-ann");
    visit.model.reply = Box::new(move |n| match n.checked_sub(first) {
        Some(2) => {
            agents.change("6.99.0-ann");
            let retry_at_boot_ms = Some(boot_ms() + 100);
            let limit = Declined::Rate { retry_at_boot_ms };
            (Simulated::Refused(limit), String::new())
        }
        Some(3) => counted(n, HOSTILE),
        Some(4) => (Simulated::Lost { units: 1 }, String::new()),
        _ => counted(n, "Model-1.5"),
    });
    // One lost answer does not stop the command, but somebody does.
    bench.stop_after_grade(troubled + 1, &visit);
    let shown = bench.go(How::First, &mut visit).unwrap();
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!(places(shown.progress).0, troubled + 1);
    // One answer and a lost one. The others never left or were refused.
    let calls = visit.log.iter().rev().find_map(|step| match step {
        Event::Ended { calls, .. } => *calls,
        _ => None,
    });
    assert_eq!(calls, Some(2));

    // An update, and then another model in the last place of `bare`.
    bench.agents.change("7.0.0-ann");
    let other = 2 * (last - troubled - 1) + 1;
    let mut visit = Visit::alone();
    let name = move |n| match n == other {
        true => other::LITE,
        false => "Model-1.5",
    };
    visit.model.reply = Box::new(move |n| counted(n, name(n)));
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!(places(shown.progress).0, last + 1);

    let scratch = bench.desk.lab.case.dir.0.join("kept");
    let kept = std::env::var_os("MFB_SUBSCRIPTION_EXAMPLE").map(PathBuf::from);
    let root = kept.unwrap_or(scratch).join("trouble");
    fs::create_dir_all(&root).unwrap();
    // It closes only if `bare` has the last place.
    let report = read(&bench, None);
    let state = if shown.code.is_some() {
        "closed"
    } else {
        "open"
    };
    report.export(&root.join(state)).unwrap();
    let json = json!(report);
    let (text, html) = (report.text(), report.html());
    for (arm, lost) in [("ordinary", 1), ("current", 0), ("bare", 0)] {
        let end = format!("lost without an answer {lost}");
        let shown = |line: &str| line.trim().starts_with(arm) && line.ends_with(&end);
        assert_eq!(text.lines().filter(|line| shown(line)).count(), 1, "{text}");
    }

    let changes = json!([
        {"position":troubled + 1,"during_attempt":true},
        {"position":troubled + 2,"during_attempt":false},
    ]);
    assert_eq!(json["system_changes"], changes);
    assert_eq!(json["system_changes_reason"], Value::Null);
    let line = format!(
        "The system of this computer may have changed during this run, first noticed after the start of an attempt at place {} of 6. 2 signs in total",
        troubled + 1
    );
    for shown in [&text, &html] {
        assert_eq!(shown.matches(&line).count(), 1, "{shown}");
        let other = "At 1 place the answers name another model than the one that was asked for.";
        assert_eq!(shown.matches(other).count(), 1, "{shown}");
    }
    for output in [&text, &html, &json.to_string(), &report.junit()] {
        assert!(!output.contains("-ann"), "{output}");
    }
    assert!(!html.contains("<script"), "{html}");
    let name = "&lt;/li&gt;&lt;script&gt;alert(1)&lt;/script&gt;/Model-1.5 (1 call)";
    assert_eq!(html.matches(name).count(), 2, "{html}");

    let mut rows = json["places"].as_array().unwrap().iter();
    let place = rows.find(|row| row["position"] == troubled + 1).unwrap();
    let provider = &place["attempts"][0]["provider"];
    let calls = json!({"accepted":1,"refused":1,"unsent":2,"broken":0,"uncertain":1});
    assert_eq!(provider["calls"], calls);
    let ms = |value: &Value| value.as_u64().unwrap();
    for time in [&place["elapsed"], &provider["elapsed"]] {
        assert!(ms(&time["paused_ms"]) >= 1000, "{time}");
        assert!(ms(&time["paused_ms"]) < ms(&time["ms"]), "{time}");
    }
    let waited = ms(&provider["waiting_ms"]["value"]);
    // Twice a second without a connection, and the limit.
    assert!((2000..60_000).contains(&waited), "{waited}");
    let arm = &json["arms"][0];
    assert_eq!(arm["provider"]["waiting_ms"]["value"], waited);
    assert_eq!(arm["provider"]["calls"]["unsent"], 2);
    assert_eq!(arm["provider"]["calls"]["uncertain"], 1);

    keep_plan(&plan, &root);
    copy(bench.state(), &root.join("state"));
}
