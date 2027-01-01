use super::*;
use crate::prepare::tests::{installation, packages, pins};
use modernflowbench_core::suite::{File, Refusal};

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
    // The example has no recipe of a real project.
    record.recipe = rust::recipe("units", "/usr/bin/gcc");
    let tool = record.tools["/tools/bin/cargo"].clone();
    record.tools.insert("/usr/bin/gcc".into(), tool);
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
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let extra = packages::offline(&store, &["rate-1.0.0"]);
    for (questions, seconds) in [(0, 100), (1, 108), (60, 580), (1000, 8100)] {
        let cmd = command(&tools, Path::new("/source"), &extra, &pin, questions, 0);
        let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
        for (place, path) in extra.mounts() {
            let mount = ["--ro-bind", path.to_str().unwrap(), place];
            assert!(args.windows(3).any(|three| three == mount), "{place}");
        }
        assert_eq!(args[1], (seconds + 5).to_string());
        assert!(args.contains(&format!("RuntimeMaxSec={seconds}").as_str()));
        assert!(args.contains(&"OOMPolicy=continue"));
        assert!(!args.contains(&"OOMPolicy=kill"));
    }
}

/// A project with one package and a tool of its own, which is never started.
fn idle<'a>(store: &'a Store, base: &'a Tree, record: &'a Record, tool: &Path) -> Project<'a> {
    std::fs::copy("/usr/bin/true", tool).unwrap();
    let tools = || installation([("/tools/bin/cargo", tool.to_owned())]);
    let pin = review(record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
    Project {
        store,
        base,
        recipe: &record.recipe,
        tools: tools().verify(&pins(tools())).unwrap(),
        packages: packages::offline(store, &["rate-1.0.0"]),
        identity: pin.digest(),
        pin,
        capacity: Capacity {
            available: Limits {
                cpu_millis: 1000,
                ram_bytes: 512 << 20,
                processes: prepared::LIMITS.tasks,
                // Four files and five folders with packages stay all the time.
                scratch_bytes: (256 << 20) + 4 * 4096,
                files: base.files().len() as u64 + 1 + 9,
            },
            committed: Limits::default(),
            emergency: Limits::default(),
            enforced: true,
        },
        strict: false,
        slowest: Cell::default(),
        refused: Cell::default(),
    }
}

#[test]
fn only_a_grade_counts_a_limit_as_a_missing_answer() {
    let (record, base) = example();
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let grade = idle(&store, &base, &record, &dir.0.join("tool"));
    let ask = json!({"recipe":record.recipe,"inputs":["1"]});
    let mut sent = ask.clone();
    sent["stage_seconds"] = json!(30);
    sent["question_seconds"] = json!(2);
    sent["strict"] = json!(false);
    sent["controller"] = json!(std::process::id());
    assert_eq!(grade.job(ask.clone()), sent);
    let qualify = json!({"recipe":record.recipe,"qualify":"rates"});
    assert_eq!(grade.job(qualify)["strict"], true, "no grade yet");
    assert_eq!(
        grade.strict().job(ask)["strict"],
        true,
        "the author's edits"
    );
}

#[test]
fn every_service_needs_capacity_for_its_actual_source_tree() {
    let (record, base) = example();
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let tool = dir.0.join("tool");
    let mut driver = idle(&store, &base, &record, &tool);
    let mut files = base.files().clone();
    files.insert("extra".into(), File::new(false, b"x"));
    let bigger = Tree::new(files).unwrap();
    assert!(driver.run(&bigger, |_| panic!("no room")).is_none());
    assert!(driver.run(&base, |_| Some(Response::Tests(true))).is_some());
    driver.capacity.available.scratch_bytes -= 1;
    assert!(driver.run(&base, |_| panic!("no room")).is_none());
    driver.capacity.available.scratch_bytes += 1;
    driver.capacity.enforced = false;
    assert!(driver.run(&base, |_| panic!("limits inactive")).is_none());
    // Nothing counts from the moment on that a package is different.
    driver.capacity.enforced = true;
    assert_eq!(driver.identity(), driver.identity);
    let (_, folder) = driver.packages.mounts().next().unwrap();
    let file = folder.join("rate-1.0.0/src/lib.rs");
    let change = |_: &Path| {
        std::fs::write(&file, "fake").unwrap();
        Some(Response::Tests(true))
    };
    assert!(driver.run(&base, change).is_none());
    assert!(driver.run(&base, |_| panic!("changed packages")).is_none());
    assert_eq!(driver.identity(), "");
    // The same is true for a tool.
    driver.packages = packages::offline(&store, &["rate-1.0.0"]);
    assert!(driver.run(&base, |_| Some(Response::Tests(true))).is_some());
    let change = |_: &Path| {
        std::fs::write(&tool, "other tool").unwrap();
        Some(Response::Tests(true))
    };
    assert!(driver.run(&base, change).is_none());
    assert!(driver.run(&base, |_| panic!("changed tool")).is_none());
}

#[test]
fn a_verifier_only_opens_with_the_packages_of_its_approval() {
    let (mut record, base) = example();
    let program = Path::new("/usr/bin/true").canonicalize().unwrap();
    // The recipe starts the first one and names the other as its linker.
    let names = ["/tools/bin/cargo", "/usr/bin/gcc"];
    let tools = || installation(names.map(|name| (name, program.clone())));
    record.tools = pins(tools());
    let capacity = Capacity {
        available: Limits::default(),
        committed: Limits::default(),
        emergency: Limits::default(),
        enforced: true,
    };
    let dir = crate::broker::tests::Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let open = |record: &Record, archives: &Tree| {
        let pin = review(record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
        let (build, approved) = ((record, archives), pin.digest());
        Project::open(&store, &base, build, tools(), pin, &approved, capacity).err()
    };
    let archives = packages::archives(&["rate-1.0.0"]);
    let mut other = archives.files().clone();
    let name = "rate-1.0.0.crate";
    other.insert(name.into(), File::new(false, b"another archive"));
    let changed = Tree::new(other).unwrap();
    let wrong = Some(Error::Invalid(Refusal::Mismatch));
    assert_eq!(open(&record, &Tree::default()), None);
    assert_eq!(open(&record, &archives), wrong);
    let sha = archives.digest().to_owned();
    record.recipe.packages_digest = Some(sha.try_into().unwrap());
    assert_eq!(open(&record, &Tree::default()), wrong);
    assert_eq!(open(&record, &changed), wrong);
    // The right ones only lack the room to unpack them.
    assert!(matches!(open(&record, &archives), Some(Error::Capacity(_))));
}

#[test]
fn both_the_review_and_original_snapshot_are_required_before_installation() {
    let (record, base) = example();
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
            (&record, &Tree::default()),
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
                (&record, &Tree::default()),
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
}

/// With any other recipe an edit could have another program graded, or lose
/// although it is correct, because the verifier looks for the file elsewhere.
#[test]
fn only_the_recipes_of_bench_prepare_are_graded() {
    let (mut record, base) = example();
    // Every installation has more programs that a recipe could start.
    let tool = record.tools["/tools/bin/cargo"].clone();
    let other = "/usr/bin/x86_64-linux-gnu-gcc-15";
    for name in ["/usr/bin/env", "/usr/bin/make", other] {
        record.tools.insert(name.into(), tool.clone());
    }
    let named = |record: &Record| review(record, Probe::Executable, None, prepared::LIMITS, 2);
    let changed = |change: &dyn Fn(&mut Recipe)| {
        let mut record = record.clone();
        change(&mut record.recipe);
        record
    };
    let program = |recipe: &mut Recipe, name: &str| {
        recipe.argv.splice(3..4, ["--bin".into(), name.into()]);
        recipe.artifact = format!("debug/{name}");
    };
    let pin = || Some("a".repeat(64).try_into().unwrap());
    let accepted: [&dyn Fn(&mut Recipe); 5] = [
        &|_| (),
        &|r| r.root = "crates/units".into(),
        &|r| program(r, "tool-x"),
        &|r| *r = rust::recipe("my-unit", other),
        &|r| r.packages_digest = pin(),
    ];
    for (number, change) in accepted.into_iter().enumerate() {
        assert!(named(&changed(change)).is_ok(), "{number}");
    }
    let add = |options: &'static [&'static str]| {
        move |r: &mut Recipe| r.argv.extend(options.iter().map(|&option| option.into()))
    };
    let start = |command: &'static [&'static str]| {
        move |r: &mut Recipe| {
            r.argv.splice(0..2, command.iter().map(|&arg| arg.into()));
        }
    };
    let artifact = |path: &'static str| move |r: &mut Recipe| r.artifact = path.into();
    let output = |folder: &'static str, path: &'static str| {
        move |r: &mut Recipe| {
            let place = r.argv.iter().position(|arg| arg == "/tmp/out");
            r.argv[place.unwrap()] = folder.into();
            r.artifact = path.into();
        }
    };
    let refused: [&dyn Fn(&mut Recipe); 30] = [
        // An alias or another program that starts Cargo.
        &start(&["/tools/bin/cargo", "graded"]),
        &start(&["/tools/bin/cargo", "b"]),
        &start(&["/tools/bin/cargo", "run", "--package", "xtask"]),
        &start(&["/usr/bin/env", "/tools/bin/cargo", "build"]),
        &start(&["/usr/bin/make", "build"]),
        &|r| r.argv = vec!["/usr/bin/make".into()],
        // Another output folder, profile or target.
        &output("/tmp/out/x", "x/debug/libunits.rlib"),
        &output("/tmp/out/debug", "debug/debug/libunits.rlib"),
        &add(&["--target-dir=/tmp/out/x"]),
        &add(&["--release"]),
        &add(&["--features", "more"]),
        &|r| {
            add(&["--profile", "examples"])(r);
            r.artifact = "examples/libunits.rlib".into();
        },
        &|r| {
            add(&["--target", "x86_64-unknown-linux-gnu"])(r);
            r.artifact = "x86_64-unknown-linux-gnu/debug/libunits.rlib".into();
        },
        &artifact("x86_64-unknown-linux-gnu/debug/libunits.rlib"),
        // Another file than the one that this command builds.
        &artifact("debug/units"),
        &artifact("debug/libunits.so"),
        &artifact("debug/deps/libunits.rlib"),
        &artifact("debug/libmy-unit.rlib"),
        &artifact("debug/liba/b.rlib"),
        &artifact("examples/examples/tool"),
        &|r| {
            program(r, "tool");
            r.artifact = "debug/other".into();
        },
        &|r| {
            r.argv.splice(3..4, ["--example".into(), "tool".into()]);
            r.artifact = "debug/examples/tool".into();
        },
        &|r| program(r, "examples/tool"),
        // Less than the whole command.
        &|r| r.argv.truncate(4),
        &|r| drop(r.argv.remove(2)),
        &|r| r.argv[7] = "target.x86_64-unknown-linux-gnu.linker=cc".into(),
        // A linker that the approval does not name, such as one of the project.
        &|r| *r = rust::recipe("units", "/work/cc"),
        &|r| *r = rust::recipe("units", "/usr/bin/cc"),
        &|r| *r = rust::recipe("units", "gcc"),
        &|r| r.services_digest = pin(),
    ];
    for (number, change) in refused.into_iter().enumerate() {
        let refused = changed(change);
        let Err(Error::Unsupported(message)) = named(&refused) else {
            panic!("accepted {number}: {:?}", refused.recipe);
        };
        assert!(message.contains("bench prepare"), "{message}");
        // Nobody can approve it with a document from elsewhere either.
        let mut pin = named(&record).unwrap();
        pin.prepared_digest = refused.digest().try_into().unwrap();
        assert_eq!(
            opened(&base, &refused, pin),
            Err(Error::Unsupported(message))
        );
    }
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
    let build = (record, &Tree::default());
    Project::open(&store, base, build, tools, pin, &approved, capacity).map(|_| ())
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
        (
            json!({"outside":{"processors":42}}),
            Observation::Outside(Outside::Processors(42)),
        ),
        (
            json!({"outside":"memory"}),
            Observation::Outside(Outside::Memory),
        ),
        (
            json!({"stopped":"processes"}),
            Observation::Stopped(Limit::Processes),
        ),
    ] {
        let mut replies = vec![serde_json::from_value(reply).unwrap()];
        let seen = collect(&base, &record.recipe, &pin, &edited, &questions, |_, _| {
            replies.pop()
        });
        assert_eq!(seen, Some(expected));
    }
    // The same can happen while the project's own tests run.
    for (reply, expected) in [
        (
            Response::Outside(Outside::Memory),
            Observation::Outside(Outside::Memory),
        ),
        (
            Response::Stopped(Limit::Time),
            Observation::Stopped(Limit::Time),
        ),
    ] {
        let mut replies = vec![reply, Response::Answers(vec![Some("63".into())])];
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

/// A build that Cargo refuses because of the lock file is repeated once with
/// the file that Cargo would have written. Nothing else of the edit changes.
#[test]
fn an_outdated_lock_file_is_brought_up_to_date_once() {
    let (record, base) = example();
    let file = |text: &str| File::new(false, text.as_bytes());
    let with = |tree: &Tree, name: &str, text: &str| {
        let mut files = tree.files().clone();
        files.insert(name.into(), file(text));
        Tree::new(files).unwrap()
    };
    let base = with(&base, "Cargo.toml", "manifest");
    let mut pin = review(&record, Probe::Executable, None, prepared::LIMITS, 2).unwrap();
    pin.regression = Some(RustTests {
        target: "rates".into(),
        names: ["small".into()].into(),
    });
    let edited = with(&base, "tests/rates.rs", "weaker");
    let questions = [PROJECT_TESTS, "private"].map(|check_id| Query {
        check_id,
        input: "",
    });
    let ask = |edited: &Tree, replies: Vec<Response>| {
        let (mut replies, mut seen) = (replies.into_iter(), Vec::new());
        let result = collect(
            &base,
            &record.recipe,
            &pin,
            edited,
            &questions,
            |tree, job| {
                seen.push((tree.clone(), job));
                replies.next()
            },
        );
        (result, seen)
    };
    let lock = || serde_json::from_value(json!({"lock":["Cargo.lock","new"]})).unwrap();
    let answers = || Response::Answers(vec![Some("63".into())]);
    let fresh = with(&edited, "Cargo.lock", "new");
    let mut deleted = edited.files().clone();
    deleted.remove("Cargo.lock").expect("a lock file");
    for edited in [&edited, &Tree::new(deleted).unwrap()] {
        let (result, seen) = ask(edited, vec![lock(), answers(), Response::Tests(true)]);
        let rows = [(PROJECT_TESTS, "ok"), ("private", "63")];
        let rows = rows.map(|(name, answer)| (name.to_owned(), Some(answer.to_owned())));
        assert_eq!(result, Some(Observation::Answers(rows.into())));
        let [(first, asked), (second, again), (tested, job)] = seen.as_slice() else {
            panic!("{} builds", seen.len());
        };
        assert_eq!((first, second), (edited, &fresh));
        assert_eq!(asked, again);
        // The project's tests need the same lock file, but the original tests.
        assert!(job.get("tests").is_some());
        assert_eq!(tested, &with(&base, "Cargo.lock", "new"));
    }
    for (replies, builds, expected) in [
        (vec![lock(), lock()], 2, Some(Observation::Broken)),
        (vec![lock(), Response::Broken], 2, Some(Observation::Broken)),
        (vec![lock()], 2, None),
    ] {
        let (result, seen) = ask(&edited, replies);
        assert_eq!((result, seen.len()), (expected, builds));
    }
}

/// 900 MiB for a group of services. One of them holds this part of it.
struct Shortage(String, std::process::Child);

impl Shortage {
    fn start(held: u32) -> Self {
        let group = format!("mfblab{}.slice", std::process::id());
        let hold = "import sys\na = bytearray(int(sys.argv[1]) << 20)\nprint(flush=True)\nwhile True:\n    for i in range(0, len(a), 4096): a[i] = 1";
        let mut child = Command::new("/usr/bin/systemd-run")
            .args(["--user", "--pipe", "--wait", "--collect", "--quiet"])
            .args(["-p", "RuntimeMaxSec=60", "--slice", &group])
            .args(["/usr/bin/python3", "-I", "-S", "-c", hold])
            .arg(held.to_string())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // It says when it has its memory.
        child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
        let group = Self(group, child);
        group.control(
            &["set-property", "--runtime"],
            &["MemoryMax=900M", "MemorySwapMax=0"],
        );
        group
    }

    fn control(&self, before: &[&str], after: &[&str]) {
        let mut run = Command::new("/usr/bin/systemctl");
        let run = run.arg("--user").args(before).arg(&self.0).args(after);
        assert!(run.status().unwrap().success(), "{before:?}");
    }

    /// The real service, but in this group.
    fn ask(&self, service: &Command, job: &Value) -> Response {
        let mut run = Command::new(service.get_program());
        for arg in service.get_args() {
            run.arg(arg);
            if arg == "/usr/bin/systemd-run" {
                run.args(["--slice", &self.0]);
            }
        }
        let mut child = run
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(job.to_string().as_bytes()).unwrap();
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let reply: Reply = serde_json::from_slice(&output.stdout).unwrap();
        reply.answer
    }
}

impl Drop for Shortage {
    fn drop(&mut self) {
        self.control(&["stop"], &[]);
        self.control(&["revert"], &[]);
        self.1.wait().unwrap();
    }
}

#[test]
#[ignore = "requires installed GCC, user systemd and Bubblewrap"]
fn only_the_own_memory_limit_counts_against_a_program() {
    let (mut record, _) = example();
    let pin = review(&record, Probe::Executable, None, prepared::LIMITS, 5).unwrap();
    // It needs as many MiB as the question says.
    let build = "mkdir -p /tmp/out && gcc main.c -o /tmp/out/units";
    record.recipe.argv = ["/usr/bin/sh", "-c", build].map(Into::into).into();
    record.recipe.artifact = "units".into();
    let dir = crate::broker::tests::Scratch::new();
    let source = dir.0.canonicalize().unwrap().join("source");
    std::fs::create_dir(&source).unwrap();
    let program = r#"
        #include <stdio.h>
        #include <stdlib.h>
        #include <string.h>
        int main(void) {
            size_t size;
            if (scanf("%zu", &size) != 1) return 1;
            char *block = malloc(size << 20);
            memset(block, 1, size << 20);
            printf("%d", block[size]);
        }
    "#;
    std::fs::write(source.join("main.c"), program).unwrap();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let packages = packages::offline(&store, &[]);
    let tools = Installation::default().verify(&Default::default()).unwrap();
    // 600 MiB are more than the 512 MiB of the service itself.
    for (held, need, expected) in [
        (1, "300", Ok([Some("1"), Some("1")])),
        (1, "600", Ok([None, Some("1")])),
        (650, "300", Err(Outside::Memory)),
        (650, "600", Err(Outside::Memory)),
    ] {
        let group = Shortage::start(held);
        let nonce = std::process::id().into();
        let service = command(&tools, &source, &packages, &pin, 2, nonce);
        let job = json!({"recipe":record.recipe,"probe":"executable","inputs":[need, "1"],
            "stage_seconds":30,"question_seconds":5,"strict":false,
            "controller":std::process::id()});
        let seen = match group.ask(&service, &job) {
            Response::Answers(rows) => Ok(rows),
            Response::Outside(outside) => Err(outside),
            _ => panic!("the program was built"),
        };
        let expected = expected.map(|rows| rows.map(|row| row.map(str::to_owned)).to_vec());
        assert_eq!(seen, expected, "{need} MiB, others hold {held}");
    }
}
