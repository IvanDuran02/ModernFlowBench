use super::*;
use modernflowbench_core::suite::File;

#[test]
fn restore_only_the_original_test_and_runner_inputs() {
    let old = File::new(false, b"old");
    let new = File::new(false, b"new");
    let base = Tree::new(
        [
            ("pkg/tests/rates.rs".into(), File::link("../cases")),
            ("pkg/cases".into(), File::link("../original")),
            ("original".into(), old.clone()),
            ("pkg/.cargo/config".into(), old.clone()),
            (".cargo/config.toml".into(), old.clone()),
            ("pkg/Cargo.toml".into(), old.clone()),
            ("build.rs".into(), old.clone()),
            ("src/lib.rs".into(), old.clone()),
            ("contests/x".into(), old.clone()),
        ]
        .into(),
    )
    .unwrap();
    let mut files = base.files().clone();
    for entry in files.values_mut() {
        *entry = new.clone();
    }
    files.insert("pkg/tests/rates.rs".into(), File::link("../../src/lib.rs"));
    files.remove("pkg/cases");
    files.insert("pkg/cases/fake".into(), new.clone());
    files.remove("pkg/.cargo/config");
    files.insert("pkg/.cargo".into(), new.clone());
    files.insert(".cargo/config".into(), new.clone());
    files.insert("tests/foo.rs".into(), new.clone());
    let candidate = Tree::new(files).unwrap();
    let mut expected = base.files().clone();
    for path in ["pkg/Cargo.toml", "build.rs", "src/lib.rs", "contests/x"] {
        expected.insert(path.into(), new.clone());
    }
    assert_eq!(restored(&base, &candidate).unwrap().files(), &expected);
    assert_eq!(candidate.files()["tests/foo.rs"], new);
    let mut files = candidate.files().clone();
    files.insert("alias".into(), File::link("tests/foo.rs"));
    assert!(restored(&base, &Tree::new(files).unwrap()).is_none());
}

fn example() -> (Record, Tree) {
    let example: Value = serde_json::from_str(include_str!(
        "../../../../bench-core/src/suite/prepared/example.json"
    ))
    .unwrap();
    let record = Record::read(
        example["record"].to_string().as_bytes(),
        example["digest"].as_str().unwrap(),
    )
    .unwrap();
    let files = example["source"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(p, text)| {
            (
                p.clone(),
                File::new(false, text.as_str().unwrap().as_bytes()),
            )
        })
        .collect();
    (record, Tree::new(files).unwrap())
}

#[test]
fn both_the_review_and_original_snapshot_are_required_before_installation() {
    let (mut record, base) = example();
    let pin = review(&record, Probe::Executable, None, prepared::LIMITS).unwrap();
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let capacity = Capacity {
        available: Limits::FIXTURE,
        committed: Limits::default(),
        emergency: Limits::default(),
        enforced: true,
    };
    let open = |base: &Tree, approved: &str| {
        Project::open(
            &store,
            base,
            &record,
            Installation::default(),
            pin.clone(),
            approved,
            capacity,
        )
        .err()
    };
    assert_eq!(open(&base, "wrong"), Some(Error::Approval));
    assert_eq!(open(&Tree::default(), &pin.digest()), Some(Error::Approval));
    assert!(matches!(open(&base, &pin.digest()), Some(Error::Tool(_))));
    let mut stale = pin.clone();
    stale.script_digest = "e".repeat(64).try_into().unwrap();
    for approved in [pin.digest(), stale.digest()] {
        assert_eq!(
            Project::open(
                &store,
                &base,
                &record,
                Installation::default(),
                stale.clone(),
                &approved,
                capacity
            )
            .err(),
            Some(Error::Approval)
        );
    }
    assert!(
        review(
            &record,
            Probe::RustFunction("cost".into()),
            None,
            prepared::LIMITS
        )
        .is_err()
    );
    record.recipe.packages_digest = Some("a".repeat(64).try_into().unwrap());
    assert!(review(&record, Probe::Executable, None, prepared::LIMITS).is_err());
    record.recipe.services_digest = record.recipe.packages_digest.take();
    assert!(review(&record, Probe::Executable, None, prepared::LIMITS).is_err());
}

#[test]
fn collector_keeps_check_names_private_and_never_trusts_a_report() {
    let (record, base) = example();
    let mut pin = review(&record, Probe::Executable, None, prepared::LIMITS).unwrap();
    let tests = RustTests {
        target: "rates".into(),
        names: ["small".into()].into(),
    };
    pin.regression = Some(tests.clone());
    let mut files = base.files().clone();
    files.insert("tests/rates.rs".into(), File::new(false, b"new"));
    let edited = Tree::new(files).unwrap();
    let questions = [
        Query {
            check_id: PROJECT_TESTS,
            input: "",
        },
        Query {
            check_id: "private",
            input: "ten",
        },
    ];
    for passed in [true, false] {
        let result = collect(
            &base,
            &record.recipe,
            &pin,
            &edited,
            &questions,
            |source, job| {
                if source == &edited {
                    assert_eq!(
                        job,
                        json!({"inputs":["ten"],"probe":"executable","recipe":record.recipe})
                    );
                    Some(Response::Answers(vec![Some("PASS".into())]))
                } else {
                    assert_eq!(source, &base);
                    assert_eq!(job, json!({"tests":tests,"recipe":record.recipe}));
                    Some(Response::Tests(passed))
                }
            },
        );
        assert_eq!(
            result,
            Some(Observation::Answers(vec![
                (PROJECT_TESTS.into(), passed.then(|| "ok".into())),
                ("private".into(), Some("PASS".into())),
            ]))
        );
    }
    for response in [
        None,
        Some(Response::Tests(true)),
        Some(Response::Answers(vec![])),
        Some(Response::Answers(vec![None, None])),
    ] {
        let mut response = response;
        assert_eq!(
            collect(
                &base,
                &record.recipe,
                &pin,
                &edited,
                &questions,
                |_, job| {
                    assert!(
                        job.get("tests").is_none(),
                        "bad evidence must stop collection"
                    );
                    response.take()
                }
            ),
            None
        );
    }
    let mut too_many = vec![questions[1]; 1001];
    too_many.push(questions[0]);
    for bad in [
        too_many,
        vec![questions[1]],
        vec![questions[0]; 2],
        vec![
            questions[0],
            Query {
                check_id: "large",
                input: &"q".repeat(65537),
            },
        ],
    ] {
        assert!(
            collect(&base, &record.recipe, &pin, &edited, &bad, |_, _| panic!(
                "invalid request"
            ))
            .is_none()
        );
    }
    assert_eq!(
        collect(&base, &record.recipe, &pin, &edited, &questions, |_, _| {
            Some(Response::Broken)
        }),
        Some(Observation::Broken)
    );
    assert!(
        collect(&base, &record.recipe, &pin, &edited, &questions, |_, _| {
            Some(Response::Answers(vec![None]))
        })
        .is_none()
    );
}
