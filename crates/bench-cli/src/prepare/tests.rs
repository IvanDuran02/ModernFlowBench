pub(crate) mod discovery;
pub(crate) mod http;
pub(crate) mod packages;
mod suite;
use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{File, prepared::Tool};
use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

/// Works in the sandbox of an agent and in every one of the verifier.
pub(crate) const DEVICES: &str = include_str!("tests/devices.py");

/// These files stand in for the tools that a record lists.
pub(crate) fn installation<'a>(
    files: impl IntoIterator<Item = (&'a str, std::path::PathBuf)>,
) -> Installation {
    let files = files.into_iter();
    Installation(files.map(|(place, file)| (place.into(), file)).collect())
}

/// What a record would list for these tools.
pub(crate) fn pins(tools: Installation) -> std::collections::BTreeMap<String, Tool> {
    tools.inspect().unwrap().pins
}

pub(crate) fn project() -> Tree {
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
    if std::path::Path::new("/packages").exists() {
        assert_eq!(std::fs::read_dir("/packages").unwrap().count(), 1);
        assert!(std::path::Path::new("/packages/rate-1.0.0/src/lib.rs").is_file());
        for folder in ["/packages", "/packages/rate-1.0.0", "/.cargo"] {
            assert!(std::fs::write(format!("{folder}/extra"), "no").is_err());
        }
    }
    let linker = std::path::PathBuf::from(std::env::var("RUSTC_LINKER").unwrap());
    assert!(linker.is_file() && linker.starts_with("/usr"));
    assert_eq!(linker.canonicalize().unwrap(), linker);
    // Debian's `cc` leads there.
    let cc = std::process::Command::new("/etc/alternatives/cc").arg("--version").output();
    assert!(cc.unwrap().status.success());
    for line in std::fs::read_to_string("/proc/net/dev").unwrap().lines().skip(2) {
        assert_eq!(line.split_once(':').unwrap().0.trim(), "lo");
    }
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

pub(crate) fn capacity() -> Capacity {
    Capacity {
        available: supervisor::Limits {
            cpu_millis: 1000,
            ram_bytes: 512 << 20,
            scratch_bytes: 256 << 20,
            files: 1000,
            processes: LIMITS.tasks,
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

fn required_pins(record: &Record, compiler: &str) {
    for name in [
        "/tools/bin/cargo",
        "/tools/bin/rustc",
        compiler,
        "/usr/bin/ld",
        "/usr/bin/as",
        "/usr/bin/bwrap",
        "/usr/bin/python3",
        "/usr/bin/env",
        "/usr/bin/timeout",
        "/usr/bin/systemd-run",
    ] {
        assert!(record.tools[name].executable, "{name}");
    }
    for file in [
        "libc.so.6",
        "libm.so.6",
        "ld-linux-x86-64.so.2",
        "libgcc_s.so.1",
        "collect2",
        "crtbeginS.o",
        "crtendS.o",
        "libgcc.a",
        "libgcc_s.so",
        "liblto_plugin.so",
    ] {
        assert!(
            record
                .tools
                .keys()
                .any(|name| { name.starts_with("/usr/") && Path::new(name).ends_with(file) }),
            "{file}"
        );
    }
}

#[test]
fn gcc_plugin_can_be_non_executable_and_separate_from_libraries() {
    let dir = Scratch::new();
    let programs = dir.0.join("libexec/gcc");
    let libraries = dir.0.join("lib/gcc");
    fs::create_dir_all(&programs).unwrap();
    fs::create_dir_all(&libraries).unwrap();
    let search = format!(
        "install: {0}/\nprograms: ={1}/absent/:{1}/\nlibraries: ={0}/\n",
        libraries.display(),
        programs.display()
    );
    let library = libraries.join("liblto_plugin.so");
    let helper = programs.join("liblto_plugin.so");
    assert_eq!(rust::linker_plugin(&search), None);
    fs::write(&library, b"library").unwrap();
    assert_eq!(rust::linker_plugin(&search), None);
    fs::write(&helper, b"helper").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(rust::linker_plugin(&search), Some(helper.clone()));
    fs::remove_file(library).unwrap();
    assert_eq!(rust::linker_plugin(&search), Some(helper));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn installed_gcc_reports_all_six_support_files() {
    // A development checkout can use another C compiler. On Ubuntu CI
    // exercise the actual installed GCC without compiling any source.
    let gcc = Path::new("/usr/bin/gcc");
    if !gcc.try_exists().unwrap() {
        return;
    }
    let gcc = gcc.canonicalize().unwrap();
    for name in [
        "collect2",
        "crtbeginS.o",
        "crtendS.o",
        "libgcc.a",
        "libgcc_s.so",
        "liblto_plugin.so",
    ] {
        let path = rust::gcc_support(gcc.to_str().unwrap(), name).unwrap();
        let file = Path::new(&path);
        assert!(
            file.starts_with("/usr") && file.ends_with(name) && file.is_file(),
            "{name}"
        );
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn rust_pins_include_a_linker_without_system_alternatives() {
    use std::os::unix::fs::symlink;
    const COMPILER: &str = "/usr/bin/x86_64-linux-gnu-gcc-15";
    let dir = Scratch::new();
    let root = dir.0.join("rust");
    let target = root.join("lib/rustlib/x86_64-unknown-linux-gnu");
    fs::create_dir_all(target.join("lib")).unwrap();
    fs::create_dir_all(target.join("bin/gcc-ld")).unwrap();
    let usr = dir.0.canonicalize().unwrap().join("usr");
    let bin = usr.join("bin");
    let alternatives = dir.0.join("etc/alternatives");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&alternatives).unwrap();
    symlink("../../etc/alternatives/cc", bin.join("cc")).unwrap();
    symlink("../../etc/alternatives/c++", bin.join("c++")).unwrap();
    let resolve = || {
        rust::with_support(&root, "units", &usr, |compiler, name| {
            assert_eq!(compiler, COMPILER);
            Ok(format!("/usr/lib/gcc/{name}"))
        })
    };
    // A final file outside the sandbox's /usr cannot be the linker.
    program(&alternatives.join("cc"));
    assert_eq!(resolve().err(), Some(Error::Tool("/usr/bin/cc".into())));
    fs::remove_file(alternatives.join("cc")).unwrap();
    symlink("../../usr/bin/gcc", alternatives.join("cc")).unwrap();
    symlink("x86_64-linux-gnu-gcc-15", bin.join("gcc")).unwrap();
    program(&bin.join("x86_64-linux-gnu-gcc-15"));
    // The one for C++ can be missing, or somewhere that no sandbox has.
    let without = resolve().unwrap().1.0;
    program(&alternatives.join("c++"));
    assert_eq!(resolve().unwrap().1.0, without);
    fs::remove_file(alternatives.join("c++")).unwrap();
    symlink("../../usr/bin/g++-15", alternatives.join("c++")).unwrap();
    program(&bin.join("g++-15"));
    let (recipe, mut installation) = resolve().unwrap();
    assert_eq!(installation.0[COMPILER], Path::new(COMPILER));
    assert_eq!(
        installation.0["/usr/bin/g++-15"],
        Path::new("/usr/bin/g++-15")
    );
    assert_eq!(installation.0.len(), without.len() + 1);
    fs::remove_file(alternatives.join("cc")).unwrap();
    assert!(!bin.join("cc").exists());
    // Pin the returned selection using only the synthetic /usr.
    for path in installation.0.values_mut() {
        if let Ok(relative) = path.strip_prefix("/usr") {
            *path = usr.join(relative);
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        program(path);
    }
    let proposal = Proposal::new(b"inventory", project(), &[], recipe, installation).unwrap();
    required_pins(proposal.review(), COMPILER);
    assert_eq!(
        links(&proposal.review().tools),
        [
            ("/etc/alternatives/cc", COMPILER),
            ("/etc/alternatives/c++", "/usr/bin/g++-15")
        ]
    );
    assert!(proposal.review().recipe.argv.windows(2).any(|args| {
        args == [
            "--config",
            r#"target.x86_64-unknown-linux-gnu.linker="/usr/bin/x86_64-linux-gnu-gcc-15""#,
        ]
    }));
}

#[test]
fn links_lead_only_to_approved_compilers() {
    let dir = Scratch::new();
    program(&dir.0.join("tool"));
    let pin = fake(&dir.0.join("tool")).inspect().unwrap().pins;
    let pin = pin.into_values().next().unwrap();
    let found = |places: &[&str]| {
        let approved = places
            .iter()
            .map(|place| ((*place).to_owned(), pin.clone()));
        let approved = approved.collect();
        let links = links(&approved).into_iter();
        links
            .map(|(link, file)| format!("{link} {file}"))
            .collect::<Vec<_>>()
    };
    let cc = "/etc/alternatives/cc /usr/bin/x86_64-linux-gnu-gcc-15";
    let cxx = "/etc/alternatives/c++ /usr/bin/x86_64-linux-gnu-g++-15";
    let [c, cplus] = [cc, cxx].map(|row| row.split_once(' ').unwrap().1);
    assert_eq!(found(&[c, cplus, "/usr/bin/ld"]), [cc, cxx]);
    assert_eq!(
        found(&["/usr/bin/c++"]),
        ["/etc/alternatives/c++ /usr/bin/c++"]
    );
    // No link without an approved file. Other places only look like one.
    assert!(found(&["/usr/bin/cc", "/usr/bin/ld"]).is_empty());
    for other in ["/usr/lib/gcc/collect2", "/usr/bin/gcc/ld", "/tools/bin/gcc"] {
        assert!(found(&[other]).is_empty(), "{other}");
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn a_system_compiler_must_have_its_driver_pinned() {
    let dir = Scratch::new();
    let usr = dir.0.canonicalize().unwrap().join("usr");
    let std = "lib/rustlib/x86_64-unknown-linux-gnu/lib";
    for folder in ["bin", std] {
        fs::create_dir_all(usr.join(folder)).unwrap();
    }
    program(&usr.join("bin/cc"));
    for file in ["librustc_driver-1.so", "libunrelated.so"] {
        program(&usr.join("lib").join(file));
    }
    program(&usr.join(std).join("libstd.rlib"));
    let resolve = |system: &Path| {
        rust::with_support(&usr, "units", system, |_, name| {
            Ok(format!("/usr/lib/gcc/{name}"))
        })
        .map(|(_, tools)| tools.0)
    };
    let tools = resolve(&usr).unwrap();
    assert!(tools.contains_key("/tools/lib/librustc_driver-1.so"));
    assert!(tools.contains_key(&format!("/tools/{std}/libstd.rlib")));
    assert!(!tools.contains_key("/tools/lib/libunrelated.so"));
    // An installation of its own needs every folder and all its libraries.
    assert!(resolve(Path::new("/usr")).is_err());
    for folder in ["bin", "bin/gcc-ld"] {
        fs::create_dir_all(usr.join(rust::TARGET).join(folder)).unwrap();
    }
    if Path::new("/usr/bin/cc").exists() {
        let tools = resolve(Path::new("/usr")).unwrap();
        assert!(tools.contains_key("/tools/lib/libunrelated.so"));
    }
    fs::remove_file(usr.join("lib/librustc_driver-1.so")).unwrap();
    assert_eq!(
        resolve(&usr).err(),
        Some(Error::Tool("/tools/lib/librustc_driver".into()))
    );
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
    // Neither one tool more nor one less is the approved set.
    let mut more = fake(&copy);
    more.0.insert("/tools/other".into(), copy.clone());
    let differs = |place: &str| Some(Error::Tool(place.into()));
    assert_eq!(more.verify(pinned).err(), differs("/tools/other"));
    let none = Installation::default().verify(pinned);
    assert_eq!(none.err(), differs("/tools/bin/cargo"));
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
fn approval_binds_manifest_and_driver_contents() {
    let dir = Scratch::new();
    let path = dir.0.join("tool");
    program(&path);
    let make = |bytes| {
        Proposal::new(
            bytes,
            project(),
            &[],
            rust::recipe("units", "/usr/bin/gcc"),
            fake(&path),
        )
        .unwrap()
    };
    let proposal = make(b"inventory");
    let record = proposal.review();
    assert_eq!(
        &*record.manifest_digest,
        format!("{:x}", Sha256::digest(b"inventory"))
    );
    assert_ne!(record.digest(), make(b"changed").review().digest());
    let driver = serde_json::json!([
        concat!(names!(python), include_str!("limits.py")),
        concat!(
            "QUERY = r'''\n",
            include_str!("python/query.py"),
            "\n'''\n",
            include_str!("python/service.py"),
            "\n",
            include_str!("build.py")
        ),
        include_str!("python.rs"),
        include_str!("rust/vendor.py"),
        include_str!("rust/offline.rs"),
        include_str!("linux.rs"),
        include_str!("mod.rs"),
        include_str!("tools.rs"),
        LIMITS
    ]);
    assert_eq!(
        &*record.driver_digest,
        format!("{:x}", Sha256::digest(driver.to_string()))
    );
    let mut changed = record.clone();
    changed.driver_digest = record.manifest_digest.clone();
    assert_ne!(record.digest(), changed.digest());
}

#[test]
fn only_a_project_with_cargo_can_lack_its_commands() {
    let dir = Scratch::new();
    let path = dir.0.join("tool");
    program(&path);
    let recipe = rust::recipe("units", "/usr/bin/gcc");
    let proposal = Proposal::new(b"inventory", project(), &[], recipe, fake(&path)).unwrap();
    let mut record = proposal.review().clone();
    assert_eq!(rust::unavailable(&record), ["cargo clippy", "cargo fmt"]);
    // As in a Python project.
    record.tools.remove("/tools/bin/cargo").unwrap();
    assert!(rust::unavailable(&record).is_empty());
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
    let recipe = rust::recipe("units", "/usr/bin/gcc");
    assert_eq!(
        recipe.argv,
        [
            "/tools/bin/cargo",
            "build",
            "--frozen",
            "--lib",
            "--config",
            "profile.dev.incremental=false",
            "--config",
            r#"target.x86_64-unknown-linux-gnu.linker="/usr/bin/gcc""#,
            "--jobs",
            "1",
            "--target-dir",
            "/tmp/out",
            "--config",
            r#"build.build-dir="/tmp/out""#
        ]
    );
    let original = propose(recipe.clone()).unwrap();
    let confirmed = original.review().digest();
    let resized = |tasks| {
        propose(recipe.clone())
            .unwrap()
            .with_limits(Limits { tasks, ..LIMITS })
    };
    assert!(resized(1025).is_err());
    let smaller = resized(100).unwrap();
    let pin = smaller.review().digest();
    assert_ne!(pin, confirmed);
    let mut room = capacity();
    room.available.processes = 99;
    let short = supervisor::Lack {
        pool: supervisor::Pool::Processes,
        needs: 100,
        free: 99,
    };
    assert_eq!(
        smaller
            .build_with(&pin, &store, room, |_, _, _, _| panic!("too large"))
            .err(),
        Some(Error::Capacity(supervisor::Error::Insufficient(short)))
    );
    let mut nested = recipe.clone();
    nested.root = "src".into();
    assert!(propose(nested.clone()).is_ok());
    for path in ["sr", "absent", "src/lib.rs"] {
        nested.root = path.into();
        assert_eq!(
            propose(nested.clone()).err(),
            Some(Error::Root(path.into()))
        );
    }
    let mut edited = recipe.clone();
    edited.argv.push("--verbose".into());
    assert_eq!(
        propose(edited)
            .unwrap()
            .build_with(&confirmed, &store, capacity(), |_, _, _, _| panic!(
                "unapproved"
            ))
            .err(),
        Some(Error::Approval)
    );
    let mut small = capacity();
    small.available.ram_bytes -= 1;
    assert_eq!(
        original
            .build_with(&confirmed, &store, small, |_, _, _, _| panic!(
                "insufficient"
            ))
            .err(),
        Some(Error::Capacity(supervisor::Error::Insufficient(
            supervisor::Lack {
                pool: supervisor::Pool::RamBytes,
                needs: small.available.ram_bytes + 1,
                free: small.available.ram_bytes,
            }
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
    if !discovery::isolated(true) {
        return;
    }
    let dir = Scratch::new();
    let store = Store::create(&dir.0.join("store")).unwrap();
    let cargo = std::env::var_os("CARGO").expect("installed Cargo");
    let root = Path::new(&cargo).parent().unwrap().parent().unwrap();
    let start = Instant::now();
    let folder = dir.0.join("source");
    let proposal = discovery::rust(&discovery::save(&project(), &folder), root);
    let elapsed = start.elapsed();
    let compiler = fs::canonicalize("/usr/bin/cc").unwrap();
    required_pins(proposal.review(), compiler.to_str().unwrap());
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
    // A trial needs a copy with a path that names nobody.
    let base = dir.0.clone();
    let copies = Copies {
        base,
        ..Copies::default()
    };
    for kind in ["new", "kept"] {
        let start = Instant::now();
        assert!(copies.keep(&proposal.tools).unwrap().neutral());
        println!("{kind} copy {:?}", start.elapsed());
    }
    let confirmed = proposal.review().digest();
    let evidence = proposal.build(&confirmed, &store, capacity()).unwrap();
    assert_eq!(evidence.record().digest(), confirmed);
    println!(
        "Both fresh library builds produced {}",
        &**evidence.artifact()
    );
    assert_eq!(evidence.source(), &project());
    fs::remove_file(folder.join("src/lib.rs")).unwrap();
    fs::write(folder.join("src/main.rs"), "fn main() {}").unwrap();
    let app = discovery::rust(&discovery::inventory(&folder, true), root);
    assert_eq!(app.review().recipe.artifact, "debug/units");
    let grant = app.review().digest();
    app.build(&grant, &store, capacity()).unwrap();
    packages::offline_library(root, &store);
    let mut missing = project().files().clone();
    missing.remove("README.md");
    let (recipe, tools) = rust::library(root, "units").unwrap();
    let without_readme = Proposal::new(
        b"without README",
        Tree::new(missing).unwrap(),
        &["Cargo.lock".into()],
        recipe,
        tools,
    )
    .unwrap();
    let confirm = without_readme.review().digest();
    assert_eq!(
        without_readme.build(&confirm, &store, capacity()).err(),
        Some(Error::Build)
    );
    // Use the same real service with small synthetic programs. In particular
    // a denied fork or a full scratch disk must not become a project error.
    for (script, expected) in [
        (
            "import signal\nsignal.raise_signal(signal.SIGTERM)",
            Error::Signal(15),
        ),
        // The signal says that a build gets no other kinds of sockets, and none
        // of these calls. The kernel itself would only miss an address. But a
        // test can start a server at either address of `localhost`.
        (
            r#"import ctypes, errno, signal, socket
libc = ctypes.CDLL(None, use_errno=True)
calls = [(libc.syscall(call, *args), ctypes.get_errno()) for call, args in
         [(425, (1, None)), (298, (None, 0, -1, -1, 0))]]
def missing(family):
    try:
        socket.socket(family, socket.SOCK_DGRAM).close()
    except OSError as error:
        return error.errno == errno.EAFNOSUPPORT
# A server at the name takes the first address, and so do some clients.
names = [row[4][0] for row in socket.getaddrinfo("localhost", 0, type=socket.SOCK_STREAM)]
for at, to in [("::1", "localhost"), (names[0], "127.0.0.1"), ("127.0.0.1", names[0])]:
    family = socket.AF_INET6 if ":" in at else socket.AF_INET
    with socket.create_server((at, 0), family=family) as server:
        socket.create_connection((to, server.getsockname()[1])).close()
families = [n for n in (1, 2, 16, 17, 38, 40) if not missing(n)]
if names == ["127.0.0.1", "::1"] and families == [1, 2, 16] and calls == [(-1, errno.EPERM)] * 2:
    signal.raise_signal(signal.SIGUSR1)
"#,
            Error::Signal(10),
        ),
        (
            "import os\nos.symlink('/usr/bin', '/tmp/out')",
            Error::Artifact("env".into()),
        ),
        (
            r#"import threading
stop = threading.Event()
try:
    for _ in range(1024):
        threading.Thread(target=stop.wait).start()
finally:
    stop.set()
"#,
            Error::Limit("tasks"),
        ),
        (
            r#"import os
with open('/tmp/fill', 'wb') as f:
    usage = os.statvfs('/tmp')
    os.posix_fallocate(f.fileno(), 0, usage.f_bavail * usage.f_frsize)
    f.write(b'x')
"#,
            Error::Limit("scratch"),
        ),
    ] {
        let recipe = Recipe {
            root: String::new(),
            argv: ["/usr/bin/python3", "-I", "-S", "-c", script]
                .map(str::to_owned)
                .into(),
            artifact: "env".into(),
            packages_digest: None,
            services_digest: None,
        };
        let probe = Proposal::new(
            b"probe",
            project(),
            &[],
            recipe,
            Installation::system().unwrap(),
        )
        .unwrap();
        let digest = probe.review().digest();
        assert_eq!(
            probe.build(&digest, &store, capacity()).err(),
            Some(expected)
        );
    }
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
            rust::recipe("units", "/usr/bin/gcc"),
            fake(&path),
        )
        .unwrap();
        let confirmed = proposal.review().digest();
        if fault == "before" {
            fs::remove_file(&path).unwrap();
        }
        let mut count = 0;
        let result = proposal.build_with(&confirmed, &store, capacity(), |_, source, _, recipe| {
            count += 1;
            assert_eq!(recipe, &rust::recipe("units", "/usr/bin/gcc"));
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
    let recipe = rust::recipe("units", "/usr/bin/gcc");
    let hash = "a".repeat(64);
    for (text, error) in [
        ("failed", Error::Build),
        ("tasks", Error::Limit("tasks")),
        ("scratch", Error::Limit("scratch")),
        ("signal:15", Error::Signal(15)),
        ("signal:64", Error::Signal(64)),
        ("signal:0", Error::Sandbox),
        ("signal:65", Error::Sandbox),
        ("signal:09", Error::Sandbox),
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
    for answer in [hash.as_str(), "signal:9", "scratch", "failed"] {
        assert_eq!(
            linux::result(false, answer.as_bytes().to_vec(), &recipe),
            Err(Error::Sandbox)
        );
    }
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
    let mut tools = fake(&file).inspect().unwrap();
    let pin = tools.pins["/tools/bin/cargo"].clone();
    for compiler in ["/usr/bin/gcc-15", "/usr/bin/g++-15"] {
        tools.pins.insert(compiler.into(), pin.clone());
    }
    let source = Path::new("/fixture");
    let store = Store::create(&dir.0.join("store")).unwrap();
    let (none, some) = (
        packages::offline(&store, &[]),
        packages::offline(&store, &["rate"]),
    );
    let places: Vec<_> = some
        .mounts()
        .map(|(_, path)| path.to_str().unwrap())
        .collect();
    for job in ["prepare", "packages", "unpack"] {
        let mut launch = std::process::Command::new(linux::TIMEOUT);
        launch.env("MFB_TEST_UNRELATED", "remove");
        let custom = Limits {
            tasks: 12,
            memory_bytes: 256 << 20,
            scratch_bytes: 1 << 20,
            cpu_percent: 200,
            timeout_seconds: 10,
        };
        match job {
            "prepare" => linux::configure(&mut launch, &tools, source, &none, 1, &custom),
            "packages" => linux::configure(&mut launch, &tools, source, &some, 1, &custom),
            _ => {
                let packed = Path::new("/archives");
                rust::offline::configure(&mut launch, &tools, source, packed, 1, &custom);
            }
        }
        let args: Vec<_> = launch.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert_eq!(launch.get_program(), "/usr/bin/timeout");
        assert_eq!(launch.get_current_dir(), Some(Path::new("/")));
        assert!(launch.get_envs().next().is_none());
        let limits = serde_json::json!(custom).to_string();
        let observer = concat!(names!(python), include_str!("limits.py"));
        let stream = concat!(
            "__name__ = 'unpack'\n",
            include_str!("limits.py"),
            "\nsys.exit(main(stream))"
        );
        let (unit, observer) = match job {
            "unpack" => ("--unit=mfb-unpack-00000000000000000000000000000001", stream),
            _ => (
                "--unit=mfb-prepare-00000000000000000000000000000001",
                observer,
            ),
        };
        // Account for every argument, including mounts added by systemd.
        #[rustfmt::skip]
        let mut expected = vec![
            "--kill-after=2", "15", "/usr/bin/systemd-run",
            unit, "--user", "--pipe", "--wait", "--collect", "--quiet",
            "--expand-environment=no", "--working-directory=/",
            "-p", "MemoryMax=268435456", "-p", "TasksMax=12",
            "-p", "RuntimeMaxSec=10", "-p", "CPUQuota=200%",
            "-p", "MemorySwapMax=0", "-p", "OOMPolicy=kill", "-p", "LimitCORE=0",
            "-p", "TimeoutStopSec=1", "-p", "KillMode=control-group",
            "-p", "KeyringMode=private",
            "-p", "SystemCallFilter=~@keyring syslog perf_event_open \
                   io_uring_setup io_uring_enter io_uring_register",
            "-p", "SystemCallErrorNumber=EPERM", "-p", "SystemCallArchitectures=native",
            "-p", "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
            "/usr/bin/env", "-i", "/usr/bin/python3", "-I", "-S", "-c",
            observer, &limits,
            "--die-with-parent", "--new-session", "--unshare-all", "--unshare-user",
            "--disable-userns", "--clearenv",
            "--setenv", "PATH", "/tools/bin:/usr/bin",
            "--setenv", "LANG", "C.UTF-8",
            "--setenv", "HOME", "/tmp",
            "--ro-bind", "/usr", "/usr",
            "--symlink", "usr/bin", "/bin",
            "--symlink", "usr/lib", "/lib",
            "--symlink", "usr/lib64", "/lib64",
            "--proc", "/proc", "--ro-bind", "/dev/null", "/proc/keys",
            "--dev-bind", "/dev/null", "/dev/null",
            "--dev-bind", "/dev/zero", "/dev/zero",
            "--dev-bind", "/dev/full", "/dev/full",
            "--dev-bind", "/dev/random", "/dev/random",
            "--dev-bind", "/dev/urandom", "/dev/urandom",
            "--symlink", "/proc/self/fd", "/dev/fd",
            "--symlink", "/proc/self/fd/0", "/dev/stdin",
            "--symlink", "/proc/self/fd/1", "/dev/stdout",
            "--symlink", "/proc/self/fd/2", "/dev/stderr",
            "--symlink", "/tmp", "/dev/shm",
            "--size", "1048576", "--tmpfs", "/tmp",
            "--ro-bind", "/fixture", "/work",
        ];
        match job {
            "prepare" => (),
            "packages" => {
                expected.extend(["--ro-bind", places[0], "/packages"]);
                expected.extend(["--ro-bind", places[1], "/.cargo"]);
            }
            _ => expected.extend(["--ro-bind", "/archives", "/packages"]),
        }
        let helper = if job == "unpack" {
            include_str!("rust/vendor.py")
        } else {
            concat!(
                "QUERY = r'''\n",
                include_str!("python/query.py"),
                "\n'''\n",
                include_str!("python/service.py"),
                "\n",
                include_str!("build.py")
            )
        };
        #[rustfmt::skip]
        expected.extend([
            "--ro-bind", file.to_str().unwrap(), "/tools/bin/cargo",
            "--symlink", "/usr/bin/gcc-15", "/etc/alternatives/cc",
            "--symlink", "/usr/bin/g++-15", "/etc/alternatives/c++",
            "--remount-ro", "/", "--chdir", "/work",
            "/usr/bin/python3", "-I", "-S", "-c", helper,
        ]);
        assert_eq!(args, expected);
    }
}
