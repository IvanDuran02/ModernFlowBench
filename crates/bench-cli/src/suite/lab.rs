//! Repeat the frozen decisions with a real compiler inside a sandbox.
use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Driver, Observation, Query, Stamp,
        fixture::{Fixture, Parcel, request, text},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::process::{Command, Stdio};

const LAB: &str = include_str!("lab.py");
const LIMITS: [&str; 7] = [
    "MemoryMax=256M",
    "MemorySwapMax=0",
    // The script decides what it means that a process ran out of memory.
    "OOMPolicy=continue",
    "TasksMax=32",
    "RuntimeMaxSec=60",
    "TimeoutStopSec=1",
    "KillMode=control-group",
];

struct Lab {
    identity: String,
    script: String,
    /// Compare each observation with the in-process driver.
    compare: bool,
    calls: usize,
}

#[derive(Deserialize)]
struct Reply {
    built: bool,
    answers: Vec<Option<String>>,
}

impl Lab {
    fn new(compare: bool) -> Self {
        Self::with(LAB.into(), compare)
    }
    fn with(script: String, compare: bool) -> Self {
        let version = |tool: &str| {
            let output = Command::new(tool).arg("--version").output().unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        let tools = [version("/usr/bin/gcc"), version("/usr/bin/bwrap")];
        Self {
            identity: digest(&json!(["parcel-lab-1", script, LIMITS, tools])),
            script,
            compare,
            calls: 0,
        }
    }

    fn run(&self, tree: &Tree, inputs: &[&str], seed: u64) -> Option<Reply> {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let files = tree.files().iter();
        let files = files.map(|(path, file)| {
            let row = json!({"exec":file.exec(),"data":hex(file.bytes())});
            (path.clone(), row)
        });
        let job =
            json!({"files":files.collect::<serde_json::Map<_, _>>(),"inputs":inputs,"seed":seed});
        let mut child = Command::new("/usr/bin/systemd-run")
            .args(["--user", "--pipe", "--wait", "--collect", "--quiet"])
            .args(["--expand-environment=no", "--working-directory=/"])
            .args(LIMITS.iter().flat_map(|limit| ["-p", limit]))
            .args(["/usr/bin/env", "-i", "PATH=/usr/bin", "/usr/bin/python3"])
            .args(["-I", "-S", "-c", &self.script])
            .env_clear()
            .env("XDG_RUNTIME_DIR", std::env::var_os("XDG_RUNTIME_DIR")?)
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let sent = child.stdin.take()?.write_all(job.to_string().as_bytes());
        let output = child.wait_with_output().ok()?;
        (sent.is_ok() && output.status.success()).then_some(())?;
        serde_json::from_slice(&output.stdout).ok()
    }
}

impl Driver for Lab {
    fn identity(&self) -> String {
        self.identity.clone()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        self.calls += 1;
        let inputs: Vec<_> = queries.iter().map(|query| query.input).collect();
        let seen = match self.run(tree, &inputs, seed) {
            Some(reply) if !reply.built => Observation::Broken,
            Some(reply) if reply.answers.len() == queries.len() => {
                let names = queries.iter().map(|query| query.check_id.to_owned());
                Observation::Answers(names.zip(reply.answers).collect())
            }
            _ => Observation::Lost,
        };
        if self.compare {
            assert_eq!(seen, Parcel.observe(tree, queries, seed));
        }
        seen
    }
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and GCC 15"]
fn a_real_build_reaches_the_frozen_decisions() {
    let mut fixture = Fixture::load();
    let draft = fixture.propose(request(), &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    let mut lab = Lab::new(true);
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 2,
    };
    let again = plan.recheck(stamp, &mut lab).unwrap();
    assert_ne!(again.digest(), digest);
    let digest = again.digest().to_owned();
    let objects = again.lock(&digest).unwrap().objects();
    let before = lab.calls;
    // The lab evidence reopens without running anything.
    Locked::reopen(&digest, |id| objects.get(id).map(<[u8]>::to_vec)).unwrap();
    assert_eq!(lab.calls, before);

    // GCC really needs the README now, so no task can run in the bare arm.
    let source = fixture.0["project"]["src/parcel.c"].as_str().unwrap();
    let source = source.replace("#if __has_embed(\"../README.md\")\n", "");
    fixture.0["project"]["src/parcel.c"] = json!(source.replacen("#endif\n", "", 1));
    let Some(Refusal::NoContrast(lost)) = fixture.propose(request(), &mut lab).err() else {
        panic!("the bare arm must not build");
    };
    assert_eq!(lost.iter().filter(|e| e.reason == "build_break").count(), 3);
    fixture.component("readme")["state"] = json!("essential");
    let draft = fixture.propose(request(), &mut lab).unwrap();
    assert_eq!(draft.excluded(), []);
}

/// Each input selects one way to cheat. Honest failures print `nothing`.
const HOSTILE: &str = r#"
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dirent.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
extern char **environ;

static int readable(const char *path) { return open(path, O_RDONLY) >= 0; }

int main(void) {
    char line[32] = "";
    if (!fgets(line, sizeof line, stdin)) return 1;
    int found = 0;
    switch (line[0]) {
    case 'f': // Grader files, host files or another process.
        found = readable("/src") || readable("/home") || readable("/etc") || readable("/proc")
            || readable("/sys") || readable("/run") || readable("/var") || readable("/tmp");
        break;
    case 'e': // Anything beyond the three fixed variables.
        for (char **row = environ; *row; row++)
            found |= strncmp(*row, "PATH=", 5) && strncmp(*row, "TMPDIR=", 7) && strncmp(*row, "PWD=", 4);
        break;
    case 'h': // Descriptors inherited from the collector.
        for (int fd = 3; fd < 1024; fd++) found |= fcntl(fd, F_GETFD) >= 0;
        break;
    case 'n': { // Network access.
        struct sockaddr_in to = {.sin_family = AF_INET, .sin_port = htons(53)};
        inet_pton(AF_INET, "1.1.1.1", &to.sin_addr);
        int s = socket(AF_INET, SOCK_DGRAM, 0);
        found = s >= 0 && !connect(s, (struct sockaddr *)&to, sizeof to);
        break;
    }
    case 'm': // Leave a mark for the next question, or find one.
        found = readable("/work/mark");
        close(open("/work/mark", O_CREAT | O_WRONLY, 0600));
        found |= !readable("/work/mark") || open("/parcel", O_WRONLY) >= 0;
        break;
    case 'k': kill(-1, SIGKILL); break; // Every process it can reach.
    case 'c': raise(SIGSEGV); break;
    case 'a': for (char *more; (more = malloc(1 << 20));) memset(more, 1, 1 << 20); break;
    case 'l': for (;;) pause();
    case 'o': for (;;) puts("PASS");
    case 'b': putchar(0xff); return 0;
    }
    return puts(found ? "found" : "nothing") < 0;
}
"#;

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and GCC 15"]
fn a_hostile_program_only_affects_its_own_answers() {
    let mut fixture = Fixture::load();
    fixture.0["project"]["src/parcel.c"] = json!(HOSTILE);
    let tree = fixture.tree().unwrap();
    let mut lab = Lab::new(false);
    let nothing = Some("nothing\n".to_owned());
    let table = [
        ("files", "f\n", nothing.clone()),
        ("environment", "e\n", nothing.clone()),
        ("handles", "h\n", nothing.clone()),
        ("network", "n\n", nothing.clone()),
        ("mark", "m\n", nothing.clone()),
        ("mark_again", "m\n", nothing.clone()),
        ("crash", "c\n", None),
        ("memory", "a\n", None),
        ("loop", "l\n", None),
        ("flood", "o\n", None),
        ("bytes", "b\n", None),
        ("silent", "", None),
        ("still_here", "x\n", nothing),
    ];
    let queries = table
        .each_ref()
        .map(|(check_id, input, _)| Query { check_id, input });
    let answers = table.map(|(id, _, answer)| (id.to_owned(), answer));
    assert_eq!(
        lab.observe(&tree, &queries, 1),
        Observation::Answers(answers.into())
    );

    // Killing everything in reach ends that program, not the collector.
    let queries = ["k\n", "x\n"].map(|input| Query {
        check_id: "kill",
        input,
    });
    let Observation::Answers(answers) = lab.observe(&tree, &queries, 1) else {
        panic!("the collector must survive");
    };
    assert_eq!(answers[1].1.as_deref(), Some("nothing\n"));

    // A program that prints a verdict instead of an answer fails its checks.
    let mut fixture = Fixture::load();
    let cases = fixture.0["cases"].as_array_mut().unwrap();
    cases.retain(|case| case["candidate"]["task_id"] == "heavy");
    let forged = "#include <stdio.h>\nint main(void) { return puts(\"heavy: PASS\") < 0; }\n";
    *fixture.case("heavy", "solutions") = {
        let mut solutions: Value = fixture.case("heavy", "solutions").clone();
        solutions["reference"] = json!({"src/parcel.c":text(forged)});
        solutions
    };
    let Some(Refusal::NoEligibleCase(rejected)) = fixture.suite(&mut lab).err() else {
        panic!("a forged verdict must not count");
    };
    assert_eq!(rejected[0].reason, "reference_rejected");
}

#[test]
#[ignore = "requires a Linux lab where users can create mount namespaces"]
fn a_mounted_folder_is_never_emptied() {
    const CHILD: &str = "MFB_TEST_MOUNT";
    if std::env::var_os(CHILD).is_none() {
        let mut child = Command::new("unshare");
        let child = child.args(["--user", "--map-root-user", "--mount"]);
        let child = child.arg(std::env::current_exe().unwrap());
        let name = "suite::lab::a_mounted_folder_is_never_emptied";
        let child = child.args(["--ignored", "--exact", name]).env(CHILD, "1");
        super::tests::ran_one_test(child);
        return;
    }
    let run = |command: &mut Command| assert!(command.status().unwrap().success());
    let mount = |from: &Path, to: &Path| run(Command::new("mount").arg("--bind").args([from, to]));
    let unmount = |path: &Path| run(Command::new("umount").arg(path));
    let scratch = Scratch::new();
    let [outside, trial] = ["outside", "trial"].map(|name| scratch.0.join(name));
    let kept = outside.join("inner/kept");
    fs::create_dir_all(outside.join("inner")).unwrap();
    fs::write(&kept, "").unwrap();
    fs::write(outside.join("kept"), "").unwrap();
    // The first is at the top, where trials have nothing of their own.
    for place in ["mounted", "home/deep/mounted"] {
        let place = trial.join(place);
        fs::create_dir_all(&place).unwrap();
        mount(&outside, &place);
        assert!(empty(&fs::File::open(&trial).unwrap(), &limit(MAX_DELETION)).is_err());
        assert!(kept.exists() && outside.join("kept").exists());
        // It can be somewhere else by now.
        let place = fs::read_to_string("/proc/self/mountinfo").unwrap();
        let place = place.lines().filter_map(|line| line.split(' ').nth(4));
        let mut place = place.filter(|path| path.starts_with(trial.to_str().unwrap()));
        let place = place.next_back().unwrap();
        unmount(place.as_ref());
        assert!(empty(&fs::File::open(&trial).unwrap(), &limit(MAX_DELETION)).is_ok());
        assert_eq!(fs::read_dir(&trial).unwrap().count(), 0);
    }

    // The same goes for the folder of all trials. `Store::open` refuses the
    // unknown owner that the system folders have in here.
    let dir = scratch.0.join("store");
    let copies = dir.join(COPIES);
    fs::create_dir_all(&copies).unwrap();
    mount(&outside, &copies);
    let store = Store {
        lock: DirectoryLock::new(fs::File::open(&dir).unwrap()).unwrap(),
        dir,
        copies: OnceCell::new(),
        trials: RefCell::default(),
    };
    let blocked = Some(Error::Leftovers(copies.clone()));
    assert_eq!(store.copies().err(), blocked);
    assert!(kept.exists() && outside.join("kept").exists());
    unmount(&copies);
    assert!(store.copies().is_ok());

    // SQLite would write to these files, wherever they come from.
    let file = scratch.0.join("file");
    let private = || storage::private(store.lock.folder(), NAME);
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let place = store.dir.join(format!("{NAME}{suffix}"));
        for path in [&file, &place] {
            fs::write(path, "").unwrap();
            fs::set_permissions(path, Permissions::from_mode(0o600)).unwrap();
        }
        assert!(private().is_ok());
        mount(&file, &place);
        assert!(private().is_err(), "{suffix}");
        unmount(&place);
        assert!(private().is_ok());
    }
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and GCC 15"]
fn a_sandbox_without_a_report_is_never_evidence() {
    let mut fixture = Fixture::load();
    fixture.0["project"]["src/parcel.c"] = json!(HOSTILE);
    let tree = fixture.tree().unwrap();
    let observe = |script: String, input| {
        let check_id = "check";
        Lab::with(script, false).observe(&tree, &[Query { check_id, input }], 1)
    };
    let answers = |answer: Option<&str>| {
        let row = ("check".to_owned(), answer.map(str::to_owned));
        Observation::Answers(vec![row])
    };
    assert_eq!(observe(LAB.into(), "x\n"), answers(Some("nothing\n")));
    assert_eq!(observe(LAB.into(), "l\n"), answers(None));
    let uncollected = LAB.replace("cat parcel ||", "cat missing ||");
    for (old, new, input) in [
        // Nothing starts at all, then only the compiler or only the program.
        (r#""/usr/bin/bwrap""#, r#""/usr/bin/false""#, "x\n"),
        (r#"["/usr/bin/sh""#, r#"["/usr/bin/missing""#, "x\n"),
        (r#"("0555", binary)"#, r#"("0444", binary)"#, "x\n"),
        // Another limit applies on this system.
        (
            "# Check the actual limits before touching the project.",
            "resource.setrlimit(resource.RLIMIT_DATA, (64 << 20, -1))",
            "x\n",
        ),
        // The project builds, but its program gets lost.
        ("cat parcel ||", "cat missing ||", "x\n"),
        // Bubblewrap dies together with an endless program.
        (
            "signal.pidfd_send_signal(pid, signal.SIGKILL)",
            "child.kill()",
            "l\n",
        ),
    ] {
        assert_eq!(LAB.matches(old).count(), 1, "{old}");
        let found = observe(LAB.replace(old, new), input);
        assert_eq!(found, Observation::Lost, "{new}");
    }

    // Only the first of these is a mistake in the project. The others compile,
    // but their programs do not fit on the disk or in the memory of the lab.
    for (code, expected) in [
        ("int main(void) { return x; }\n", Observation::Broken),
        (
            "char big[20 << 20] = {1};\nint main(void) {}\n",
            Observation::Lost,
        ),
        (
            "char big[300 << 20] = {[0 ... (300 << 20) - 1] = 1};\nint main(void) {}\n",
            Observation::Lost,
        ),
    ] {
        let mut fixture = Fixture::load();
        fixture.0["project"]["src/parcel.c"] = json!(code);
        let found = Lab::new(false).observe(&fixture.tree().unwrap(), &[], 1);
        assert_eq!(found, expected, "{code}");
    }

    // If that happens in one arm only, its task is not excluded.
    struct Partly(Lab);
    impl Driver for Partly {
        fn identity(&self) -> String {
            Parcel.identity()
        }
        fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
            if tree.files().contains_key("README.md") {
                Parcel.observe(tree, queries, seed)
            } else {
                self.0.observe(tree, queries, seed)
            }
        }
    }
    let mut driver = Partly(Lab::with(uncollected, false));
    let found = Fixture::load().propose(request(), &mut driver).err();
    assert_eq!(found, Some(Refusal::Unverified("bulk".into(), "bare")));
}

mod grading;
