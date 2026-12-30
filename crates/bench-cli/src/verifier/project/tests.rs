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
    files.insert("pkg/tests/foo.rs".into(), new.clone());
    let candidate = Tree::new(files).unwrap();
    let mut expected = base.files().clone();
    for path in ["pkg/Cargo.toml", "build.rs", "src/lib.rs", "contests/x"] {
        expected.insert(path.into(), new.clone());
    }
    assert_eq!(
        restored(&base, &candidate, "pkg").unwrap().files(),
        &expected
    );
    assert_eq!(candidate.files()["pkg/tests/foo.rs"], new);
    let mut files = candidate.files().clone();
    files.insert("alias".into(), File::link("pkg/tests/foo.rs"));
    assert!(restored(&base, &Tree::new(files).unwrap(), "pkg").is_none());
}

#[test]
fn restore_the_selected_folder_including_manifest_fixtures() {
    let original = File::new(false, b"original");
    let edit = File::new(false, b"edit");
    for root in ["", "pkg"] {
        let prefix = if root.is_empty() { "" } else { "pkg/" };
        let fixture = format!("{prefix}tests/fixtures/Cargo.toml");
        let case = format!("{prefix}tests/rates.rs");
        let member = format!("{prefix}crates/foo/tests/other.rs");
        let base = Tree::new(
            [
                (fixture.clone(), original.clone()),
                (case.clone(), original.clone()),
                (member.clone(), original.clone()),
            ]
            .into(),
        )
        .unwrap();
        let mut files = base.files().clone();
        files.remove(&case);
        files.remove(&member);
        let mut expected = base.files().clone();
        expected.remove(&member);
        files.insert(fixture, edit.clone());
        for path in [
            "tests/extra.rs",
            "tests/kit/Cargo.toml",
            "tests/kit/src/lib.rs",
        ] {
            files.insert(format!("{prefix}{path}"), edit.clone());
        }
        for path in [
            "src/tests/other.rs",
            "contests/x",
            "tests_more/test.rs",
            "member/tests/new.rs",
        ] {
            files.insert(format!("{prefix}{path}"), edit.clone());
            expected.insert(format!("{prefix}{path}"), edit.clone());
        }
        assert_eq!(
            restored(&base, &Tree::new(files).unwrap(), root)
                .unwrap()
                .files(),
            &expected
        );
    }
}

#[test]
fn only_named_tests_require_a_supported_original_package() {
    let tests = RustTests {
        target: "rates".into(),
        names: ["small".into()].into(),
    };
    qualify(None, |_| panic!("hidden-only project")).unwrap();
    qualify(Some(&tests), |target| {
        assert_eq!(target, "rates");
        Some(Response::Ready)
    })
    .unwrap();
    for (response, reason) in [
        (Response::TestPackage, "Cargo packages"),
        (Response::TestTarget, "integration target"),
        (Response::ManifestSyntax, "tomllib"),
    ] {
        let Err(Error::Unsupported(message)) = qualify(Some(&tests), |_| Some(response)) else {
            panic!("unsupported regression layout");
        };
        assert!(message.contains(reason));
    }
    for reply in [None, Some(Response::Tests(true))] {
        assert_eq!(qualify(Some(&tests), |_| reply), Err(Error::Sandbox));
    }
}

fn example() -> (Record, Tree) {
    let example: Value = serde_json::from_str(include_str!(
        "../../../../bench-core/src/suite/prepared/example.json"
    ))
    .unwrap();
    let mut record = Record::read(
        example["record"].to_string().as_bytes(),
        example["digest"].as_str().unwrap(),
    )
    .unwrap();
    let output = ["--target-dir", "/tmp/out"].map(String::from);
    record.recipe.argv.extend(output);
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
    for (questions, seconds) in [(0, 40), (1, 48), (60, 520), (1000, 8040)] {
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

/// An edit could change an alias or another program that starts Cargo, and with
/// it the profile. In another output folder the lookup misses an edit's file.
#[test]
fn a_cargo_recipe_builds_into_the_output_folder() {
    let (record, base) = example();
    let recipe = |argv: &[&str]| {
        let mut record = record.clone();
        record.recipe.argv = argv.iter().map(|&arg| arg.into()).collect();
        record
    };
    let named = |record: &Record| review(record, Probe::Executable, None, prepared::LIMITS, 2);
    const CARGO: &str = "/tools/bin/cargo";
    const OUT: [&str; 2] = ["--target-dir", "/tmp/out"];
    for refused in [
        &[CARGO][..],
        &[CARGO, OUT[0], OUT[1]],
        &[CARGO, "graded", OUT[0], OUT[1]],
        &[CARGO, "b", OUT[0], OUT[1]],
        &[CARGO, "run", "--package", "xtask", OUT[0], OUT[1]],
        &[CARGO, "--frozen", "build", OUT[0], OUT[1]],
        &[CARGO, "build", "--frozen"],
        &[CARGO, "build", OUT[0]],
        &[CARGO, "build", OUT[1], OUT[0]],
        &[CARGO, "build", OUT[0], "--frozen", OUT[1]],
        &[CARGO, "build", OUT[0], "/tmp/out/debug"],
        &[CARGO, "build", "--target-dir=/tmp/out/x"],
        &[CARGO, "build", OUT[0], OUT[1], OUT[0], OUT[1]],
        &[CARGO, "build", OUT[0], OUT[1], OUT[0], "/tmp/out/x"],
        &[CARGO, "build", OUT[0], OUT[1], "--target-dir=/tmp/out/x"],
    ] {
        let mut refused = recipe(refused);
        // The reason is the command, also where the artifact looks like a
        // profile with the name of a folder in its own output.
        refused.recipe.artifact = "debug/debug/tool".into();
        let argv = &refused.recipe.argv;
        let Err(Error::Unsupported(message)) = named(&refused) else {
            panic!("accepted {argv:?}");
        };
        assert!(message.contains("--target-dir /tmp/out"), "{message}");
        // Nobody can approve it with a document from elsewhere either.
        let mut pin = named(&record).unwrap();
        pin.prepared_digest = refused.digest().try_into().unwrap();
        assert_eq!(
            opened(&base, &refused, pin),
            Err(Error::Unsupported(message))
        );
    }
    for accepted in [
        &[CARGO, "build", OUT[0], OUT[1]][..],
        &[CARGO, "build", OUT[0], OUT[1], "--release", "--bin", "tool"],
        &[
            CARGO,
            "build",
            "--config",
            "build.target-dir='/tmp/out/x'",
            OUT[0],
            OUT[1],
        ],
    ] {
        assert!(named(&recipe(accepted)).is_ok(), "{accepted:?}");
    }
    // Another build program needs none of this.
    let mut script = recipe(&["/usr/bin/make", "all"]);
    let tool = script.tools[CARGO].clone();
    script.tools.insert("/usr/bin/make".into(), tool);
    assert!(named(&script).is_ok());
}

/// Open the project with a document that names this record.
fn opened(base: &Tree, record: &Record, pin: Verification) -> Result<()> {
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let capacity = Capacity {
        available: Limits::FIXTURE,
        committed: Limits::default(),
        emergency: Limits::default(),
        enforced: true,
    };
    let (tools, approved) = (Installation::default(), pin.digest());
    Project::open(&store, base, record, tools, pin, &approved, capacity).map(|_| ())
}

/// If an edit deletes `examples/tool.rs` in the first of these projects, the
/// lookup would find the ordinary program `tool` in the folder of the profile.
#[test]
fn a_profile_cannot_have_the_name_of_a_folder_in_it() {
    let (record, base) = example();
    let cargo = |options: &[&str], artifact: &str| {
        let mut record = record.clone();
        let options = options.iter().map(|&option| option.into());
        record.recipe.argv.extend(options);
        record.recipe.artifact = artifact.into();
        record
    };
    let named = |record: &Record| review(record, Probe::Executable, None, prepared::LIMITS, 2);
    let programs = ["--bins", "--examples", "--profile", "examples"];
    for refused in [
        cargo(&programs, "examples/examples/tool"),
        cargo(&programs, "examples/examples/libtool.rlib"),
        cargo(&["--profile", "deps"], "deps/deps/tool"),
    ] {
        let artifact = &refused.recipe.artifact;
        let Err(Error::Unsupported(message)) = named(&refused) else {
            panic!("accepted {artifact}");
        };
        assert!(message.contains("profile"), "{message}");
        // Nobody can approve it with a document from elsewhere either.
        let mut pin = named(&record).unwrap();
        pin.prepared_digest = refused.digest().try_into().unwrap();
        assert_eq!(
            opened(&base, &refused, pin),
            Err(Error::Unsupported(message))
        );
    }
    for artifact in [
        "examples/tool",
        "examples/deps/tool",
        "release/examples/tool",
        "x86_64-unknown-linux-gnu/release/tool",
        "x86_64-unknown-linux-gnu/examples/examples/tool",
        "debug/debug",
    ] {
        assert!(named(&cargo(&[], artifact)).is_ok(), "{artifact}");
    }
    // Only Cargo has such folders, so only its files are looked up elsewhere.
    let mut script = cargo(&[], "out/out/tool");
    let tool = script.tools["/tools/bin/cargo"].clone();
    script.tools.insert("/usr/bin/make".into(), tool);
    script.recipe.argv = vec!["/usr/bin/make".into()];
    assert!(named(&script).is_ok());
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
    let mut files = base.files().clone();
    files.insert("Cargo.toml".into(), File::new(false, b"manifest"));
    let base = Tree::new(files).unwrap();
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
    for (reply, expected) in [
        (json!("broken"), Observation::Broken),
        (
            json!({"unresolved":"ghost"}),
            Observation::Unresolved("ghost".into()),
        ),
        (json!("unlinked"), Observation::Unlinked),
    ] {
        let mut replies = vec![serde_json::from_value(reply).unwrap()];
        let seen = collect(&base, &record.recipe, &pin, &edited, &questions, |_, _| {
            replies.pop()
        });
        assert_eq!(seen, Some(expected));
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
