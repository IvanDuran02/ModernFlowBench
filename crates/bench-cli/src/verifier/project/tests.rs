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

#[test]
fn keep_new_path_dependencies_without_added_test_code() {
    let file = File::new(false, b"source");
    let base = Tree::new(
        [
            ("Cargo.toml".into(), File::new(false, b"old")),
            ("sub/Cargo.toml".into(), File::new(false, b"old")),
            ("tests/rates.rs".into(), File::new(false, b"original")),
        ]
        .into(),
    )
    .unwrap();
    let mut files = base.files().clone();
    for path in [
        "Cargo.toml",
        "sub/Cargo.toml",
        "tests/rates.rs",
        "tests/extra.rs",
        "tests/support/Cargo.toml",
        "tests/support/src/lib.rs",
        "tests/support/tests/extra.rs",
        "tests/support/.cargo/config",
        "tests/fixture.txt",
        "sub/tests/more/main.rs",
        "sub/tests/more/helper.rs",
    ] {
        files.insert(path.into(), file.clone());
    }
    let clean = restored(&base, &Tree::new(files).unwrap()).unwrap();
    let mut expected = base.files().clone();
    for path in [
        "Cargo.toml",
        "sub/Cargo.toml",
        "tests/support/Cargo.toml",
        "tests/support/src/lib.rs",
    ] {
        expected.insert(path.into(), file.clone());
    }
    assert_eq!(clean.files(), &expected);
}

#[test]
fn restore_original_helper_sources_and_keep_edited_manifests() {
    let original = File::new(false, b"original");
    let edit = File::new(false, b"edit");
    let mut files = std::collections::BTreeMap::new();
    for path in [
        "Cargo.toml",
        "tests/rates.rs",
        "tests/detail/main.rs",
        "tests/common/mod.rs",
        "tests/support/Cargo.toml",
        "tests/support/src/lib.rs",
        "other/Cargo.toml",
        "linked/manifest",
    ] {
        files.insert(path.into(), original.clone());
    }
    files.insert("linked/Cargo.toml".into(), File::link("manifest"));
    let base = Tree::new(files.clone()).unwrap();
    let mut expected = files.clone();
    for path in ["Cargo.toml", "linked/manifest", "tests/support/Cargo.toml"] {
        files.insert(path.into(), edit.clone());
        expected.insert(path.into(), edit.clone());
    }
    for path in [
        "tests/rates/main.rs",
        "tests/detail.rs",
        "tests/bin/main.rs",
        "tests/bin/helper.rs",
        "tests/bin/.cargo/config",
        "tests/bin/mod.rs",
        "tests/common.rs",
        "tests/support/src/lib.rs",
        "tests/support/src/new.rs",
        "other/tests/extra.rs",
        "other/tests/bin/helper.rs",
        "linked/tests/extra.rs",
    ] {
        files.insert(path.into(), edit.clone());
    }
    files.remove("tests/rates.rs");
    files.remove("tests/common/mod.rs");
    assert_eq!(
        restored(&base, &Tree::new(files).unwrap()).unwrap().files(),
        &expected
    );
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
fn the_observer_needs_its_own_time_and_survives_an_oom_kill() {
    let tools = Installation::default().verify(&Default::default()).unwrap();
    let (record, _) = example();
    let pin = review(&record, Probe::Executable, None, prepared::LIMITS, 3).unwrap();
    for (questions, seconds) in [(0, 35), (1, 43), (60, 515), (1000, 8035)] {
        let cmd = command(&tools, Path::new("/source"), &pin, questions, 0);
        let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(args[1], (seconds + 5).to_string());
        assert!(args.contains(&format!("RuntimeMaxSec={seconds}").as_str()));
        assert!(args.contains(&"OOMPolicy=continue"));
        assert!(!args.contains(&"OOMPolicy=kill"));
    }
}

#[test]
fn every_service_needs_capacity_for_its_actual_source_tree() {
    let (record, base) = example();
    let pin = review(&record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let mut driver = Project {
        store: &store,
        base: &base,
        recipe: &record.recipe,
        tools: Installation::default().verify(&Default::default()).unwrap(),
        identity: pin.digest(),
        pin,
        capacity: Capacity {
            available: Limits {
                cpu_millis: 1000,
                ram_bytes: 512 << 20,
                processes: 48,
                scratch_bytes: 256 << 20,
                files: base.files().len() as u64 + 1,
            },
            committed: Limits::default(),
            emergency: Limits::default(),
            enforced: true,
        },
    };
    let mut files = base.files().clone();
    files.insert("extra".into(), File::new(false, b"x"));
    let bigger = Tree::new(files).unwrap();
    assert!(driver.run(&bigger, |_| panic!("no room")).is_none());
    assert!(driver.run(&base, |_| Some(Response::Tests(true))).is_some());
    driver.capacity.enforced = false;
    assert!(driver.run(&base, |_| panic!("limits inactive")).is_none());
}

#[test]
fn both_the_review_and_original_snapshot_are_required_before_installation() {
    let (mut record, base) = example();
    let pin = review(&record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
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
            prepared::LIMITS,
            2
        )
        .is_err()
    );
    record.recipe.packages_digest = Some("a".repeat(64).try_into().unwrap());
    assert!(review(&record, Probe::Executable, None, prepared::LIMITS, 2).is_err());
    record.recipe.services_digest = record.recipe.packages_digest.take();
    assert!(review(&record, Probe::Executable, None, prepared::LIMITS, 2).is_err());
}

#[test]
fn regression_manifest_comes_from_the_original_at_the_recipe_root() {
    let (mut record, _) = example();
    let mut pin = review(&record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
    pin.regression = Some(RustTests {
        target: "rates".into(),
        names: ["small".into()].into(),
    });
    record.recipe.root = "pkg".into();
    let tree = |path: &str, contents: &[u8]| {
        Tree::new(
            [
                ("Cargo.toml".into(), File::new(false, b"workspace")),
                ("pkg/Cargo.toml".into(), File::link("../manifest")),
                ("manifest".into(), File::link(path)),
                (path.into(), File::new(false, contents)),
            ]
            .into(),
        )
        .unwrap()
    };
    let original = tree("base", b"old");
    let queries = [
        Query {
            check_id: PROJECT_TESTS,
            input: "",
        },
        Query {
            check_id: "private",
            input: "ten",
        },
    ];
    for changed in [true, false] {
        let edit = tree("edited", if changed { b"new" } else { b"old" });
        let mut runs = 0;
        let result = collect(
            &original,
            &record.recipe,
            &pin,
            &edit,
            &queries,
            |_, job| {
                runs += 1;
                if job.get("tests").is_some() {
                    let overlay = changed.then(|| json!({"original":"old","path":"/work/edited"}));
                    assert_eq!(job.get("manifest"), overlay.as_ref());
                    Some(Response::Tests(true))
                } else {
                    assert!(job.get("manifest").is_none());
                    Some(Response::Answers(vec![None]))
                }
            },
        );
        assert!(result.is_some());
        assert_eq!(runs, 2);
    }
}

#[test]
fn collector_keeps_check_names_private_and_never_trusts_a_report() {
    let (record, base) = example();
    let mut pin = review(&record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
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
