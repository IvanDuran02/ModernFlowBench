use super::{
    fixture::{Fixture, Parcel, SEED, request, subscription_request, text},
    plan::order,
    *,
};
use proptest::{collection::vec, prelude::*};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Passes observations through a change that depends on the call number.
struct Faulty<F>(usize, F);

impl<F: FnMut(usize, Observation) -> Observation> Driver for Faulty<F> {
    fn identity(&self) -> String {
        Parcel.identity()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        self.0 += 1;
        (self.1)(self.0, Parcel.observe(tree, queries, seed))
    }
}

/// Kept documents with this `format` or `kind`.
fn documents(objects: &Objects, name: &str) -> Vec<Value> {
    let documents = objects
        .iter()
        .map(|(_, bytes)| serde_json::from_slice::<Value>(bytes));
    let documents = documents.filter_map(|document| document.ok());
    documents
        .filter(|d| d["format"] == name || d["kind"] == name)
        .collect()
}

/// The observation document behind a digest.
fn seen(objects: &Objects, id: &Value) -> Value {
    let bytes = objects.get(id.as_str().unwrap()).unwrap();
    let document: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(document["format"], "observation-1");
    document["seen"].clone()
}

/// Only one case, so that a test can blame it.
fn alone(task: &str) -> Fixture {
    let mut fixture = Fixture::load();
    let cases = fixture.0["cases"].as_array_mut().unwrap();
    cases.retain(|case| case["candidate"]["task_id"] == task);
    fixture
}

fn rejection(fixture: &Fixture, driver: &mut dyn Driver) -> Option<&'static str> {
    let cases = fixture.import(driver).unwrap();
    match cases.validate(driver, SEED).unwrap().freeze() {
        Ok(_) => None,
        Err(Refusal::NoEligibleCase(rejected)) => Some(rejected[0].reason),
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn every_control_fails_exactly_the_hand_written_checks() {
    let mut fixture = Fixture::load();
    let suite = fixture.suite(&mut Parcel).unwrap();
    let mut found = BTreeMap::<String, BTreeMap<String, Vec<String>>>::new();
    for evidence in documents(suite.objects(), "control-evidence-1") {
        let candidate = evidence["candidate_id"].as_str().unwrap();
        let task = candidate.strip_prefix("candidate_").unwrap();
        let checks = fixture.case(task, "oracle")["checks"].clone();
        let checks = checks.as_array().unwrap().iter();
        assert_eq!(evidence["runs"][0], evidence["runs"][1]);
        let answers = seen(suite.objects(), &evidence["runs"][0])["answers"].clone();
        let wrong = checks
            .zip(answers.as_array().unwrap())
            .filter_map(|(check, answer)| {
                assert_eq!(check["check_id"], answer[0]);
                (check["expected"] != answer[1]).then(|| check["check_id"].as_str().unwrap().into())
            });
        let mut wrong: Vec<_> = wrong.collect();
        wrong.sort();
        let control = evidence["control_id"].as_str().unwrap();
        found
            .entry(task.into())
            .or_default()
            .insert(control.into(), wrong);
    }
    assert_eq!(json!(found), fixture.0["expected"]["failed"]);

    let rejected = suite.rejected().iter();
    let rejected: BTreeMap<_, _> = rejected.map(|r| (&r.candidate_id, r.reason)).collect();
    assert_eq!(json!(rejected), fixture.0["expected"]["rejected"]);
    assert_eq!(
        suite.tasks().collect::<Vec<_>>(),
        ["bulk", "heavy", "letter", "zero"]
    );
}

#[test]
fn only_the_edits_that_a_case_has_to_accept_are_solutions() {
    let f = Fixture::load();
    let base = f.tree().unwrap();
    let edited = |case: &Value, id: &str| {
        let mut files = base.files().clone();
        for (path, file) in case["solutions"][id].as_object().unwrap() {
            let data = file["data"].as_str().unwrap();
            let file = File::new(file["exec"] == true, data.as_bytes());
            files.insert(path.clone(), file);
        }
        Tree::new(files).unwrap().digest().to_owned()
    };
    let suite = f.suite(&mut Parcel).unwrap();
    let left = suite.rejected().iter().map(|row| &*row.candidate_id);
    let left: Vec<_> = left.collect();
    assert_eq!(left, ["candidate_settled"]);
    let cases = f.0["cases"].as_array().unwrap().iter().map(|case| {
        let id = case["candidate"]["candidate_id"].as_str().unwrap();
        let edits = ["reference", "alternative"].map(|id| edited(case, id));
        (id, edits.to_vec())
    });
    let cases = cases.filter(|(id, _)| !left.contains(id));
    // A suite has its cases in the order of their tasks.
    let found = suite.solutions().map(|(id, _, edits)| (id, edits));
    assert_eq!(found.collect::<BTreeMap<_, _>>(), cases.collect());
    for (id, questions, _) in suite.solutions() {
        let cases = f.0["cases"].as_array().unwrap();
        let case = cases
            .iter()
            .find(|case| case["candidate"]["candidate_id"] == *id);
        let checks = case.unwrap()["oracle"]["checks"].as_array().unwrap();
        let checks = checks
            .iter()
            .map(|check| [&check["check_id"], &check["input"]]);
        let questions = questions.iter().map(|query| [query.check_id, query.input]);
        assert!(questions.eq(checks.map(|row| row.map(|text| text.as_str().unwrap()))));
    }
}

#[test]
fn python_and_rust_agree_on_candidate_digests() {
    let fixture = Fixture::load();
    let pinned = fixture.0["cases"].as_array().unwrap().iter();
    let pinned: Value = pinned.map(|case| case["candidate"].clone()).collect();
    assert_eq!(fixture.manifest().0, pinned);
}

#[test]
fn oracles_that_cannot_tell_edits_apart_are_rejected() {
    const BASE: &str = "UPTO(5, \"4\")\nUPTO(20, \"9\")\n";
    let rates = |rows: &str| json!({"src/rates.def":text(rows)});
    let with = |more: &str| rates(&format!("{BASE}{more}"));
    let check = |fixture: &mut Fixture, n: usize, expected: &str| {
        fixture.case("heavy", "oracle")["checks"][n]["expected"] = json!(expected);
    };
    let control = |fixture: &mut Fixture, id: &str, files: Value| {
        fixture.case("heavy", "solutions")[id] = files;
    };
    type Change<'a> = Box<dyn Fn(&mut Fixture) + 'a>;
    let table: Vec<(Option<&str>, Change)> = vec![
        (None, Box::new(|_| ())),
        // An oracle that accepts the unchanged project proves nothing.
        (
            Some("already_met"),
            Box::new(|f| {
                check(f, 0, "refused\n");
                check(f, 1, "refused\n");
            }),
        ),
        // So does one that already fails on behavior it should protect.
        (Some("base_regression"), Box::new(|f| check(f, 3, "5\n"))),
        (
            Some("reference_rejected"),
            Box::new(|f| check(f, 2, "15\n")),
        ),
        (
            Some("reference_rejected"),
            Box::new(|f| control(f, "reference", with("UPTO(30, 15)\n"))),
        ),
        (
            Some("alternative_rejected"),
            Box::new(|f| control(f, "alternative", with("UPTO(28, \"15\")\n"))),
        ),
        (
            Some("partial_accepted"),
            Box::new(|f| control(f, "partial", with("UPTO(30, \"15\")\n// Done.\n"))),
        ),
        (
            Some("partial_unchanged"),
            Box::new(|f| control(f, "partial", with("// Later.\n"))),
        ),
        (
            Some("partial_unchanged"),
            Box::new(|f| control(f, "partial", with("UPTO(\n"))),
        ),
        // The regression edit must break something, and only that.
        (
            Some("regression_missed"),
            Box::new(|f| control(f, "regression", with("UPTO(30, \"15\")\n// Safe.\n"))),
        ),
        (
            Some("regression_missed"),
            Box::new(|f| control(f, "regression", rates("UPTO(9, \"9\")\n"))),
        ),
        (
            Some("regression_missed"),
            Box::new(|f| control(f, "regression", rates("UPTO(\n"))),
        ),
    ];
    for (row, (expected, change)) in table.into_iter().enumerate() {
        let mut fixture = alone("heavy");
        change(&mut fixture);
        assert_eq!(rejection(&fixture, &mut Parcel), expected, "row {row}");
    }

    // The letter task also asks for a new title and has an optional part. No
    // correct solution may leave one of them out.
    let letter = |change: &dyn Fn(&mut Value)| {
        let mut fixture = alone("letter");
        change(fixture.case("letter", "solutions"));
        rejection(&fixture, &mut Parcel)
    };
    let drop_title = |edit: &mut Value| drop(edit.as_object_mut().unwrap().remove("README.md"));
    assert_eq!(letter(&|_| ()), None);
    assert_eq!(
        letter(&|s| drop_title(&mut s["reference"])),
        Some("reference_rejected")
    );
    assert_eq!(
        letter(&|s| drop_title(&mut s["alternative"])),
        Some("alternative_rejected")
    );
    let price = rates("UPTO(1, \"2\")\nUPTO(5, \"4\")\nUPTO(20, \"9\")\n")["src/rates.def"].clone();
    assert_eq!(
        letter(&|s| s["reference"]["src/rates.def"] = price.clone()),
        Some("reference_rejected")
    );
    // The harmful edit may break existing behavior and nothing else.
    let harmful = rates("UPTO(5, \"2\")\nUPTO(20, \"9\")\n")["src/rates.def"].clone();
    assert_eq!(
        letter(&|s| s["regression"]["src/rates.def"] = harmful.clone()),
        Some("regression_missed")
    );
    assert_eq!(
        letter(&|s| drop_title(&mut s["regression"])),
        Some("regression_missed")
    );
}

#[test]
fn driver_faults_never_become_evidence() {
    use Observation::{Answers, Broken, Lost};
    // Two calls check the environment. Two more run the unchanged project.
    let fixture = alone("heavy");
    let reject = |at: usize, change: fn(Vec<(String, Option<String>)>) -> Observation| {
        let mut driver = Faulty(0, move |n, seen| match seen {
            Answers(answers) if n >= at => change(answers),
            seen => seen,
        });
        rejection(&fixture, &mut driver)
    };
    for at in 3..=12 {
        assert_eq!(reject(at, |_| Lost), Some("unverified"));
        // The toolchain dies, so the replayed unchanged project breaks too.
        assert_eq!(reject(at, |_| Broken), Some("unverified"));
        let faults: [fn(Vec<_>) -> Observation; 5] = [
            |_| Answers(vec![]),
            |mut answers| {
                answers.swap(0, 1);
                Answers(answers)
            },
            |mut answers| {
                answers[1] = answers[0].clone();
                Answers(answers)
            },
            |mut answers| {
                answers.push(answers[0].clone());
                Answers(answers)
            },
            |mut answers| {
                answers[0].1 = Some("9".repeat((64 << 10) + 1));
                Answers(answers)
            },
        ];
        for fault in faults {
            assert_eq!(reject(at, fault), Some("unverified"));
        }
    }
    // One different answer between two runs of the same control.
    for at in 3..=12 {
        let mut driver = Faulty(0, |n, seen| match seen {
            Answers(mut answers) if n == at => {
                answers[4].1 = None;
                Answers(answers)
            }
            seen => seen,
        });
        assert_eq!(rejection(&fixture, &mut driver), Some("unstable"), "{at}");
    }
    for at in 1..=2 {
        let mut driver = Faulty(0, |n, seen| if n == at { Broken } else { seen });
        let environment = fixture.environment(&mut driver);
        assert_eq!(environment.err(), Some(Refusal::Unhealthy));
    }
}

/// The heavy case under `count` different names.
fn repeated(count: usize) -> Fixture {
    let mut fixture = alone("heavy");
    let case = fixture.0["cases"][0].clone();
    let cases = (0..count).map(|n| {
        let mut case = case.clone();
        case["candidate"]["candidate_id"] = json!(format!("candidate_{n}"));
        case["candidate"]["task_id"] = json!(format!("task_{n}"));
        for part in ["oracle", "solutions"] {
            case[part]["canary"] = json!(format!("mfb-canary-{n:032}"));
        }
        case
    });
    fixture.0["cases"] = cases.collect();
    fixture
}

#[test]
fn a_flood_of_answers_stops_before_it_fills_the_memory() {
    let fixture = repeated(100);
    let calls = |letter: &'static str| {
        // Different every time, so that no two answers can share a document.
        let mut driver = Faulty(0, |n, seen| match seen {
            Observation::Answers(answers) => {
                let text = format!("{}{n:04}", letter.repeat((64 << 10) - 4));
                let long = |(id, _)| (id, Some(text.clone()));
                Observation::Answers(answers.into_iter().map(long).collect())
            }
            seen => seen,
        });
        let cases = fixture.import(&mut driver).unwrap();
        let found = cases.validate(&mut driver, SEED);
        assert_eq!(found.err(), Some(Refusal::Limit("answers")));
        driver.0 - 2
    };
    // Six answers of 64 KiB per call, so 32 MiB have no room for call 86.
    assert_eq!(calls("9"), 86);
    // What counts is the size in a document. JSON needs six bytes for this.
    assert_eq!(calls("\u{1}"), 15);

    // Bytes that are also stored for another reason still count.
    let mut fixture = repeated(100);
    let long = |n: usize, seen| match seen {
        Observation::Answers(answers) => {
            let text = format!("{}{n:04}", "9".repeat((64 << 10) - 4));
            let long = |(id, _)| (id, Some(text.clone()));
            Observation::Answers(answers.into_iter().map(long).collect())
        }
        seen => seen,
    };
    let answers = fixture.case("task_0", "oracle")["checks"].clone();
    let answers = answers.as_array().unwrap().iter();
    let answers = answers.map(|c| (c["check_id"].as_str().unwrap().into(), None));
    let first = long(3, Observation::Answers(answers.collect()));
    let copy = json!({"format":"observation-1","seen":first}).to_string();
    fixture.0["project"]["docs/copy.json"] = json!(copy);
    let mut driver = Faulty(0, long);
    let cases = fixture.import(&mut driver).unwrap();
    let found = cases.validate(&mut driver, SEED);
    assert_eq!(found.err(), Some(Refusal::Limit("answers")));
    assert_eq!(driver.0 - 2, 86);
}

#[test]
fn equal_observations_are_stored_once() {
    let suite = |count| repeated(count).suite(&mut Parcel).unwrap();
    let observations = |suite: &Suite| documents(suite.objects(), "observation-1").len();
    // The health check and one per control. Both correct solutions agree.
    assert_eq!(observations(&suite(1)), 1 + 4);
    assert_eq!(observations(&suite(20)), 1 + 4);
}

/// The author of a rejected case learns why, but the suite keeps the same
/// bytes as without a reason.
#[test]
fn a_reason_is_told_but_never_frozen() {
    let suite = |at: usize, what: &Observation| {
        let what = what.clone();
        let mut driver = Faulty(0, move |n, seen| if n == at { what.clone() } else { seen });
        Fixture::load().suite(&mut driver).unwrap()
    };
    let ghost = &Observation::Unresolved("ghost".into());
    let (broken, lost, unlinked) = (
        &Observation::Broken,
        &Observation::Lost,
        &Observation::Unlinked,
    );
    // Two calls check the project, two run the original project as a control
    // and two the partial solution. The next one is the correct solution.
    for (what, plain, says) in [
        (unlinked, lost, "separate program"),
        (ghost, broken, "`ghost`"),
        (
            &Observation::Outside(Outside::Processors(42)),
            lost,
            "42% of the processors",
        ),
        (
            &Observation::Outside(Outside::Memory),
            lost,
            "no memory left",
        ),
        (
            &Observation::Stopped(Limit::Time),
            lost,
            "reached its time limit",
        ),
        (
            &Observation::Stopped(Limit::Memory),
            lost,
            "reached its memory limit",
        ),
        (
            &Observation::Stopped(Limit::Processes),
            lost,
            "the limit on processes and threads",
        ),
        (
            &Observation::Broken.refused(1024),
            broken,
            "all 1024 processes and threads that the verifier allows, so the build does not count.",
        ),
    ] {
        let (told, plain) = (suite(7, what), suite(7, plain));
        assert_eq!(told.digest(), plain.digest());
        assert!(told.objects() == plain.objects());
        let details = |suite: &Suite| -> Vec<_> {
            let rows = suite.rejected().iter();
            rows.filter_map(|r| r.detail.clone()).collect()
        };
        let [detail] = &details(&told)[..] else {
            panic!("one rejected case has a reason")
        };
        assert!(
            detail.starts_with("reference: ") && detail.contains(says),
            "{detail}"
        );
        assert!(details(&plain).is_empty());
        let objects = told.objects().clone();
        let copy = Suite::reopen(told.digest(), |id| Some(objects.get(id)?.to_vec())).unwrap();
        assert!(details(&copy).is_empty());
    }
}

#[test]
fn a_refused_process_keeps_the_result_and_adds_its_reason() {
    let rows = vec![("a".to_owned(), None)];
    let refused = |answers| {
        Observation::Refused(Refused {
            processes: 9,
            answers,
        })
    };
    for (seen, expected) in [
        (Observation::Answers(rows.clone()), refused(Some(rows))),
        (Observation::Broken, refused(None)),
        (Observation::Unresolved("ghost".into()), refused(None)),
        // These decide nothing about the edit, and they have their own reason.
        (Observation::Lost, Observation::Lost),
        (Observation::Unlinked, Observation::Unlinked),
        (
            Observation::Outside(Outside::Memory),
            Observation::Outside(Outside::Memory),
        ),
        (
            Observation::Stopped(Limit::Time),
            Observation::Stopped(Limit::Time),
        ),
    ] {
        assert_eq!(seen.refused(9), expected);
    }
}

#[test]
fn an_observation_with_a_reason_needs_its_own_format_and_evidence() {
    let load = |documents: &[Value], explained| {
        let mut objects = Objects::default();
        let row = |document| json!({"request_digest":"0".repeat(64),"seen_digest":objects.keep(document)});
        let calls: Vec<_> = documents.iter().map(row).collect();
        let calls: Vec<driver::Call> = serde_json::from_value(json!(calls)).unwrap();
        let object = &mut |id: &str| Some(objects.get(id)?.to_vec());
        driver::Replay::load("driver", &calls, explained, object).is_ok()
    };
    let one = |seen: Value| json!({"format":"observation-1","seen":seen});
    let two = |seen: Value| json!({"format":"observation-2","seen":seen});
    let answers = json!({"answers":[["a", null]]});
    for plain in [json!("broken"), json!("lost"), answers] {
        assert!(load(&[one(plain.clone())], false));
        assert!(!load(&[one(plain.clone())], true));
        assert!(!load(&[two(plain.clone())], false));
        assert!(!load(&[two(plain.clone())], true));
        assert!(load(&[one(plain), two(json!("unlinked"))], true));
    }
    for (seen, valid) in [
        (json!("unlinked"), true),
        (json!({"unresolved":"ghost-2_x"}), true),
        (json!({"unresolved":"g".repeat(64)}), true),
        (json!({"unresolved":"g".repeat(65)}), false),
        (json!({"unresolved":""}), false),
        (json!({"unresolved":"2x"}), false),
        (json!({"unresolved":"gh ost"}), false),
        (json!("unresolved"), false),
        (json!({"unlinked":"ghost"}), false),
        (json!({"outside":"memory"}), true),
        (json!({"outside":{"processors":0}}), true),
        (json!({"outside":{"processors":100}}), true),
        (json!({"outside":{"processors":101}}), false),
        (json!({"outside":{"processors":-1}}), false),
        (json!({"outside":{"processors":"42"}}), false),
        (json!({"outside":{"memory":42}}), false),
        (json!({"outside":"disk"}), false),
        (json!("outside"), false),
        (json!({"stopped":"time"}), true),
        (json!({"stopped":"memory"}), true),
        (json!({"stopped":"processes"}), true),
        (json!({"stopped":"disk"}), false),
        (json!("stopped"), false),
        (json!({"refused":{"processes":1,"answers":null}}), true),
        (
            json!({"refused":{"processes":1024,"answers":[["a","1"],["b",null]]}}),
            true,
        ),
        (json!({"refused":{"processes":0,"answers":null}}), false),
        (json!({"refused":{"processes":1025,"answers":null}}), false),
        // Nothing is missing, so this is no reason.
        (
            json!({"refused":{"processes":1024,"answers":[["a","1"]]}}),
            false,
        ),
        (json!({"refused":{"processes":1024,"answers":[]}}), false),
        (json!({"refused":{"answers":null}}), false),
        (
            json!({"refused":{"processes":1024,"answers":null,"by":"edit"}}),
            false,
        ),
        (json!("refused"), false),
    ] {
        assert_eq!(load(&[two(seen.clone())], true), valid, "{seen}");
        assert!(!load(&[two(seen.clone())], false), "{seen}");
        assert!(!load(&[one(seen.clone())], true), "{seen}");
        assert!(!load(&[one(seen.clone())], false), "{seen}");
    }
}

#[test]
fn a_driver_without_an_identity_has_changed() {
    /// One of its tools is no longer the approved one.
    struct Gone;
    impl Driver for Gone {
        fn identity(&self) -> String {
            String::new()
        }
        fn observe(&mut self, _: &Tree, _: &[Query<'_>], _: u64) -> Observation {
            panic!("nothing runs with it")
        }
    }
    let refused = Fixture::load().environment(&mut Gone).err();
    assert_eq!(refused, Some(Refusal::Driver));
}

#[test]
fn evidence_from_another_driver_is_refused() {
    struct Other;
    impl Driver for Other {
        fn identity(&self) -> String {
            hash(b"other")
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            Parcel.observe(tree, queries, seed)
        }
    }
    let cases = Fixture::load().import(&mut Parcel).unwrap();
    let validated = cases.validate(&mut Other, SEED);
    assert_eq!(validated.err(), Some(Refusal::Driver));

    /// The toolchain is replaced during one call, with the same answers.
    struct Updated(usize);
    impl Driver for Updated {
        fn identity(&self) -> String {
            [hash(b"new"), Parcel.identity()][usize::from(self.0 > 0)].clone()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            self.0 = self.0.saturating_sub(1);
            Parcel.observe(tree, queries, seed)
        }
    }
    let fixture = alone("heavy");
    let components = fixture.0["components"].to_string();
    let suite = fixture.suite(&mut Parcel).unwrap();
    // Two calls for the environment, ten for five controls and six for three
    // arms. The update can hit any of them.
    for calls in 1..=2 {
        let found = fixture.environment(&mut Updated(calls)).err();
        assert_eq!(found, Some(Refusal::Driver));
    }
    for calls in 1..=10 {
        let cases = fixture.import(&mut Parcel).unwrap();
        let found = cases.validate(&mut Updated(calls), SEED).err();
        assert_eq!(found, Some(Refusal::Driver));
    }
    for calls in 1..=6 {
        let found = suite.propose(components.as_bytes(), request(), &mut Updated(calls));
        assert_eq!(found.err(), Some(Refusal::Driver));
    }
    let found = suite.propose(components.as_bytes(), request(), &mut Updated(7));
    assert!(found.is_ok());
}

#[test]
fn imports_bind_every_byte_and_identifier() {
    let import = |fixture: &Fixture| fixture.import(&mut Parcel).err();
    assert_eq!(import(&Fixture::load()), None);

    type Change = fn(&mut Fixture);
    let refused: [(&str, Change); 28] = [
        ("version", |f| {
            f.case("zero", "candidate")["schema_version"] = json!("1.1")
        }),
        ("version", |f| {
            f.case("zero", "candidate")["kind"] = json!("suite")
        }),
        ("version", |f| {
            f.case("zero", "oracle")["format"] = json!("authored-oracle-2")
        }),
        ("version", |f| {
            f.case("zero", "solutions")["format"] = json!("authored-oracle-1")
        }),
        ("environment", |f| {
            f.case("zero", "candidate")["inventory_id"] = json!("inventory_b")
        }),
        ("environment", |f| {
            f.case("zero", "candidate")["environment_id"] = json!("other")
        }),
        ("cutoff", |f| {
            f.case("zero", "candidate")["cutoff"] = json!("verified")
        }),
        ("duplicate", |f| {
            f.case("zero", "candidate")["candidate_id"] = json!("candidate_heavy")
        }),
        ("prompt", |f| *f.case("zero", "prompt") = json!("")),
        ("prompt", |f| *f.case("zero", "prompt") = json!("a\0b")),
        ("prompt", |f| {
            *f.case("zero", "prompt") = json!("a".repeat((64 << 10) + 1))
        }),
        ("canary", |f| {
            f.case("zero", "oracle")["canary"] = json!("mfb-canary-")
        }),
        ("canary", |f| {
            let other = f.case("heavy", "oracle")["canary"].clone();
            f.case("zero", "oracle")["canary"] = other;
        }),
        ("requirements", |f| {
            f.case("zero", "candidate")["requirements"] = json!([])
        }),
        ("requirements", |f| {
            f.case("zero", "candidate")["requirements"][0]["mandatory"] = json!(false);
        }),
        ("requirements", |f| {
            f.case("zero", "candidate")["requirements"][0]["weight"] = json!(0);
        }),
        ("requirements", |f| {
            f.case("zero", "oracle")["task"]["weight"] = json!(0)
        }),
        // A check without a purpose, one without a definition, and one used twice.
        ("checks", |f| {
            f.case("zero", "candidate")["regression_checks"] = json!([])
        }),
        ("checks", |f| {
            f.case("zero", "oracle")["checks"][0]["check_id"] = json!("nil")
        }),
        ("checks", |f| {
            f.case("zero", "candidate")["regression_checks"] = json!(["one", "zero"])
        }),
        ("protected", |f| {
            f.case("zero", "oracle")["protected"] = json!(["../tests/"])
        }),
        ("protected_path", |f| {
            f.case("zero", "oracle")["protected"] = json!(["src/"])
        }),
        // Folders are protected with and without a slash, and so are files.
        ("protected_path", |f| {
            f.case("zero", "oracle")["protected"] = json!(["src"])
        }),
        ("protected_path", |f| {
            f.case("zero", "oracle")["protected"] = json!(["src/rates.def/"])
        }),
        // A file in the place of a folder above it also blocks a path. Neither
        // the project nor an edit may have one.
        ("protected", |f| {
            f.case("zero", "oracle")["protected"] = json!(["README.md/hidden/"])
        }),
        ("protected_path", |f| {
            f.case("zero", "oracle")["protected"] = json!(["tests/deep/hidden"]);
            f.case("zero", "solutions")["reference"]["tests"] = text("");
        }),
        ("protected_path", |f| {
            f.case("zero", "oracle")["protected"] = json!(["tests/deep/hidden/"]);
            f.case("zero", "solutions")["regression"]["tests/deep"] = text("");
        }),
        ("regression_control", |f| {
            f.case("zero", "solutions")["regression"] = json!(null)
        }),
    ];
    for (reason, change) in refused {
        let mut fixture = Fixture::load();
        change(&mut fixture);
        match import(&fixture) {
            Some(Refusal::Case(candidate, found)) => {
                assert_eq!(found, reason);
                assert!(candidate.starts_with("candidate_"));
            }
            other => panic!("{reason}: {other:?}"),
        }
    }

    // Files next to a protected path are no problem, whether or not it exists.
    let mut fixture = Fixture::load();
    let protected = json!(["README.md", "README.md/", "tests/deep/hidden"]);
    fixture.case("zero", "oracle")["protected"] = protected;
    fixture.case("zero", "solutions")["reference"]["tests/deep/shown"] = text("");
    assert_eq!(import(&fixture), None);

    // Each control has to be a different, complete and minimal edit.
    let unchanged = json!({"src/rates.def":text("UPTO(5, \"4\")\nUPTO(20, \"9\")\n")});
    for files in [
        json!({}),
        json!({"src/missing.h":null}),
        unchanged,
        Fixture::load().case("zero", "solutions")["reference"].clone(),
    ] {
        let mut fixture = Fixture::load();
        fixture.case("zero", "solutions")["partial"] = files;
        let expected = Refusal::Case("candidate_zero".into(), "redundant_edit");
        assert_eq!(import(&fixture), Some(expected));
    }

    // Grader files must stay out of everything a worker can read.
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let marker = format!("See {}.", marker.as_str().unwrap());
    let mut fixture = Fixture::load();
    *fixture.case("heavy", "prompt") = json!(marker);
    assert_eq!(import(&fixture), Some(Refusal::Leak("prompt".into())));
    let mut fixture = Fixture::load();
    fixture.0["project"]["docs/notes.md"] = json!(marker);
    assert_eq!(
        import(&fixture),
        Some(Refusal::Leak("docs/notes.md".into()))
    );
    let mut fixture = Fixture::load();
    let name = format!("docs/{marker}");
    fixture.0["project"][&name] = json!("");
    assert_eq!(import(&fixture), Some(Refusal::Leak(name)));

    // An escaped marker decodes to the same text, but nobody would find it.
    for field in ["oracle_digest", "reference_digest"] {
        let (mut manifest, mut blobs) = Fixture::load().manifest();
        let id = manifest[0][field].as_str().unwrap().to_owned();
        let bytes = String::from_utf8(blobs[&id].clone()).unwrap();
        let bytes = bytes.replacen("mfb-canary-", "\\u006dfb-canary-", 1);
        let id = hash(bytes.as_bytes());
        manifest[0][field] = json!(id);
        blobs.insert(id, bytes.into_bytes());
        let environment = Fixture::load().environment(&mut Parcel).unwrap();
        let blob = |id: &str| blobs.get(id).cloned();
        let found = environment.import(manifest.to_string().as_bytes(), blob);
        let expected = Refusal::Case("candidate_heavy".into(), "canary");
        assert_eq!(found.err(), Some(expected), "{field}");
    }

    // The bytes behind each digest are checked, and so is their absence.
    let (manifest, blobs) = Fixture::load().manifest();
    let import = |manifest: Value, blob: &dyn Fn(&str) -> Option<Vec<u8>>| {
        let environment = Fixture::load().environment(&mut Parcel).unwrap();
        environment
            .import(manifest.to_string().as_bytes(), blob)
            .err()
    };
    for id in blobs.keys() {
        let missing = |other: &str| (other != id).then(|| blobs[other].clone());
        assert_eq!(
            import(manifest.clone(), &missing),
            Some(Refusal::Blob(id.clone()))
        );
        let changed = |other: &str| {
            let mut bytes = blobs[other].clone();
            bytes.extend(if other == id { &b" "[..] } else { b"" });
            Some(bytes)
        };
        assert_eq!(
            import(manifest.clone(), &changed),
            Some(Refusal::Blob(id.clone()))
        );
    }
    // Spaces after a document do not change it. Only the size matters here.
    let padded = |size: usize| {
        let mut manifest = manifest.clone();
        let mut bytes = blobs[manifest[0]["oracle_digest"].as_str().unwrap()].clone();
        bytes.resize(size, b' ');
        let id = hash(&bytes);
        manifest[0]["oracle_digest"] = json!(id);
        let blob = |other: &str| Some(if other == id { &bytes } else { &blobs[other] }.clone());
        import(manifest, &blob)
    };
    assert_eq!(padded(MAX_BLOB), None);
    assert_eq!(padded(MAX_BLOB + 1), Some(Refusal::Limit("blob")));
    // Many small values need much more memory than one long text.
    let small = flood().to_string().into_bytes();
    let found = Some(Refusal::Limit("values"));
    assert_eq!(import(flood(), &|_| None), found);
    for field in ["oracle_digest", "reference_digest"] {
        let mut manifest = manifest.clone();
        manifest[0][field] = json!(hash(&small));
        let blob = |id: &str| Some(blobs.get(id).unwrap_or(&small).clone());
        assert_eq!(import(manifest, &blob), found, "{field}");
    }
    // Each file has the largest size, and 16 of them reach the common limit.
    let (mut manifest, mut blobs) = repeated(9).manifest();
    for record in manifest.as_array_mut().unwrap() {
        for field in ["oracle_digest", "reference_digest"] {
            let mut bytes = blobs[record[field].as_str().unwrap()].clone();
            bytes.resize(MAX_BLOB - 1024, b' ');
            record[field] = json!(hash(&bytes));
            blobs.insert(hash(&bytes), bytes);
        }
    }
    let known = |id: &str| blobs.get(id).cloned();
    let eight = json!(manifest.as_array().unwrap()[..8]);
    assert_eq!(import(eight, &known), None);
    assert_eq!(import(manifest, &known), Some(Refusal::Limit("blobs")));

    let (manifest, blobs) = Fixture::load().manifest();
    let known = |id: &str| blobs.get(id).cloned();
    assert_eq!(import(json!({}), &known), Some(Refusal::Format("cases")));
    assert_eq!(import(json!([]), &known), Some(Refusal::Limit("cases")));
    let mut extra = manifest.clone();
    extra[0]["note"] = json!("");
    assert_eq!(import(extra, &known), Some(Refusal::Format("candidate")));
}

#[test]
fn trees_refuse_escapes_and_collisions() {
    let tree = |paths: &[&str]| {
        let file = |path: &&str| (path.to_string(), File::new(false, b""));
        Tree::new(paths.iter().map(file).collect())
    };
    assert!(tree(&["a", "a.b", "b/c", "b/d/e", ".github/x", "ü/…"]).is_ok());
    for path in [
        "",
        "/",
        "/a",
        "a/",
        "a//b",
        ".",
        "./a",
        "..",
        "../a",
        "a/../b",
        ".git/config",
        "a/.GIT/hooks/x",
        "a\0",
        "a\nb",
        &"a".repeat(256),
        &"a/".repeat(65),
    ] {
        assert_eq!(tree(&[path]), Err(Refusal::Path(path.into())), "{path:?}");
    }
    // A path cannot be a file and a folder at the same time.
    for paths in [&["a", "a/b"][..], &["a", "a-b", "a/b/c"]] {
        assert!(matches!(tree(paths), Err(Refusal::Path(_))), "{paths:?}");
    }
    // Contents stay out of assertion and panic messages.
    let secret = File::new(true, b"hunter2");
    assert_eq!(format!("{secret:?}"), format!("1 {}", hash(b"hunter2")));
}

#[test]
fn identifiers_are_checked_when_they_are_decoded() {
    let id = |text: &str| serde_json::from_value::<Id>(json!(text)).is_ok();
    assert!(id("a") && id("a-1_b") && id(&"a".repeat(64)));
    for bad in ["", "1a", "_a", "A", "a.b", "a b", "é", &"a".repeat(65)] {
        assert!(!id(bad), "{bad}");
    }
    let namespace = |text: &str| serde_json::from_value::<Namespace>(json!(text)).is_ok();
    assert!(namespace(&"0f".repeat(16)));
    assert!(!namespace(&"0F".repeat(16)) && !namespace(&"0".repeat(31)));
}

#[test]
fn an_oversized_stack_is_refused() {
    let environment = |count: usize| {
        let mut fixture = Fixture::load();
        fixture.0["stack"] = (0..count).map(|n| json!(format!("part_{n}"))).collect();
        fixture.environment(&mut Parcel).err()
    };
    assert_eq!(environment(1_000), None);
    assert_eq!(environment(1_001), Some(Refusal::Limit("stack")));
}

fn propose(fixture: &Fixture, request: Request) -> Result<Draft> {
    fixture.propose(request, &mut Parcel)
}

/// The plan record of a draft.
fn record(draft: &Draft) -> Value {
    documents(&draft.objects, "plan").remove(0)
}

fn excluded(draft: &Draft) -> Value {
    let rows = draft.excluded().iter();
    json!(
        rows.map(|e| (&e.task_id, e.reason))
            .collect::<BTreeMap<_, _>>()
    )
}

#[test]
fn each_arm_holds_exactly_the_declared_parts() {
    let fixture = Fixture::load();
    let expected = &fixture.0["expected"];
    let draft = propose(&fixture, request()).unwrap();
    let mut dispositions = BTreeMap::<&str, Vec<&Value>>::new();
    for arm in ["bare", "ordinary", "portable_current"] {
        let mut profiles = draft.review()["profiles"].as_array().unwrap().iter();
        let document = profiles.find(|d| d["arm_id"] == arm).unwrap();
        for (id, row) in document["components"].as_object().unwrap() {
            // Everything except a plain "retained" needs an explanation.
            let retained = row["disposition"] == "retained";
            assert_eq!(row["reason"].is_null(), retained, "{id}");
            dispositions
                .entry(id)
                .or_default()
                .push(&row["disposition"]);
        }
    }
    assert_eq!(json!(dispositions), expected["dispositions"]);

    let digest = draft.digest().to_owned();
    let locked = draft.lock(&digest).unwrap();
    let base = fixture.tree().unwrap();
    for (arm, profile) in [
        ("bare", "bare"),
        ("ordinary", "ordinary"),
        ("portable_current", "current"),
    ] {
        let start = locked.start(arm).unwrap();
        assert_eq!(
            json!(start.source.files().keys().collect::<Vec<_>>()),
            expected["source"][profile]
        );
        assert_eq!(
            json!(start.home.files().keys().collect::<Vec<_>>()),
            expected["home"][profile]
        );
        // Profiles remove files. They never change or add one.
        for (path, file) in start.source.files() {
            assert_eq!(base.files().get(path), Some(file));
        }
    }
    assert!(locked.start("current").is_none());
    assert_eq!(
        locked.prompt("zero"),
        fixture.clone().case("zero", "prompt").as_str()
    );
}

/// One value more than an imported document may have.
fn flood() -> Value {
    json!(vec![0; 250_000])
}

#[test]
fn component_documents_cannot_hide_or_smuggle_files() {
    let refused = |change: &dyn Fn(&mut Fixture)| {
        let mut fixture = Fixture::load();
        change(&mut fixture);
        propose(&fixture, request()).err()
    };
    assert_eq!(refused(&|_| ()), None);
    let found = refused(&|f| f.0["components"] = flood());
    assert_eq!(found, Some(Refusal::Limit("values")));

    // Every file that an agent might load needs an owner of the right kind.
    for (id, path) in [
        ("readme", "README.md"),
        ("project_rules", "AGENTS.md"),
        ("rates_skill", ".agents/skills/rates/SKILL.md"),
        ("ticket_service", ".mcp.json"),
    ] {
        let forget = |f: &mut Fixture| {
            let rows = f.0["components"]["components"].as_array_mut().unwrap();
            rows.retain(|row| row["component_id"] != id);
        };
        assert_eq!(refused(&forget), Some(Refusal::Unreviewed(path.into())));
    }
    // A person gets all of them at once. A folder can own several files.
    let mut fixture = Fixture::load();
    let left = |fixture: &Fixture| {
        let tree = fixture.tree().unwrap();
        unreviewed(fixture.0["components"].to_string().as_bytes(), &tree).unwrap()
    };
    assert_eq!(left(&fixture), Vec::<String>::new());
    let rows = &mut fixture.0["components"]["components"];
    let rows = rows.as_array_mut().unwrap();
    rows.retain(|row| row["component_id"] != "readme" && row["component_id"] != "rates_skill");
    assert_eq!(
        left(&fixture),
        [".agents/skills/rates/SKILL.md", "README.md"]
    );
    type Row<'a> = (&'a str, &'a str, Value);
    let home = |path: &str, data: &str| json!({"files":{path:text(data)}});
    let table: [Row; 32] = [
        // Neither of these states may hide that files of the project are gone.
        ("project_rules", "state", json!({"state":"unknown"})),
        (
            "project_rules",
            "state",
            json!({"kind":"defaults","state":"replaced"}),
        ),
        (
            "ticket_service",
            "state",
            json!({"kind":"permissions","state":"replaced"}),
        ),
        (
            "host_permissions",
            "state",
            json!({"paths":[".agents/skills/rates"]}),
        ),
        (
            "ticket_service",
            "state",
            json!({"state":"unknown","material":false}),
        ),
        (
            "project_rules",
            "agent_file",
            json!({"kind":"documentation"}),
        ),
        (
            "rates_skill",
            "agent_file",
            json!({"kind":"documentation","state":"essential"}),
        ),
        ("ticket_service", "runtime_file", json!({"kind":"skill"})),
        (
            "readme",
            "path",
            json!({"paths":["README.md","missing.md"]}),
        ),
        ("readme", "path", json!({"paths":["README"]})),
        ("readme", "path", json!({"paths":["../README.md"]})),
        (
            "readme",
            "claimed_twice",
            json!({"paths":["README.md","README.md"]}),
        ),
        (
            "pricing_docs",
            "claimed_twice",
            json!({"paths":["docs/","README.md"]}),
        ),
        (
            "release_skill",
            "claimed_twice",
            json!({"kind":"instructions","files":{".codex/AGENTS.md":text("")}}),
        ),
        (
            "pricing_docs",
            "duplicate",
            json!({"component_id":"readme"}),
        ),
        ("project_rules", "empty", json!({"paths":[]})),
        ("readme", "empty", json!({"paths":[]})),
        // Services and hooks cannot be mediated yet. Unknown docs are drift.
        ("ticket_service", "state", json!({"state":"available"})),
        ("format_hook", "state", json!({"state":"replaced"})),
        ("project_rules", "state", json!({"state":"essential"})),
        ("model_defaults", "state", json!({"state":"available"})),
        ("readme", "state", json!({"state":"unknown"})),
        ("readme", "state", json!({"state":"blocked_host"})),
        // Home files are text for the agent, nothing that starts programs.
        ("readme", "home_file", home(".codex/README.md", "")),
        ("format_hook", "home_file", home(".codex/hooks.json", "")),
        ("global_rules", "home_file", home(".codex/config.toml", "")),
        (
            "global_rules",
            "home_file",
            home(".claude/skills/a/.mcp.json", ""),
        ),
        ("global_rules", "home_file", home(".bashrc", "")),
        ("global_rules", "credential", home(".codex/auth.json", "")),
        (
            "global_rules",
            "credential",
            home(".claude/.credentials.json", ""),
        ),
        (
            "global_rules",
            "credential",
            home(".codex/skills/a/.env.local", ""),
        ),
        (
            "global_rules",
            "credential",
            home(".codex/AGENTS.md", "-----BEGIN PRIVATE KEY-----"),
        ),
    ];
    for (id, reason, change) in table {
        let found = refused(&|f| {
            let row = f.component(id);
            for (field, value) in change.as_object().unwrap() {
                row[field] = value.clone();
            }
        });
        let owner = change["component_id"].as_str().unwrap_or(id);
        assert_eq!(
            found,
            Some(Refusal::Component(owner.into(), reason)),
            "{id} {change}"
        );
    }
    // Only Markdown in the right place of a known agent folder is accepted.
    for (id, path, accepted) in [
        ("global_rules", ".claude/CLAUDE.md", true),
        ("global_rules", ".cursor/rules/style.mdc", true),
        ("release_skill", ".agents/skills/a/notes/b.md", true),
        ("project_memory", ".claude/projects/a/memory/b.md", true),
        ("global_rules", "AGENTS.md", false),
        ("global_rules", ".codex/random-file", false),
        ("global_rules", ".codex/.bashrc", false),
        ("global_rules", ".codex/rules/default.rules", false),
        ("global_rules", ".codex/history.jsonl", false),
        ("global_rules", ".claude/plugins/a/README.md", false),
        ("global_rules", "mcp.json", false),
        ("global_rules", ".config/autostart/README.desktop", false),
        ("global_rules", ".config/README.md", false),
        ("global_rules", ".codex/skills/a/SKILL.md", false),
        ("global_rules", ".codex/memories/a.md", false),
        ("release_skill", ".codex/skills/a/script.py", false),
        ("release_skill", ".codex/skills/README.md", false),
        ("release_skill", ".codex/README.md", false),
        ("project_memory", ".codex/README.md", false),
        ("project_memory", ".codex/skills/a/memory/b.md", false),
    ] {
        let found = refused(&|f| f.component(id)["files"] = json!({path:text("")}));
        let expected = Refusal::Component(id.into(), "home_file");
        assert_eq!(found, (!accepted).then_some(expected), "{id} {path}");
    }
    let hex = |data: &str| json!({"exec":false,"encoding":"hex","data":data});
    for content in [
        json!({"exec":true,"encoding":"utf8","data":"Prefer small changes.\n"}),
        hex("00ff"),
        hex("6100"),
        hex("ff"),
    ] {
        let found = refused(&|f| {
            f.component("global_rules")["files"][".codex/AGENTS.md"] = content.clone()
        });
        let expected = Refusal::Component("global_rules".into(), "home_file");
        assert_eq!(found, Some(expected), "{content}");
    }
    // Instructions, skills and memory are text. Settings in them do not count.
    let hook = "---\nname: a\nhooks: {}\n---\n";
    for (id, path) in [
        ("release_skill", ".codex/skills/release/SKILL.md"),
        ("global_rules", ".codex/AGENTS.md"),
        ("project_memory", ".codex/memories/parcel.md"),
    ] {
        let found = refused(&|f| f.component(id)["files"][path] = text(hook));
        assert_eq!(found, Some(Refusal::Component(id.into(), "settings")));
    }
    let skill = |f: &mut Fixture| {
        f.0["project"][".agents/skills/rates/SKILL.md"] = json!(hook);
    };
    let settings = Refusal::Component("rates_skill".into(), "settings");
    assert_eq!(refused(&skill), Some(settings.clone()));
    let binary = refused(&|f| f.0["project"][".agents/skills/rates/SKILL.md"] = json!("a\0b"));
    assert_eq!(binary, Some(settings));
    // No arm gets a blocked one, and documentation starts nothing.
    let blocked = refused(&|f| {
        skill(f);
        f.component("rates_skill")["state"] = json!("blocked_host");
    });
    assert_eq!(blocked, None);
    let document = refused(&|f| f.0["project"]["docs/pricing.md"] = json!(hook));
    assert_eq!(document, None);
    // Paths are checked even when no selected arm has a home folder.
    let mut two = request();
    two.portable = false;
    two.config.profiles = vec![Profile::Bare, Profile::Ordinary];
    assert!(propose(&Fixture::load(), two.clone()).is_ok());
    for path in [
        "../.codex/memories/a.md",
        ".codex/AGENTS.md/memories/a.md",
        ".codex/memories/a\nb.md",
    ] {
        for request in [request(), two.clone()] {
            let mut fixture = Fixture::load();
            fixture.component("project_memory")["files"] = json!({path:text("")});
            let found = propose(&fixture, request).err();
            assert_eq!(found, Some(Refusal::Path(path.into())));
        }
    }
    let found = refused(&|f| f.0["components"]["format"] = json!("profile-components-2"));
    assert_eq!(found, Some(Refusal::Format("components")));

    // Even the grader marker of a rejected case stays out of the home folder.
    let marker = Fixture::load().case("settled", "oracle")["canary"].clone();
    let path = ".codex/memories/parcel.md";
    let found = refused(&|f| {
        f.component("project_memory")["files"][path] = text(marker.as_str().unwrap());
    });
    assert_eq!(found, Some(Refusal::Leak(path.into())));

    // The worker gets the name of the model as well.
    let mut named = request();
    named.expected.model_id = Some(marker.as_str().unwrap().to_owned().try_into().unwrap());
    let found = propose(&Fixture::load(), named).err();
    assert_eq!(found, Some(Refusal::Leak("expected.model_id".into())));

    // And its exact spelling, which the short name does not show.
    let mut spelled = subscription_request();
    let route = spelled.config.subscription.as_mut().unwrap();
    route.model = Some(format!("vendor/{}", marker.as_str().unwrap()));
    let found = propose(&Fixture::load(), spelled).err();
    assert_eq!(found, Some(Refusal::Leak("expected.model_id".into())));
}

#[test]
fn an_incomplete_setup_is_never_called_current() {
    let fixture = Fixture::load();
    let full = Request {
        portable: false,
        ..request()
    };
    let missing = serde_json::from_value(fixture.0["expected"]["missing"].clone()).unwrap();
    assert_eq!(
        propose(&fixture, full.clone()).err(),
        Some(Refusal::Incomplete(missing))
    );

    let arms = |draft: &Draft| {
        let plan = record(draft);
        let arms = plan["arms"].as_array().unwrap().iter();
        let arms = arms.map(|a| json!([a["arm_id"], a["profile"], a["treatment"]]));
        (arms.collect::<Value>(), plan["primary"].clone())
    };
    let portable = propose(&fixture, request()).unwrap();
    let (rows, primary) = arms(&portable);
    assert_eq!(
        rows,
        json!([
            ["bare", "bare", "none"],
            ["ordinary", "ordinary", "none"],
            ["portable_current", "ablation", "other"]
        ])
    );
    assert_eq!(
        primary,
        json!({"baseline":"ordinary","treatment":"portable_current"})
    );

    // Without its rules the arm is not the current setup either.
    let mut reduced = Fixture::load().without_material_gaps();
    reduced.component("project_rules")["state"] = json!("blocked_host");
    assert_eq!(
        propose(&reduced, full.clone()).err(),
        Some(Refusal::Incomplete(vec!["project_rules".into()]))
    );

    // The complete setup is another plan with its own confirmation.
    let current = propose(&Fixture::load().without_material_gaps(), full.clone()).unwrap();
    let (rows, primary) = arms(&current);
    assert_eq!(rows[2], json!(["current", "current", "none"]));
    assert_eq!(
        primary,
        json!({"baseline":"ordinary","treatment":"current"})
    );
    assert_eq!(
        portable.lock(current.digest()).err(),
        Some(Refusal::Mismatch)
    );

    // There is nothing to approve when nothing is missing or current is absent.
    assert_eq!(
        propose(&Fixture::load().without_material_gaps(), request()).err(),
        Some(Refusal::Config("portable"))
    );
    let mut two = full.clone();
    two.config.profiles = vec![Profile::Ordinary, Profile::Bare];
    let (rows, primary) = arms(&propose(&fixture, two.clone()).unwrap());
    assert_eq!(
        rows,
        json!([["bare", "bare", "none"], ["ordinary", "ordinary", "none"]])
    );
    assert_eq!(primary, json!({"baseline":"ordinary","treatment":"bare"}));
    two.portable = true;
    assert_eq!(
        propose(&fixture, two).err(),
        Some(Refusal::Config("portable"))
    );

    // Unknown parts do not stop a plan, but they block a matched conclusion.
    assert_eq!(
        current.review()["policy"]["matched_blockers"],
        json!(["provider_prompt", "expected.effort"])
    );
}

#[test]
fn an_arm_without_any_difference_is_refused() {
    let mut fixture = Fixture::load();
    for id in ["readme", "pricing_docs"] {
        fixture.component(id)["state"] = json!("essential");
    }
    let found = propose(&fixture, request()).err();
    assert_eq!(found, Some(Refusal::NoDifference("bare")));

    let mut fixture = Fixture::load().without_material_gaps();
    for id in [
        "project_rules",
        "rates_skill",
        "global_rules",
        "release_skill",
        "project_memory",
    ] {
        let row = fixture.component(id);
        row["state"] = json!("blocked_host");
        row["material"] = json!(false);
        row["files"] = json!({});
    }
    let full = Request {
        portable: false,
        ..request()
    };
    assert_eq!(
        propose(&fixture, full).err(),
        Some(Refusal::NoDifference("current"))
    );
}

#[test]
fn a_task_that_breaks_in_one_arm_leaves_every_arm() {
    let fixture = Fixture::load();
    let draft = propose(&fixture, request()).unwrap();
    assert_eq!(
        excluded(&draft),
        fixture.0["expected"]["excluded_with_bare"]
    );
    let arms: Vec<_> = draft
        .excluded()
        .iter()
        .map(|e| e.arm_id.as_deref())
        .collect();
    assert_eq!(arms, [Some("bare"), None]);
    assert_eq!(
        draft.review()["preflight"]["coverage"],
        json!([{"stratum":"features","tasks":3,"kept_tasks":1,"weight":4,"kept_weight":2},
            {"stratum":"fixes","tasks":1,"kept_tasks":1,"weight":1,"kept_weight":1}])
    );

    // Without the bare arm nothing is lost.
    let mut two = request();
    two.config.profiles = vec![Profile::Ordinary, Profile::Current];
    let draft = propose(&fixture, two).unwrap();
    assert_eq!(excluded(&draft), json!({}));
    assert_eq!(record(&draft)["tasks"].as_array().unwrap().len(), 4);

    // Now the project embeds its README and does not compile without it.
    let mut fixture = Fixture::load();
    let source = fixture.0["project"]["src/parcel.c"].as_str().unwrap();
    let source = source.replace("#if __has_embed(\"../README.md\")\n", "");
    fixture.0["project"]["src/parcel.c"] = json!(source.replacen("#endif\n", "", 1));
    let Some(Refusal::NoContrast(lost)) = propose(&fixture, request()).err() else {
        panic!("no task can run in the bare arm");
    };
    let lost: Vec<_> = lost
        .iter()
        .map(|e| (&*e.task_id, e.arm_id.as_deref(), e.reason))
        .collect();
    let build = |task| (task, Some("bare"), "build_break");
    assert_eq!(
        lost,
        [
            build("bulk"),
            build("heavy"),
            ("letter", None, "managed_path"),
            build("zero")
        ]
    );

    // Declaring it essential keeps it, and every task, in every arm.
    fixture.component("readme")["state"] = json!("essential");
    let draft = propose(&fixture, request()).unwrap();
    assert_eq!(excluded(&draft), json!({}));
    let digest = draft.digest().to_owned();
    let bare = draft.lock(&digest).unwrap();
    assert!(
        bare.start("bare")
            .unwrap()
            .source
            .files()
            .contains_key("README.md")
    );
}

#[test]
fn a_reference_that_needs_a_removed_file_is_excluded() {
    // The reference prices bulk parcels from the README, which bare lacks.
    struct Reader;
    impl Driver for Reader {
        fn identity(&self) -> String {
            Parcel.identity()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            let edited = tree.files()["src/rates.def"]
                .bytes()
                .windows(4)
                .any(|w| w == b"(30,");
            if edited && !tree.files().contains_key("README.md") {
                return Observation::Broken;
            }
            Parcel.observe(tree, queries, seed)
        }
    }
    let fixture = alone("heavy");
    let suite = fixture.suite(&mut Reader).unwrap();
    let components = fixture.0["components"].to_string();
    let found = suite
        .propose(components.as_bytes(), request(), &mut Reader)
        .err();
    let lost = Exclusion {
        task_id: "heavy".into(),
        arm_id: Some("bare".into()),
        reason: "reference_rejected",
    };
    assert_eq!(found, Some(Refusal::NoContrast(vec![lost])));
}

#[test]
fn preflight_faults_refuse_the_plan_instead_of_dropping_tasks() {
    use Observation::{Answers, Broken, Lost};
    let fixture = alone("heavy");
    let components = fixture.0["components"].to_string();
    let suite = fixture.suite(&mut Parcel).unwrap();
    let propose = |at: usize, until: usize, fault: fn(Observation) -> Observation| {
        let mut driver = Faulty(0, move |n, seen| {
            if (at..=until).contains(&n) {
                fault(seen)
            } else {
                seen
            }
        });
        suite
            .propose(components.as_bytes(), request(), &mut driver)
            .err()
    };
    let faults: [fn(Observation) -> Observation; 3] = [
        |_| Lost,
        |_| Broken,
        |seen| match seen {
            Answers(mut answers) => {
                answers[0].1 = None;
                Answers(answers)
            }
            seen => seen,
        },
    ];
    // Three arms, each with the unchanged project and the reference edit.
    for at in 1..=6 {
        let arm = ["bare", "ordinary", "portable_current"][(at - 1) / 2];
        let unverified = Some(Refusal::Unverified("heavy".into(), arm));
        for fault in &faults {
            assert_eq!(propose(at, at, *fault), unverified, "call {at}");
        }
        // A dead toolchain fails every later call as well.
        assert_eq!(propose(at, 99, faults[0]), unverified);
        assert_eq!(propose(at, 99, faults[1]), unverified);
    }
    assert_eq!(propose(7, 99, faults[0]), None);
}

#[test]
fn settings_outside_the_contract_are_refused() {
    let refused = |change: fn(&mut Request)| {
        let mut request = request();
        change(&mut request);
        propose(&alone("heavy"), request).err()
    };
    let config = |field| Some(Refusal::Config(field));
    assert_eq!(
        refused(|r| r.config.config_version = "1.1".into()),
        config("config_version")
    );
    assert_eq!(
        refused(|r| r.config.profiles = vec![Profile::Ordinary]),
        config("profiles")
    );
    assert_eq!(
        refused(|r| r.config.profiles = vec![Profile::Bare, Profile::Current]),
        config("profiles")
    );
    assert_eq!(
        refused(|r| r.config.profiles.push(Profile::Bare)),
        config("profiles")
    );
    assert_eq!(refused(|r| r.config.repetitions = 0), config("repetitions"));
    assert_eq!(
        refused(|r| r.config.repetitions = 101),
        config("repetitions")
    );
    assert_eq!(
        refused(|r| r.config.timeout_seconds = 0),
        config("timeout_seconds")
    );
    assert_eq!(
        refused(|r| r.config.timeout_seconds = 86_401),
        config("timeout_seconds")
    );
    assert_eq!(refused(|r| r.config.max_workers = 0), config("max_workers"));
    assert_eq!(
        refused(|r| r.config.max_workers = 65),
        config("max_workers")
    );
    assert_eq!(refused(|r| r.seed = 1 << 53), config("seed"));
    assert_eq!(
        refused(|r| r.stamp.created_ms = 1 << 53),
        Some(Refusal::Limit("created_ms"))
    );
    // Nothing can enforce a spending limit yet, so none is accepted.
    assert_eq!(
        refused(|r| r.config.max_spend_usd_micros = Some(1)),
        Some(Refusal::Unenforceable)
    );
    assert_eq!(
        refused(|r| (r.config.repetitions, r.config.timeout_seconds) = (100, 86_400)),
        None
    );
}

#[test]
fn new_locks_require_settings_the_runner_can_honor() {
    let fixture = alone("heavy");
    let draft = |timeout, workers| {
        let mut request = request();
        request.config.timeout_seconds = timeout;
        request.config.max_workers = workers;
        propose(&fixture, request).unwrap()
    };
    assert_eq!(lock(draft(86_340, 1)).timeout_seconds(), 86_340);
    for (timeout, workers, field) in [
        (86_341, 1, "timeout_seconds"),
        (86_400, 1, "timeout_seconds"),
        (86_340, 2, "max_workers"),
        (900, 64, "max_workers"),
    ] {
        let draft = draft(timeout, workers);
        let digest = draft.digest().to_owned();
        // These exact documents could already be locked by the previous build.
        let objects = draft.suite.objects().clone().with(&draft.objects);
        assert_eq!(draft.lock(&digest).err(), Some(Refusal::Config(field)));
        let old = Locked::reopen(&digest, |id| objects.get(id).map(<[u8]>::to_vec)).unwrap();
        assert_eq!(old.timeout_seconds(), timeout);
        assert!(old.objects() == objects);
    }
}

#[test]
fn a_new_subscription_plan_leaves_room_for_the_wait() {
    let propose = |timeout, wait| {
        let mut request = subscription_request();
        request.config.timeout_seconds = timeout;
        request
            .config
            .subscription
            .as_mut()
            .unwrap()
            .provider_wait_seconds = wait;
        propose(&alone("heavy"), request)
    };
    let lock = |timeout| {
        let draft = propose(timeout, Some(600)).unwrap();
        let digest = draft.digest().to_owned();
        draft.lock(&digest)
    };
    assert_eq!(lock(85_740).unwrap().longest_seconds(), 86_340);
    let too_long = Some(Refusal::Config("timeout_seconds"));
    assert_eq!(lock(85_741).err(), too_long);
    // Only plans of earlier versions do not say it.
    let refused = Some(Refusal::Config("provider_wait_seconds"));
    for wait in [None, Some(0), Some(599), Some(601)] {
        assert_eq!(propose(900, wait).err(), refused, "{wait:?}");
    }
}

#[test]
fn a_matrix_larger_than_the_contract_is_refused_before_any_preflight() {
    let fixture = repeated(167);
    let components = fixture.0["components"].to_string();
    let suite = fixture.suite(&mut Parcel).unwrap();
    let mut request = request();
    request.config.repetitions = 100;
    let mut driver = Faulty(0, |_, _| panic!("no preflight"));
    let found = suite.propose(components.as_bytes(), request.clone(), &mut driver);
    assert_eq!(found.err(), Some(Refusal::Limit("cells")));
    request.config.repetitions = 99;
    let draft = suite
        .propose(components.as_bytes(), request, &mut Parcel)
        .unwrap();
    let digest = draft.digest().to_owned();
    assert_eq!(draft.lock(&digest).unwrap().schedule().len(), 167 * 3 * 99);
}

proptest! {
    #[test]
    fn schedules_are_complete_and_balanced(
        seed in 0..1_u64 << 53,
        tasks in 1..9_usize,
        lanes in 2..4_usize,
        repetitions in 1..7_u64,
    ) {
        let tasks: Vec<_> = (0..tasks).map(|n| format!("task_{n}")).collect();
        let tasks: Vec<_> = tasks.iter().map(String::as_str).collect();
        let arms = &["bare", "ordinary", "current"][..lanes];
        let cells = order(seed, &tasks, arms, repetitions);
        prop_assert_eq!(&cells, &order(seed, &tasks, arms, repetitions));
        prop_assert_eq!(cells.len(), tasks.len() * lanes * repetitions as usize);
        prop_assert_eq!(cells.iter().collect::<BTreeSet<_>>().len(), cells.len());

        let mut history = BTreeMap::<&str, Vec<Vec<&str>>>::new();
        for (round, cells) in (1..).zip(cells.chunks(tasks.len() * lanes)) {
            let mut leads = [0_i32; 3];
            for visit in cells.chunks(lanes) {
                // The arms of one task run next to each other.
                prop_assert!(visit.iter().all(|c| (&c.task_id, c.repetition) == (&visit[0].task_id, round)));
                let visit: Vec<_> = visit.iter().map(|c| (&*c.task_id, &*c.arm_id)).collect();
                let arms: Vec<_> = visit.iter().map(|(_, arm)| *arm).collect();
                let place = |arm: &str| arms.iter().position(|a| *a == arm);
                let pairs = [("bare", "ordinary"), ("ordinary", "current"), ("current", "bare")];
                for (lead, (a, b)) in leads.iter_mut().zip(pairs) {
                    if let (Some(a), Some(b)) = (place(a), place(b)) {
                        *lead += if a < b { 1 } else { -1 };
                    }
                }
                history.entry(visit[0].0).or_default().push(arms);
            }
            // Of any two arms, each goes first equally often, give or take one.
            prop_assert!(leads.iter().all(|lead| lead.abs() <= 1));
        }
        for orders in history.values() {
            for [first, second] in orders.as_chunks().0 {
                prop_assert!(first.iter().eq(second.iter().rev()));
            }
        }
    }

    /// The edit is what changed between two trees that both lack the hidden
    /// files. Applied to the full project it leaves those files alone.
    #[test]
    fn edits_leave_out_what_a_profile_removed(files in vec((0..3_u8, 0..3_u8, any::<bool>()), 8)) {
        let tree = |pick: &dyn Fn(&(u8, u8, bool)) -> u8| {
            let file = |(n, row): (usize, &(u8, u8, bool))| {
                let version = pick(row);
                (version > 0).then(|| (format!("d{}/f{n}", n % 3), File::new(version > 1, &[version])))
            };
            Tree::new(files.iter().enumerate().filter_map(file).collect()).unwrap()
        };
        let base = tree(&|row| row.0);
        let start = tree(&|row| if row.2 { 0 } else { row.0 });
        let end = tree(&|row| if row.2 { 0 } else { row.1 });
        let expected = tree(&|row| if row.2 { row.0 } else { row.1 });
        let edit = Patch::between(&start, &end);
        prop_assert_eq!(edit.apply(&start).unwrap(), end.clone());
        prop_assert_eq!(edit.apply(&base).unwrap(), expected);
        prop_assert_eq!(edit.is_empty(), start == end);
        prop_assert!(Patch::between(&start, &start).is_empty());
    }
}

fn lock(draft: Draft) -> Locked {
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

#[test]
fn scripted_edits_have_the_same_result_from_every_arm() {
    let fixture = Fixture::load();
    let base = fixture.tree().unwrap();
    let plan = lock(propose(&fixture, request()).unwrap());
    let cases = &plan.draft().suite.entries;
    for arm in ["bare", "ordinary", "portable_current"] {
        let start = &plan.start(arm).unwrap().source;
        for case in cases
            .iter()
            .filter(|e| ["heavy", "zero"].contains(&&*e.case.task))
        {
            let reference = case.case.reference();
            let edit = Patch::between(start, &reference.apply(start).unwrap());
            assert_eq!(edit.apply(&base), reference.apply(&base), "{arm}");
        }
    }
    // Measured from the full project, the missing files would look deleted.
    let wrong = Patch::between(&base, &plan.start("bare").unwrap().source);
    assert!(wrong.paths().any(|path| path == "README.md"));
}

#[test]
fn a_plan_digest_covers_every_input() {
    let digest = |fixture: &Fixture, request: Request| {
        propose(fixture, request).unwrap().digest().to_owned()
    };
    let fixture = Fixture::load();
    let mut seen = BTreeSet::from([digest(&fixture, request())]);
    assert!(
        !seen.insert(digest(&fixture, request())),
        "not deterministic"
    );
    let changes: [fn(&mut Request); 12] = [
        |r| r.seed += 1,
        |r| r.stamp.created_ms += 1,
        |r| r.config.repetitions += 1,
        |r| r.config.timeout_seconds += 1,
        |r| r.config.max_workers += 1,
        |r| r.config.fail_on_new_regression = true,
        |r| r.config.profiles.reverse(),
        |r| r.expected.model_id = None,
        |r| r.expected.model_release = None,
        |r| r.expected.harness_id = None,
        |r| r.expected.harness_version = None,
        |r| r.expected.effort = "high".to_owned().try_into().ok(),
    ];
    // Digests aside, a person has to be able to see each of these changes.
    let review = |request: Request| {
        let mut review = propose(&fixture, request).unwrap().review().clone();
        review["plan_digest"] = json!(null);
        review["policy"]["index_digest"] = json!(null);
        review
    };
    for change in changes {
        let mut changed = request();
        change(&mut changed);
        assert_ne!(review(changed.clone()), review(request()));
        assert!(seen.insert(digest(&fixture, changed)));
    }
    let shown = review(request());
    assert_eq!(shown["expected"]["model_id"], "model");
    assert_eq!(
        shown["primary"],
        json!({"baseline":"ordinary","treatment":"portable_current"})
    );
    assert_eq!(
        (&shown["cells"], shown["tasks"].as_array().unwrap().len()),
        (&json!(6), 2)
    );
    let changes: [fn(&mut Fixture); 6] = [
        |f| f.0["created_ms"] = json!(1),
        |f| f.0["stack"] = json!(["c", "synthetic"]),
        |f| f.0["recipe"]["compiler"] = json!("gcc-16"),
        |f| f.0["project"]["docs/pricing.md"] = json!("Ask.\n"),
        |f| *f.case("zero", "prompt") = json!("Refuse 0 kg.\n"),
        |f| f.component("readme")["material"] = json!(false),
    ];
    for change in changes {
        let mut fixture = Fixture::load();
        change(&mut fixture);
        assert!(seen.insert(digest(&fixture, request())));
    }
}

#[test]
fn generated_folders_are_reserved_from_the_complete_suite() {
    let mut fixture = Fixture::load();
    fixture.0["project"]["a/dist/tracked"] = json!("original");
    fixture.0["project"]["build/lib/dist/tracked"] = json!("nested");
    // Bare never sees this file. It must still get the same policy.
    fixture.0["project"]["docs/target/manual"] = json!("read me");
    fixture.case("zero", "oracle")["protected"] =
        json!(["api/build/tests/", "tests/", "x/target/"]);
    fixture.case("heavy", "solutions")["alternative"]["lib/target/new"] = text("needed");
    let draft = propose(&fixture, request()).unwrap();
    let generated = &draft.review()["generated_dirs"];
    assert_eq!(
        generated["source_dirs"],
        json!([
            "a/dist",
            "api/build",
            "build",
            "build/lib/dist",
            "docs/target",
            "lib/target",
            "x/target"
        ])
    );
    let index = documents(&draft.objects, "locked-plan-2");
    assert_eq!(&index[0]["generated_dirs"], generated);
    let plan = lock(draft);
    let objects = plan.objects();
    let plan = Locked::reopen(plan.draft().digest(), |id| Some(objects.get(id)?.to_vec())).unwrap();
    let policy = plan.generated_dirs().unwrap();
    assert!(
        !plan
            .start("bare")
            .unwrap()
            .source
            .files()
            .contains_key("docs/target/manual")
    );
    for dir in [
        "a/dist",
        "api/build",
        "build",
        "build/lib/dist",
        "docs/target",
        "lib/target",
        "x/target",
        "targeted",
        "pkg/DIST",
        "pkg/dist.old",
        "out",
        "bin",
        "vendor",
        "coverage",
        ".gitignore",
        ".github",
        "src/.git-data",
    ] {
        assert!(!policy.matches(dir), "{dir}");
    }
    for dir in [
        "dist",
        "a/dist/target",
        "b/dist",
        "build/__pycache__",
        "build/node_modules",
        "test/target",
        "tests/dist",
        "tests/__pycache__",
        "tests/e2e/node_modules",
        "tests/.mypy_cache",
        ".git",
        "pkg/.git",
        ".tox",
        ".ruff_cache",
        ".nox",
        ".hypothesis",
        ".gradle",
        ".next",
        ".nuxt",
        ".svelte-kit",
        ".turbo",
        ".parcel-cache",
        "venv",
        "tests2/dist",
        "src/pkg/__pycache__",
        "a/node_modules",
    ] {
        assert!(policy.matches(dir), "{dir}");
    }
}

#[test]
fn a_locked_plan_reopens_from_its_digest_alone() {
    let plan = lock(propose(&Fixture::load(), request()).unwrap());
    let digest = plan.draft().digest();
    let objects = plan.objects();
    let get = |id: &str| objects.get(id).map(<[u8]>::to_vec);
    assert!(objects.iter().all(|(id, bytes)| id == hash(bytes)));

    let mut used = BTreeSet::new();
    let again = Locked::reopen(digest, |id| {
        used.insert(id.to_owned());
        get(id)
    });
    let again = again.unwrap();
    assert_eq!(again.schedule(), plan.schedule());
    assert_eq!(again.draft().review(), plan.draft().review());
    assert!(again.objects() == objects);
    let all: BTreeSet<_> = objects.iter().map(|(id, _)| id.to_owned()).collect();
    assert_eq!(used, all);

    // The suite reopens without the plan, but not without its own evidence.
    let suite = &plan.draft().suite;
    let part = |id: &str| suite.objects().get(id).map(<[u8]>::to_vec);
    let again = Suite::reopen(suite.digest(), part);
    assert!(again.unwrap().objects() == suite.objects());
    for (id, _) in suite.objects().iter() {
        let missing = Suite::reopen(suite.digest(), |other| part(other).filter(|_| other != id));
        assert_eq!(missing.err(), Some(Refusal::Blob(id.into())));
    }

    for id in &used {
        let missing = Locked::reopen(digest, |other| get(other).filter(|_| other != id));
        assert_eq!(missing.err(), Some(Refusal::Blob(id.clone())));
        let changed = Locked::reopen(digest, |other| {
            let mut bytes = get(other)?;
            bytes.extend((other == id).then_some(b' '));
            Some(bytes)
        });
        assert_eq!(changed.err(), Some(Refusal::Blob(id.clone())));
    }
}

/// Change stored documents, then update every digest that refers to them: the
/// index, the policy or rejections, and the plan or suite record. Documents in
/// the field `new` of the index are stored under their own digests.
fn forge(kind: &str, change: impl Fn(&mut Value, &mut Value, &mut Value)) -> Option<Refusal> {
    let plan = lock(propose(&alone("heavy"), request()).unwrap());
    let objects = plan.objects();
    let mut objects: BTreeMap<_, _> = objects
        .iter()
        .map(|(id, bytes)| (id.to_owned(), bytes.to_vec()))
        .collect();
    let (digest, link) = match kind {
        "suite" => (plan.draft().suite.digest(), "rejections_digest"),
        _ => (plan.draft().digest(), "policy_digest"),
    };
    let read =
        |id: &Value| -> Value { serde_json::from_slice(&objects[id.as_str().unwrap()]).unwrap() };
    let mut record = read(&json!(digest));
    let mut middle = read(&record[link]);
    let mut index = read(&middle["index_digest"]);
    change(&mut index, &mut middle, &mut record);
    let mut write = |value: &Value| {
        let bytes = value.to_string().into_bytes();
        let id = hash(&bytes);
        objects.insert(id.clone(), bytes);
        id
    };
    for document in index.as_object_mut().unwrap().remove("new").iter() {
        write(document);
    }
    middle["index_digest"] = json!(write(&index));
    record[link] = json!(write(&middle));
    let confirmed = write(&record);
    let get = |id: &str| objects.get(id).cloned();
    match kind {
        "suite" => Suite::reopen(&confirmed, get).err(),
        _ => Locked::reopen(&confirmed, get).err(),
    }
}

#[test]
fn every_new_plan_locks_its_reviewed_activity_rules() {
    let draft = propose(&Fixture::load(), request()).unwrap();
    let pin = super::activity::rules_digest();
    assert_eq!(draft.review()["activity_rules_digest"], pin);
    let manifest = documents(&draft.objects, "manifest")
        .into_iter()
        .find(|doc| doc["artifact_digest"] == draft.digest())
        .unwrap();
    assert!(manifest["blobs"].as_array().unwrap().contains(&json!(pin)));
    let plan = lock(draft);
    assert_eq!(plan.activity_rules_digest(), Some(pin.as_str()));
    assert_eq!(
        forge("plan", |index, _, _| index["activity_rules_digest"] =
            json!("0".repeat(64))),
        Some(Refusal::Mismatch)
    );
}

#[test]
fn a_consistent_forgery_does_not_survive_the_rebuild() {
    let list =
        |value: &mut Value, change: fn(&mut Vec<Value>)| change(value.as_array_mut().unwrap());
    let mismatch = Some(Refusal::Mismatch);
    assert_eq!(forge("plan", |_, _, _| ()), None);
    assert_eq!(forge("suite", |_, _, _| ()), None);
    for field in ["source_dirs", "names"] {
        assert_eq!(
            forge("plan", |index, _, _| index["generated_dirs"][field] =
                json!(["src"])),
            mismatch
        );
    }
    assert_eq!(
        forge("plan", |index, _, _| index["format"] =
            json!("locked-plan-1")),
        Some(Refusal::Format("plan"))
    );
    assert_eq!(
        forge("plan", |index, _, _| {
            index.as_object_mut().unwrap().remove("generated_dirs");
        }),
        Some(Refusal::Format("plan"))
    );

    // Conclusions are derived again, so an edited one never matches.
    let schedule: [fn(&mut Vec<Value>); 4] = [
        |cells| drop(cells.pop()),
        |cells| cells.push(cells[0].clone()),
        |cells| cells[1] = cells[0].clone(),
        |cells| cells.swap(0, 1),
    ];
    for change in schedule {
        assert_eq!(
            forge("plan", |_, _, plan| list(&mut plan["schedule"], change)),
            mismatch
        );
    }
    type Change = fn(&mut Value, &mut Value);
    let table: [(&str, Change); 9] = [
        ("plan", |_, plan| plan["tasks"][0]["weight"] = json!(9)),
        ("plan", |_, plan| {
            plan["arms"][2]["profile"] = json!("current")
        }),
        ("plan", |_, plan| plan["suite_id"] = json!("suite_other")),
        ("plan", |_, plan| {
            plan["preflight_digest"] = json!("0".repeat(64))
        }),
        ("plan", |policy, _| policy["matched_blockers"] = json!([])),
        ("plan", |policy, _| policy["approvals"] = json!(["spend"])),
        ("suite", |_, suite| suite["suite_id"] = json!("suite_other")),
        ("suite", |_, suite| {
            suite["entries"][0]["validation_id"] = json!("validation2")
        }),
        ("suite", |rejections, _| {
            rejections["rejected"] = json!([{"candidate_id":"candidate_easy"}])
        }),
    ];
    for (row, (kind, change)) in table.into_iter().enumerate() {
        assert_eq!(
            forge(kind, |_, middle, record| change(middle, record)),
            mismatch,
            "row {row}"
        );
    }

    // The same goes for evidence that is added, missing or moved to another
    // request. Lost evidence never counts.
    let calls = |kind, change| forge(kind, |index, _, _| list(&mut index["calls"], change));
    for kind in ["plan", "suite"] {
        assert_eq!(calls(kind, |calls| calls.push(calls[0].clone())), mismatch);
    }
    let unverified = |found| matches!(found, Some(Refusal::Unverified(..)));
    assert!(unverified(calls("plan", |calls| drop(calls.pop()))));
    assert!(unverified(calls("plan", |calls| calls.swap(0, 1))));
    let rejected = |found, reason| match found {
        Some(Refusal::NoEligibleCase(cases)) => cases[0].reason == reason,
        _ => false,
    };
    assert!(rejected(
        calls("suite", |calls| drop(calls.pop())),
        "unverified"
    ));
    assert!(rejected(
        calls("suite", |calls| calls.swap(3, 4)),
        "unverified"
    ));
    // Calls 6 and 7 are the reference. It has to pass every check.
    let answer = |index: &mut Value| {
        let checks = alone("heavy").case("heavy", "oracle")["checks"].clone();
        let answers = checks.as_array().unwrap().iter();
        let mut answers: Vec<_> = answers
            .map(|c| json!([c["check_id"], c["expected"]]))
            .collect();
        answers[0][1] = json!("refused\n");
        let forged = json!({"format":"observation-1","seen":{"answers":answers}});
        for n in [6, 7] {
            index["calls"][n]["seen_digest"] = json!(hash(forged.to_string().as_bytes()));
        }
        index["new"] = forged;
    };
    assert!(rejected(
        forge("suite", |index, _, _| answer(index)),
        "reference_rejected"
    ));

    let missing = vec!["format_hook".into(), "ticket_service".into()];
    let full = |index: &mut Value| index["request"]["portable"] = json!(false);
    assert_eq!(
        forge("plan", |index, _, _| full(index)),
        Some(Refusal::Incomplete(missing))
    );
    for (kind, field, value) in [
        ("plan", "format", json!("locked-plan-3")),
        ("plan", "format", json!("locked-plan-4")),
        ("plan", "calls", json!({})),
        ("plan", "extra", json!(1)),
        ("suite", "format", json!("frozen-suite-2")),
        ("suite", "driver_digest", json!("driver")),
        ("suite", "extra", json!(1)),
    ] {
        let found = forge(kind, |index, _, _| index[field] = value.clone());
        let expected = if kind == "plan" { "plan" } else { "suite" };
        assert_eq!(found, Some(Refusal::Format(expected)), "{kind} {field}");
    }
}

/// Another driver build. It has no answer for one weight.
struct Second(Option<i64>);

impl Driver for Second {
    fn identity(&self) -> String {
        hash(b"second")
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let Observation::Answers(mut answers) = Parcel.observe(tree, queries, seed) else {
            return Observation::Broken;
        };
        for ((_, answer), query) in answers.iter_mut().zip(queries) {
            if self.0.is_some_and(|w| query.input.trim().parse() == Ok(w)) {
                *answer = None;
            }
        }
        Observation::Answers(answers)
    }
}

#[test]
fn another_driver_has_to_reach_the_same_decisions() {
    let plan = lock(propose(&Fixture::load(), request()).unwrap());
    let stamp = || Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 2,
    };
    let again = plan.recheck(stamp(), &mut Second(None)).unwrap();
    assert_eq!(again.excluded(), plan.draft().excluded());
    let suite = &plan.draft().suite;
    assert_ne!(again.suite_digest(), suite.digest());
    // No identifier or date of the first evidence is used again.
    assert_eq!(
        record(&again)["plan_id"],
        format!("plan_{}", "c".repeat(32))
    );
    for objects in [again.suite.objects(), &again.objects] {
        for (_, bytes) in objects.iter() {
            let text = str::from_utf8(bytes).unwrap();
            let old = [suite.env.stamp.namespace.to_string(), "b".repeat(32)];
            assert!(!old.iter().any(|name| text.contains(name)), "{text}");
        }
        for manifest in documents(objects, "manifest") {
            assert_eq!(manifest["created_ms"], 2);
        }
    }
    assert_eq!(record(&again)["schedule"], json!(plan.schedule()));
    // It is new evidence, so it needs another confirmation.
    assert_ne!(again.digest(), plan.draft().digest());
    assert_eq!(
        again.lock(plan.draft().digest()).err(),
        Some(Refusal::Mismatch)
    );

    // A name for new evidence cannot be one that is already taken.
    for old in [&suite.env.stamp, &request().stamp] {
        let found = plan.recheck(old.clone(), &mut Second(None)).err();
        assert_eq!(found, Some(Refusal::Config("namespace")));
    }

    // This one crashes at 30 kg, where the heavy reference must succeed.
    let found = plan.recheck(stamp(), &mut Second(Some(30))).err();
    let changed = BTreeSet::from(["candidate_heavy".to_owned()]);
    let changed = Some(Refusal::Disagreement(changed));
    assert_eq!(found, changed);
    let found = suite.recheck(stamp(), &mut Second(Some(30))).err();
    assert_eq!(found, changed);
    // The reason is the same when no other case is left.
    let one = lock(propose(&alone("heavy"), request()).unwrap());
    let found = one.recheck(stamp(), &mut Second(Some(30))).err();
    assert_eq!(found, changed);

    // This one excludes the same task for the same reason, but blames another
    // arm. Only the ordinary arm has a README without the project rules.
    struct Swapped;
    impl Driver for Swapped {
        fn identity(&self) -> String {
            hash(b"swapped")
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            let has = |path| tree.files().contains_key(path);
            let title = match (has("README.md"), has("AGENTS.md")) {
                (true, false) => Some("changed\n"),
                (false, _) => Some("# Parcel rates\n"),
                _ => None,
            };
            let mut seen = Parcel.observe(tree, queries, seed);
            if let (Observation::Answers(answers), Some(title)) = (&mut seen, title) {
                let titles = answers.iter_mut().zip(queries);
                for ((_, answer), _) in titles.filter(|(_, q)| q.input == "help\n") {
                    *answer = Some(title.into());
                }
            }
            seen
        }
    }
    let changed = |task: &str| Some(Refusal::Disagreement(BTreeSet::from([task.to_owned()])));
    let found = plan.recheck(stamp(), &mut Swapped).err();
    assert_eq!(found, changed("bulk"));

    // This one needs the README, so the only task fails in the bare arm.
    struct Strict;
    impl Driver for Strict {
        fn identity(&self) -> String {
            hash(b"strict")
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            if tree.files().contains_key("README.md") {
                Parcel.observe(tree, queries, seed)
            } else {
                Observation::Broken
            }
        }
    }
    let found = one.recheck(stamp(), &mut Strict).err();
    assert_eq!(found, changed("heavy"));

    // A driver that fails did not decide anything. The first two calls check
    // the project, and the first case in order is `bulk`.
    let lost = |call| move |n, seen| if n == call { Observation::Lost } else { seen };
    let found = plan.recheck(stamp(), &mut Faulty(0, lost(1))).err();
    assert_eq!(found, Some(Refusal::Unhealthy));
    let found = plan.recheck(stamp(), &mut Faulty(0, lost(3))).err();
    let expected = Some(Refusal::Unverified("candidate_bulk".into(), "controls"));
    assert_eq!(found, expected);
    // The first driver may have failed for the same case.
    let broken = Fixture::load().propose(request(), &mut Faulty(0, lost(4)));
    let broken = lock(broken.unwrap());
    assert_eq!(broken.draft().suite.rejected()[0].reason, "unverified");
    let found = broken.recheck(stamp(), &mut Faulty(0, lost(3))).err();
    assert_eq!(found, expected);
}

#[test]
fn file_links_have_a_kind_and_must_end_at_selected_files() {
    let plain = File::new(false, b"AGENTS.md");
    let link = File::link("AGENTS.md");
    assert_ne!(plain, link);
    assert_eq!(plain.digest(), link.digest());
    assert_eq!(link.bytes(), b"AGENTS.md");
    assert_eq!(link.target(), Some("AGENTS.md"));
    assert!(!format!("{link:?}").contains("AGENTS.md"));
    let tree = |file| {
        Tree::new(BTreeMap::from([
            ("AGENTS.md".into(), File::new(false, b"# Notes\n")),
            ("CLAUDE.md".into(), file),
        ]))
    };
    let base = tree(plain).unwrap();
    let linked = tree(link).unwrap();
    assert_ne!(base.digest(), linked.digest());
    assert_ne!(
        linked.digest(),
        tree(File::link("./AGENTS.md")).unwrap().digest()
    );
    assert_eq!(Patch::between(&base, &linked).apply(&base).unwrap(), linked);
    assert_eq!(
        tree(File::link("missing")).err(),
        Some(Refusal::Link(
            "CLAUDE.md".into(),
            "Select the missing link target or remove the link before building a suite.",
        ))
    );
    for target in ["CLAUDE.md", "../outside", "/absolute", "target/debug/tool"] {
        assert!(
            matches!(tree(File::link(target)), Err(Refusal::Link(..))),
            "{target}"
        );
    }
    let mut fixture = alone("heavy");
    fixture.0["links"] = json!({"tests/rates":"../src/rates.def"});
    assert!(matches!(
        fixture.import(&mut Parcel),
        Err(Refusal::Case(_, "protected_link"))
    ));
    fixture.0["links"] = json!({"tests/alias":"rates", "tests/rates":"./data"});
    fixture.0["project"]["tests/data"] = json!("fixture");
    fixture.import(&mut Parcel).unwrap();
}

#[test]
fn all_names_of_an_instruction_stay_together() {
    let mut fixture = alone("heavy");
    fixture.0["links"] = json!({"CLAUDE.md":"guide", "guide":"./AGENTS.md"});
    // Neither end alone is enough. An unclassified intermediate name would
    // also expose the instructions in arms that deliberately omit them.
    for paths in [
        json!(["AGENTS.md", "guide"]),
        json!(["CLAUDE.md", "guide"]),
        json!(["CLAUDE.md", "AGENTS.md"]),
    ] {
        fixture.component("project_rules")["paths"] = paths;
        assert!(matches!(
            propose(&fixture, request()),
            Err(Refusal::Link(..))
        ));
    }
    fixture.component("project_rules")["paths"] = json!(["AGENTS.md", "guide"]);
    fixture.component("rates_skill")["paths"] = json!([".agents/skills/rates/", "CLAUDE.md"]);
    assert!(matches!(
        propose(&fixture, request()),
        Err(Refusal::Link(..))
    ));
    fixture.component("rates_skill")["paths"] = json!([".agents/skills/rates/"]);
    fixture.component("project_rules")["paths"] = json!(["CLAUDE.md", "guide", "AGENTS.md"]);
    let plan = lock(propose(&fixture, request()).unwrap());
    let objects = plan.objects();
    let plan = Locked::reopen(plan.draft().digest(), |id| {
        objects.get(id).map(<[u8]>::to_vec)
    })
    .unwrap();
    for arm in ["bare", "ordinary", "portable_current"] {
        let files = plan.start(arm).unwrap().source.files();
        for name in ["CLAUDE.md", "guide", "AGENTS.md"] {
            assert_eq!(files.contains_key(name), arm == "portable_current");
        }
    }
    let files = plan.start("portable_current").unwrap().source.files();
    assert_eq!(files["guide"].target(), Some("./AGENTS.md"));
    assert_eq!(files["CLAUDE.md"].target(), Some("guide"));
    let suite = &plan.draft().suite;
    let corrupt = |id: &str| {
        if id == hash(b"./AGENTS.md") {
            Some(b"AGENTS.md".to_vec())
        } else {
            objects.get(id).map(<[u8]>::to_vec)
        }
    };
    assert_eq!(
        Suite::reopen(suite.digest(), corrupt).err(),
        Some(Refusal::Blob(hash(b"./AGENTS.md")))
    );
    fixture.0["project"]["AGENTS.md"] = json!("---\nhooks: true\n---");
    assert!(matches!(
        propose(&fixture, request()),
        Err(Refusal::Component(_, "settings"))
    ));
    fixture.0["project"]["AGENTS.md"] = json!("instructions");
    fixture.0["links"][".claude/settings.json"] = json!("../guide");
    fixture.component("project_rules")["paths"] =
        json!(["CLAUDE.md", "guide", "AGENTS.md", ".claude"]);
    assert!(matches!(
        propose(&fixture, request()),
        Err(Refusal::Component(_, "runtime_file"))
    ));
}

#[test]
fn only_the_linked_suite_revision_can_contain_links() {
    for version in ["frozen-suite-2", "frozen-suite-3"] {
        assert_eq!(
            forge("suite", |index, _, _| index["format"] = json!(version)),
            Some(Refusal::Format("suite"))
        );
    }
    assert_eq!(
        forge("suite", |index, _, _| {
            index["files"]["extra"] = json!({"link":hash(b"AGENTS.md")});
        }),
        Some(Refusal::Format("suite"))
    );
}

#[test]
fn project_limits_count_every_name_and_target_byte() {
    let refusal = |files, limit: &str| {
        let Err(Refusal::Limit(message)) = Tree::new(files) else {
            panic!("expected size refusal")
        };
        assert!(
            message.contains(limit) && message.contains("smaller"),
            "{message}"
        );
    };
    let file = File::new(false, &vec![0; 16 << 20]);
    let mut files = BTreeMap::from([("src".into(), file.clone())]);
    for i in 1..20_000 {
        files.insert(i.to_string(), File::new(false, b""));
    }
    Tree::new(files.clone()).unwrap();
    files.insert("alias".into(), File::link("src"));
    refusal(files, "20,000");
    let mut files: BTreeMap<_, _> = (0..6).map(|i| (i.to_string(), file.clone())).collect();
    Tree::new(files.clone()).unwrap();
    files.insert("alias".into(), File::link("0"));
    refusal(files, "96 MiB");
    refusal(
        BTreeMap::from([("x".into(), File::new(false, &vec![0; (16 << 20) + 1]))]),
        "16 MiB",
    );
}

#[test]
fn both_builtin_verifiers_refuse_links_before_the_first_build() {
    struct Builtin(&'static str);
    impl Driver for Builtin {
        fn identity(&self) -> String {
            Parcel.identity()
        }
        fn verifier(&self) -> Option<Value> {
            Some(json!({"format":"verifier-1", "recipe":self.0}))
        }
        fn observe(&mut self, _: &Tree, _: &[Query<'_>], _: u64) -> Observation {
            panic!("no build should start")
        }
    }
    let mut fixture = alone("heavy");
    fixture.0["links"] = json!({"rates":"src/rates.def"});
    let plan = lock(propose(&fixture, request()).unwrap());
    let check = |refusal| {
        let Some(Refusal::Link(path, reason)) = refusal else {
            panic!("expected a link refusal")
        };
        assert_eq!(path, "rates");
        assert!(reason.contains("verifiers") && reason.contains("symbolic links"));
    };
    for recipe in ["parcel", "rewards"] {
        let mut driver = Builtin(recipe);
        check(fixture.suite(&mut driver).err());
        check(plan.recheck(fixture::setup().stamp, &mut driver).err());
    }
}
