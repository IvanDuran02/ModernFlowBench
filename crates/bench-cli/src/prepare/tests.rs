use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::File;
use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

fn project() -> Tree {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"units\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"units\"\nversion = \"0.1.0\"\n",
        ),
        ("README.md", "Apply seven points per unit."),
        (
            "build.rs",
            r#"
fn main() {
    assert_eq!(std::env::current_dir().unwrap(), std::path::Path::new("/work"));
    assert!(std::fs::write("/work/probe", "no").is_err());
    assert!(!std::path::Path::new("/home").exists());
    assert_eq!(std::env::var("HOME").unwrap(), "/tmp");
    std::fs::File::create_new("/tmp/clean-start").unwrap();
}
"#,
        ),
        (
            "src/lib.rs",
            "pub fn cost(n: usize) -> usize { n * 7 }\npub const HELP: &str = include_str!(\"../README.md\");",
        ),
    ];
    Tree::new(
        files
            .map(|(p, text)| (p.to_owned(), File::new(false, text.as_bytes())))
            .into(),
    )
    .unwrap()
}

fn capacity() -> Capacity {
    Capacity {
        available: supervisor::Limits {
            cpu_millis: 1000,
            ram_bytes: 512 << 20,
            scratch_bytes: 256 << 20,
            files: 1000,
            processes: 48,
        },
        committed: supervisor::Limits::default(),
        emergency: supervisor::Limits::default(),
        enforced: true,
    }
}

fn fake(path: &Path) -> Installation {
    Installation([("/tools/bin/cargo".to_owned(), path.to_path_buf())].into())
}

fn program(path: &Path) {
    fs::write(path, b"synthetic compiler").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn relocation_requires_identical_tools() {
    let dir = Scratch::new();
    let first = dir.0.join("first");
    let copy = dir.0.join("second");
    program(&first);
    program(&copy);
    let tools = fake(&first).inspect().unwrap();
    let pinned = &tools.pins;
    let cargo = &pinned["/tools/bin/cargo"];
    assert_eq!(cargo.bytes, 18);
    assert_eq!(
        &*cargo.sha256,
        format!("{:x}", Sha256::digest(b"synthetic compiler"))
    );
    assert!(cargo.executable);
    tools.check().unwrap();
    fake(&copy).verify(pinned).unwrap();
    let replacement = Installation([("/tools/other".into(), copy.clone())].into());
    assert!(replacement.verify(pinned).is_err());
    fs::rename(&copy, &first).unwrap();
    assert!(tools.check().is_err());
    let moved = fake(&first).verify(pinned).unwrap();
    // A same-size write must fall in another ctime tick even on Linux
    // filesystems that use the coarse clock.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&first, b"Synthetic compiler").unwrap();
    assert!(moved.check().is_err());
    assert!(fake(&first).verify(pinned).is_err());
    assert!(fake(&dir.0).inspect().is_err());
    fs::File::create(&copy)
        .unwrap()
        .set_len((2 << 30) + 1)
        .unwrap();
    assert!(fake(&copy).inspect().is_err());
    program(&first);
    fs::set_permissions(&first, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(fake(&first).verify(pinned).is_err());
    fs::remove_file(&first).unwrap();
    assert!(fake(&first).verify(pinned).is_err());
}

#[test]
fn approval_covers_the_exact_recipe_and_capacity_is_required() {
    let dir = Scratch::new();
    let path = dir.0.join("tool");
    program(&path);
    let store = Store::create(&dir.0.join("store")).unwrap();
    let propose = |recipe| {
        Proposal::new(
            b"inventory",
            project(),
            &["Cargo.lock".into()],
            recipe,
            fake(&path),
        )
    };
    let recipe = rust::library("units");
    assert_eq!(
        recipe.argv,
        [
            "/tools/bin/cargo",
            "build",
            "--frozen",
            "--lib",
            "--config",
            "profile.dev.incremental=false",
            "--jobs",
            "1",
            "--target-dir",
            "/tmp/out"
        ]
    );
    let original = propose(recipe.clone()).unwrap();
    let confirmed = original.review().digest();
    let mut edited = recipe.clone();
    edited.argv.push("--verbose".into());
    assert_eq!(
        propose(edited)
            .unwrap()
            .build_with(&confirmed, &store, capacity(), |_, _, _| panic!(
                "unapproved"
            ))
            .err(),
        Some(Error::Approval)
    );
    let mut small = capacity();
    small.available.ram_bytes -= 1;
    assert_eq!(
        original
            .build_with(&confirmed, &store, small, |_, _, _| panic!("insufficient"))
            .err(),
        Some(Error::Capacity(supervisor::Error::Insufficient(
            supervisor::Pool::RamBytes,
            1
        )))
    );
    let mut uninstalled = recipe;
    uninstalled.services_digest = Some("1".repeat(64).try_into().unwrap());
    assert!(matches!(
        propose(uninstalled.clone()),
        Err(Error::Unsupported(_))
    ));
    uninstalled.packages_digest = uninstalled.services_digest.take();
    assert!(matches!(propose(uninstalled), Err(Error::Unsupported(_))));
}

#[test]
#[ignore = "dedicated Linux host with an installed Rust toolchain, Bubblewrap and user systemd"]
fn rust_library() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let cargo = std::env::var_os("CARGO").expect("installed Cargo");
    let root = Path::new(&cargo).parent().unwrap().parent().unwrap();
    let start = Instant::now();
    let proposal = Proposal::new(
        b"fixture",
        project(),
        &["Cargo.lock".into()],
        rust::library("units"),
        rust::installed(root).unwrap(),
    )
    .unwrap();
    let elapsed = start.elapsed();
    let pins = &proposal.review().tools;
    let bytes: u64 = pins.values().map(|tool| tool.bytes).sum();
    let repeat = Instant::now();
    for _ in 0..100 {
        proposal.tools.check().unwrap();
    }
    println!(
        "{} files, {bytes} bytes, full {elapsed:?}, per check {:?}",
        pins.len(),
        repeat.elapsed() / 100
    );
    let confirmed = proposal.review().digest();
    let evidence = proposal.build(&confirmed, &store, capacity()).unwrap();
    assert_eq!(evidence.record().digest(), confirmed);
    println!(
        "Both fresh library builds produced {}",
        &**evidence.artifact()
    );
    let mut missing = project().files().clone();
    missing.remove("README.md");
    let without_readme = Proposal::new(
        b"without README",
        Tree::new(missing).unwrap(),
        &["Cargo.lock".into()],
        rust::library("units"),
        rust::installed(root).unwrap(),
    )
    .unwrap();
    let confirm = without_readme.review().digest();
    assert_eq!(
        without_readme.build(&confirm, &store, capacity()).err(),
        Some(Error::Build)
    );
    store.tidy().unwrap();
}

#[test]
fn fresh_builds_disagree_or_lose_the_tool() {
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let path = dir.0.join("tool");
    for fault in ["before", "during", "different", "none"] {
        program(&path);
        let proposal = Proposal::new(
            b"inventory",
            project(),
            &["Cargo.lock".into()],
            rust::library("units"),
            fake(&path),
        )
        .unwrap();
        let confirmed = proposal.review().digest();
        if fault == "before" {
            fs::remove_file(&path).unwrap();
        }
        let mut count = 0;
        let result = proposal.build_with(&confirmed, &store, capacity(), |_, source, recipe| {
            count += 1;
            assert_eq!(recipe, &rust::library("units"));
            assert_eq!(
                fs::read_to_string(source.join("README.md")).unwrap(),
                "Apply seven points per unit."
            );
            fs::remove_file(source.join("README.md")).unwrap();
            if fault == "during" && count == 2 {
                fs::remove_file(&path).unwrap();
            }
            let byte = if fault == "different" && count == 2 {
                "b"
            } else {
                "a"
            };
            Ok(byte.repeat(64).try_into().unwrap())
        });
        assert_eq!(count, if fault == "before" { 0 } else { 2 });
        assert_eq!(
            result.err(),
            match fault {
                "different" => Some(Error::Unstable),
                "none" => None,
                _ => Some(Error::Tool("/tools/bin/cargo".into())),
            }
        );
        store.tidy().unwrap();
    }
}

#[test]
fn preparation_requires_the_service_and_one_artifact() {
    let recipe = rust::library("units");
    let hash = "a".repeat(64);
    for (text, error) in [
        ("failed", Error::Build),
        ("missing", Error::Artifact(recipe.artifact.clone())),
        ("", Error::Sandbox),
        ("ok", Error::Sandbox),
        (&format!("{hash}\n"), Error::Sandbox),
    ] {
        assert_eq!(
            linux::result(true, text.as_bytes().to_vec(), &recipe),
            Err(error)
        );
    }
    assert_eq!(
        linux::result(false, hash.clone().into_bytes(), &recipe),
        Err(Error::Sandbox)
    );
    assert_eq!(
        &*linux::result(true, hash.clone().into_bytes(), &recipe).unwrap(),
        hash
    );
}

#[test]
fn launch_only_uses_the_confined_helper() {
    let dir = Scratch::new();
    let file = dir.0.join("tool");
    program(&file);
    let tools = fake(&file).inspect().unwrap();
    let source = Path::new("/fixture");
    let launch = linux::command(&tools, source, 1);
    let args: Vec<_> = launch.get_args().map(|arg| arg.to_str().unwrap()).collect();
    assert_eq!(launch.get_program(), "/usr/bin/timeout");
    for value in [
        "--user",
        "--wait",
        "--expand-environment=no",
        "MemoryMax=536870912",
        "MemorySwapMax=0",
        "CPUQuota=100%",
        "TasksMax=48",
        "RuntimeMaxSec=30",
        "KillMode=control-group",
        "--die-with-parent",
        "--unshare-all",
        "--disable-userns",
        "--clearenv",
    ] {
        assert!(args.contains(&value), "{value}");
    }
    for row in [
        &["--ro-bind", "/fixture", "/work"][..],
        &["--ro-bind", file.to_str().unwrap(), "/tools/bin/cargo"],
        &["--size", "268435456", "--tmpfs", "/tmp"],
        &["--remount-ro", "/", "--chdir", "/work"],
        &[
            "/usr/bin/python3",
            "-I",
            "-S",
            "-c",
            include_str!("build.py"),
        ],
    ] {
        assert!(args.windows(row.len()).any(|window| window == row));
    }
}
