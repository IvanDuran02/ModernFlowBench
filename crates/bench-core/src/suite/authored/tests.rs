use super::*;
use crate::suite::{
    File,
    fixture::{Offers, Prepared, SEED},
    prepared::LIMITS,
};
use std::collections::BTreeSet;

/// The cases of the Parcel fixture as a person would write them.
fn document(prepared: &Prepared) -> Value {
    let cases = prepared.fixture.0["cases"].as_array().unwrap().iter();
    let cases = cases.map(|case| {
        let mut own = json!({"task_id":case["candidate"]["task_id"],"prompt":case["prompt"]});
        for (part, fields) in [
            ("candidate", &["requirements", "regression_checks"][..]),
            ("oracle", &["task", "canary", "protected", "checks"]),
            (
                "solutions",
                &["partial", "reference", "alternative", "regression"],
            ),
        ] {
            for field in fields.iter().filter(|name| !case[part][**name].is_null()) {
                own[*field] = case[part][*field].clone();
            }
        }
        own
    });
    json!({"format":"authored-cases-1","cases":cases.collect::<Vec<_>>(),
        "verifier":{"probe":"executable","question_timeout_seconds":2}})
}

fn set() -> Namespace {
    "5e".repeat(16).try_into().unwrap()
}

fn pin(prepared: &Prepared) -> Verification {
    serde_json::from_value(prepared.pin.clone()).unwrap()
}

/// Every fault as its position and reason.
fn faults(prepared: &Prepared, document: &Value) -> Vec<(Option<usize>, Refusal)> {
    let tree = prepared.fixture.tree().unwrap();
    let found = Authored::read(document.to_string().as_bytes())
        .and_then(|file| file.examine(tree, prepared.parts.clone(), &pin(prepared)));
    let found = found.err().unwrap_or_default().into_iter();
    found.map(|fault| (fault.case, fault.why)).collect()
}

fn case(position: usize, reason: &'static str) -> (Option<usize>, Refusal) {
    // The set only exists after the file was accepted.
    let id = format!("candidate{position}_{}", "0".repeat(32));
    (Some(position), Refusal::Case(id, reason))
}

#[test]
fn a_file_becomes_the_records_that_were_frozen_by_hand() {
    let prepared = Prepared::load();
    let written = document(&prepared);
    assert_eq!(faults(&prepared, &written), []);
    let file = Authored::read(written.to_string().as_bytes()).unwrap();
    assert_eq!(file.document(), &written);
    let mut driver = Offers::new(prepared.pin.clone());
    let environment = prepared.environment(&mut driver).unwrap();
    let cases = file.import(environment, &set()).unwrap();
    let suite = cases.validate(&mut driver, SEED).unwrap().freeze().unwrap();

    let objects = suite.objects().iter();
    let records = objects.filter_map(|(_, bytes)| serde_json::from_slice::<Value>(bytes).ok());
    let records: BTreeMap<_, _> = records
        .filter(|record| record["kind"] == "candidate")
        .map(|record| (record["candidate_id"].to_string(), record))
        .collect();
    let originals = prepared.fixture.0["cases"].as_array().unwrap();
    assert_eq!(records.len(), originals.len());
    for (n, original) in (1..).zip(originals) {
        // The digests in the fixture were computed without this library.
        let mut expected = original["candidate"].clone();
        expected["candidate_id"] = json!(candidate(&set(), n));
        assert_eq!(records[&expected["candidate_id"].to_string()], expected);
    }
}

#[test]
fn all_faults_are_listed_with_their_case() {
    let prepared = Prepared::load();
    let good = document(&prepared);
    let mut bad = good.clone();
    let cases = bad["cases"].as_array_mut().unwrap();
    cases[0]["prompt"] = json!("");
    cases[1]["promt"] = json!("a typing error");
    cases[2].as_object_mut().unwrap().remove("canary");
    cases[3]["checks"][0]["check_id"] = json!("unknown");
    assert_eq!(
        faults(&prepared, &bad),
        [
            case(1, "prompt"),
            (Some(2), Refusal::Format("cases")),
            case(3, "canary"),
            case(4, "checks")
        ]
    );
    // Not usable without the case that nobody could read.
    let file = Authored::read(bad.to_string().as_bytes()).unwrap();
    let environment = prepared.environment(&mut Offers::new(prepared.pin.clone()));
    let refused = file.import(environment.unwrap(), &set()).err();
    assert_eq!(refused, Some(Refusal::Format("cases")));

    // Each of these cases is fine alone, also next to a wrong one.
    for (field, wrong) in [("task_id", false), ("canary", false), ("canary", true)] {
        let mut twice = good.clone();
        twice["cases"][4][field] = twice["cases"][1][field].clone();
        if wrong {
            twice["cases"][0]["prompt"] = json!("");
        }
        let mut found = faults(&prepared, &twice);
        if wrong {
            assert_eq!(found.remove(0), case(1, "prompt"));
        }
        let [(Some(position), why)] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!(*why, case(*position, "duplicate").1);
        assert!([2, 5].contains(position));
    }
    for owner in [0, 3] {
        let mut leak = good.clone();
        let marker = &good["cases"][owner]["canary"].as_str().unwrap();
        leak["cases"][0]["prompt"] = json!(format!("Solve {marker}"));
        leak["cases"][1]["prompt"] = json!("");
        assert_eq!(
            faults(&prepared, &leak),
            [case(1, "leak"), case(2, "prompt")]
        );
    }
    // Nothing is left to compare, which is no fault of its own.
    let mut all = good.clone();
    for case in all["cases"].as_array_mut().unwrap() {
        case["prompt"] = json!("");
    }
    let expected: Vec<_> = (1..=5).map(|n| case(n, "prompt")).collect();
    assert_eq!(faults(&prepared, &all), expected);
    // The same if nobody could read a case.
    for case in all["cases"].as_array_mut().unwrap() {
        case["prompt"] = Value::Null;
    }
    let expected: Vec<_> = (1..=5)
        .map(|n| (Some(n), Refusal::Format("cases")))
        .collect();
    assert_eq!(faults(&prepared, &all), expected);
    let mut pairs = good.clone();
    for (case, other) in [(3, 0), (4, 1)] {
        pairs["cases"][case]["canary"] = pairs["cases"][other]["canary"].clone();
    }
    let expected = [case(4, "duplicate"), case(5, "duplicate")];
    assert_eq!(faults(&prepared, &pairs), expected);
    let mut many = good.clone();
    many["cases"] = json!(vec![&good["cases"][0]; 1001]);
    let limit = Refusal::Limit("cases");
    assert_eq!(faults(&prepared, &many), [(None, limit.clone())]);
    many["cases"] = json!([]);
    assert_eq!(faults(&prepared, &many), [(None, limit)]);
}

#[test]
fn an_escaped_marker_cannot_hide_a_copy_of_the_file() {
    let prepared = Prepared::load();
    let good = document(&prepared);
    let marker = good["cases"][2]["canary"].as_str().unwrap();
    let escaped = marker.replacen('-', "\\u002d", 1);
    let text = good.to_string();
    let read = |text: &str| {
        let file = Authored::read(text.as_bytes()).unwrap();
        let tree = prepared.fixture.tree().unwrap();
        assert_eq!(file.document(), &good);
        let found = file.examine(tree, prepared.parts.clone(), &pin(&prepared));
        found.err().unwrap_or_default()
    };
    assert_eq!(read(&text), []);
    let found = read(&text.replace(marker, &escaped));
    let [fault] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!((fault.case, fault.why.clone()), case(3, "canary"));
    assert!(fault.detail.contains("JSON escapes") && fault.task == good["cases"][2]["task_id"]);
}

#[test]
fn a_copy_of_the_file_in_the_project_is_found() {
    let mut prepared = Prepared::load();
    let written = document(&prepared);
    let mut copy = written.clone();
    copy["cases"][3]["prompt"] = json!("changed later");
    // Named like a part of a case, but it is a file.
    prepared.fixture.0["project"]["prompt"] = json!(copy.to_string());
    let origin = json!({"vcs":"git","source":"commit","history":"full"});
    let archives = crate::suite::fixture::archives();
    let mut prepared = Prepared::of(prepared.fixture, &origin, archives, None);
    let place = Refusal::Leak("prompt".into());
    let expected = (1..=5).map(|n| (Some(n), place.clone()));
    let expected: Vec<_> = expected.collect();
    assert_eq!(faults(&prepared, &written), expected);
    // Each case is named, even if the probe has the marker of another one.
    let marker = written["cases"][2]["canary"].as_str().unwrap();
    prepared.pin["probe"] = json!({"rust_source":format!("// {marker}\nfn main() {{}}")});
    assert_eq!(faults(&prepared, &written), expected);
}

#[test]
fn a_probe_needs_the_marker_of_any_case() {
    let mut prepared = Prepared::load();
    let written = document(&prepared);
    let marker = written["cases"][2]["canary"].as_str().unwrap();
    let mut with = |source: String| {
        prepared.pin["probe"] = json!({"rust_source":source});
        faults(&prepared, &written)
    };
    assert_eq!(with(format!("// {marker}\nfn main() {{}}")), []);
    let missing = Refusal::Config("probe marker");
    assert_eq!(with("fn main() {}".into()), [(None, missing)]);

    // Faults of other cases do not wait for the marker.
    prepared.pin["probe"] = json!({"rust_source":format!("// {marker}\nfn main() {{}}")});
    let tests = json!({"target":"rates","names":["small"]});
    prepared.pin["regression"] = tests;
    let expected: Vec<_> = (1..=5).map(|n| case(n, "project_tests")).collect();
    assert_eq!(faults(&prepared, &written), expected);
    prepared.pin["regression"] = Value::Null;

    // The marker can belong to the case that nobody could read.
    let mut unreadable = written.clone();
    unreadable["cases"][2]["prompt"] = json!(1);
    prepared.pin["probe"] = json!({"rust_source":format!("// {marker}\nfn main() {{}}")});
    let found = faults(&prepared, &unreadable);
    assert_eq!(found, [(Some(3), Refusal::Format("cases"))]);
}

#[test]
fn a_wrong_preparation_is_named_before_the_cases() {
    let mut prepared = Prepared::load();
    let mut written = document(&prepared);
    written["cases"][0]["extra"] = json!(1);
    prepared.parts.packages = Tree::default();
    let found = faults(&prepared, &written);
    assert!(
        matches!(found[0], (None, Refusal::Prepared(_))),
        "{found:?}"
    );
    assert_eq!(found[1..], [(Some(1), Refusal::Format("cases"))]);
}

#[test]
fn a_fault_in_the_shape_names_its_place() {
    let good = document(&Prepared::load());
    let read = |change: &dyn Fn(&mut Value)| {
        let mut bad = good.clone();
        change(&mut bad);
        let file = Authored::read(bad.to_string().as_bytes());
        let found = file.map_or_else(|faults| faults, |file| file.faults().to_vec());
        let [fault] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!(fault.why, Refusal::Format("cases"));
        let task = if fault.case.is_some() { "zero" } else { "" };
        assert!(fault.task == task || fault.task == "Zero", "{fault:?}");
        (fault.case, fault.detail.clone())
    };
    let row = |change: &dyn Fn(&mut Value)| {
        let (position, text) = read(&|file| change(&mut file["cases"][1]));
        assert_eq!(position, Some(2));
        text
    };
    let remove = |value: &mut Value, name: &str| {
        value.as_object_mut().unwrap().remove(name).unwrap();
    };
    assert_eq!(
        row(&|case| remove(case, "prompt")),
        "missing field `prompt`"
    );
    assert_eq!(
        row(&|case| remove(&mut case["checks"][1], "expected")),
        "checks, number 2: missing field `expected`"
    );
    assert_eq!(
        row(&|case| remove(&mut case["requirements"][0], "weight")),
        "requirements, number 1: missing field `weight`"
    );
    assert_eq!(
        row(&|case| remove(&mut case["partial"]["src/rates.def"], "exec")),
        "partial, file src/rates.def: missing field `exec`"
    );
    assert!(row(&|case| case["task_id"] = json!("Zero")).starts_with("an identifier has 1 to 64"));
    assert!(row(&|case| case["regression"] = Value::Null).ends_with("can be left out is null"));
    // Tests have no order, but one name twice is a mistake.
    let mut named = good.clone();
    let tests = |names| json!({"target":"rates","names":names});
    named["verifier"]["project_tests"] = tests(["small", "large"]);
    let file = Authored::parse(named.clone()).ok().unwrap();
    assert_eq!(file.document(), &named);
    let sorted: Vec<_> = file.verifier().project_tests.iter().collect();
    assert_eq!(json!(sorted), json!([tests(["large", "small"])]));
    let (position, text) =
        read(&|file| file["verifier"]["project_tests"] = tests(["small", "small"]));
    assert!(position.is_none() && text.contains("twice"), "{text}");
    // A list in place of an object would have no names to check.
    assert!(row(&|case| case["task"] = json!(["prices", "fixes", 1, "bug"])).contains("a list"));

    let (position, text) = read(&|file| file["format"] = json!("authored-cases-2"));
    assert_eq!(
        (position, &*text),
        (None, "this version reads authored-cases-1 only")
    );
    let (position, text) = read(&|file| file["verifier"]["timeout"] = json!(1));
    assert!(
        position.is_none() && text.starts_with("verifier: unknown field `timeout`"),
        "{text}"
    );
    let twice = br#"{"format":"authored-cases-1","format":"authored-cases-1"}"#;
    let detail = |bytes| {
        let found = Authored::read(bytes).err().unwrap();
        assert_eq!((found.len(), &found[0].why), (1, &Refusal::Format("json")));
        found[0].detail.clone()
    };
    assert!(detail(twice).starts_with("a key is repeated"));
    assert_eq!(
        detail(b"{\n\"format\" 1}"),
        "expected `:` at line 2 column 10"
    );
}

/// Fails every edit in the way that needs the most calls.
struct Broken {
    base: String,
    pin: Value,
    calls: usize,
}
impl Driver for Broken {
    fn identity(&self) -> String {
        digest(&self.pin)
    }
    fn verifier(&self) -> Option<Value> {
        Some(self.pin.clone())
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], _: u64) -> Observation {
        self.calls += 1;
        if tree.digest() != self.base {
            return Observation::Broken;
        }
        let rows = queries.iter().map(|query| (query.check_id.into(), None));
        Observation::Answers(rows.collect())
    }
}

#[test]
fn an_outline_names_the_most_calls_and_what_guards_old_behavior() {
    let prepared = Prepared::load();
    let mut written = document(&prepared);
    written["cases"][1]["regression_checks"] = json!(["project_tests"]);
    let file = Authored::parse(written.clone()).ok().unwrap();
    let kinds: Vec<_> = file.outlines().map(|case| case.regression).collect();
    assert_eq!(kinds[..2], [Regression::External, Regression::CoResident]);
    for case in written["cases"].as_array_mut().unwrap() {
        let open = case["regression_checks"].as_array().unwrap().is_empty();
        assert_eq!(open, case.get("regression").is_none());
    }
    let bare = kinds.iter().filter(|kind| **kind == Regression::None);
    let without = written["cases"].as_array().unwrap().iter();
    let without = without.filter(|case| case.get("regression").is_none());
    assert_eq!(bare.count(), without.count());

    let good = document(&prepared);
    let file = Authored::parse(good.clone()).ok().unwrap();
    for (n, case) in (1..).zip(good["cases"].as_array().unwrap()) {
        let one = file.clone().select(&[n].into()).unwrap();
        let mut driver = Broken {
            base: prepared.fixture.tree().unwrap().digest().into(),
            pin: prepared.pin.clone(),
            calls: 0,
        };
        let environment = prepared.environment(&mut driver).unwrap();
        assert_eq!(driver.calls, HEALTH_CALLS);
        let cases = one.import(environment, &set()).unwrap();
        cases.validate(&mut driver, SEED).unwrap();
        let [outline] = one.outlines().collect::<Vec<_>>().try_into().ok().unwrap();
        assert_eq!(outline.most_calls, driver.calls - HEALTH_CALLS);
        assert_eq!(outline.position, n);
        assert_eq!(outline.task, case["task_id"]);
        assert_eq!(outline.questions, case["checks"].as_array().unwrap().len());
    }
}

#[test]
fn a_selection_keeps_its_places_and_has_a_name_of_its_own() {
    let written = document(&Prepared::load());
    let file = Authored::parse(written.clone()).ok().unwrap();
    let select = |file: &Authored, places: &[usize]| {
        let places = places.iter().copied().collect();
        file.clone().select(&places)
    };
    let two = select(&file, &[2, 5]).unwrap();
    let places: Vec<_> = two.tasks().map(|(n, _)| n).collect();
    assert_eq!(places, [2, 5]);
    assert!(select(&file, &[2, 6]).is_none() && select(&two, &[1]).is_none());
    let names = [&file, &two, &select(&file, &[2]).unwrap()].map(Authored::digest);
    assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), 3);
    assert_eq!(names[1], select(&file, &[5, 2]).unwrap().digest());

    // Only what the selection contains counts.
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut other = written.clone();
        change(&mut other);
        let other = Authored::parse(other).ok().unwrap();
        select(&other, &[2, 5]).unwrap().digest() == names[1]
    };
    assert!(changed(&|file| file["cases"][0]["prompt"] = json!("other")));
    assert!(!changed(&|file| file["cases"][1]["prompt"] = json!("other")));
    assert!(!changed(
        &|file| file["verifier"]["question_timeout_seconds"] = json!(3)
    ));
}

#[test]
fn a_verifier_keeps_the_prepared_limits_unless_the_file_names_others() {
    let mut own: Verifier =
        serde_json::from_value(json!({"probe":"executable","question_timeout_seconds":2})).unwrap();
    assert_eq!(own.limits(&LIMITS), Ok(LIMITS));
    own.memory_mib = Some(1024);
    own.timeout_seconds = Some(90);
    let more = Limits {
        memory_bytes: 1 << 30,
        scratch_bytes: 512 << 20,
        timeout_seconds: 90,
        ..LIMITS
    };
    assert_eq!(own.limits(&LIMITS), Ok(more));
    own.memory_mib = Some(u64::MAX);
    assert_eq!(own.limits(&LIMITS), Err(Refusal::Config("verifier limits")));
}

#[test]
fn the_example_fits_the_small_library_it_was_written_for() {
    let example = include_bytes!("../authored.example.json");
    let file = Authored::read(example).unwrap();
    assert!(file.faults().is_empty());
    let tasks: Vec<_> = file.tasks().collect();
    assert_eq!(tasks, [(1, "free_tenth"), (2, "price_cap")]);
    let markers: BTreeSet<_> = file.cases.iter().map(|(_, case)| &case.canary).collect();
    assert_eq!(markers.len(), 2);

    let mut prepared = Prepared::load();
    let source = "pub fn cost(n: usize) -> usize {\n    n * 7\n}\n";
    let mut project = prepared.fixture.tree().unwrap().files().clone();
    project.insert("src/lib.rs".into(), File::new(false, source.as_bytes()));
    prepared.fixture.0["project"]["src/lib.rs"] = json!(source);
    let origin = json!({"vcs":"plain","source":"working_tree","history":"none"});
    let archives = crate::suite::fixture::archives();
    let prepared = Prepared::of(prepared.fixture, &origin, archives, None);
    let examined = file.examine(
        Tree::new(project).unwrap(),
        prepared.parts.clone(),
        &pin(&prepared),
    );
    assert_eq!(examined, Ok(()));
}
