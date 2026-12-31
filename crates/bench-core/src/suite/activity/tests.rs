use super::*;
use proptest::prelude::*;
use serde_json::Value;

fn examples() -> Vec<Value> {
    serde_json::from_str(include_str!("examples.json")).unwrap()
}

fn attempt() -> Sha {
    "a".repeat(64).try_into().unwrap()
}

fn record(case: &Value) -> Activity {
    let seen = serde_json::from_value(case["observed"].clone()).unwrap();
    let bytes = (!case["report"].is_null()).then(|| case["report"].to_string().into_bytes());
    Activity::record(attempt(), seen, bytes.as_deref()).unwrap()
}

fn reopen(bytes: &[u8]) -> Result<Activity> {
    Activity::reopen(bytes, &hash(bytes), &attempt(), &rules_digest())
}

fn measures(case: &Value) -> Value {
    json!(record(case).summary())["checks"]["value"].take()
}

#[test]
fn hand_calculated_timelines() {
    for case in examples() {
        let activity = record(&case);
        let bytes = activity.bytes();
        assert_eq!(case["activity_digest"], hash(&bytes));
        let restored = reopen(&bytes).unwrap();
        for item in [activity, restored] {
            assert_eq!(json!(item.summary()), case["expected"], "{}", case["name"]);
            assert_eq!(json!(item.observed()), case["observed"]);
        }
    }
}

/// Without a claim about files, a reading counts if nothing ran in between.
#[test]
fn readings_near_a_boundary() {
    type Example = (String, Vec<Vec<Value>>, Vec<Value>, Value, Value);
    let cases: Vec<Example> = serde_json::from_str(include_str!("reading-examples.json")).unwrap();
    for (name, commands, readings, last, repeats) in cases {
        let mut case = examples().remove(0);
        let rows = commands.iter().map(|row| {
            let claim = row.get(3).cloned().unwrap_or_default();
            let step: Vec<_> = row[2].as_str().unwrap().split(' ').collect();
            json!({"start_ms":row[0],"end_ms":row[1],"steps":[step],"cwd":"/",
                   "status":"passed","start_state":claim,"end_state":claim})
        });
        case["report"] = json!({"commands":rows.collect::<Vec<_>>(),"final_state":null});
        let states = [100, 400, 700, 1000]
            .into_iter()
            .zip(readings)
            .map(|(ms, state)| {
                let known = state.is_u64();
                let (value, reason) = if known {
                    (state, Value::Null)
                } else {
                    (Value::Null, state)
                };
                json!([ms, {"value":value,"reason":reason}])
            });
        let seen = &mut case["observed"]["value"];
        seen["file_states"] = states.collect();
        seen["duration_ms"] = json!(1000);
        seen["model"] = json!([[0, 200], [300, 500], [600, 800]]);
        for list in ["pauses", "provider_limit", "between_calls"] {
            seen[list] = json!([]);
        }
        let measures = measures(&case);
        let shown = |result: &Value| match &result["value"] {
            Value::Null => result["reason"].clone(),
            value => value.get("count").unwrap_or(value).clone(),
        };
        assert_eq!(shown(&measures["final_version"]), last, "{name}");
        assert_eq!(shown(&measures["repeats"]), repeats, "{name}");
    }
}

#[test]
fn commands_keep_only_recognized_words_and_exact_invocation_identity() {
    let mut case = examples().remove(0);
    let rows = &mut case["report"]["commands"];
    rows[0]["steps"] = json!([["cargo", "testing", "private"]]);
    rows[1]["steps"] = json!([["sh", "-c", "pytest $ARGS"], ["cat", "private"]]);
    rows[2]["steps"] = json!([["cargo", "test", "another-argument"]]);
    rows[4]["cwd"] = json!("/another-folder");
    let activity = record(&case);
    let bytes = String::from_utf8(activity.bytes()).unwrap();
    for text in ["private", "parcel", "another", "/work", "testing", "pytest"] {
        assert!(!bytes.contains(text), "{text}");
    }
    let commands = activity.commands().unwrap();
    assert_eq!(commands[0].group, Group::Unknown);
    assert_eq!(commands[1].group, Group::OtherTools);
    assert_eq!(commands[1].programs, [None, Some("cat".into())]);
    assert_eq!(commands[2].programs, [Some("cargo test".into())]);
    assert_ne!(commands[2].invocation, commands[5].invocation);
    assert_ne!(commands[4].invocation, commands[5].invocation);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 0);
}

#[test]
fn invalid_or_forged_claims_cannot_change_observations() {
    let case = examples().remove(0);
    let observed = record(&case).observed().clone();
    let baseline = Activity::record(attempt(), observed.clone(), None).unwrap();
    let check = |bytes: &[u8], reason| {
        let activity = Activity::record(attempt(), observed.clone(), Some(bytes)).unwrap();
        assert_eq!(activity.commands(), Err(reason));
        assert_eq!(activity.observed(), &observed);
        assert_eq!(
            json!(activity.summary().split),
            json!(baseline.summary().split)
        );
        assert_eq!(reopen(&activity.bytes()).unwrap().commands(), Err(reason));
    };
    for (key, value) in [
        ("invocation", json!(1)),
        ("group", json!("checks")),
        ("status", json!(0)),
        ("start_ms", json!(45001)),
        ("end_ms", json!(39999)),
        ("end_ms", json!(340001)),
        ("cwd", json!("")),
        ("cwd", json!("/work\0project")),
        ("start_ms", json!(0.1)),
        ("start_state", json!(1_u64 << 53)),
        ("steps", json!([])),
        ("steps", json!([[]])),
        ("steps", json!([["a\0b"]])),
    ] {
        let mut report = case["report"].clone();
        report["commands"][0][key] = value;
        check(report.to_string().as_bytes(), Reason::InvalidReport);
    }
    let mut forged = case["report"].clone();
    forged["observed"] = json!({"duration_ms":1});
    check(forged.to_string().as_bytes(), Reason::InvalidReport);
    let mut missing = case["report"].clone();
    missing["commands"][0]
        .as_object_mut()
        .unwrap()
        .remove("end_ms");
    check(missing.to_string().as_bytes(), Reason::InvalidReport);
    let mut backward = case["report"].clone();
    backward["commands"].as_array_mut().unwrap().swap(0, 1);
    check(backward.to_string().as_bytes(), Reason::InvalidReport);
    check(
        br#"{"commands":[],"commands":[],"final_state":null}"#,
        Reason::InvalidReport,
    );
    let mut big = case["report"].to_string().into_bytes();
    big.resize(MAX_REPORT_BYTES + 1, b' ');
    check(&big, Reason::Limit);
    let row = case["report"]["commands"][0].clone();
    let many = json!({"commands": vec![row;4097],"final_state":null});
    check(many.to_string().as_bytes(), Reason::Limit);
    let mut compound = case["report"].clone();
    compound["commands"][0]["steps"] = json!(vec![["cat"]; 17]);
    check(compound.to_string().as_bytes(), Reason::Limit);
    let mut wide = case["report"].clone();
    wide["commands"][0]["steps"] = json!([vec![""; 250_001]]);
    let bytes = wide.to_string();
    assert!(bytes.len() < MAX_REPORT_BYTES);
    check(bytes.as_bytes(), Reason::Limit);

    // A well-formed lie can change the reported split, never the observations.
    let mut lie = case.clone();
    lie["report"]["commands"][0]["steps"] = json!([["pytest"]]);
    let lied = record(&lie);
    assert_eq!(lied.observed(), &observed);
    assert_eq!(
        lied.summary().between_calls_ms,
        baseline.summary().between_calls_ms
    );
    assert_eq!(lied.summary().split.get().unwrap().checks_ms, 185000);
}

#[test]
fn cutoff_requires_a_running_command_and_a_coordinator_stop() {
    let mut case = examples().remove(2);
    case["observed"]["value"]["cutoff_ms"] = json!(85);
    assert_eq!(record(&case).commands().unwrap()[1].end_ms, 85);
    case["report"]["commands"][1]["end_state"] = json!(4);
    assert_eq!(record(&case).commands(), Err(Reason::MissingEnd));
    case["report"]["commands"][1]["end_state"] = Value::Null;
    case["report"]["commands"][1]["status"] = json!("passed");
    assert_eq!(record(&case).commands(), Err(Reason::MissingEnd));
    case["report"]["commands"][1]["end_ms"] = json!(86);
    assert_eq!(record(&case).commands(), Err(Reason::InvalidReport));
    case["report"]["commands"][1]["end_ms"] = Value::Null;
    case["report"]["commands"][1]["status"] = json!("running");
    case["observed"]["value"]["cutoff_ms"] = json!(null);
    let missing = record(&case);
    assert_eq!(missing.commands().unwrap().len(), 1);
    assert_eq!(
        reopen(&missing.bytes()).unwrap().missing_end_from_ms(),
        Some(50)
    );
    case["observed"]["value"]["cutoff_ms"] = json!(49);
    assert_eq!(record(&case).commands(), Err(Reason::InvalidReport));
}

#[test]
fn inconsistent_coordinator_evidence_is_refused() {
    let case = examples().remove(1);
    let mut seen = record(&case).observed().get().unwrap().clone();
    seen.duration_ms = 10000;
    seen.file_states = (0..=10000).map(|ms| (ms, Reading::known(ms))).collect();
    assert!(Activity::record(attempt(), Reading::known(seen), None).is_err());
    for (key, value) in [
        ("duration_ms", json!(1_u64 << 53)),
        ("cutoff_ms", json!(60)),
        ("cutoff_ms", json!(101)),
        ("pauses", json!([[1, 6], [5, 8]])),
        ("provider_limit", json!([[25, 45], [40, 60]])),
        ("provider_limit", json!([[100, 101]])),
        ("provider_limit", json!([[55, 10]])),
        ("model", json!([[5, 4]])),
        ("model", json!([[90, 101]])),
        ("between_calls", json!([[9, 40]])),
        ("between_calls", json!([[12, 31], [30, 37]])),
        ("model", json!(vec![[0, 0]; 10001])),
        ("cpu_ms", json!({"value": 1_u64 << 53, "reason":null})),
        ("cpu_ms", json!({"value":null,"reason":null})),
        (
            "peak_memory_bytes",
            json!({"value":0,"reason":"unavailable"}),
        ),
        (
            "file_states",
            json!([[1,{"value":3,"reason":null}],[1,{"value":2,"reason":null}]]),
        ),
        ("file_states", json!([[101,{"value":2,"reason":null}]])),
        ("file_states", json!([[60,{"value":2,"reason":"limit"}]])),
    ] {
        let mut observed = case["observed"].clone();
        observed["value"][key] = value;
        assert!(
            Activity::record(attempt(), serde_json::from_value(observed).unwrap(), None).is_err(),
            "{key}"
        );
    }
}

#[test]
fn only_the_coordinator_can_supply_provider_limits() {
    let mut case = examples().remove(8);
    case["observed"]["value"]["between_calls"] = json!([[0, 60]]);
    let seen = case["observed"].clone();
    case["report"]["provider_limit"] = json!([[0, 100]]);
    let invalid = record(&case);
    assert_eq!(invalid.commands(), Err(Reason::InvalidReport));
    case["report"] = Value::Null;
    for activity in [invalid, record(&case)] {
        assert_eq!(json!(activity.observed()), seen);
        let summary = activity.summary();
        assert_eq!(summary.between_calls_ms.get(), Ok(&50));
        let split = summary.split.get().unwrap();
        assert_eq!(split.provider_limit_ms, 60);
        assert_eq!(split.model_ms, 15);
        assert_eq!(split.paused_ms, 10);
        assert_eq!(split.unknown_ms, 15);
        assert!(summary.checks.get().is_err());
    }
}

#[test]
fn the_largest_combined_timeline_reopens() {
    // A stored document combines several bounded observations and a
    // separate bounded report. Together they can exceed the import limit.
    let mut seen = record(&examples()[1]).observed().get().unwrap().clone();
    seen.duration_ms = 20_000;
    seen.pauses = (0..10_000).map(|i| [2 * i, 2 * i + 1]).collect();
    seen.provider_limit = seen.pauses.clone();
    seen.model = seen.pauses.clone();
    seen.between_calls = (0..10_000).map(|i| [2 * i + 1, 2 * i + 2]).collect();
    seen.file_states = (0..10_000).map(|ms| (ms, Reading::known(ms))).collect();
    let row = json!({"start_ms":0,"end_ms":1,"steps":vec![["ls"];16],"cwd":"/",
        "status":"passed","start_state":null,"end_state":null});
    let report = json!({"commands":vec![row;4096],"final_state":null}).to_string();
    let activity =
        Activity::record(attempt(), Reading::known(seen), Some(report.as_bytes())).unwrap();
    assert_eq!(activity.commands().unwrap().len(), 4096);
    let restored = reopen(&activity.bytes()).unwrap();
    assert_eq!(restored.commands().unwrap().len(), 4096);
}

#[test]
fn replay_checks_all_three_pins_and_the_exact_format() {
    let bytes = record(&examples()[0]).bytes();
    let wrong = "b".repeat(64);
    let rules = rules_digest();
    let digest = hash(&bytes);
    for (pin, id, policy) in [
        (&wrong, &*attempt(), &rules),
        (&digest, &*wrong, &rules),
        (&digest, &*attempt(), &wrong),
    ] {
        assert!(Activity::reopen(&bytes, pin, id, policy).is_err());
    }
    let mut padded = bytes.clone();
    padded.push(b' ');
    assert!(reopen(&padded).is_err());
    for (key, value) in [
        ("/format", json!("activity-2")),
        ("/activity_rules_digest", json!(wrong)),
        ("/observed/value/pauses", json!([[10, 5]])),
        ("/reported/reason", json!("not_reported")),
        ("/reported/value/commands/0/programs", json!(["private"])),
        ("/reported/value/commands/0/group", json!("checks")),
        ("/reported/value/commands/0/end_ms", json!(340001)),
        ("/reported/value/commands/0/invocation", json!(0)),
        ("/reported/value/commands/5/invocation", json!(1)),
    ] {
        let mut doc: Value = serde_json::from_slice(&bytes).unwrap();
        *doc.pointer_mut(key).unwrap() = value;
        let changed = doc.to_string();
        assert!(reopen(changed.as_bytes()).is_err(), "{key}");
        if key == "/activity_rules_digest" {
            assert!(
                Activity::reopen(
                    changed.as_bytes(),
                    &hash(changed.as_bytes()),
                    &attempt(),
                    &wrong
                )
                .is_err()
            );
        }
    }
    let absent = Reading::missing(Reason::NotApplicable);
    let old = Activity::record(attempt(), absent, Some(&bytes)).unwrap();
    assert_eq!(
        reopen(&old.bytes()).unwrap().commands(),
        Err(Reason::NotApplicable)
    );
    for (i, reason) in [(3, "coordinator_lost"), (6, "not_reported")] {
        let mut doc: Value = serde_json::from_slice(&record(&examples()[i]).bytes()).unwrap();
        doc["reported"]["reason"] = json!(reason);
        assert!(reopen(doc.to_string().as_bytes()).is_err());
    }
}

#[test]
fn mixed_and_unknown_commands_cannot_certify_the_first_or_last_check() {
    for (steps, group) in [
        (json!([["cargo", "test"], ["git", "commit"]]), Group::Mixed),
        (json!([["custom"], ["cargo", "test"]]), Group::Mixed),
        (json!([["bash", "-lc", "cargo test $ARGS"]]), Group::Unknown),
        (json!([["cat"], ["custom"]]), Group::OtherTools),
    ] {
        let mut case = examples().remove(0);
        let mut uncertain = case["report"]["commands"][5].clone();
        uncertain["steps"] = steps.clone();
        case["report"]["commands"] = json!([uncertain]);
        assert_eq!(record(&case).commands().unwrap()[0].group, group);
        for field in ["first_check_ms", "final_version"] {
            assert_eq!(measures(&case)[field]["reason"], "ambiguous_command");
        }
        let mut check = uncertain.clone();
        check["steps"] = json!([["cargo", "test"]]);
        check["start_ms"] = json!(5);
        check["end_ms"] = json!(10);
        uncertain["status"] = json!("failed");
        case["report"]["commands"] = json!([check, uncertain]);
        assert_eq!(measures(&case)["first_check_ms"]["value"], 5);
        assert_eq!(
            measures(&case)["final_version"]["reason"],
            "ambiguous_command"
        );
        case["report"]["commands"][0]["steps"] = steps;
        case["report"]["commands"][1]["steps"] = json!([["cargo", "test"]]);
        assert_eq!(
            measures(&case)["first_check_ms"]["reason"],
            "ambiguous_command"
        );
        assert_eq!(measures(&case)["final_version"]["value"], "failed");
        case["report"]["commands"][1]["start_ms"] = json!(5);
        case["report"]["commands"][1]["end_ms"] = json!(10);
        assert_eq!(measures(&case)["first_check_ms"]["value"], 5);
        assert_eq!(
            measures(&case)["final_version"]["reason"],
            "ambiguous_command"
        );
    }
}

#[test]
fn edits_during_a_check_leave_coverage_unknown() {
    let mut case = examples().remove(9);
    for observed in [true, false] {
        if !observed {
            case["observed"]["value"]["file_states"] = json!([]);
            case["report"]["commands"][0]["end_state"] = json!(2);
            case["report"]["commands"][2]["start_state"] = json!(2);
            case["report"]["final_state"] = json!(2);
        }
        assert_eq!(measures(&case)["repeats"]["reason"], "concurrent_change");
        let mut last = case.clone();
        last["report"]["commands"].as_array_mut().unwrap().pop();
        assert_eq!(
            measures(&last)["final_version"]["reason"],
            "concurrent_change"
        );
    }
    let commands = case["report"]["commands"].as_array_mut().unwrap();
    commands.pop();
    commands[1]["start_ms"] = json!(0);
    commands[0]["start_ms"] = json!(5);
    commands.swap(0, 1);
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "concurrent_change"
    );
    case["report"]["commands"][1]["start_state"] = Value::Null;
    assert_eq!(measures(&case)["final_version"]["reason"], "missing_state");
}

#[test]
fn an_edit_during_the_rerun_prevents_counting_a_repeat() {
    let mut case = examples().remove(10);
    for observed in [
        json!([]),
        json!([
            [0,{"value":1,"reason":null}], [50,{"value":1,"reason":null}],
            [60,{"value":1,"reason":null}], [120,{"value":2,"reason":null}]
        ]),
    ] {
        case["observed"]["value"]["file_states"] = observed;
        assert_eq!(measures(&case)["repeats"]["reason"], "concurrent_change");
        let mut later = case.clone();
        let rows = later["report"]["commands"].as_array_mut().unwrap();
        rows[1]["start_ms"] = json!(90);
        rows[1]["end_ms"] = json!(92);
        rows.swap(1, 2);
        assert_eq!(measures(&later)["repeats"]["reason"], "concurrent_change");
    }
    case["observed"]["value"]["file_states"] = json!([]);
    case["report"]["commands"][2]["start_ms"] = json!(63);
    case["report"]["commands"][2]["start_state"] = json!(2);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 0);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
}

#[test]
fn matching_endpoints_cannot_hide_a_reverted_edit() {
    let mut case = examples().remove(12);
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "concurrent_change"
    );
    // A single intervening claim can contradict the two reported boundaries.
    let mut sparse = case.clone();
    sparse["report"]["commands"].as_array_mut().unwrap().pop();
    sparse["report"]["commands"][1]["start_state"] = Value::Null;
    assert_eq!(
        measures(&sparse)["final_version"]["reason"],
        "concurrent_change"
    );
    case["observed"]["value"]["file_states"] = json!([
        [0,{"value":7,"reason":null}], [22,{"value":8,"reason":null}],
        [60,{"value":7,"reason":null}]
    ]);
    // The coordinator alone saw a change. Its numbers and the harness's
    // numbers are unrelated, even when they describe the same files.
    case["report"]["commands"][1]["end_state"] = json!(1);
    case["report"]["commands"][2]["start_state"] = json!(1);
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "concurrent_change"
    );
    case["observed"]["value"]["file_states"][1][1]["value"] = json!(7);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
    // Ignore a conflicting report at the observed offset. Another report
    // at an unsampled offset can still show a change within that source.
    case["report"]["commands"][1]["end_state"] = json!(2);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
    case["report"]["commands"][2]["start_state"] = json!(2);
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "concurrent_change"
    );

    let mut case = examples().remove(12);
    case["report"]["commands"][0]["end_ms"] = json!(10);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
    let mut rerun = case["report"]["commands"][0].clone();
    rerun["start_ms"] = json!(50);
    rerun["end_ms"] = json!(60);
    case["report"]["commands"]
        .as_array_mut()
        .unwrap()
        .push(rerun);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 1);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");

    // Only samples strictly inside the check can show an intervening change.
    let mut bounded = examples().remove(12);
    bounded["report"]["commands"][0]["start_ms"] = json!(10);
    bounded["report"]["commands"][0]["end_ms"] = json!(50);
    bounded["report"]["commands"][1]["end_state"] = json!(1);
    bounded["report"]["commands"][2]["start_state"] = json!(1);
    bounded["observed"]["value"]["file_states"] = json!([
        [5,{"value":2,"reason":null}], [10,{"value":1,"reason":null}],
        [50,{"value":1,"reason":null}], [55,{"value":2,"reason":null}],
        [60,{"value":1,"reason":null}]
    ]);
    assert_eq!(measures(&bounded)["final_version"]["value"], "passed");
}

#[test]
fn a_lone_check_requires_conflicting_coordinator_readings_to_lose_coverage() {
    let mut case = examples().remove(21);
    let mut seen = case["observed"]["value"]["file_states"].clone();
    for samples in [
        json!([]),
        json!([[25,{"value":7,"reason":null}]]),
        json!([[25,{"value":null,"reason":"limit"}], [55,{"value":7,"reason":null}]]),
        seen.clone(),
    ] {
        case["observed"]["value"]["file_states"] = samples;
        assert_eq!(measures(&case)["final_version"]["value"], "passed");
    }
    // A different coordinator state at either boundary or inside the
    // check is evidence, even if no other command was reported.
    seen[2][1]["value"] = json!(8);
    for (a, b) in [(10, 55), (25, 55), (25, 80)] {
        seen[1][0] = json!(a);
        seen[2][0] = json!(b);
        case["observed"]["value"]["file_states"] = seen.clone();
        assert_eq!(
            measures(&case)["final_version"]["reason"],
            "concurrent_change"
        );
    }
}

#[test]
fn overlapping_commands_include_long_runs_and_tied_starts_but_not_adjacent_work() {
    let mut case = examples().remove(10);
    let mut edit = case["report"]["commands"][1].clone();
    let mut check = case["report"]["commands"][2].clone();
    edit["start_ms"] = json!(0);
    edit["end_ms"] = json!(90);
    let mut search = edit.clone();
    search["steps"] = json!([["rg"]]);
    search["start_ms"] = json!(5);
    search["end_ms"] = json!(10);
    check["start_ms"] = json!(20);
    check["end_ms"] = json!(60);
    case["report"]["commands"] = json!([edit, search, check]);
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "concurrent_change"
    );

    edit["start_ms"] = json!(60);
    case["report"]["commands"] = json!([check, edit]);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
    edit["start_ms"] = json!(5);
    edit["end_ms"] = json!(20);
    case["report"]["commands"] = json!([edit, check]);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
    edit["start_ms"] = json!(20);
    for end in [20, 60] {
        check["end_ms"] = json!(end);
        for rows in [json!([edit, check]), json!([check, edit])] {
            case["report"]["commands"] = rows;
            assert_eq!(
                measures(&case)["final_version"]["reason"],
                "concurrent_change"
            );
        }
    }
}

#[test]
fn the_most_recent_completed_check_is_chosen_by_finish() {
    let mut case = examples().remove(0);
    let mut commands = Vec::new();
    for (start, end) in [(0, 30), (5, 20), (50, 60)] {
        let mut cmd = case["report"]["commands"][5].clone();
        cmd["start_ms"] = json!(start);
        cmd["end_ms"] = json!(end);
        commands.push(cmd);
    }
    commands[1]["start_state"] = Value::Null;
    case["report"]["commands"] = json!(commands);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 1);
    case["report"]["commands"][1]["end_ms"] = json!(30);
    assert_eq!(measures(&case)["repeats"]["reason"], "ambiguous_order");
    case["report"]["commands"][0]["status"] = json!("unfinished");
    case["report"]["commands"][1]["start_state"] = json!(1);
    case["report"]["commands"][1]["end_state"] = json!(1);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 0);
    case["report"]["commands"].as_array_mut().unwrap().remove(1);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 0);
    case["report"]["final_state"] = json!(3);
    assert_eq!(measures(&case)["final_version"]["value"], "changed");
}

#[test]
fn unmatched_time_remains_visible_even_under_known_work() {
    let mut case = examples().remove(1);
    let mut unknown = case["report"]["commands"][4].clone();
    unknown["start_ms"] = json!(0);
    unknown["end_ms"] = json!(100);
    let check = case["report"]["commands"][2].clone();
    case["report"]["commands"] = json!([unknown, check]);
    let summary = record(&case).summary();
    let split = summary.split.get().unwrap();
    assert_eq!(split.checks_ms, 15);
    assert_eq!(split.model_ms, 35);
    assert_eq!(split.unknown_ms, 40);
    assert_eq!(summary.checks.get().unwrap().unrecognized_ms, 90);
}

#[test]
fn state_comparisons_require_matching_sources_and_compare_the_finish() {
    let mut case = examples().remove(0);
    case["report"]["commands"][4]["start_state"] = json!(3);
    case["report"]["commands"][5]["status"] = json!("failed");
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 1);
    assert_eq!(measures(&case)["final_version"]["value"], "failed");
    case["report"]["commands"][4]["end_state"] = json!(null);
    case["report"]["final_state"] = json!(null);
    assert_eq!(measures(&case)["repeats"]["reason"], "missing_state");
    assert_eq!(measures(&case)["final_version"]["reason"], "missing_state");
    case["observed"]["value"]["file_states"] = json!([
        [250000,{"value":2,"reason":null}], [340000,{"value":null,"reason":"limit"}]
    ]);
    // The reading came at the beginning of the model call before the repeat.
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 1);
    assert_eq!(measures(&case)["final_version"]["reason"], "limit");
    // Without that call, nobody knows how long it took to read.
    case["observed"]["value"]["model"] = json!([]);
    assert_eq!(measures(&case)["repeats"]["reason"], "different_sources");
}

#[test]
fn concurrent_repeats_cost_their_union_and_ties_have_no_last_verdict() {
    let mut overlapping = examples().remove(0);
    overlapping["report"]["commands"][5]["start_ms"] = json!(240000);
    assert_eq!(measures(&overlapping)["repeats"]["value"]["count"], 0);

    let mut case = examples().remove(0);
    let mut parallel = case["report"]["commands"][5].clone();
    parallel["start_ms"] = json!(270000);
    parallel["status"] = json!("failed");
    case["report"]["commands"]
        .as_array_mut()
        .unwrap()
        .push(parallel);
    assert_eq!(
        measures(&case)["repeats"]["value"],
        json!({"count":2,"ms":60000})
    );
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "ambiguous_order"
    );
    case["report"]["commands"][6]["end_ms"] = json!(300000);
    assert_eq!(measures(&case)["final_version"]["value"], "passed");
    case["observed"]["value"]["pauses"] = json!([[0, 340000]]);
    assert_eq!(measures(&case)["share"]["reason"], "no_active_time");
}

#[test]
fn sub_millisecond_checks_are_not_their_own_repeat() {
    let mut case = examples().remove(0);
    case["report"]["commands"][2]["end_ms"] = json!(95000);
    assert_eq!(measures(&case)["repeats"]["value"]["count"], 1);
    case["report"]["commands"][4]["end_ms"] = json!(190000);
    case["report"]["commands"][5]["start_ms"] = json!(190000);
    assert_eq!(measures(&case)["repeats"]["reason"], "ambiguous_order");
}

/// Both revisions with their own examples. Those of the first also hold for the
/// second, unless it has another result for the same line.
fn revisions() -> [(String, &'static str, Vec<ShellExample>); 2] {
    let read = |text| serde_json::from_str::<Vec<ShellExample>>(text).unwrap();
    let first = read(include_str!("shell-examples.json"));
    let mut second = read(include_str!("shell-examples-2.json"));
    let own = second.len();
    let others = first.iter().filter(|row| {
        let same = |other: &&ShellExample| (&other.0, &other.1) == (&row.0, &row.1);
        second[..own].iter().find(same).is_none()
    });
    let others: Vec<_> = others.cloned().collect();
    assert_eq!(first.len() - others.len(), 6);
    second.extend(others);
    [
        (original_digest(), include_str!("rules.json"), first),
        (rules_digest(), include_str!("rules-2.json"), second),
    ]
}

type ShellExample = (Value, String, Group, Status, Vec<Option<String>>);

/// Record one command by these rules, then read it back.
fn command(rules: &str, case: &Value) -> Command {
    let seen = serde_json::from_value(case["observed"].clone()).unwrap();
    let report = case["report"].to_string();
    let activity = Activity::record_pinned(attempt(), seen, Some(report.as_bytes()), rules);
    let bytes = activity.unwrap().bytes();
    let read = Activity::reopen(&bytes, &hash(&bytes), &attempt(), rules).unwrap();
    read.commands().unwrap()[0].clone()
}

#[test]
fn shell_lines_match_the_hand_labels_and_outcomes() {
    let mut case = examples().remove(12);
    let row = case["report"]["commands"][0].clone();
    for (rules, _, examples) in revisions() {
        for (input, status, group, outcome, programs) in examples {
            let mut cmd = row.clone();
            cmd["steps"] = json!([input]);
            cmd["status"] = json!(status);
            case["report"]["commands"] = json!([cmd]);
            let command = command(&rules, &case);
            assert_eq!(command.group, group, "{input}");
            assert_eq!(command.status, outcome, "{input}");
            assert_eq!(command.programs, programs, "{input}");
        }
    }
}

#[test]
fn every_rule_matches_its_exact_words_in_both_forms() {
    let mut case = examples().remove(12);
    case["report"]["commands"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    for (rules, text, _) in revisions() {
        let lists: Value = serde_json::from_str(text).unwrap();
        for group in ["checks", "other_tools"] {
            for label in lists[group].as_array().unwrap() {
                let words: Vec<_> = label.as_str().unwrap().split(' ').collect();
                for step in [json!(words), label.clone()] {
                    case["report"]["commands"][0]["steps"] = json!([step]);
                    let command = command(&rules, &case);
                    assert_eq!(json!(command.programs), json!([label]), "{step}");
                    assert_eq!(json!(command.group), group, "{step}");
                    assert_eq!(command.status, Status::Passed);
                }
            }
        }
    }
}

#[test]
fn shell_text_is_bounded_and_never_stored() {
    let mut case = examples().remove(12);
    let mut cmd = case["report"]["commands"][0].clone();
    for line in [
        format!("pytest {}", "x".repeat(8192 - 7)),
        format!("{}pytest", "cd dir && ".repeat(15)),
    ] {
        cmd["steps"] = json!([line]);
        case["report"]["commands"] = json!([cmd]);
        assert_eq!(record(&case).commands().unwrap()[0].group, Group::Checks);
    }
    for line in [
        format!("pytest {}", "x".repeat(8192 - 6)),
        format!("pytest {}", "x".repeat(900_000)),
        format!("{}pytest", "cd dir && ".repeat(16)),
        format!("{}pytest", "sh -c ".repeat(1000)),
        "timeout 30".into(),
        "pytest 2>&1suffix".into(),
        "pytest\r".into(),
        "pytest \"unsafe\\escape\"".into(),
        "pytest '' &&".into(),
        "pytest ||".into(),
        "pytest || && true".into(),
    ] {
        cmd["steps"] = json!([line]);
        case["report"]["commands"] = json!([cmd]);
        let activity = record(&case);
        assert_eq!(activity.commands().unwrap()[0].group, Group::Unknown);
        assert_eq!(activity.summary().checks.get().unwrap().unrecognized_ms, 60);
    }
    cmd["steps"] = json!(["pytest\0"]);
    case["report"]["commands"] = json!([cmd]);
    assert_eq!(record(&case).commands(), Err(Reason::InvalidReport));
    cmd["steps"] = json!(vec!["pytest && pytest"; 9]);
    case["report"]["commands"] = json!([cmd]);
    assert_eq!(record(&case).commands().unwrap()[0].group, Group::Unknown);

    cmd["steps"] = json!(["KEY=private cd private && cargo test 'private' | tee private"]);
    let mut different = cmd.clone();
    different["steps"] = json!([["sh", "-c", "cargo test another | tee private"]]);
    case["report"]["commands"] = json!([cmd, different, cmd]);
    let activity = record(&case);
    let bytes = String::from_utf8(activity.bytes()).unwrap();
    for secret in ["private", "another", "KEY", "tee", "/src", "-c"] {
        assert!(!bytes.contains(secret), "{secret}");
    }
    let commands = activity.commands().unwrap();
    assert_eq!(commands[0].programs, [Some("cargo test".into())]);
    assert_eq!(commands[0].invocation, commands[2].invocation);
    assert_ne!(commands[0].invocation, commands[1].invocation);
}

#[test]
fn a_later_step_can_hide_the_status_but_cannot_supply_a_classification() {
    let mut case = examples().remove(12);
    let mut cmd = case["report"]["commands"][0].clone();
    cmd["steps"] = json!([["cargo", "test"], ["cargo", "build"]]);
    case["report"]["commands"] = json!([cmd]);
    let activity = record(&case);
    assert_eq!(activity.commands().unwrap()[0].status, Status::Unknown);
    assert_eq!(measures(&case)["unknown_outcome"], 1);
    assert_eq!(
        measures(&case)["final_version"]["reason"],
        "unknown_outcome"
    );
    cmd["status"] = json!("unknown");
    case["report"]["commands"] = json!([cmd]);
    assert_eq!(record(&case).commands(), Err(Reason::InvalidReport));
    let mut doc: Value = serde_json::from_slice(&record(&examples()[0]).bytes()).unwrap();
    doc["reported"]["value"]["commands"][0]["status"] = json!("unknown");
    assert!(reopen(doc.to_string().as_bytes()).is_err());
}

proptest! {
    #[test]
    fn each_millisecond_has_one_owner(spans in prop::collection::vec((0_u64..101,0_u64..101,0_usize..4),0..30)) {
        let mut case = examples().remove(1);
        case["observed"]["value"]["provider_limit"] = json!([[5,45],[60,100]]);
        let mut rows = Vec::new();
        for (a,b,i) in spans {
            let mut row = case["report"]["commands"][[0_usize,1,2,4][i]].clone();
            row["start_ms"] = json!(a.min(b));
            row["end_ms"] = json!(a.max(b));
            rows.push(row);
        }
        rows.sort_by_key(|c| c["start_ms"].as_u64());
        case["report"]["commands"] = json!(rows);
        let summary = record(&case).summary();
        prop_assert!(summary.checks.get().is_ok());
        let times = json!(summary.split.get().unwrap());
        let total = times.as_object().unwrap().values().map(|n|n.as_u64().unwrap()).sum::<u64>();
        prop_assert_eq!(total,100);
    }
}

#[test]
fn a_partial_report_preserves_only_bounded_commands() {
    let mut case = examples().pop().unwrap();
    let cmd = &mut case["report"]["commands"];
    cmd.as_array_mut().unwrap().swap(0, 1);
    cmd[0]["start_ms"] = json!(5);
    let partial = record(&case);
    assert_eq!(partial.missing_end_from_ms(), Some(5));
    assert_eq!(partial.commands().unwrap()[0].invocation, 1);
    assert_eq!(measures(&case)["first_check_ms"]["reason"], "missing_end");
    let mut doc: Value = serde_json::from_slice(&partial.bytes()).unwrap();
    // The omitted start consumes at least one of the 4096 command slots.
    let mut full = doc.clone();
    let rows = full["reported"]["value"]["commands"]
        .as_array_mut()
        .unwrap();
    *rows = vec![rows[0].clone(); 4095];
    assert!(reopen(full.to_string().as_bytes()).is_ok());
    let rows = full["reported"]["value"]["commands"]
        .as_array_mut()
        .unwrap();
    rows.push(rows[0].clone());
    assert!(reopen(full.to_string().as_bytes()).is_err());
    full["reported"]["value"]
        .as_object_mut()
        .unwrap()
        .remove("missing_end_from_ms");
    assert!(reopen(full.to_string().as_bytes()).is_ok());
    let mut excessive = doc.clone();
    for row in excessive["reported"]["value"]["commands"]
        .as_array_mut()
        .unwrap()
    {
        row["programs"] = json!(vec!["pytest"; 17]);
    }
    assert!(reopen(excessive.to_string().as_bytes()).is_err());
    let mut reversed = doc.clone();
    reversed["reported"]["value"]["commands"][1]["start_ms"] = json!(9);
    assert!(reopen(reversed.to_string().as_bytes()).is_err());
    doc["reported"]["value"]["missing_end_from_ms"] = json!(101);
    assert!(reopen(doc.to_string().as_bytes()).is_err());
    doc["reported"]["value"]["missing_end_from_ms"] = json!(5);
    doc["reported"]["value"]["commands"] = json!([]);
    assert!(reopen(doc.to_string().as_bytes()).is_err());
    for (key, bad) in [
        ("start_ms", json!(11)),
        ("steps", json!([])),
        ("cwd", json!("relative")),
    ] {
        let mut invalid = case.clone();
        invalid["report"]["commands"][0][key] = bad;
        assert_eq!(record(&invalid).commands(), Err(Reason::InvalidReport));
    }
    case["report"]["commands"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    assert_eq!(
        reopen(&record(&case).bytes()).unwrap().commands(),
        Err(Reason::MissingEnd)
    );
    assert_eq!(record(&case).commands(), Err(Reason::MissingEnd));
    case["report"]["commands"][0]["start_ms"] = json!(101);
    assert_eq!(record(&case).commands(), Err(Reason::InvalidReport));
}

#[test]
fn harness_times_must_be_absolute_and_within_the_trial() {
    let case = examples().pop().unwrap();
    let seen = record(&case).observed().clone();
    let read = |raw: &Value| {
        Activity::from_harness(
            attempt(),
            seen.clone(),
            Ok(raw.to_string().as_bytes()),
            &rules_digest(),
            7000,
        )
        .unwrap()
    };
    let mut raw: Value = serde_json::from_str(include_str!("harness.json")).unwrap();
    assert_eq!(read(&raw).bytes(), record(&case).bytes());
    for (path, forged) in [
        ("/format", json!("activity-1")),
        ("/commands/0/start_ms", json!(6999)),
        ("/commands/0/end_ms", json!(6999)),
        ("/commands/2/end_ms", json!(7101)),
    ] {
        let mut invalid = raw.clone();
        *invalid.pointer_mut(path).unwrap() = forged;
        assert_eq!(read(&invalid).commands(), Err(Reason::InvalidReport));
    }
    raw.as_object_mut().unwrap().remove("format");
    assert_eq!(read(&raw).commands(), Err(Reason::InvalidReport));
    let failed =
        |why| Activity::from_harness(attempt(), seen.clone(), Err(why), &rules_digest(), 7000);
    assert!(failed(Reason::CoordinatorLost).is_err());
    for why in [
        Reason::Unavailable,
        Reason::NotReported,
        Reason::InvalidReport,
        Reason::Limit,
    ] {
        let read = reopen(&failed(why).unwrap().bytes()).unwrap();
        assert_eq!(read.observed(), &seen);
        assert_eq!(read.commands(), Err(why));
    }
}
