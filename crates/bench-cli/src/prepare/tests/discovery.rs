use super::*;
use crate::preflight::{Inventory, discover, parse};
use crate::prepare::discovery::{Choices, propose, propose_with};
use modernflowbench_core::suite::verification::Probe;
use serde_json::json;
use std::{env, os::unix::fs::symlink, process::Command};

// Set private roots in a fresh process, without changing other tests' environment.
pub(crate) fn isolated(lab: bool) -> bool {
    if env::var_os("MFB_PRIVATE_DISCOVERY").is_some() {
        return true;
    }
    let dir = Scratch::new();
    let mut command = Command::new(env::current_exe().unwrap());
    if lab {
        command.arg("--ignored");
    }
    assert!(
        command
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .arg("--nocapture")
            .env("MFB_PRIVATE_DISCOVERY", "1")
            .env("XDG_STATE_HOME", &dir.0)
            .env("RUSTUP_HOME", dir.0.join("rustup"))
            .status()
            .unwrap()
            .success()
    );
    false
}

pub(super) fn inventory(root: &Path, working: bool) -> Inventory {
    let mut args = vec!["--repo".into(), root.display().to_string()];
    if working {
        args.push("--working-tree".into());
    }
    let (summary, saved) = discover(parse(false, &args, true).unwrap()).unwrap();
    assert_eq!(saved.root, root);
    assert!(summary.contains(&saved.id) && !summary.contains(root.to_str().unwrap()));
    saved
}

pub(crate) fn save(tree: &Tree, root: &Path) -> Inventory {
    for (name, file) in tree.files() {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file.bytes()).unwrap();
    }
    inventory(root, true)
}

pub(super) fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("/usr/bin/git")
            .current_dir(root)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                // Detached maintenance would change the repository
                // while the next capture reads it.
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn inventory_must_reproduce_every_file() {
    if !isolated(false) {
        return;
    }
    let dir = Scratch::new();
    let root = dir.0.join("source");
    let mut saved = save(&project(), &root);
    let path = std::path::PathBuf::from(env::var_os("XDG_STATE_HOME").unwrap())
        .join("modernflowbench")
        .join(&saved.id);
    assert_eq!(
        saved.manifest_digest,
        format!(
            "{:x}",
            Sha256::digest(fs::read(path.join("manifest.json")).unwrap())
        )
    );
    assert_eq!(saved.recapture().unwrap().tree, project());
    for entry in fs::read_dir(&path).unwrap() {
        let name = entry.unwrap().path();
        let bytes = fs::read(&name).unwrap();
        fs::write(&name, b"{}").unwrap();
        assert!(saved.recapture().is_err(), "{name:?}");
        fs::write(name, bytes).unwrap();
    }
    let id = std::mem::take(&mut saved.id);
    assert_eq!(saved.recapture().err().unwrap().0, "inventory_changed");
    saved.id = id;
    let file = path.join("manifest.json");
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, [bytes.as_slice(), b" "].concat()).unwrap();
    saved.manifest_digest = format!("{:x}", Sha256::digest(fs::read(&file).unwrap()));
    assert!(saved.recapture().is_err());
    fs::write(file, &bytes).unwrap();
    saved.manifest_digest = format!("{:x}", Sha256::digest(bytes));
    let original = saved.manifest_digest.clone();
    saved.manifest_digest.clear();
    assert!(saved.recapture().is_err());
    saved.manifest_digest = original;
    fs::write(root.join("README.md"), "changed").unwrap();
    assert!(saved.recapture().is_err());
    for (name, reason) in [
        (".env", "sensitive_review"),
        (".gitmodules", "external_input"),
    ] {
        fs::write(root.join(name), "placeholder").unwrap();
        let mut open = Vec::new();
        let saved = inventory(&root, true);
        let refused = saved.recapture_naming(&mut open).err().unwrap();
        assert_eq!(refused.0, reason);
        // The person who has to look at a file learns its name.
        let secret = reason == "sensitive_review";
        assert_eq!(open, [name][..usize::from(secret)]);
        let decision = propose(&saved, Choices::default()).err().unwrap();
        let found = if secret {
            json!([name])
        } else {
            json!(saved.id)
        };
        assert_eq!((&*decision[0].reason, &decision[0].found), (reason, &found));
        fs::remove_file(root.join(name)).unwrap();
    }
    // Only content, names and the executable bit count, not timestamps.
    let current = inventory(&root, true);
    let readme = root.join("README.md");
    fs::write(&readme, "changed").unwrap();
    assert!(current.recapture().is_ok());
    let mode = |bits| fs::set_permissions(&readme, fs::Permissions::from_mode(bits)).unwrap();
    mode(0o755);
    assert_eq!(current.recapture().err().unwrap().0, "inventory_changed");
    mode(0o644);
    fs::write(root.join("added"), "").unwrap();
    assert_eq!(current.recapture().err().unwrap().0, "inventory_changed");
    fs::remove_file(root.join("added")).unwrap();
    assert!(current.recapture().is_ok());
    symlink("README.md", root.join("help")).unwrap();
    assert!(inventory(&root, true).recapture().unwrap().tree.has_links());
    let link = dir.0.join("link");
    symlink(&root, &link).unwrap();
    let args = [
        "--repo".into(),
        link.display().to_string(),
        "--working-tree".into(),
    ];
    assert!(discover(parse(false, &args, true).unwrap()).is_err());
    let git = |args: &[&str]| git(&root, args);
    git(&["init", "-q", "--template="]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let commit = inventory(&root, false);
    fs::write(root.join("README.md"), "local").unwrap();
    git(&["commit", "-qam", "two"]);
    let fixed = commit.recapture().unwrap();
    assert_eq!(fixed.tree.files()["README.md"].bytes(), b"changed");
}

pub(crate) fn rust(input: &Inventory, root: &Path) -> Proposal {
    let options = Choices {
        toolchain: Some(root.into()),
        ..Default::default()
    };
    let review = propose(input, options).unwrap();
    assert_eq!(review.settings, ["build.rs"]);
    review.proposal
}

#[test]
fn decisions_are_specific_and_collected() {
    if !isolated(false) {
        return;
    }
    let dir = Scratch::new();
    let root = dir.0.join("source");
    fs::create_dir(&root).unwrap();
    let reasons = || {
        let list = propose(&inventory(&root, true), Choices::default())
            .err()
            .unwrap();
        list.into_iter().map(|d| d.reason).collect::<Vec<_>>()
    };
    fs::write(root.join("go.mod"), "").unwrap();
    assert_eq!(reasons(), ["unknown_project"]);
    fs::write(root.join("app.py"), "import psycopg").unwrap();
    assert_eq!(reasons(), ["database", "migration", "seed"]);
    fs::write(root.join("app.py"), "import flask").unwrap();
    assert_eq!(reasons(), ["python_packages", "migration", "seed"]);
    let cargo = root.join("crate");
    fs::create_dir(&cargo).unwrap();
    fs::write(
        cargo.join("Cargo.toml"),
        "[package]\nname='unit'\n[[bin]]\nname='tool'",
    )
    .unwrap();
    assert_eq!(reasons(), ["project_root"]);
    fs::remove_file(root.join("app.py")).unwrap();
    fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\nchannel='fixture'",
    )
    .unwrap();
    assert_eq!(reasons(), ["missing_lock", "toolchain"]);
    let tools = std::path::PathBuf::from(env::var_os("RUSTUP_HOME").unwrap()).join("toolchains");
    for pin in ["fixture", "other"] {
        let path = tools.join(format!("{pin}-x86_64-unknown-linux-gnu"));
        for d in ["bin", "lib/rustlib/x86_64-unknown-linux-gnu/lib"] {
            fs::create_dir_all(path.join(d)).unwrap();
        }
        program(&path.join("bin/cargo"));
        program(&path.join("bin/rustc"));
    }
    assert_eq!(reasons(), ["missing_lock"]);
    fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
    let choice = Choices {
        entry: Some("crate/Cargo.toml".into()),
        ..Default::default()
    };
    fs::write(cargo.join("Cargo.lock"), "version = 4\n").unwrap();
    let errors = propose(&inventory(&root, true), choice).err().unwrap();
    // Cargo does not read the lock file of a member. Name the missing one, but
    // not as something that was found.
    let [lock] = errors.as_slice() else {
        panic!("{errors:?}");
    };
    assert_eq!(
        (&*lock.reason, &lock.found, &*lock.missing),
        ("missing_lock", &json!([]), "Cargo.lock")
    );
    fs::write(root.join("Cargo.toml"), "[workspace]\nexclude = ['crate']").unwrap();
    let choice = Choices {
        entry: Some("crate/Cargo.toml".into()),
        ..Default::default()
    };
    let errors = propose(&inventory(&root, true), choice).err().unwrap();
    let list: Vec<_> = errors.iter().map(|error| &*error.reason).collect();
    assert_eq!(list, ["workspace"], "no question about its lock file");
    fs::remove_file(root.join("Cargo.toml")).unwrap();
    for source in ["git+path", "registry+other"] {
        fs::write(
            cargo.join("Cargo.lock"),
            format!(
                "version = 4\n[[package]]\nname = \"unit\"\nversion = \"1\"\nsource = \"{source}\""
            ),
        )
        .unwrap();
        assert_eq!(reasons(), ["dependency_source"]);
    }
    fs::remove_file(root.join("rust-toolchain.toml")).unwrap();
    fs::write(root.join("rust-toolchain"), "other").unwrap();
    assert_eq!(reasons(), ["dependency_source"]);
    fs::remove_file(root.join("rust-toolchain")).unwrap();
    assert_eq!(reasons(), ["dependency_source", "toolchain"]);
}

pub(crate) fn toolchain(path: &Path) {
    for dir in ["lib", "bin", "bin/gcc-ld"] {
        fs::create_dir_all(path.join(rust::TARGET).join(dir)).unwrap();
    }
    fs::create_dir_all(path.join("bin")).unwrap();
    for name in ["cargo", "rustc", "rustdoc"] {
        program(&path.join("bin").join(name));
    }
}

/// Ordinary checks run no sandbox, so its programs may be missing. One file in
/// this folder stands in for everything below `/usr`.
pub(crate) fn without_sandbox(folder: &Path) -> impl Fn(Installation) -> Installation {
    let system = folder.join("program");
    program(&system);
    move |mut tools| {
        for (name, path) in &mut tools.0 {
            if name.starts_with("/usr/") {
                path.clone_from(&system);
            }
        }
        tools
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn a_complete_project_becomes_one_proposal() {
    if !Path::new("/usr/bin/gcc").exists() || !isolated(false) {
        return;
    }
    let dir = Scratch::new();
    let root = dir.0.join("source");
    let crate_dir = root.join("crate");
    fs::create_dir_all(crate_dir.join("src/bin")).unwrap();
    let put = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    put(
        "crate/Cargo.toml",
        "[package]\nname='my-unit'\nedition='2021'",
    );
    put("crate/src/lib.rs", "");
    put("crate/src/bin/tool-x.rs", "fn main() {}");
    put("rust-toolchain", "fixture");
    let dependency = format!(
        "version = 4\n[[package]]\nname = \"dep\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{}\"\n",
        "a".repeat(64)
    );
    put("crate/Cargo.lock", &dependency);
    let tools = std::path::PathBuf::from(env::var_os("RUSTUP_HOME").unwrap()).join("toolchains");
    for name in ["fixture", "other"] {
        toolchain(&tools.join(name));
    }
    let place = without_sandbox(&dir.0);
    let ask = |choices: Choices| {
        propose_with(&inventory(&root, true), choices, &place).map_err(|list| {
            list.into_iter()
                .map(|d| (d.reason, d.found))
                .collect::<Vec<_>>()
        })
    };
    let target = |name: &str| Choices {
        target: Some(name.into()),
        ..Default::default()
    };
    assert_eq!(
        ask(Choices::default()).err().unwrap(),
        [(
            "rust_target".to_owned(),
            serde_json::json!(["lib:my-unit", "bin:tool-x"])
        )]
    );
    let review = ask(target("bin:tool-x")).unwrap_or_else(|e| panic!("{e:?}"));
    // The verifier accepts every recipe that is proposed here.
    let graded = |record: &Record| {
        crate::verifier::project::review(record, Probe::Executable, None, LIMITS, 2).is_ok()
    };
    assert!(graded(review.proposal.review()));
    let recipe = &review.proposal.review().recipe;
    assert_eq!(recipe.argv[2..5], ["--frozen", "--bin", "tool-x"]);
    assert_eq!(
        (&*recipe.root, &*recipe.artifact),
        ("crate", "debug/tool-x")
    );
    assert_eq!(review.toolchain, Some(tools.join("fixture")));
    let pinned: Vec<_> = review.proposal.review().lockfiles.keys().collect();
    assert_eq!(pinned, ["crate/Cargo.lock"]);
    // The digest of this build covers the archive, but nobody has supplied it.
    assert_eq!(review.packages[0].filename(), "dep-1.0.0.crate");
    let store = Store::create(&dir.0.join("store")).unwrap();
    let digest = review.proposal.review().digest();
    let built = review.proposal.build(&digest, &store, capacity());
    assert_eq!(built.err(), Some(Error::PackageSource));

    put("crate/Cargo.lock", "version = 4\n");
    let edited = Limits {
        tasks: 64,
        ..LIMITS
    };
    let mut choices = target("lib:my-unit");
    choices.limits = Some(edited.clone());
    let review = ask(choices).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(review.proposal.review().limits, edited);
    assert!(graded(review.proposal.review()));
    let recipe = &review.proposal.review().recipe;
    assert_eq!(recipe.argv[2..4], ["--frozen", "--lib"]);
    assert_eq!(recipe.artifact, "debug/libmy_unit.rlib");
    assert!(review.packages.is_empty());
    let recipe = &review.proposal.review().recipe;
    assert_eq!(recipe.packages_digest, None);
    // Cargo builds it without the hyphen, and a saved build has only that name.
    let same = ask(target("lib:my_unit")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(same.proposal.review().recipe, *recipe);
    for other in ["bin:tool_x", "lib:tool-x", "lib:other"] {
        let reason = ask(target(other)).err().unwrap();
        assert_eq!(reason[0].0, "rust_target", "{other}");
    }

    // A member of a workspace has the same recipe, but the lock file above it.
    assert_eq!(same.ignored, None);
    put("Cargo.toml", "[workspace]\nmembers = ['crate']\n");
    put("Cargo.lock", &dependency);
    let choose = || {
        ask(Choices {
            entry: Some("crate/Cargo.toml".into()),
            ..target("lib:my-unit")
        })
        .unwrap_or_else(|e| panic!("{e:?}"))
    };
    let member = choose();
    let record = member.proposal.review();
    assert!(graded(record));
    assert_eq!(record.recipe.root, "crate");
    assert_eq!(record.recipe.argv, recipe.argv);
    let pinned: Vec<_> = record.lockfiles.keys().collect();
    assert_eq!(pinned, ["Cargo.lock"]);
    assert_eq!(member.packages[0].filename(), "dep-1.0.0.crate");
    assert_eq!(member.ignored.as_deref(), Some("crate/Cargo.lock"));
    fs::remove_file(crate_dir.join("Cargo.lock")).unwrap();
    assert_eq!(choose().ignored, None);
    put("crate/Cargo.lock", "version = 4\n");
    for name in ["Cargo.toml", "Cargo.lock"] {
        fs::remove_file(root.join(name)).unwrap();
    }

    // The project's pin also binds a toolchain that the user names, and
    // nothing inside the project can supply its own compiler.
    let inside = root.join("tools/fixture");
    toolchain(&inside);
    for (path, accepted) in [
        (tools.join("fixture"), true),
        (tools.join("other"), false),
        (tools.join("absent"), false),
        ("fixture".into(), false),
        (inside, false),
    ] {
        let mut choices = target("lib:my-unit");
        choices.toolchain = Some(path.clone());
        let answer = ask(choices).map(|_| ()).map_err(|list| list[0].0.clone());
        assert_eq!(answer.is_ok(), accepted, "{path:?}");
        assert!(accepted || answer == Err("toolchain".into()));
    }
    let mut choices = target("lib:my-unit");
    choices.service = Some(python::Service::default());
    choices.limits = Some(Limits { tasks: 7, ..LIMITS });
    let reasons: Vec<_> = ask(choices)
        .err()
        .unwrap()
        .into_iter()
        .map(|d| d.0)
        .collect();
    assert_eq!(reasons, ["limits", "service"]);

    // A link never passes its target's name off as a channel. Links and
    // broken files that the selection does not need are no obstacle.
    fs::rename(root.join("rust-toolchain"), root.join("pin")).unwrap();
    put("fixture", "other");
    symlink("fixture", root.join("rust-toolchain")).unwrap();
    let reason = ask(target("lib:my-unit")).err().unwrap();
    assert_eq!(reason[0].0, "metadata");
    fs::remove_file(root.join("rust-toolchain")).unwrap();
    fs::rename(root.join("pin"), root.join("rust-toolchain")).unwrap();
    symlink("fixture", root.join("requirements.txt")).unwrap();
    fs::write(root.join("pyproject.toml"), b"\xff").unwrap();
    assert!(ask(target("lib:my-unit")).is_ok());

    // The same source with an API needs one choice, then no more questions.
    fs::create_dir_all(root.join("db/migrations")).unwrap();
    fs::remove_file(root.join("requirements.txt")).unwrap();
    fs::remove_file(root.join("pyproject.toml")).unwrap();
    put("app.py", "import sqlite3\n");
    put("db/migrations/1.sql", "CREATE TABLE t (x);");
    put("db/seed.sql", "INSERT INTO t VALUES (1);");
    assert_eq!(ask(Choices::default()).err().unwrap()[0].0, "project_root");
    let api = |target: Option<&str>| {
        ask(Choices {
            entry: Some("app.py".into()),
            target: target.map(Into::into),
            ..Default::default()
        })
    };
    let review = api(None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(review.proposal.review().recipe.root, "");
    let service = &review.proposal.service().unwrap()["service"];
    assert_eq!(service["migration"], "db/migrations");
    assert_eq!(service["seed"], "db/seed.sql");
    assert!(review.toolchain.is_none() && review.packages.is_empty());
    assert_eq!(api(Some("lib:my-unit")).err().unwrap()[0].0, "rust_options");
}
