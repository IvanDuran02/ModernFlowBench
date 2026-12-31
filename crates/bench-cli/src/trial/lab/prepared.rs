use super::*;
use crate::{
    prepare::{
        self, Offline, rust,
        tests::{packages::archive, pins},
    },
    suite::Store,
    trial::tests::{
        installed::executable,
        packages::left,
        prepared::{lock_packages, start_on},
    },
};
use modernflowbench_core::suite::{File, Request, fixture::request};
use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};

const LIB: &str = "/// Twice as much.
///
/// ```
/// assert_eq!(units::double(1), 2);
/// ```
pub fn double(n: u32) -> u32 {
    n * 2
}
#[test]
fn inside() {
    assert_eq!(double(2), 4);
}
";
const TEST: &str = "#[test]
fn outside() {
    assert_eq!(units::double(3), 6);
}
";

const CARGO: &str = r#"
import shutil
def cargo(folder, *command):
    run = subprocess.run(["cargo", *command], cwd=folder, capture_output=True, text=True)
    return [run.returncode, run.stdout, run.stderr]
"#;

/// This worker knows nothing about its sandbox.
const BODY: &str = r#"
own = [cargo("/work", *command) for command in (["test"], ["clippy"], ["fmt", "--check"])]
shutil.copytree("/work", "/tmp/extra", ignore=shutil.ignore_patterns("target"))
with open("/tmp/extra/Cargo.toml", "a") as file:
    file.write('\n[dependencies]\nextra = "1"\n')
def compiled(name, text):
    with open("/tmp/source." + name, "w") as file:
        file.write(text)
    # On Debian this is a link, which leads nowhere if the sandbox lacks its place.
    if not os.path.lexists("/usr/bin/" + name):
        return 7
    subprocess.run(["/etc/alternatives/" + name, "-xc++" if name == "c++" else "-xc",
                    "/tmp/source." + name, "-o", "/tmp/program"], check=True)
    return subprocess.run(["/tmp/program"]).returncode
compilers = [compiled("cc", "int main(void) { return 7; }"),
             compiled("c++", '#include <string>\nint main() { return std::string(7, 65).size(); }')]
places = ["/tools/bin/cargo", "/tools/bin/new", "/new"]
answer({"own": own, "extra": cargo("/tmp/extra", "test"), "root": sorted(os.listdir("/")),
        "tools": sorted(os.listdir("/tools/bin")), "compilers": compilers,
        "written": [errno(lambda: open(place, "w")) for place in places]})
"#;

/// The same as an installed program, whose answer is what it prints.
const PROGRAM: &str = r#"#!/usr/bin/python3 -IS
import json, os, subprocess, sys
assert sys.stdin.read()
own = []
for command in (["test"], ["clippy"], ["fmt", "--check"]):
    run = subprocess.run(["cargo", *command], cwd="/work", capture_output=True, text=True)
    own.append([run.returncode, run.stdout, run.stderr])
print(json.dumps({"own": own, "tools": sorted(os.listdir("/tools"))}))
"#;

/// What an agent may try with packages, each in its own copy of the project.
const PACKAGES: &str = r#"
import hashlib, re
own = [cargo("/work", command) for command in ("test", "build", "clippy")]
lock = open("/work/Cargo.lock").read()
def attempt(*command, change=None):
    shutil.rmtree("/tmp/other", ignore_errors=True)
    shutil.copytree("/work", "/tmp/other", ignore=shutil.ignore_patterns("target"))
    os.chdir("/tmp/other")
    if change:
        change()
    before = time.monotonic()
    run = cargo("/tmp/other", *command)
    assert time.monotonic() - before < 60, command
    said = re.sub(r"[0-9.]+s\b", "a moment", run[1] + run[2])
    return [run[0], said, open("Cargo.lock").read() == lock]
def depend(line):
    def change():
        text = open("Cargo.toml").read()
        open("Cargo.toml", "w").write(text.replace('beta = "2"', line))
    return change
def bring():
    shutil.copytree("/packages", "mine")
    os.makedirs(".cargo")
    open(".cargo/config.toml", "w").write(
        '[source.crates-io]\nreplace-with = "mine"\n[source.mine]\ndirectory = "mine"\n')
    source, sums = "mine/alpha-1.0.0/src/lib.rs", "mine/alpha-1.0.0/.cargo-checksum.json"
    text = "pub fn factor() -> u32 { 100 }\n"
    open(source, "w").write(text)
    known = json.load(open(sums))
    known["files"]["src/lib.rs"] = hashlib.sha256(text.encode()).hexdigest()
    json.dump(known, open(sums, "w"))
tried = {
    "update": attempt("update"),
    "regenerated": attempt("test", change=lambda: os.remove("Cargo.lock")),
    "added": attempt("add", "alpha"),
    "unknown": attempt("add", "gamma"),
    "other": attempt("add", "alpha@2"),
    "written": attempt("test", change=depend('beta = "2"\ngamma = "1"')),
    "newer": attempt("test", change=depend('beta = "3"')),
    "git": attempt("test", change=depend('beta = { git = "https://example.com/beta" }')),
    "mine": attempt("test", "--lib", change=bring),
}
os.chdir("/")
files = {}
for root in ("/packages", "/.cargo"):
    for folder, _, names in os.walk(root):
        for name in names:
            path = os.path.join(folder, name)
            executable = os.access(path, os.X_OK)
            files[path] = [hashlib.sha256(open(path, "rb").read()).hexdigest(), executable]
source = "/packages/alpha-1.0.0/src/lib.rs"
places = [source, "/packages/new", "/.cargo/config.toml", "/.cargo/new"]
answer({"own": own, "tried": tried, "files": files, "root": sorted(os.listdir("/")),
        "written": [errno(lambda: open(place, "w")) for place in places]})
"#;

/// Two made-up packages, one of which needs the other.
pub(in crate::trial) fn archives() -> BTreeMap<String, File> {
    let one = "[package]\nname = \"alpha\"\nversion = \"1.0.0\"\nedition = \"2021\"\n";
    let two = "[package]\nname = \"beta\"\nversion = \"2.0.0\"\nedition = \"2021\"\n[dependencies]\nalpha = \"1\"\n";
    [
        (
            "alpha-1.0.0",
            archive(&[
                ("alpha-1.0.0/Cargo.toml", Some(one)),
                (
                    "alpha-1.0.0/src/lib.rs",
                    Some("pub fn factor() -> u32 { 2 }\n"),
                ),
            ]),
        ),
        (
            "beta-2.0.0",
            archive(&[
                ("beta-2.0.0/Cargo.toml", Some(two)),
                (
                    "beta-2.0.0/src/lib.rs",
                    Some("pub fn double(n: u32) -> u32 { n * alpha::factor() }\n"),
                ),
            ]),
        ),
    ]
    .map(|(name, bytes)| (format!("{name}.crate"), File::new(false, &bytes)))
    .into()
}

/// The lockfile that Cargo itself writes for a project with these packages.
fn lockfile(archives: &BTreeMap<String, File>) -> String {
    let mut text = "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n".to_owned();
    let mut needs = "";
    for (name, file) in archives {
        let (name, version) = name.trim_end_matches(".crate").split_once('-').unwrap();
        let sum = file.digest();
        text += &format!(
            "\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{sum}\"\n{needs}"
        );
        needs = "dependencies = [\n \"alpha\",\n]\n";
    }
    let needs = if archives.is_empty() {
        ""
    } else {
        "dependencies = [\n \"beta\",\n]\n"
    };
    text + &format!("\n[[package]]\nname = \"units\"\nversion = \"0.1.0\"\n{needs}")
}

/// Every file of the packages with its digest, as the verifier mounts them.
fn unpacked(plan: &Locked, root: &Path) -> BTreeMap<String, Value> {
    let scratch = Scratch::new();
    let store = Store::create(&scratch.0.join("store")).unwrap();
    let prepared = plan.preparation().unwrap();
    let (_, tools) = rust::library(root, "units").unwrap();
    let tools = tools.verify(&prepared.record.tools).unwrap();
    let free = crate::admission::free(&fs::File::open(&scratch.0).unwrap()).unwrap();
    let packages = Offline::open(
        &store,
        &tools,
        &prepared.record,
        &prepared.packages,
        prepare::room(free),
    )
    .unwrap();
    let mut files = BTreeMap::new();
    for (place, root) in packages.mounts() {
        let mut folders = vec![root.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let (path, meta) = entry.map(|e| (e.path(), e.metadata().unwrap())).unwrap();
                if meta.is_dir() {
                    folders.push(path);
                    continue;
                }
                let inside = Path::new(place).join(path.strip_prefix(root).unwrap());
                let sum = format!("{:x}", Sha256::digest(fs::read(path).unwrap()));
                let executable = meta.permissions().mode() & 0o100 != 0;
                files.insert(inside.to_str().unwrap().into(), json!([sum, executable]));
            }
        }
    }
    files
}

/// The toolchain of this test, which is not in `/usr`.
pub(in crate::trial) fn toolchain() -> PathBuf {
    let cargo = PathBuf::from(std::env::var_os("CARGO").unwrap());
    let root = cargo.parent().unwrap().parent().unwrap().to_owned();
    assert!(!root.starts_with("/usr"), "needs a rustup toolchain");
    root
}

/// The same toolchain without the programs that some installations lack.
fn minimal(folder: &Path) -> PathBuf {
    let (full, root) = (toolchain(), folder.join("minimal"));
    fs::create_dir_all(root.join("bin")).unwrap();
    for name in ["lib", "bin/cargo", "bin/rustc", "bin/rustdoc"] {
        std::os::unix::fs::symlink(full.join(name), root.join(name)).unwrap();
    }
    root
}

/// A small library, with or without packages.
fn project(root: &Path, archives: BTreeMap<String, File>) -> Locked {
    library(root, archives, Fixture::load(), request())
}

/// The same with the components of this project, for another agent.
pub(in crate::trial) fn library(
    root: &Path,
    archives: BTreeMap<String, File>,
    mut project: Fixture,
    request: Request,
) -> Locked {
    let mut toml =
        "[package]\nname = \"units\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_owned();
    let mut lib = LIB.to_owned();
    if !archives.is_empty() {
        toml += "[dependencies]\nbeta = \"2\"\n";
        lib = lib.replace("    n * 2\n", "    beta::double(n)\n");
    }
    for (path, text) in [
        ("Cargo.toml", &*toml),
        ("Cargo.lock", &lockfile(&archives)),
        ("src/lib.rs", &lib),
        ("tests/outside.rs", TEST),
    ] {
        project.0["project"][path] = json!(text);
    }
    let (recipe, tools) = rust::library(root, "units").unwrap();
    lock_packages(project, archives, pins(tools), recipe.argv, request)
}

/// What a script or an installed program sees in the first trial of each arm.
/// All of them have to see the same.
fn answers(root: &Path, installed: bool) -> Value {
    let body = (!installed).then_some(BODY);
    answers_of(&project(root, BTreeMap::new()), root, body)
}

/// The installed program stands for no body.
fn answers_of(plan: &Locked, root: &Path, body: Option<&str>) -> Value {
    let supply = || rust::library(root, "units").unwrap();
    let scratch = Scratch::new();
    let mut limits = setup().limits;
    (limits.memory_bytes, limits.tasks) = (1 << 30, 128);
    (limits.project_bytes, limits.scratch_bytes) = (128 << 20, 128 << 20);
    let program = body.is_none().then(|| {
        let path = scratch.0.join("program");
        executable(&path, PROGRAM.as_bytes());
        Installed::labelled(&path, plan.expected(), None).unwrap()
    });
    let relay = program.as_ref().map(Installed::relay);
    let mut runner = Runner::create_worker(
        Box::new(neutral::In(scratch.0.clone())),
        &scratch.0.join("run"),
        plan,
        setup().stamp,
        (
            &relay.unwrap_or_else(|| worker(&format!("{CARGO}{}", body.unwrap_or_default()))),
            program,
        ),
        supply().1,
        limits,
    )
    .unwrap();
    let arms: BTreeSet<_> = plan.schedule().iter().map(|cell| &cell.arm_id).collect();
    let mut seen = BTreeMap::new();
    while seen.len() < arms.len() {
        let turn = runner.turn().unwrap().unwrap();
        let arm = turn.place().arm_id.clone();
        let trial = runner.run(turn, None, &never()).unwrap();
        let mut answer = answer(&trial);
        // Everything that Cargo wrote is in the output folder.
        let edit = trial
            .edit()
            .unwrap_or_else(|| panic!("{:?}", trial.report()));
        assert_eq!(edit.patch().paths().count(), 0);
        let omitted = trial.report().omitted.as_ref().unwrap().files;
        assert!(omitted > 0, "{answer}");
        for run in answer["own"].as_array_mut().unwrap() {
            // Times differ in each run.
            run[2] = json!("");
        }
        let out = answer["own"][0][1].take();
        let out = out.as_str().unwrap();
        for name in ["inside", "outside", "src/lib.rs - double (line 3)"] {
            assert!(out.contains(&format!("test {name} ... ok")), "{out}");
        }
        seen.insert(arm, answer);
    }
    let mut seen = seen.into_values();
    let first = seen.next().unwrap();
    assert!(seen.all(|other| other == first));
    first
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn the_usual_cargo_commands_work_in_every_arm() {
    let answer = answers(&toolchain(), false);
    for run in answer["own"].as_array().unwrap() {
        assert_eq!(run[0], 0, "{answer}");
    }
    let error = answer["extra"][2].as_str().unwrap();
    assert_eq!(answer["extra"][0], 101, "{error}");
    let missing = "no matching package named `extra` found";
    assert!(error.contains(missing), "{error}");
    let refused = "Read-only file system";
    assert_eq!(answer["written"], json!([refused, refused, refused]));
    // Debian's `cc` and `c++` lead there.
    assert_eq!(answer["compilers"], json!([7, 7]));
    let names = json!([
        "adapter", "bin", "dev", "etc", "home", "lib", "lib64", "proc", "sbin", "tmp", "tools",
        "usr", "work"
    ]);
    assert_eq!(answer["root"], names);
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn an_installed_program_can_use_the_same_cargo_commands() {
    let answer = answers(&toolchain(), true);
    for run in answer["own"].as_array().unwrap() {
        assert_eq!(run[0], 0, "{answer}");
    }
    assert_eq!(answer["tools"], json!(["agent", "bin", "lib"]));
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn every_arm_builds_with_the_packages_that_grading_uses() {
    let root = toolchain();
    let plan = project(&root, archives());
    let answer = answers_of(&plan, &root, Some(PACKAGES));
    for run in answer["own"].as_array().unwrap() {
        assert_eq!(run[0], 0, "{answer}");
    }
    assert_eq!(answer["files"], json!(unpacked(&plan, &root)));
    assert_eq!(answer["files"].as_object().unwrap().len(), 2 * 4 + 1);
    let refused = "Read-only file system";
    assert_eq!(answer["written"], json!(vec![refused; 4]));
    let names = json!([
        ".cargo", "adapter", "bin", "dev", "etc", "home", "lib", "lib64", "packages", "proc",
        "sbin", "tmp", "tools", "usr", "work"
    ]);
    assert_eq!(answer["root"], names);
    // Without a network an agent can only use these. Nothing waits for one, and
    // no command writes another lockfile without a reason.
    let place = "location searched: directory source `/packages`";
    for (name, status, text, same) in [
        ("update", 0, "Locking 0 packages", true),
        ("regenerated", 0, "Locking 2 packages", true),
        ("added", 0, "Adding alpha v1.0.0 to dependencies", false),
        ("unknown", 101, "the crate `gamma` could not be found", true),
        ("other", 101, "the crate `alpha@2` could not be found", true),
        (
            "written",
            101,
            "no matching package named `gamma` found",
            true,
        ),
        ("written", 101, place, true),
        ("newer", 101, "for the requirement `beta = \"^3\"`", true),
        ("git", 101, "you are in the offline mode", true),
        // Cargo reads the settings of the project first.
        ("mine", 101, "left: 200", true),
    ] {
        let run = &answer["tried"][name];
        assert_eq!((&run[0], &run[2]), (&json!(status), &json!(same)), "{run}");
        assert!(run[1].as_str().unwrap().contains(text), "{name}: {run}");
    }

    let answer = answers_of(&plan, &root, None);
    for run in answer["own"].as_array().unwrap() {
        assert_eq!(run[0], 0, "{answer}");
    }
}

/// The next start stops the worker, deletes these files and unpacks new ones.
#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_killed_coordinator_leaves_no_packages_for_long() {
    let root = toolchain();
    let plan = project(&root, archives());
    let open = |base: &Path| {
        let host = Box::new(neutral::In(base.to_owned()));
        let (_, tools) = rust::library(&root, "units").unwrap();
        Runner::open_worker(host, &base.join("run"), &plan, None, tools).unwrap()
    };
    if let Some(base) = std::env::var_os(CHILD) {
        let mut runner = open(base.as_ref());
        let turn = runner.turn().unwrap().unwrap();
        let _ = runner.run(turn, None, &never());
        unreachable!("the worker does not answer");
    }
    let scratch = Scratch::new();
    let (base, dir) = (&scratch.0, scratch.0.join("run"));
    let body = r#"
files = os.listdir("/packages")
open("/work/seen", "w").write(" ".join(sorted(files)))
time.sleep(60)
"#;
    let host = Box::new(neutral::In(base.clone()));
    let (_, tools) = rust::library(&root, "units").unwrap();
    drop(start_on(host, &dir, &plan, (&worker(body), None), tools).unwrap());
    assert_eq!(left(base), Vec::<String>::new());

    let mut child = Command::new(std::env::current_exe().unwrap());
    let name = "trial::lab::prepared::a_killed_coordinator_leaves_no_packages_for_long";
    child.args(["--exact", name, "--ignored"]).env(CHILD, base);
    let mut child = child.spawn().unwrap();
    let launched = || {
        let db = journal::open(&dir).unwrap();
        let mut launch = db.prepare("SELECT 1 FROM launch").unwrap();
        launch.exists([]).unwrap()
    };
    let end = Instant::now() + Duration::from_secs(30);
    while !launched() {
        assert!(Instant::now() < end && child.try_wait().unwrap().is_none());
        sleep(Duration::from_millis(1));
    }
    sleep(Duration::from_millis(500));
    child.kill().unwrap();
    child.wait().unwrap();
    // Nobody could delete them, and the worker may still have them.
    assert_eq!(left(base), ["packages-1"]);
    let old = base.join("modernflowbench-1/packages-1/old");
    fs::write(&old, "").unwrap();

    let runner = open(base);
    let trial = runner.trial(&runner.receipts().unwrap()[0]).unwrap();
    assert_eq!(trial.report().end, End::Interrupted);
    assert_eq!(trial.report().proof, Proof::Emptied);
    assert!(left(base) == ["packages-1"] && !old.exists());
    drop(runner);
    assert_eq!(left(base), Vec::<String>::new());
}

#[test]
#[ignore = "requires installed Rust, user systemd and Bubblewrap"]
fn a_minimal_toolchain_still_tests_the_project_in_every_arm() {
    let scratch = Scratch::new();
    let answer = answers(&minimal(&scratch.0), false);
    assert_eq!(answer["tools"], json!(["cargo", "rustc", "rustdoc"]));
    let status = |i: usize| answer["own"][i][0].as_i64().unwrap();
    assert_eq!(status(0), 0);
    assert!(status(1) != 0 && status(2) != 0, "{answer}");
}
