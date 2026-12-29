use super::*;
use crate::preflight::{Inventory, discover, parse};
use crate::prepare::discovery::{Choices, propose};
use std::{env, os::unix::fs::symlink, process::Command};

// Set private roots in a fresh process, without changing other tests' environment.
pub(super) fn isolated(lab: bool) -> bool {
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

pub(super) fn save(tree: &Tree, root: &Path) -> Inventory {
    for (name, file) in tree.files() {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file.bytes()).unwrap();
    }
    inventory(root, true)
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
        assert_eq!(inventory(&root, true).recapture().err().unwrap().0, reason);
        fs::remove_file(root.join(name)).unwrap();
    }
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
    let git = |args: &[&str]| {
        assert!(
            Command::new("/usr/bin/git")
                .current_dir(&root)
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "--template="]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let commit = inventory(&root, false);
    fs::write(root.join("README.md"), "local").unwrap();
    git(&["commit", "-qam", "two"]);
    let fixed = commit.recapture().unwrap();
    assert_eq!(fixed.tree.files()["README.md"].bytes(), b"changed");
}

pub(super) fn rust(input: &Inventory, root: &Path) -> Proposal {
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
    let errors = propose(&inventory(&root, true), choice).err().unwrap();
    assert_eq!(errors[0].reason, "workspace");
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
