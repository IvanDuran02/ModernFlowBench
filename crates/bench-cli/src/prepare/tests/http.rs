use super::*;
use crate::prepare::python::Service;
use serde_json::{Value, json};

fn project() -> Tree {
    let files = [
        ("api/app.py", include_str!("../../../tests/http/api/app.py")),
        (
            "db/migrate.sql",
            include_str!("../../../tests/http/db/migrate.sql"),
        ),
        (
            "db/seed.sql",
            include_str!("../../../tests/http/db/seed.sql"),
        ),
        (
            "shared/rates.py",
            include_str!("../../../tests/http/shared/rates.py"),
        ),
    ];
    Tree::new(
        files
            .map(|(p, b)| (p.to_owned(), File::new(false, b.as_bytes())))
            .into(),
    )
    .unwrap()
}

#[test]
fn service_pins_inputs_startup_and_settings() {
    let tree = project();
    let example: Value = serde_json::from_str(include_str!("../python/example.json")).unwrap();
    let pin = python::service_digest(&tree).unwrap();
    let settings = Service::default();
    let doc = settings.document(&tree).unwrap();
    assert_eq!(example["document"], doc);
    assert_eq!(example["digest"], json!(pin));
    assert_eq!(Service::read(&doc, &tree, &pin), Ok(settings.clone()));
    let mut edited = settings.clone();
    edited.port_env = "MY_PORT".into();
    assert_ne!(edited.digest(&tree).unwrap(), pin);
    assert!(Service::read(&edited.document(&tree).unwrap(), &tree, &pin).is_err());
    for key in [
        "format",
        "startup",
        "migration_digests",
        "seed_digest",
        "unknown",
    ] {
        let mut bad = doc.clone();
        bad[key] = json!("wrong");
        let sha = modernflowbench_core::inventory::digest(&bad)
            .try_into()
            .unwrap();
        assert!(Service::read(&bad, &tree, &sha).is_err(), "{key}");
    }
    for (name, bad) in [
        ("start", json!([])),
        ("start", json!(["/bin/sh"])),
        ("start", json!(["/usr/bin/python3", "bad\0"])),
        ("start", json!(["/usr/bin/python3", "z".repeat(4097)])),
        ("start", json!(vec!["/usr/bin/python3"; 129])),
        ("port_env", json!("")),
        ("port_env", json!("1PORT")),
        ("database_env", json!("DB=1")),
        ("database_env", json!("LD_PRELOAD")),
        ("port_env", json!("PATH")),
        ("port_env", json!("DATABASE_PATH")),
        ("ready_status", json!(600)),
        ("ready_path", json!("other")),
        ("ready_path", json!("/bad\r\n")),
        ("ready_path", json!(format!("/{}", "p".repeat(1024)))),
    ] {
        let mut value = doc["service"].clone();
        value[name] = bad;
        let changed: Service = serde_json::from_value(value).unwrap();
        assert!(changed.document(&tree).is_err(), "{name}");
    }
    for path in ["db/migrate.sql", "db/seed.sql"] {
        for invalid in [
            None,
            Some(File::link("other.sql")),
            Some(File::new(false, b" ")),
            Some(File::new(false, b"\xff")),
            Some(File::new(false, b"sql\0")),
            Some(File::new(false, &vec![b'x'; 65537])),
        ] {
            let mut files = tree.files().clone();
            files.insert("db/other.sql".into(), File::new(false, b"other"));
            files.remove(path);
            if let Some(file) = invalid {
                files.insert(path.into(), file);
            }
            let changed = Tree::new(files).unwrap();
            assert_eq!(
                settings.document(&changed),
                Err(Error::Invalid(Refusal::Blob(path.into())))
            );
        }
    }
}

#[test]
fn migration_folder_binds_the_ordered_scripts_and_excludes_the_seed() {
    let service = Service {
        migration: "db".into(),
        ..Service::default()
    };
    let mut files = project().files().clone();
    let original = files["db/migrate.sql"].digest().to_owned();
    files.insert("db/README".into(), File::new(false, b"notes"));
    let tree = Tree::new(files.clone()).unwrap();
    let doc = service.document(&tree).unwrap();
    assert_eq!(
        doc["migration_digests"],
        json!({"db/migrate.sql": original})
    );
    let extra = File::new(false, b"SELECT 1;");
    files.insert("db/new.sql".into(), extra.clone());
    let edited = Tree::new(files.clone()).unwrap();
    let next = service.document(&edited).unwrap();
    assert_eq!(next["seed_digest"], doc["seed_digest"]);
    assert_eq!(
        next["migration_digests"],
        json!({"db/migrate.sql": original, "db/new.sql": extra.digest()})
    );
    assert!(Service::read(&doc, &edited, &service.digest(&tree).unwrap()).is_err());
    let same = Service {
        migration: service.seed.clone(),
        ..service.clone()
    };
    assert_eq!(
        same.document(&tree).err(),
        Some(Error::Unsupported("separate migration and seed"))
    );
    files.insert("db/nested/extra.sql".into(), extra);
    assert_eq!(
        service.document(&Tree::new(files).unwrap()).err(),
        Some(Error::Invalid(Refusal::Path("db/nested/extra.sql".into())))
    );
    for (count, size) in [(128, 1), (16, 65536)] {
        let mut set = project().files().clone();
        set.remove("db/migrate.sql");
        let script = File::new(false, &vec![b'x'; size]);
        for i in 0..count {
            set.insert(format!("db/{i}.sql"), script.clone());
        }
        assert!(service.document(&Tree::new(set.clone()).unwrap()).is_ok());
        set.insert("db/next.sql".into(), File::new(false, b"z"));
        assert_eq!(
            service.document(&Tree::new(set).unwrap()).err(),
            Some(Error::Limit("migration files"))
        );
    }
}

#[test]
fn service_requires_matching_recipe_and_tools() {
    let dir = Scratch::new();
    let file = dir.0.join("tool");
    program(&file);
    let make = |skip| {
        let mut tools = Installation::default();
        for name in [
            "/usr/bin/python3",
            "/usr/lib/_sqlite3.so",
            "/usr/lib/libsqlite3.so.0",
        ] {
            if name != skip {
                tools.0.insert(name.into(), file.clone());
            }
        }
        tools
    };
    let recipe = Recipe {
        root: "api".into(),
        argv: vec!["/usr/bin/python3".into()],
        artifact: "app.pyc".into(),
        packages_digest: None,
        services_digest: Some(python::service_digest(&project()).unwrap()),
    };
    let proposal = |recipe, skip| Proposal::new(b"fixture", project(), &[], recipe, make(skip));
    for name in ["/usr/lib/_sqlite3.so", "/usr/lib/libsqlite3.so.0"] {
        assert!(matches!(
            proposal(recipe.clone(), name),
            Err(Error::Unsupported(_))
        ));
    }
    let p = proposal(recipe.clone(), "").unwrap();
    assert_eq!(
        p.service(),
        Some(&Service::default().document(&project()).unwrap())
    );
    assert_eq!(
        rust::packages(&p).err(),
        Some(Error::Unsupported("Cargo archives with Python services"))
    );
    let mut wrong = recipe.clone();
    wrong.services_digest = Some("a".repeat(64).try_into().unwrap());
    assert_eq!(
        proposal(wrong, "").err(),
        Some(Error::Invalid(Refusal::Mismatch))
    );
    let edited = Service {
        ready_status: 204,
        ..Service::default()
    };
    let custom = |recipe| {
        Proposal::configured(
            b"fixture",
            project(),
            &[],
            recipe,
            make(""),
            Some(edited.clone()),
        )
    };
    assert_eq!(
        custom(recipe.clone()).err(),
        Some(Error::Invalid(Refusal::Mismatch))
    );
    let mut approved = recipe.clone();
    approved.services_digest = Some(edited.digest(&project()).unwrap());
    assert_ne!(
        custom(approved).unwrap().review().digest(),
        p.review().digest()
    );
    for stage in [
        "migration",
        "seed",
        "readiness",
        "exited",
        "oversize",
        "truncated",
        "database",
        "query-size",
        "query-rows",
        "query-columns",
    ] {
        let bytes = stage.as_bytes().to_vec();
        assert_eq!(
            linux::result(false, bytes.clone(), &recipe),
            Err(Error::Sandbox)
        );
        assert_eq!(
            linux::result(true, bytes, &recipe),
            Err(Error::Service(stage))
        );
    }
}

#[test]
#[ignore = "dedicated Linux host with system Python 3.11+, SQLite, Bubblewrap and user systemd"]
fn python_api() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let build = |tree: Tree| {
        let (recipe, installation) = python::api(&tree).unwrap();
        let proposal = Proposal::new(b"fixture", tree, &[], recipe, installation).unwrap();
        let approved = proposal.review().digest();
        proposal.build(&approved, &store, capacity())
    };
    let prepared = build(project()).unwrap();
    assert_eq!(
        prepared.service(),
        Some(&Service::default().document(&project()).unwrap())
    );
    println!("Both fresh API builds produced {}", &**prepared.artifact());
    for (path, body, stage) in [
        ("db/migrate.sql", "invalid", "migration"),
        (
            "db/migrate.sql",
            "WITH RECURSIVE counter(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM counter WHERE n<1000000000) SELECT max(n) FROM counter;",
            "migration",
        ),
        ("db/seed.sql", "invalid", "seed"),
        (
            "db/seed.sql",
            "INSERT INTO awards VALUES ('start', 11);",
            "readiness",
        ),
        ("api/app.py", "raise SystemExit(1)", "exited"),
        ("shared/rates.py", "raise SystemExit(1)", "exited"),
    ] {
        let mut files = project().files().clone();
        files.insert(path.into(), File::new(false, body.as_bytes()));
        assert_eq!(
            build(Tree::new(files).unwrap()).err(),
            Some(Error::Service(stage)),
            "{path}"
        );
    }
    transcript(&store);
}

// Run the verifier-facing calls inside the same sandbox, replacing only
// the final trusted build script. No project file is a host argument.
fn transcript(store: &Store) {
    use std::process::{Command, Stdio};
    let mut files = project().files().clone();
    let initial = files.remove("db/migrate.sql").unwrap();
    files.insert("db/migrations/01.sql".into(), initial);
    files.insert(
        "db/migrations/02.sql".into(),
        File::new(false, b"CREATE INDEX award_amount ON awards(amount);"),
    );
    let tree = Tree::new(files).unwrap();
    let service = Service {
        migration: "db/migrations".into(),
        ..Service::default()
    };
    let document = service.document(&tree).unwrap();
    let (_, installation) = service.api(&tree).unwrap();
    let tools = installation.inspect().unwrap();
    let copy = store
        .copy(&Start {
            source: tree,
            home: Tree::default(),
        })
        .unwrap();
    let mut launch = Command::new(linux::TIMEOUT);
    linux::configure(
        &mut launch,
        &tools,
        &copy.source().canonicalize().unwrap(),
        None,
        std::process::id().into(),
    );
    let mut args: Vec<_> = launch.get_args().collect();
    let helper = args
        .pop()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_suffix(include_str!("../build.py"))
        .unwrap();
    let script = format!(
        "{helper}\ndocument = {}\n{}",
        document,
        include_str!("../../../tests/http/check.py")
    );
    let output = Command::new(linux::TIMEOUT)
        .args(args)
        .arg(script)
        .current_dir("/")
        .env_clear()
        .env(
            "XDG_RUNTIME_DIR",
            std::env::var_os("XDG_RUNTIME_DIR").unwrap(),
        )
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"checked");
    drop(copy);
    store.tidy().unwrap();
}
