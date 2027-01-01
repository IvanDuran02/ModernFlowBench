//! A whole run through the connection to OpenCode Go. Only curl is a script.
use super::{
    other::LITE,
    report::{read, twice},
    *,
};
use crate::remote::tests::{
    connection::{Go, filled, offline, page, paid, status, told},
    planted,
};

/// A plan for the address of OpenCode Go.
fn bench() -> Option<Bench> {
    working(solve)
}

fn working(work: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static) -> Option<Bench> {
    planned(900, work)
}

/// Each attempt has this much time.
fn planned(
    seconds: u64,
    work: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static,
) -> Option<Bench> {
    Bench::at(desk(seconds)?, work)
}

/// Everything for a plan that leads to the address of OpenCode Go.
pub(super) fn desk(seconds: u64) -> Option<Desk> {
    let mut desk = Desk::new()?;
    desk.selection.timeout_seconds = seconds;
    let file = &desk.selection.agent;
    let mut agent: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    agent["subscription"]["destination"] = json!("https://opencode.ai/inference/go");
    fs::write(file, agent.to_string()).unwrap();
    Some(desk)
}

fn visit(bench: &Bench, go: &Go, how: How) -> (Shown, Visit) {
    typing(bench, go, how, &planted())
}

fn typing(bench: &Bench, go: &Go, how: How, typed: &str) -> (Shown, Visit) {
    let mut visit = Visit::saying(true);
    visit.cancel = go.stop.clone();
    let mut connection = go.connection(Some(typed));
    let shown = bench
        .through(Some(&mut connection), how, &mut visit)
        .unwrap();
    (shown, visit)
}

/// What the connection says after a call that ended like this.
fn stuck(why: &str) -> Option<Halt> {
    Some(Halt::Stuck(format!("The last call to OpenCode Go: {why}.")))
}

fn chats(go: &Go) -> usize {
    go.sent().iter().filter(|kind| *kind == "chat").count()
}

fn kept(bench: &Bench) -> String {
    fs::read_to_string(bench.dir().join(SEEN)).unwrap()
}

/// Every file below this folder that contains the text.
fn found(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        if kind.is_dir() {
            found.extend(self::found(&path, text));
        } else if kind.is_file() {
            let bytes = fs::read(&path).unwrap();
            let mut parts = bytes.windows(text.len());
            found.extend(parts.any(|part| part == text.as_bytes()).then_some(path));
        }
    }
    found
}

#[test]
fn one_key_and_a_look_around_each_launch_carry_a_whole_run() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    let (shown, visit) = visit(&bench, &go, How::First);
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(places(shown.progress), (6, 6));
    assert_eq!((visit.asked.len(), go.asked.get()), (1, 1));
    assert!(visit.asked[0].contains("asks for your API key"));
    // At the start and right after the yes.
    let unknown = |name| format!("The {name} limit of OpenCode Go: not known how much is used.");
    let unknown = ["5-hour", "weekly", "monthly"].map(unknown).join("\n");
    let events = visit.events();
    assert_eq!(events[..4], ["key", "key", &unknown, "controls"]);
    // Nobody has to know how much is used.
    assert_eq!(events.iter().filter(|line| **line == unknown).count(), 8);
    let mut expected = vec!["usage"];
    expected.extend(["usage", "chat"].repeat(6));
    expected.push("usage");
    assert_eq!(go.sent(), expected);
    let lines: String = (1..=6)
        .map(|place| format!("{place} Calls: 1 answered\n"))
        .collect();
    assert_eq!(kept(&bench), lines);
    assert_eq!(found(bench.state(), &planted()), Vec::<PathBuf>::new());
}

/// A person can see what each run has used.
#[test]
fn the_used_part_of_the_allowance_is_shown_before_each_launch_and_at_the_end() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    // The sign-in, two launches and then a limit, which ends the command.
    let over = page(["ok", "rate-limited", "ok"]);
    let looks = [3, 4, 6].map(|used| filled([json!(used), json!(50), json!(70)]));
    go.usage(
        &[
            &looks[..],
            &[over, filled([json!(0), json!(100), json!(71)])],
        ]
        .concat(),
    );
    let (shown, visit) = visit(&bench, &go, How::First);
    assert!(text(&shown).contains("used up"));
    let lines = |used: [u64; 3]| {
        let [hours, week, month] = used;
        format!(
            "The 5-hour limit of OpenCode Go: {hours} % used.\n\
             The weekly limit of OpenCode Go: {week} % used.\n\
             The monthly limit of OpenCode Go: {month} % used."
        )
    };
    let [first, second] = [turn(1), turn(2)];
    let mut expected = vec!["key".to_owned(), "key".into(), lines([3, 50, 70])];
    expected.extend(["controls".into(), "checked".into(), lines([4, 50, 70])]);
    expected.extend(first);
    expected.push(lines([6, 50, 70]));
    expected.extend(second);
    expected.push(lines([0, 100, 71]));
    assert_eq!(visit.events(), expected);
}

#[test]
fn a_call_that_something_else_paid_ends_the_account() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    go.chat(&[paid("go"), paid("balance")]);
    let (shown, visit) = visit(&bench, &go, How::First);
    assert_eq!((shown.halt, shown.code), (Some(Halt::Paid), None));
    assert_eq!((places(shown.progress), chats(&go)), ((2, 2), 2));
    assert!(visit.events().contains(&"paid".to_owned()));
    let why = "paid by something other than the subscription (usage.opencode.billing_source)";
    assert_eq!(
        kept(&bench),
        format!("1 Calls: 1 answered\n2 Calls: 1 {why}\n")
    );

    // Nobody has to type a key to hear the same.
    for how in [How::First, How::Again] {
        let (shown, visit) = self::visit(&bench, &go, how);
        assert_eq!((shown.halt, shown.code), (Some(Halt::Paid), None));
        assert!(visit.asked.is_empty() && visit.log.is_empty());
        assert_eq!((go.asked.get(), go.sent().len()), (1, 0));
    }

    // Another plan for the same account hears it before its first agent.
    let Some(other) = self::bench() else { return };
    let (shown, _) = self::visit(&other, &go, How::First);
    assert!(text(&shown).contains("paid outside the subscription"));
    assert_eq!((places(shown.progress), chats(&go)), ((0, 0), 0));
}

/// Otherwise an attempt could stay without a grade for ever.
#[test]
fn a_grade_does_not_wait_for_an_account_that_has_ended() {
    let Some(other) = bench() else { return };
    let go = Go::new();
    let mut visit = Visit::saying(true);
    other.stop_before_grade(1, &visit);
    let mut connection = go.connection(Some(&planted()));
    let shown = other.through(Some(&mut connection), How::First, &mut visit);
    assert_eq!(places(shown.unwrap().progress), (1, 0));

    // Another plan for the same account. Its command ends in the attempt that
    // something else has paid.
    let Some(bench) = bench() else { return };
    go.chat(&[paid("balance")]);
    let agents = bench.agents.clone();
    let crash = move |n| {
        // The second look belongs to the launch.
        if n == 2 {
            agents.crash_next("stopped");
        }
    };
    bench.opened.replace(Some(Box::new(crash)));
    let (shown, _) = self::visit(&bench, &go, How::First);
    assert_eq!((places(shown.progress), go.asked.get()), ((1, 0), 2));
    bench.opened.replace(None);
    go.sent();
    let (shown, visit) = self::visit(&bench, &go, How::Again);
    assert_eq!(
        (shown.halt, places(shown.progress)),
        (Some(Halt::Paid), (1, 1))
    );
    // Before it opens the run, the command can't know that it needs no key.
    assert_eq!(visit.events(), ["key", "controls", "checked", "graded 1"]);
    assert_eq!((go.asked.get(), go.sent().len()), (2, 0));

    let (shown, visit) = self::visit(&other, &go, How::Again);
    assert!(text(&shown).contains("paid outside the subscription"));
    assert_eq!(places(shown.progress), (1, 1));
    assert_eq!(visit.events(), ["key", "controls", "checked", "graded 1"]);
}

/// A paid answer that names another model.
fn another() -> Value {
    let mut other = paid("go");
    let answer = other["answer"].as_str().unwrap();
    let named = format!("{{\"model\":\"{LITE}\",\"choices\"");
    other["answer"] = json!(answer.replacen("{\"choices\"", &named, 1));
    other
}

/// The agent has never got these answers. They end the run or the account, but
/// they say nothing about its work.
#[test]
fn an_agent_that_was_done_early_keeps_its_work_whatever_the_reply_says() {
    for (reply, paid) in [(another(), false), (paid("balance"), true)] {
        let Some(bench) = working(lost::hasty) else {
            return;
        };
        let go = Go::new();
        go.chat(&[reply]);
        let (shown, visit) = visit(&bench, &go, How::First);
        let halt = match paid {
            true => Halt::Paid,
            false => Halt::Model {
                asked: "example/Model-1.5".into(),
                named: [LITE.to_owned()].into(),
                paid,
            },
        };
        assert_eq!((shown.halt, places(shown.progress)), (Some(halt), (1, 1)));
        assert_eq!(chats(&go), 1);
        assert_eq!(visit.events().contains(&"paid".to_owned()), paid);
        let text = read(&bench, None).text();
        assert!(text.contains("Trial ended collected."), "{text}");
        let verdicts = text.lines().filter(|line| line.contains("verified"));
        assert!(verdicts.count() > 0, "{text}");
    }
}

/// The first answer of the attempt names another model, and the second one was
/// paid from the balance.
#[test]
fn another_model_does_not_hide_a_call_that_something_else_paid() {
    let Some(bench) = working(twice) else { return };
    let go = Go::new();
    go.chat(&[another(), paid("balance")]);
    let over = Some(Halt::Model {
        asked: "example/Model-1.5".into(),
        named: [LITE.to_owned()].into(),
        paid: true,
    });
    let (shown, visit) = visit(&bench, &go, How::First);
    assert_eq!((shown.halt, chats(&go)), (over.clone(), 2));
    assert!(visit.events().contains(&"paid".to_owned()));
    let (shown, _) = self::visit(&bench, &go, How::Again);
    assert_eq!((shown.halt, places(shown.progress)), (over, (1, 1)));
    assert_eq!((go.asked.get(), go.sent().len()), (1, 0));
}

#[test]
fn a_reply_without_a_bill_stops_and_names_the_field() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    go.chat(&[told(&json!({"prompt_tokens":1,"cost":0}))]);
    let (shown, _) = visit(&bench, &go, How::First);
    let why = "reply did not say clearly who paid (usage.opencode.billing_source)";
    assert_eq!((shown.halt, chats(&go)), (stuck(why), 1));
    assert_eq!(kept(&bench), format!("1 Calls: 1 {why}\n"));

    // The next command does not know it and uses up another place.
    let (shown, _) = visit(&bench, &go, How::Again);
    assert_eq!((shown.halt, chats(&go)), (stuck(why), 1));
    assert_eq!(places(shown.progress), (2, 2));
}

/// As for a conversation that no longer fits. Nobody knows whether that was
/// paid, so the run stops, and for no arm this is a result.
#[test]
fn a_request_that_go_rejects_stops_every_arm_alike() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    let error = json!({"type":"error","error":{"type":"invalid_request_error"}});
    let why = "refused, because the provider does not accept the request (status 400, invalid_request_error)";
    // Each plan has its own order. Five of six places have every arm.
    for place in 1..=5 {
        go.chat(&[status(400, &error)]);
        let how = if place == 1 { How::First } else { How::Again };
        let (shown, _) = visit(&bench, &go, how);
        assert_eq!((shown.halt, chats(&go)), (stuck(why), 1));
        assert_eq!(places(shown.progress), (place, place));
    }
    let mut arms = BTreeSet::new();
    for compared in ["bare", "current"] {
        let report = json!(read(&bench, Some(compared)));
        let rows = report["places"].as_array().unwrap().iter();
        for row in rows.filter(|row| row["attempts"] != json!([])) {
            arms.insert(row["arm"].to_string());
            assert_eq!(row["status"], "invalid", "{row}");
            assert_eq!(row["reason"], "uncertain");
            assert_eq!(row["attempts"][0]["end"], "unsettled");
        }
    }
    assert_eq!(arms.len(), 3);
}

#[test]
fn a_used_up_allowance_of_go_costs_no_place() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    let limit = json!({"type":"error","error":{"type":"GoUsageLimitError"}});
    go.chat(&[paid("go"), status(429, &limit), paid("go")]);
    let (shown, _) = visit(&bench, &go, How::First);
    assert!(text(&shown).ends_with("Go on with bench resume."));
    assert_eq!((places(shown.progress), chats(&go)), ((2, 2), 2));

    let (shown, visit) = visit(&bench, &go, How::Again);
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert!(visit.events().contains(&"again 2/6".to_owned()));
    assert_eq!(chats(&go), 5);
}

/// The connection breaks in the middle of the first reply.
#[test]
fn a_broken_reply_of_go_is_asked_for_again_in_the_same_place() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    let mut broken = paid("go");
    broken["answer"] = json!("data: {\"choices\":[{\"delta\":{\"con");
    broken["exit"] = json!(56);
    go.chat(&[broken, paid("go")]);
    let (shown, _) = visit(&bench, &go, How::First);
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!((places(shown.progress), chats(&go)), ((6, 6), 7));
    let kept = kept(&bench);
    let first: Vec<_> = kept.lines().filter(|line| line.starts_with("1 ")).collect();
    assert_eq!(first.len(), 2, "{kept}");
    assert!(first.contains(&"1 Calls: 1 answered"), "{kept}");
    assert!(
        first.iter().any(|line| line.ends_with("(curl 56)")),
        "{kept}"
    );
}

/// It writes twice a second. Later the provider may only say that it is there.
fn too_slow(later: Option<&str>, window: &str) -> Option<(Bench, Go, Shown, Visit)> {
    let word = json!({"choices":[{"delta":{"content":"word "}}]});
    let word = format!("data: {word}\n\n");
    let bench = planned(4, solve)?;
    let go = Go::new();
    let mut pieces = vec![(0.5, &word[..]); 60];
    if let Some(later) = later {
        pieces[4..].fill((0.5, later));
    }
    go.chat(&[json!({ "pieces": pieces }), paid("go")]);
    // The sign-in and the first launch.
    let open = page(["ok"; 3]);
    go.usage(&[open.clone(), open, page(["ok", window, "ok"])]);
    // This leaves about four seconds for the end of a late reply.
    OPENING_MS.set(16_000);
    let (shown, visit) = visit(&bench, &go, How::First);
    Some((bench, go, shown, visit))
}

#[test]
fn a_model_of_go_that_is_still_writing_loses_its_place() {
    let Some((bench, go, shown, visit)) = too_slow(None, "ok") else {
        return;
    };
    assert_eq!((shown.halt, places(shown.progress)), (None, (6, 6)));
    assert!(!visit.events().contains(&"lost".to_owned()));
    let mut expected = vec!["usage"];
    expected.extend(["usage", "chat"].repeat(6));
    expected.push("usage");
    assert_eq!(go.sent(), expected);
    let why = "not complete in time, the model was still writing";
    assert!(kept(&bench).starts_with(&format!("1 Calls: 1 {why}\n2 Calls: 1 answered\n")));

    // It counts as a call, and nobody knows what it has used.
    let folder = bench.desk.lab.case.dir.0.join("report");
    // Each plan has its own order, and the file compares only two arms.
    let plan = stages::plan(bench.state(), &format!("plan_{}", &*bench.id)).unwrap();
    let arm = &*plan.schedule()[0].arm_id;
    let report = read(&bench, Some(arm).filter(|arm| *arm != "ordinary"));
    report.export(&folder).unwrap();
    let report = fs::read(folder.join("report.json")).unwrap();
    let report: Value = serde_json::from_slice(&report).unwrap();
    let rows = |name: &str| report[name].as_array().unwrap().iter();
    let slow = rows("places").find(|place| place["position"] == 1).unwrap();
    assert_eq!(slow["attempts"].as_array().unwrap().len(), 1);
    let call = &slow["attempts"][0]["provider"];
    assert_eq!(call["calls"]["uncertain"], 1);
    assert_eq!(call["quota_units"]["reason"], "missing");
    let arm = rows("arms").find(|arm| arm["provider"]["calls"]["uncertain"] == 1);
    assert_eq!(arm.unwrap()["provider"]["quota_units"]["reason"], "partial");
}

#[test]
fn a_model_of_go_that_only_seems_to_be_there_counts_as_a_lost_answer() {
    for later in [": keep-alive\n\n", ""] {
        let Some((bench, _, shown, visit)) = too_slow(Some(later), "ok") else {
            return;
        };
        assert_eq!((shown.halt, shown.code), (None, Some(3)), "{later:?}");
        let lost = visit.events().iter().filter(|line| *line == "lost").count();
        assert_eq!((places(shown.progress), lost), ((6, 6), 1));
        let why = "no complete reply until the wait was over";
        assert!(kept(&bench).starts_with(&format!("1 Calls: 1 {why}\n2 Calls: 1 answered\n")));
    }
}

/// Its reply never got as far as the bill, so only the usage page can say it.
#[test]
fn a_used_up_allowance_stops_the_run_after_a_model_that_was_too_slow() {
    let Some((_bench, go, shown, _)) = too_slow(None, "rate-limited") else {
        return;
    };
    assert!(text(&shown).contains("used up"), "{}", text(&shown));
    assert_eq!((places(shown.progress), chats(&go)), ((1, 1), 1));
}

/// Otherwise every place that is left would be used up without an answer.
#[test]
fn a_missing_connection_before_a_launch_costs_no_place() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    // The sign-in and the first launch.
    let open = page(["ok"; 3]);
    go.usage(&[open.clone(), open.clone(), offline()]);
    let (shown, _) = visit(&bench, &go, How::First);
    let why = "not sent, because there was no connection";
    assert!(text(&shown).ends_with(&format!("The last try: {why}.")));
    assert_eq!((places(shown.progress), shown.code), ((1, 1), None));
    assert_eq!(go.sent(), ["usage", "usage", "chat", "usage", "usage"]);

    go.usage(&[open]);
    let (shown, _) = visit(&bench, &go, How::Again);
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(chats(&go), 5);
}

/// It is missing for a minute, which is over after the first try of this test.
/// Only this attempt is lost.
#[test]
fn a_missing_connection_during_an_attempt_costs_only_its_place() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    go.chat(&[offline(), paid("go")]);
    OFFLINE.set(Some(boot_ms() - 60_000));
    let (shown, visit) = visit(&bench, &go, How::First);
    assert_eq!((shown.halt, shown.code), (None, Some(3)));
    assert_eq!(places(shown.progress), (6, 6));
    let events = visit.events();
    assert_eq!(events.iter().filter(|line| *line == "lost").count(), 1);
    let kept = kept(&bench);
    let why = "not sent, because there was no connection (curl 7)";
    let first = format!("1 Calls: 1 {why}\n2 Calls: 1 answered\n");
    assert!(kept.starts_with(&first), "{kept}");
    assert_eq!(chats(&go), 6);
}

#[test]
fn ctrl_c_at_the_question_for_the_key_leaves_the_run_open() {
    let Some(bench) = bench() else { return };
    let go = Go::new();
    // Without a yes there is nothing more to say.
    let mut no = Visit::saying(false);
    let mut connection = go.connection(Some(&planted()));
    let shown = bench.through(Some(&mut connection), How::First, &mut no);
    assert!(matches!(shown, Err(Stop::Declined)));
    assert_eq!(no.events(), ["key"]);

    let (shown, _) = typing(&bench, &go, How::First, "^C");
    assert_eq!(shown.halt, Some(Halt::Cancelled));
    assert_eq!((places(shown.progress), go.asked.get()), ((0, 0), 1));
    assert!(go.sent().is_empty());

    go.stop.store(false, Ordering::Relaxed);
    let (shown, visit) = visit(&bench, &go, How::Again);
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    let events = visit.events();
    assert_eq!([&events[0], &events[2]], ["key", "controls"]);
    // The yes still holds, but the key was kept nowhere.
    assert_eq!((visit.asked.len(), go.asked.get()), (0, 2));
}
