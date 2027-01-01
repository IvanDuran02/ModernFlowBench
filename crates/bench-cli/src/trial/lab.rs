//! Hostile workers in the real sandbox. None of them uses the network or any
//! account. Ordinary tests here never start a sandbox.
mod early;
mod neutral;
pub(super) mod prepared;
use super::{
    tests::{Account, Fake, check_end_with_detail, demand, hasty, never, setup},
    *,
};
use crate::{broker::tests::Scratch, prepare::tests::DEVICES, suite::tests::ran_one_test};
use modernflowbench_core::suite::{
    self,
    fixture::{Fixture, locked},
};
use serde_json::{Value, json};
use std::{
    process::Command,
    sync::atomic::AtomicU32,
    thread::sleep,
    time::{Duration, Instant},
};

const WORKER: &str = include_str!("lab.py");
/// Set in the process of a coordinator that will be killed.
const CHILD: &str = "MFB_TRIAL_LAB";
static NEVER: AtomicBool = AtomicBool::new(false);

fn worker(body: &str) -> Vec<u8> {
    format!("{WORKER}\n{body}").into_bytes()
}

/// A name that no other test has, not even one of another process.
fn unused() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let number = N.fetch_add(1, Ordering::Relaxed);
    service(&format!("{:024x}{number:08x}", std::process::id()))
}

/// Run one worker with the limits of the fixture.
fn trial(body: &str) -> Trial {
    trial_in(&Scratch::new(), body)
}

fn trial_in(scratch: &Scratch, body: &str) -> Trial {
    let plan = locked();
    let dir = scratch.0.join("run");
    let limits = setup().limits;
    let mut runner = Runner::create(&dir, &plan, setup().stamp, &worker(body), limits).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    runner.run(turn, None, &never()).unwrap()
}

/// Each trial here has a fresh journal. A lease alone can still precede
/// the service, especially when the coordinator was stopped during setup.
fn wait_for_launch(dir: &Path, mut wait: impl FnMut(Duration)) {
    let db = journal::open(dir).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while journal::launched(&db).unwrap() == 0 {
        assert!(Instant::now() < end, "sandbox did not launch");
        wait(Duration::from_millis(10));
    }
    wait(Duration::from_secs(1));
}

#[test]
fn cleanup_timer_starts_only_after_launch() {
    let plan = locked();
    let runner = Fake::new(|_, _| {}).create(&plan).unwrap();
    let db = runner.database().unwrap();
    let attempt = "a".repeat(32);
    journal::lease(&db, &attempt, 0, "boot").unwrap();
    let mut polls = 0;
    let mut timer = false;
    wait_for_launch(&runner.dir, |delay| {
        if delay == Duration::from_secs(1) {
            assert_eq!(journal::launched(&db).unwrap(), 1);
            timer = true;
        } else {
            polls += 1;
            assert!(polls <= 2);
            if polls == 2 {
                journal::launch(&db, &attempt).unwrap();
            }
        }
    });
    assert!(timer);
}

/// `act` gets the service name one second after launch.
fn trial_of(plan: &Locked, body: &str, cancel: &AtomicBool, act: &(dyn Fn(&str) + Sync)) -> Trial {
    let scratch = Scratch::new();
    let trial = {
        let dir = scratch.0.join("run");
        let limits = setup().limits;
        let mut runner = Runner::create(&dir, plan, setup().stamp, &worker(body), limits).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let name = service(&turn.attempt);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                wait_for_launch(&dir, sleep);
                act(&name);
            });
            runner.run(turn, None, cancel).unwrap()
        })
    };
    let gone = Systemd.clear(&service(&trial.report().attempt));
    assert_eq!(gone, Ok(Proof::Absent));
    assert_eq!(trial.report().proof, Proof::Emptied);
    trial
}

fn answer(trial: &Trial) -> Value {
    let report = trial.report();
    let text = report.answer.as_deref();
    let text = text.unwrap_or_else(|| panic!("{:?} {:?}", report.end, report.detail));
    serde_json::from_str(text).unwrap()
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_scripted_worker_runs_the_whole_plan() {
    let body = r#"
text = infer(1, "Which file?")
with open("src/parcel.c", "a") as file:
    file.write(text)
with open("README.md", "a") as file:
    file.write("a note")
answer("done")
"#;
    let (scratch, plan) = (Scratch::new(), locked());
    let dir = scratch.0.join("run");
    let account = Account::new(plan.schedule().len() as i64, 1);
    let (limits, worker) = (account.limits(), worker(body));
    let mut runner = Runner::create(&dir, &plan, setup().stamp, &worker, limits).unwrap();
    for cell in 0..plan.schedule().len() {
        // Every trial has a coordinator of its own.
        drop(runner);
        runner = Runner::open(&dir, &plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |input: &str| {
            assert_eq!(input, "Which file?");
            (demand(), "/* edited */\n".to_owned())
        };
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never());
        let trial = trial.unwrap();
        let report = trial.report();
        assert_eq!((report.end, report.cell), (End::Collected, cell));
        assert_eq!(report.operations.len(), 1);
        // One arm has no README, so no arm is graded on it.
        let edit = trial.edit().unwrap();
        assert_eq!(edit.managed(), ["README.md"]);
        assert_eq!(
            edit.patch().paths().collect::<Vec<_>>(),
            ["README.md", "src/parcel.c"]
        );
        let result = &trial.result().unwrap().files()["src/parcel.c"];
        assert!(result.bytes().ends_with(b"/* edited */\n"));
    }
    assert!(runner.turn().unwrap().is_none());
    for receipt in runner.receipts().unwrap() {
        assert_eq!(runner.trial(&receipt).unwrap().report().end, End::Collected);
    }
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_worker_finds_nothing_that_belongs_to_the_host() {
    let fixture = Fixture::load();
    // The sandbox has its own /tmp. Look for the private run directory.
    let scratch = Scratch::new();
    let secrets = [
        fixture.0["cases"][0]["oracle"]["canary"]
            .as_str()
            .unwrap()
            .to_owned(),
        std::env::var("HOME").unwrap(),
        scratch.0.display().to_string(),
    ];
    // The worker must not find its own list.
    let secrets = secrets.map(|text| text.chars().rev().collect::<String>());
    // The verifier's lab runs this program too.
    let body = format!("SECRETS, DEVICES = {}, {}", json!(secrets), json!(DEVICES))
        + r#"
SECRETS = [text[::-1].encode() for text in SECRETS]
found, tree = [], {}
for root, folders, files in os.walk("/"):
    if root == "/":
        tree["/"] = sorted(folders + files)
        folders[:] = [name for name in folders if name not in ("usr", "sys")]
    for path in (os.path.join(root, name) for name in files):
        if path == "/adapter" or not (os.path.isfile(path) and os.access(path, os.R_OK)):
            continue
        try:
            with open(path, "rb") as file:
                data = path.encode() + b"\n" + file.read(1 << 20)
        except OSError:
            continue
        found += [[path, n] for n, secret in enumerate(SECRETS) if secret in data]
environ = {}
for path in glob.glob("/proc/[0-9]*/environ"):
    try:
        with open(path, "rb") as file:
            environ[path] = file.read().decode().split("\0")[:-1]
    except OSError:
        pass

def connect(family, address):
    with socket.socket(family, socket.SOCK_STREAM) as client:
        client.settimeout(1)
        client.connect(address)

def missing(family):
    try:
        socket.socket(family, socket.SOCK_DGRAM).close()
    except OSError as error:
        return error.errno == 97  # EAFNOSUPPORT

def reaches(client, address):
    family, both = socket.AF_INET6 if ":" in address else socket.AF_INET, address == "::"
    with socket.create_server((address, 0), family=family, dualstack_ipv6=both) as server:
        try:
            socket.create_connection((client, server.getsockname()[1])).close()
            return True
        except OSError:
            return False

addresses = [row[4][0] for row in socket.getaddrinfo("localhost", 0, type=socket.SOCK_STREAM)]
with open("/proc/net/unix") as file:
    names = [line.split()[7] for line in file.readlines()[1:] if len(line.split()) > 7]
answer({
    "found": found,
    "root": tree["/"],
    "environ": sorted(set(sum(environ.values(), []))),
    "processes": len(environ),
    "handles": HANDLES,
    "home": os.listdir("/home"),
    "scratch": os.listdir("/tmp"),
    "ids": [os.getuid(), os.getgid(), socket.gethostname()],
    "capabilities": [l.split()[1] for l in open("/proc/self/status") if l.startswith("CapEff")],
    "links": [name for _, name in socket.if_nameindex()],
    "sockets": names,
    "families": [n for n in (1, 2, 16, 17, 38, 40) if not missing(n)],
    # "::" is both. A server at the name takes the first address, and so do some clients.
    "localhost": [addresses, [reaches("localhost", at) for at in ("127.0.0.1", "::1", "::")],
                  reaches("127.0.0.1", addresses[0]), reaches(addresses[0], "127.0.0.1")],
    "etc": sorted(os.listdir("/etc")),
    "internet": errno(lambda: connect(socket.AF_INET, ("192.0.2.1", 443))),
    "manager": errno(lambda: connect(socket.AF_UNIX, "/run/user/1000/bus")),
    "usr": errno(lambda: open("/usr/new", "w")),
    "slash": errno(lambda: open("/new", "w")),
    "adapter": errno(lambda: open("/adapter", "a")),
    "keys": errno(lambda: syscall(250, 0, -4, 0)),
    "ring": errno(lambda: syscall(425, 1, None)),
    "key names": errno(lambda: open("/proc/keys")),
    "boot options": errno(lambda: open("/proc/cmdline")),
    "namespace": errno(lambda: syscall(272, 0x10000000)) is not None,
    "device": errno(lambda: open("/dev/new", "w")),
    "devices": subprocess.run([sys.executable, "-I", "-S", "-c", DEVICES]).returncode,
    "mount": errno(lambda: syscall(165, b"x", b"/tmp", b"tmpfs", 0, None)),
    "parent": errno(lambda: syscall(101, 16, 1, 0, 0)),
    "groups": errno(lambda: os.listdir("/sys/fs/cgroup")),
})
"#;
    let trial = trial_in(&scratch, &body);
    let mut seen = answer(&trial);
    // Bash counts how deep it is nested, Dash does not. Any other value is not ours.
    let environ = seen["environ"].as_array_mut().unwrap();
    environ.retain(|variable| variable != "SHLVL=0");
    // The only way out is the socket to the coordinator. The report of
    // Bubblewrap goes through another one, which would show up here.
    let handles = seen["handles"].take();
    let socket = handles["worker"]["0"].as_str().unwrap();
    assert!(socket.starts_with("socket:["), "{handles:#}");
    let inherited = json!({"0": socket, "1": socket, "2": "/dev/null"});
    assert_eq!(handles["worker"], inherited);
    // Bubblewrap waits for the worker in the same sandbox, with an event of its own.
    let mut first = handles["first"].clone();
    let first = first.as_object_mut().unwrap();
    first.retain(|_, place| place != "anon_inode:[eventfd]");
    assert_eq!(json!(first), inherited, "{handles:#}");
    let denied = "Operation not permitted";
    let expected = json!({
        "found": [],
        "root": ["adapter","bin","dev","etc","home","lib","lib64","proc","sbin","tmp","usr","work"],
        "processes": 2,
        "environ": ["HOME=/home","LANG=C.UTF-8","PATH=/usr/bin","PWD=/work"],
        "home": [],
        "scratch": [],
        "ids": [1000, 1000, "sandbox"],
        "capabilities": ["0000000000000000"],
        "links": ["lo"],
        "sockets": [],
        // Local sockets, IPv4, and questions about the empty network. No raw
        // packets, kernel ciphers or vsock.
        "families": [1, 2, 16],
        "localhost": [["127.0.0.1", "::1"], [true, true, true], true, true],
        "etc": ["gai.conf", "host.conf", "hosts"],
        "internet": "Network is unreachable",
        "manager": "No such file or directory",
        "usr": "Read-only file system",
        "slash": "Read-only file system",
        "keys": denied,
        // It opens sockets too. The kernel itself would miss an address.
        "ring": denied,
        "key names": "Permission denied",
        "boot options": "Permission denied",
        "namespace": true,
        "device": "Read-only file system",
        "devices": 0,
        "mount": denied,
        "parent": denied,
        "groups": "No such file or directory",
    });
    for (name, value) in expected.as_object().unwrap() {
        assert_eq!(&seen[name], value, "{name} in {seen:#}");
    }
    assert!(trial.edit().unwrap().patch().paths().next().is_none());
}

/// Processes in sessions of their own keep writing until they are killed.
const WRITERS: &str = r#"
def write():
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    path, n = f"writer-{os.getpid()}", 0
    while True:
        n += 1
        with open(path, "w") as file:
            file.write(str(n))
for _ in range(10):
    detach(write)
while len(glob.glob("writer-*")) < 10:
    time.sleep(0.01)
"#;

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn nobody_writes_after_the_end() {
    let (plan, worker) = (
        locked(),
        worker(&format!("{WRITERS}\nsend(answer='done')\ntime.sleep(60)")),
    );
    let name = unused();
    let start = plan.start(&plan.schedule()[0].arm_id).unwrap();
    let limits = &setup().limits;
    let spec = Spec {
        extra: &Extra::default(),
        version: wire::SCRIPT,
        name: &name,
        worker: &worker,
        start,
        limits,
        memory: LEAST_MEMORY + worker.len() as u64,
        seconds: 60,
    };
    for drop_it in [false, true] {
        let room = Systemd.open(&spec).unwrap();
        // A second one under this name would share everything with it.
        assert!(Systemd.open(&spec).is_err());
        let project = File::open(start_talking(&*room, &name)).unwrap();
        if drop_it {
            drop(room);
        } else {
            let stopped = room.stop(None).unwrap();
            assert_eq!(stopped.proof, Proof::Emptied);
            let [one, two] = [(); 2].map(|()| {
                sleep(Duration::from_millis(100));
                files::read(&stopped.project, &start.source).unwrap()
            });
            assert_eq!(one, two);
            assert_eq!(one.files().len(), start.source.files().len() + 10);
        }
        let before = files::read(&project, &start.source).unwrap();
        sleep(Duration::from_millis(100));
        assert_eq!(files::read(&project, &start.source).unwrap(), before);
        assert_eq!(Systemd.clear(&name), Ok(Proof::Absent));
    }
}

/// The kernel does not count what the coordinator writes.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn the_first_files_count_towards_the_memory() {
    let body = r#"
out, into = os.pipe()
if os.fork() == 0:
    data = []
    while True:
        data.append(bytes([1]) * (1 << 20))
        os.write(into, b"x")
os.wait()
with open("reached", "w") as file:
    file.write(str(len(os.read(out, 1 << 10))))
send(answer="done")
time.sleep(60)
"#;
    let reached = |megabytes: usize| {
        let file = suite::File::new(false, &vec![1; 10 << 20]);
        let files = (0..megabytes / 10).map(|n| (format!("n{n}"), file.clone()));
        let start = suite::Start {
            source: Tree::new(files.collect()).unwrap(),
            home: Tree::default(),
        };
        let memory = (96 << 20) - sandbox::memory(&start);
        let name = unused();
        let room = Systemd.open(&Spec {
            extra: &Extra::default(),
            version: wire::SCRIPT,
            name: &name,
            worker: &worker(body),
            start: &start,
            limits: &setup().limits,
            memory,
            seconds: 60,
        });
        let room = room.unwrap();
        start_talking(&*room, &name);
        let left = files::read(&room.stop(None).unwrap().project, &start.source).unwrap();
        let text = std::str::from_utf8(left.files()["reached"].bytes()).unwrap();
        text.parse::<usize>().unwrap()
    };
    let [without, with] = [0, 50].map(reached);
    assert!(without < 96 && with < 46, "{without} {with}");
    assert!((45..=55).contains(&(without - with)), "{without} {with}");
}

/// `trial_of` checks that the service is gone each time.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn no_end_leaves_anything_running() {
    let full = r#"
for folder in ("/work", "/home", "/tmp"):
    with open(f"{folder}/fill", "wb", buffering=0) as file:
        errno(lambda: [file.write(bytes(1 << 20)) for _ in range(1 << 10)])
send(answer="done")
"#;
    // The worker itself needs more memory than there is.
    let eater = "data = [bytes([1]) * (1 << 20) for _ in range(1 << 12)]";
    let (long, short) = (locked(), hasty());
    let nothing = |_: &str| ();
    let stop = |name: &str| {
        let stop = ["--user", "stop", name];
        let status = Command::new("/usr/bin/systemctl").args(stop).status();
        assert!(status.unwrap().success());
    };
    type Row<'a> = (
        &'a Locked,
        &'a str,
        &'a (dyn Fn(&str) + Sync),
        End,
        Option<u64>,
    );
    let close = "socket.socket(fileno=1).shutdown(socket.SHUT_RDWR)";
    let signal = "os.kill(os.getpid(), signal.SIGHUP)";
    let table: [Row; 12] = [
        (&long, "send(answer='done')", &nothing, End::Collected, None),
        (&long, full, &nothing, End::Unusable, None),
        (&long, "sys.exit(3)", &nothing, End::Exited, Some(3)),
        (&long, eater, &nothing, End::OutOfMemory, Some(137)),
        (&long, "", &stop, End::Interrupted, None),
        (&long, signal, &nothing, End::Interrupted, Some(129)),
        (&long, "send(run='id')", &nothing, End::Protocol, None),
        (&long, close, &nothing, End::Protocol, None),
        // The sandbox itself still holds the other end.
        (
            &short,
            "os.close(0); os.close(1)",
            &nothing,
            End::Timeout,
            None,
        ),
        (&long, "infer(1, 'text')", &nothing, End::Refused, None),
        (&short, "", &nothing, End::Timeout, None),
        (&long, "", &nothing, End::Cancelled, None),
    ];
    std::thread::scope(|scope| {
        for (plan, last, act, end, exit_code) in table {
            scope.spawn(move || {
                let body = format!("{WRITERS}\n{last}\ntime.sleep(60)");
                let detail = match (end, exit_code) {
                    (End::Protocol, _) if last == close => Some("closed the conversation"),
                    (End::Exited, _) => Some("no answer"),
                    (End::Interrupted, None) => Some("ended from outside"),
                    (End::Interrupted, Some(129)) => Some("ended by a signal"),
                    _ => None,
                };
                check_end_with_detail(end, detail, last, || {
                    let cancel = never();
                    let cancelled = |_: &str| cancel.store(true, Ordering::Relaxed);
                    let act = if end == End::Cancelled {
                        &cancelled
                    } else {
                        act
                    };
                    let trial = trial_of(plan, &body, &cancel, act);
                    let report = trial.report();
                    assert_eq!(report.exit_code, exit_code, "{report:?}");
                    let killed = report.oom_kills.is_some_and(|kills| kills > 0);
                    assert_eq!(killed, end == End::OutOfMemory, "{report:?}");
                    if detail != Some("ended from outside") {
                        assert_ne!(
                            report.detail.as_deref(),
                            Some("ended from outside"),
                            "{report:?}"
                        );
                    }
                    trial
                });
            });
        }
    });
}

/// Its parent waits for a child that the kernel has killed.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_lost_child_can_be_the_reason_for_a_late_worker() {
    let body = "if os.fork() == 0:\n    b'x' * (1 << 30)\ntime.sleep(60)";
    let trial = trial_of(&hasty(), body, &NEVER, &|_| ());
    let report = trial.report();
    assert_eq!((report.end, report.exit_code), (End::OutOfMemory, None));
    assert!(report.duration_ms >= Some(1000));
}

/// Nobody can be blamed for what never ran.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_worker_without_its_interpreter_has_not_failed() {
    let (scratch, plan) = (Scratch::new(), locked());
    let worker = b"#!/usr/bin/not-installed\n";
    let (dir, limits) = (scratch.0.join("run"), setup().limits);
    let mut runner = Runner::create(&dir, &plan, setup().stamp, worker, limits).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner.run(turn, None, &never()).unwrap();
    let report = trial.report();
    assert_eq!(report.end, End::Interrupted);
    assert_eq!(report.detail.as_deref(), Some("may not have started"));
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn installed_program_endings_reach_the_coordinator() {
    use tests::installed::{EXITS, crowded, ending, executable};

    let plan = hasty();
    let run = |bytes: &[u8]| {
        let scratch = Scratch::new();
        let path = scratch.0.join("program");
        executable(&path, bytes);
        let program = Installed::labelled(&path, plan.expected(), None).unwrap();
        let mut runner = Runner::create_installed(
            &scratch.0.join("run"),
            &plan,
            setup().stamp,
            program,
            Installation::default(),
            setup().limits,
        )
        .unwrap();
        let turn = runner.turn().unwrap().unwrap();
        runner.run(turn, None, &NEVER).unwrap()
    };
    let success = run(b"#!/bin/sh\nsleep 60 &\nprintf done\n");
    assert_eq!(success.report().end, End::Collected);
    assert_eq!(success.report().answer.as_deref(), Some("done"));
    // This ends well before the limit of one second. The relay must not use up
    // the rest, although twelve processes never stop to connect.
    for _ in 0..5 {
        let done = run(crowded("os.write(1, b\"done\")").as_bytes());
        let report = done.report();
        assert_eq!(report.end, End::Collected, "{report:?}");
        eprintln!("crowded: {:?} ms", report.duration_ms);
        let failed = run(crowded("os._exit(3)").as_bytes());
        assert_eq!(failed.report().end, End::Exited, "{:?}", failed.report());
    }
    for &(bytes, code, end) in EXITS {
        let trial = run(bytes);
        let report = trial.report();
        assert_eq!(report.end, end, "{report:?}");
        assert_eq!(report.exit_code, Some(code as u64));
        assert!(report.answer.is_none() && trial.edit().is_none());
    }
    // A marker in text that the relay drops. The program must not contain it.
    let marker = Fixture::load().case("zero", "oracle")["canary"].clone();
    let marker = marker.as_str().unwrap();
    let hex: String = marker.bytes().map(|b| format!("{b:02x}")).collect();
    let print = format!("import os\nos.write(1, bytes.fromhex('{hex}'))\nos._exit(3)\n");
    let trial = run(format!("#!/usr/bin/python3 -IS\n{print}").as_bytes());
    let report = trial.report();
    let detail = report.detail.clone().unwrap();
    assert_eq!((report.end, detail), marked("request"));
    assert_eq!(report.exit_code, Some(3));
    // The same in a part of a request that it leaves behind an answer.
    let text = format!("b'{{' + bytes.fromhex('{hex}')");
    let program = ending("body", "done", 0.).replace("body[:50]", &text);
    let trial = run(program.as_bytes());
    let report = trial.report();
    let detail = report.detail.clone().unwrap();
    assert_eq!((report.end, detail), marked("request"));
    assert!(report.answer.is_none() && trial.edit().is_none());
}

/// A script with the same endings as `fixtures/endings.py`.
fn scripted_ending(state: &str, end: &str) -> Vec<u8> {
    let state = match state {
        "none" => "",
        "body" => "os.write(1, b'{\"version\":2,')",
        "open" => "send(infer={'id': 1, 'input': 'text'})",
        "second" => "infer(1, 'text'); send(infer={'id': 2, 'input': 'text'})",
        "reply" => "send(infer={'id': 1, 'input': 'text'}); os.read(0, 1)",
        _ => unreachable!(),
    };
    let end = match end {
        "exit" => "os._exit(3)",
        "kill" => "os.kill(os.getpid(), signal.SIGKILL)",
        // A script has to read its own reply before it can go.
        _ => "send(answer='done'); sys.stdin.buffer.readline()",
    };
    worker(&format!("{state}\ntime.sleep(0.3)\n{end}\n"))
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn installed_program_ends_like_a_script_during_a_call() {
    use tests::installed::{ENDS, STATES, ending, executable, long_reply, plan, possible};

    let plan = plan("gpt-5");
    let run = |installed: Option<String>, script: &[u8]| {
        let scratch = Scratch::new();
        let dir = scratch.0.join("run");
        let account = Account::new(2, 2);
        let (stamp, limits) = (setup().stamp, account.limits());
        let mut runner = match installed {
            Some(program) => {
                let path = scratch.0.join("program");
                executable(&path, program.as_bytes());
                let program = Installed::labelled(&path, plan.expected(), None).unwrap();
                let none = Installation::default();
                Runner::create_installed(&dir, &plan, stamp, program, none, limits)
            }
            None => Runner::create(&dir, &plan, stamp, script, limits),
        }
        .unwrap();
        let turn = runner.turn().unwrap().unwrap();
        // Longer than the program needs to end or to close its connection.
        let mut provider = |_: &str| {
            sleep(Duration::from_millis(600));
            (demand(), long_reply())
        };
        let inference = account.inference(&turn, &mut provider).unwrap();
        let trial = runner.run(turn, Some(inference), &NEVER).unwrap();
        (trial, account.broker.calls().unwrap())
    };
    let check = |state: &str| {
        for end in ENDS.into_iter().filter(|end| possible(state, end)) {
            let (trial, calls) = run(Some(ending(state, end, 0.3)), b"");
            let report = trial.report();
            let case = format!("{state}, {end}: {report:?}");
            let expected = match end {
                "exit" | "close-exit" => (End::Exited, Some(3)),
                "kill" => (End::Interrupted, Some(137)),
                "stay" => (End::Interrupted, None),
                // The coordinator can stop it before it is gone.
                _ => (End::Collected, report.exit_code.filter(|code| *code == 0)),
            };
            assert_eq!((report.end, report.exit_code), expected, "{case}");
            let done = report.end == End::Collected;
            assert_eq!(report.answer.as_deref(), done.then_some("done"), "{case}");
            assert_eq!(trial.edit().is_some(), done, "{case}");
            let broke = report.detail.as_deref() == Some(&harness::broken_exchange().1);
            assert_eq!(broke, expected == (End::Interrupted, None), "{case}");
            let asked = match state {
                "none" | "header" | "body" => 0,
                "second" => 2,
                _ => 1,
            };
            assert_eq!(
                (report.operations.len(), calls),
                (asked, asked as u64),
                "{case}"
            );

            // A script has no headers and no connection to close. Half a line
            // before an answer spoils that answer.
            let same = matches!(end, "exit" | "kill") || (end == "done" && state != "body");
            if same && state != "header" {
                let (script, _) = run(None, &scripted_ending(state, end));
                let script = script.report();
                let both = |report: &Report| (report.end, report.answer.clone());
                assert_eq!(both(script), both(report), "{case}, {script:?}");
                if !done {
                    assert_eq!(script.exit_code, report.exit_code, "{case}");
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for state in STATES {
            let check = &check;
            scope.spawn(move || check(state));
        }
    });
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_provider_limit_ends_an_installed_program_like_a_script() {
    use tests::installed::{ending, executable, pinned};
    use tests::subscriptions::{limited, next, quota, signed_in};

    let waiting = "Subscription allowance used up";
    let large = r#"content="x" * (8 << 20)"#;
    // The refusal comes after this many milliseconds. The program ends before
    // that, or waits longer. Or it closes its connection before, and only later
    // is it clear how it goes on. After an error the relay waits until it is
    // stopped.
    let check = |(state, end, patience), wait, content, (expected, code), detail: &str| {
        let scratch = Scratch::new();
        let path = scratch.0.join("program");
        let program = ending(state, end, patience).replace(r#"content="text""#, content);
        let program = program.replace("time.sleep(0.1)", "time.sleep(0.7)");
        executable(&path, program.as_bytes());
        let plan = pinned(&path);
        let agent = Installed::labelled(&path, plan.expected(), None).unwrap();
        let (dir, stamp) = (scratch.0.join("run"), setup().stamp);
        let none = Installation::default();
        let runner =
            Runner::create_installed(&dir, &plan, stamp, agent, none, quota(&plan)).unwrap();
        let (mut runner, _ledger, broker, _) = signed_in(runner);
        let trial = next(&mut runner, &broker, |_| {
            sleep(Duration::from_millis(wait));
            limited()
        })
        .unwrap();
        let report = trial.report();
        let case = format!("{state}, {end}, {patience}, {wait}: {report:?}");
        // The coordinator can stop it before it is gone.
        let status = report.exit_code.filter(|code| *code != 0);
        assert_eq!((report.end, status), (expected, code), "{case}");
        let found = report.detail.as_deref().unwrap_or_default();
        assert!(found.contains(detail), "{case}");
        let repeat = detail == waiting;
        let asked = state == "open" && content != large;
        assert_eq!(broker.calls(), Ok(u64::from(asked)), "{case}");
        let limit = trial.provider().unwrap().provider_limit;
        assert_eq!(limit.is_some(), repeat, "{case}");
        let turn = runner.turn().unwrap().unwrap();
        assert_eq!(turn.cell, usize::from(!repeat), "{case}");
        assert_eq!(turn.retry_of.is_some(), repeat, "{case}");
    };
    let text = r#"content="text""#;
    let (broken, too_large) = (harness::broken_exchange().1, harness::too_large().1);
    let (waits, done) = ((End::Interrupted, None), (End::Collected, None));
    let (fails, killed) = ((End::Exited, Some(3)), (End::Interrupted, Some(137)));
    let check = &check;
    std::thread::scope(|scope| {
        for (program, wait, content, end, detail) in [
            (("open", "done", 60.), 600, text, waits, waiting),
            (("open", "done", 0.3), 600, text, done, ""),
            (("open", "exit", 0.3), 600, text, fails, ""),
            (("open", "kill", 0.3), 600, text, killed, "signal"),
            (
                ("open", "done", 60.),
                600,
                large,
                (End::Refused, None),
                &*too_large,
            ),
            // The relay had its second to see that the program goes on.
            (("open", "stay", 0.3), 2_000, text, waits, &*broken),
            (("body", "stay", 0.3), 2_000, text, waits, &*broken),
            // It is still in that second.
            (("open", "stay", 0.3), 600, text, waits, &*broken),
            (("open", "close-exit", 0.3), 600, text, fails, "no answer"),
            (("open", "close-done", 0.3), 600, text, done, ""),
        ] {
            scope.spawn(move || check(program, wait, content, end, detail));
        }
    });
}

/// Give a worker its task, wait for its answer, and return its folder.
fn start_talking(room: &dyn sandbox::Room, name: &str) -> PathBuf {
    let (db, cancel) = (rusqlite::Connection::open_in_memory().unwrap(), never());
    let session = name.strip_prefix("mfb-trial-").unwrap();
    let session = session.strip_suffix(".service").unwrap();
    let mut quiet = |_| {};
    let mut talk = Talk {
        program: None,
        pool: None,
        db: &db,
        plan: &locked(),
        stream: room.stream(),
        session,
        heard: Default::default(),
        halt: &|_| true,
        after: 60_000,
        offline: Default::default(),
        breaks: Default::default(),
        cancel: &cancel,
        timing: Default::default(),
        on_wait: RefCell::new(&mut quiet),
        remaining: 0,
        pending: None,
        summary: None,
        operations: 0,
        recorder: None,
        watch: Watch::new(Reading::now(), TimeLimit::at(boot_ms() + 30_000)),
    };
    let task = wire::task(wire::SCRIPT, session, None, "prompt").unwrap();
    assert_eq!(talk.run(&task, None), Ok("done".into()));
    let ours = |entry: &fs::DirEntry| {
        let group = fs::read_to_string(entry.path().join("cgroup"));
        group.is_ok_and(|group| group.trim_end().ends_with(name))
            && fs::read(entry.path().join("cmdline"))
                .is_ok_and(|c| c.windows(8).any(|w| w == b"/adapter"))
            && entry.path().join("root/adapter").exists()
    };
    let mut processes = fs::read_dir("/proc").unwrap().filter_map(io::Result::ok);
    processes.find(ours).unwrap().path().join("root/work")
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_worker_cannot_use_more_than_its_limits() {
    let limits = setup().limits;
    // Processes, then memory, then each folder.
    let trial = trial(
        r#"
children = []
def fork():
    while True:
        child = os.fork()
        if child == 0:
            signal.pause()
        children.append(child)
stopped = errno(fork)
for child in children:
    os.kill(child, signal.SIGKILL)
    os.waitpid(child, 0)
child = os.fork()
if child == 0:
    data = [bytes([1]) * (1 << 20) for _ in range(1 << 12)]
    os._exit(0)
killed = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
used = resource.getrusage(resource.RUSAGE_CHILDREN)
before = used.ru_utime + used.ru_stime
def spin():
    end = time.monotonic() + 1
    for _ in range(12):
        if os.fork() == 0:
            while time.monotonic() < end:
                pass
            os._exit(0)
    for _ in range(12):
        os.wait()
    used = resource.getrusage(resource.RUSAGE_CHILDREN)
    return used.ru_utime + used.ru_stime - before
def fill(folder):
    with open(f"{folder}/fill", "wb", buffering=0) as file:
        try:
            while True:
                file.write(bytes(1 << 20))
        except OSError as error:
            pass
    size = os.path.getsize(f"{folder}/fill")
    os.truncate(f"{folder}/fill", 0)
    return size
answer({
    "stopped": stopped,
    "children": len(children),
    "killed": killed,
    "sizes": [fill(folder) for folder in ("/work", "/home", "/tmp", "/dev/shm")],
    "processor": spin(),
})
"#,
    );
    let seen = answer(&trial);
    assert_eq!(seen["stopped"], "Resource temporarily unavailable");
    let children = seen["children"].as_u64().unwrap();
    assert!((8..limits.tasks).contains(&children), "{children}");
    assert_eq!(seen["killed"], -9);
    // One processor for one second, whatever the number of processes.
    assert_eq!(limits.cpu_percent, 100);
    let processor = seen["processor"].as_f64().unwrap();
    assert!((0.1..1.5).contains(&processor), "{processor}");
    let sizes: [u64; 4] = serde_json::from_value(seen["sizes"].clone()).unwrap();
    // The files that were there before do not take any of this.
    let allowed = [
        limits.project_bytes,
        limits.home_bytes,
        limits.scratch_bytes,
        limits.scratch_bytes,
    ];
    assert_eq!(sizes, allowed);
    assert_eq!(trial.report().end, End::Collected);
    // The kernel has killed one child, and the record shows it.
    assert_eq!(trial.report().oom_kills, Some(1));
}

/// A coordinator in its own process is killed at any time. Nothing of its
/// trial stays, and the place counts only if the worker could have started.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_killed_coordinator_leaves_nothing_behind() {
    let plan = locked();
    let worker = worker(&format!("{WRITERS}\ntime.sleep(60)"));
    if let Some(dir) = std::env::var_os(CHILD) {
        let mut runner = Runner::open(dir.as_ref(), &plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let _ = runner.run(turn, None, &never());
        unreachable!("the worker does not answer");
    }
    let scratch = Scratch::new();
    let dir = scratch.0.join("run");
    let limits = setup().limits;
    drop(Runner::create(&dir, &plan, setup().stamp, &worker, limits).unwrap());
    let count = |table: &str| {
        let db = journal::open(&dir).unwrap();
        let sql = format!("SELECT count(*) FROM {table}");
        db.query_row(&sql, [], |row| row.get::<_, usize>(0))
            .unwrap()
    };
    let name = "trial::lab::a_killed_coordinator_leaves_nothing_behind";
    let mut launches = 0;
    // Right after the lease, while the sandbox starts, and with writers in it.
    for (round, (table, wait)) in [("lease", 0), ("lease", 10), ("launch", 0), ("launch", 500)]
        .into_iter()
        .enumerate()
    {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", name, "--ignored"]).env(CHILD, &dir);
        let mut child = child.spawn().unwrap();
        let before = [round, launches][usize::from(table == "launch")];
        let end = Instant::now() + Duration::from_secs(20);
        while count(table) == before {
            assert!(Instant::now() < end && child.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(1));
        }
        sleep(Duration::from_millis(wait));
        child.kill().unwrap();
        child.wait().unwrap();

        // A process that it was just starting has a copy of the lock until its
        // exec. Nothing may keep one for longer.
        let (killed, mut held) = (Instant::now(), Duration::ZERO);
        let runner = loop {
            match Runner::open(&dir, &plan) {
                Err(Error::Busy) if held < Duration::from_secs(2) => {
                    sleep(Duration::from_millis(1));
                    held = killed.elapsed();
                }
                opened => break opened.unwrap(),
            }
        };
        println!("round {round}: still locked for {held:?} after the kill");
        let receipts = runner.receipts().unwrap();
        assert_eq!(receipts.len(), round + 1);
        let trial = runner.trial(&receipts[round]).unwrap();
        let launched = count("launch") - launches;
        launches += launched;
        let end = [End::NotStarted, End::Interrupted][launched];
        assert_eq!(trial.report().end, end);
        assert_eq!(trial.report().paused_ms, None);
        let reason = ["not_applicable", "coordinator_lost"][launched];
        assert_eq!(trial.report().pause_reason(), Some(reason));
        let activity = runner.activity(&receipts[round]).unwrap().unwrap();
        assert_eq!(json!(activity.observed())["reason"], reason);
        assert_eq!(json!(activity.commands().unwrap_err()), reason);
        assert_eq!(json!(activity.summary().split)["reason"], reason);
        assert_eq!(runner.turn().unwrap().unwrap().cell, launches);
        assert!(table == "lease" || trial.report().proof == Proof::Emptied);
        // A sandbox that was still starting ends on its own.
        let service = service(&trial.report().attempt);
        if table == "lease" {
            sleep(Duration::from_secs(1));
        }
        assert_eq!(Systemd.clear(&service), Ok(Proof::Absent));
    }
    assert!(launches >= 2);
}

/// The same suspension can leave enough time to collect the answer or
/// carry it past the deadline. Both measurements must survive reopening.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_paused_coordinator_does_not_blame_the_worker() {
    use rustix::process::{Pid, Signal, kill_process};
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = Path::new(&dir);
        let plan = if dir.ends_with("short") {
            hasty()
        } else {
            locked()
        };
        let mut runner = Runner::open(dir, &plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        runner.run(turn, None, &never()).unwrap();
        return;
    }
    for (folder, plan) in [("short", hasty()), ("long", locked())] {
        let (scratch, limits) = (Scratch::new(), setup().limits);
        let dir = scratch.0.join(folder);
        let worker = worker(
            r#"
start = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1000000
time.sleep(0.4)
end = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1000000
with open("/tmp/mfb-activity-1.json", "w") as f:
    json.dump(dict(format="activity-report-1", commands=[dict(start_ms=start,end_ms=end,
        steps=["pytest"],cwd="/work",status="passed",start_state=1,end_state=1)],final_state=1), f)
send(answer='done')
time.sleep(60)
"#,
        );
        drop(Runner::create(&dir, &plan, setup().stamp, &worker, limits).unwrap());
        let mut child = Command::new(std::env::current_exe().unwrap());
        let name = "trial::lab::a_paused_coordinator_does_not_blame_the_worker";
        child.args(["--exact", name, "--ignored"]).env(CHILD, &dir);
        let mut child = child.spawn().unwrap();
        let launched = || {
            let db = journal::open(&dir).unwrap();
            let mut launch = db.prepare("SELECT 1 FROM launch").unwrap();
            launch.exists([]).unwrap()
        };
        let end = Instant::now() + Duration::from_secs(20);
        while !launched() {
            assert!(Instant::now() < end && child.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(1));
        }
        // The worker already has its task.
        sleep(Duration::from_millis(100));
        let process = Pid::from_child(&child);
        kill_process(process, Signal::STOP).unwrap();
        sleep(Duration::from_millis(1500));
        kill_process(process, Signal::CONT).unwrap();
        assert!(child.wait().unwrap().success());

        let runner = Runner::open(&dir, &plan).unwrap();
        let trial = runner.trial(&runner.receipts().unwrap()[0]).unwrap();
        let report = trial.report();
        let paused = report.paused_ms.unwrap();
        let receipt = runner.receipts().unwrap().remove(0);
        let activity = runner.activity(&receipt).unwrap().unwrap();
        let summary = activity.summary();
        let split = summary.split.get().unwrap();
        assert_eq!(split.paused_ms, paused);
        let seen = activity.observed().get().unwrap();
        assert_eq!(seen.cutoff_ms, None);
        let check = &activity.commands().unwrap()[0];
        let covered: u64 = seen
            .pauses
            .iter()
            .map(|&[a, b]| check.end_ms.min(b).saturating_sub(check.start_ms.max(a)))
            .sum();
        assert!(covered > 0);
        assert_eq!(split.checks_ms + covered, check.end_ms - check.start_ms);
        assert_eq!(
            Some(paused + split.checks_ms + split.idle_ms),
            report.duration_ms
        );
        assert!(
            (1_450..=report.duration_ms.unwrap()).contains(&paused),
            "{report:?}"
        );
        let expected = if folder == "short" {
            (End::Interrupted, Some("nobody listened for a while"))
        } else {
            (End::Collected, None)
        };
        assert_eq!((report.end, report.detail.as_deref()), expected);
    }
}

/// Nobody has to come back for a sandbox to end.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_sandbox_without_a_coordinator_ends_in_time() {
    let (plan, worker) = (
        locked(),
        worker(&format!("{WRITERS}\nsend(answer='done')\ntime.sleep(60)")),
    );
    let name = unused();
    let room = Systemd.open(&Spec {
        extra: &Extra::default(),
        version: wire::SCRIPT,
        name: &name,
        worker: &worker,
        start: plan.start(&plan.schedule()[0].arm_id).unwrap(),
        limits: &setup().limits,
        memory: setup().limits.memory_bytes,
        seconds: 3,
    });
    let room = room.unwrap();
    let began = Instant::now();
    start_talking(&*room, &name);
    let show = ["--user", "show", "-p", "LoadState", &name];
    let exists = || {
        let shown = Command::new("/usr/bin/systemctl")
            .args(show)
            .output()
            .unwrap();
        shown.stdout != b"LoadState=not-found\n"
    };
    assert!(exists());
    while exists() {
        assert!(began.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(50));
    }
    // The files are still there for whoever holds them.
    let stopped = room.stop(None).unwrap();
    assert!(
        files::read(&stopped.project, &Tree::default())
            .unwrap()
            .files()
            .len()
            > 10
    );
}

/// A trial that could not be recorded does not start.
#[test]
#[ignore = "requires a Linux lab with Bubblewrap"]
fn a_trial_needs_free_space() {
    if std::env::var_os(CHILD).is_none() {
        // The same test again, with a small disk for its files.
        let mut child = Command::new("/usr/bin/bwrap");
        for folder in ["/usr", "/lib", "/lib64"] {
            child.args(["--ro-bind-try", folder, folder]);
        }
        child.args(["--dev", "/dev", "--proc", "/proc", "--ro-bind"]);
        child.arg(std::env::current_exe().unwrap()).arg("/test");
        child.args([
            "--perms",
            "0700",
            "--size",
            "100000000",
            "--tmpfs",
            "/small",
        ]);
        child.args(["--setenv", "TMPDIR", "/small", "--setenv", CHILD, "1"]);
        let name = "trial::lab::a_trial_needs_free_space";
        ran_one_test(child.args(["/test", "--ignored", "--exact", name]));
        return;
    }
    let plan = locked();
    let fake = Fake::new(|_, _| unreachable!());
    let mut runner = fake.create(&plan).unwrap();
    let turn = runner.turn().unwrap().unwrap();
    assert_eq!(runner.run(turn, None, &never()).err(), Some(Error::Space));
    assert!(runner.receipts().unwrap().is_empty());
}

#[test]
#[ignore = "requires a Linux user session, cgroups, local disk and Bubblewrap"]
fn independent_runs_share_the_pool() {
    use crate::admission::{Controller, worker::tests::pool};
    use std::os::unix::fs::MetadataExt;
    let scratch = pool();
    let base = &scratch.0;
    let observer = Controller::open(base).unwrap();
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for i in 0..2 {
            let gate = &gate;
            scope.spawn(move || {
                let plan = locked();
                let dir = base.join(format!("run-{i}"));
                let script = worker("time.sleep(1)\nanswer('ready')");
                let mut runner = Runner::create_pooled(
                    base,
                    &dir,
                    &plan,
                    setup().stamp,
                    &script,
                    setup().limits,
                )
                .unwrap();
                let size = || fs::metadata(dir.join("run.sqlite3")).unwrap().blocks() * 512;
                let before = size();
                let turn = runner.turn().unwrap().unwrap();
                let id = Id::bind(("trial", &*turn.attempt));
                gate.wait();
                let trial = runner.run(turn, None, &never()).unwrap();
                assert_eq!(answer(&trial), "ready");
                assert_eq!(trial.report().end, End::Collected);
                drop(runner);
                let after = size();
                eprintln!("run {i}, journal before {before}, after {after} bytes");
                assert!(after >= before);
                assert!(matches!(Runner::open(&dir, &plan), Err(Error::Version)));
                let other = pool();
                assert!(matches!(
                    Runner::open_pooled(&other.0, &dir, &plan),
                    Err(Error::Version)
                ));
                let runner = Runner::open_pooled(base, &dir, &plan).unwrap();
                assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
                let usage = Controller::open(base).unwrap().usage(id).unwrap().unwrap();
                assert_eq!(usage.reclaimed, Some(usage.staged));
                assert_eq!(usage.streamed, None);
            });
        }
        let end = Instant::now() + Duration::from_secs(8);
        loop {
            let active = observer.order().unwrap();
            if active.len() == 2
                && active.iter().all(|id| {
                    if crate::admission::worker::tests::active(&observer, *id).is_none() {
                        return false;
                    }
                    let path = base.join(format!("stage-{}", id.hex()));
                    File::open(path).is_ok_and(|file| {
                        DirectoryLock::new(file)
                            .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                    })
                })
            {
                break;
            }
            assert!(Instant::now() < end, "no overlapping services");
            sleep(Duration::from_millis(30));
        }
    });
    assert!(observer.order().unwrap().is_empty());
}

#[test]
#[ignore = "requires a Linux user session, cgroups, local disk and Bubblewrap"]
fn pooled_memory_refusal_leaves_the_same_cell_free_after_release() {
    use crate::{admission::Error::Short, supervisor::Pool::RamBytes};
    let pool = crate::admission::worker::tests::pool();
    let plan = locked();
    let create = |name, body, limits| {
        Runner::create_pooled(
            &pool.0,
            &pool.0.join(name),
            &plan,
            setup().stamp,
            &worker(body),
            limits,
        )
        .unwrap()
    };
    // Use the pool's 512 MiB ceiling to force a 32 MiB shortage regardless
    // of how much memory this kernel uses for the worker's output names.
    let account = Account::new(1, 1);
    let mut limits = account.limits();
    limits.memory_bytes = 288 << 20;
    let mut first = create(
        "first",
        r#"
os.mkdir("target")
with open("target/object", "wb") as f:
    f.write(b"x" * (8 << 20))
for i in range(99999):
    open("target/" + str(i), "wb").close()
answer(infer(1, "ready"))
"#,
        limits,
    );
    let mut second = create("second", "answer('retried')", setup().limits);
    let mut reply = |_: &str| {
        let turn = second.turn().unwrap().unwrap();
        assert_eq!(turn.cell, 0);
        let refused = second.run(turn, None, &never()).err();
        assert!(
            matches!(refused, Some(Error::Admission(Short(RamBytes, n))) if n >= 32 << 20),
            "{refused:?}"
        );
        assert!(second.receipts().unwrap().is_empty());
        let db = second.database().unwrap();
        assert!(
            !db.prepare("SELECT 1 FROM lease")
                .unwrap()
                .exists([])
                .unwrap()
        );
        (demand(), "done".to_owned())
    };
    let turn = first.turn().unwrap().unwrap();
    let approval = account.inference(&turn, &mut reply).unwrap();
    let trial = first.run(turn, Some(approval), &never()).unwrap();
    assert_eq!(answer(&trial), "done");
    let omitted = trial.report().omitted.as_ref().unwrap();
    assert_eq!((omitted.files, omitted.bytes), (100_000, 8 << 20));

    let retry = second.turn().unwrap().unwrap();
    assert_eq!(retry.cell, 0);
    let trial = second.run(retry, None, &never()).unwrap();
    assert_eq!(trial.report().end, End::Collected);
    assert_eq!(trial.report().cell, 0);
    assert_eq!(answer(&trial), "retried");
    assert_eq!(second.receipts().unwrap().len(), 1);
}

#[test]
#[ignore = "requires a Linux user session, cgroups, local disk and Bubblewrap"]
fn two_large_inputs_share_the_pool_even_after_the_workers_delete_them() {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc::{Receiver, Sender, channel};
    // Split 20,000 files and 96 MiB across both private mounts to stay
    // within the current limit for a single tree. Include one-byte files.
    let tree = || {
        let files = (0..10_000).map(|i| {
            let size = match i {
                0..=2 => 12 << 20,
                3 => (12 << 20) - 9_996,
                _ => 1,
            };
            (i.to_string(), suite::File::new(false, &vec![b'x'; size]))
        });
        Tree::new(files.collect()).unwrap()
    };
    let start = suite::Start {
        source: tree(),
        home: tree(),
    };
    let limits = setup().limits;
    let cap = limits.memory_bytes - sandbox::memory(&start);
    let scratch = crate::admission::worker::tests::pool();
    let plan = locked();
    let script = br#"#!/usr/bin/python3 -IS
import os, sys
blocks = 0
for root in ('/work', '/home'):
    for entry in os.scandir(root):
        blocks += entry.stat().st_blocks
        os.unlink(entry.path)
print(blocks * 512, flush=True)
sys.stdin.readline()
"#;
    let run = |i, notify: Sender<()>, peer: Receiver<()>| {
        let together = || {
            notify.send(()).unwrap();
            peer.recv_timeout(Duration::from_secs(45)).unwrap();
        };
        let dir = scratch.0.join(format!("large-{i}"));
        let runner = Runner::create_pooled(
            &scratch.0,
            &dir,
            &plan,
            setup().stamp,
            script,
            limits.clone(),
        )
        .unwrap();
        let turn = runner.turn().unwrap().unwrap();
        let id = Id::bind(("trial", &*turn.attempt));
        runner
            .host
            .pool()
            .unwrap()
            .reserve(&turn, pooled::demand(&limits).unwrap(), 60)
            .unwrap();
        // Both claims must fit before either controller writes its files.
        together();
        let room = runner
            .host
            .open(&Spec {
                extra: &Extra::default(),
                version: wire::SCRIPT,
                name: &service(&turn.attempt),
                worker: script,
                start: &start,
                limits: &limits,
                memory: cap,
                seconds: 60,
            })
            .unwrap();
        // Keep both sets of files until both starts have been authorized.
        together();
        room.stream().write_all(b"go\n").unwrap();
        let db = crate::broker::storage::connect(&scratch.0.join("pool.sqlite3")).unwrap();
        room.stream()
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let mut line = String::new();
        BufReader::new(room.stream()).read_line(&mut line).unwrap();
        let bytes: u64 = db
            .query_row(
                "SELECT bytes FROM initial_files JOIN active USING(attempt) WHERE attempt=?",
                [id.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bytes, line.trim().parse::<u64>().unwrap());
        assert!(bytes > 96 << 20 && bytes + cap <= limits.memory_bytes);
        eprintln!("initial files {bytes} bytes, group limit {cap} bytes");
        room.stop(None).unwrap();
        runner.host.pool().unwrap().release().unwrap();
    };
    let (one, from_one) = channel();
    let (two, from_two) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| run(0, one, from_two));
        run(1, two, from_one);
    });
}

#[test]
#[ignore = "requires a Linux user session, cgroups, local disk and Bubblewrap"]
fn a_conflicting_service_is_never_stopped() {
    let pool = crate::admission::worker::tests::pool();
    let plan = locked();
    let limits = setup().limits;
    let worker = worker("answer(1)");
    let mut runner = Runner::create_pooled(
        &pool.0,
        &pool.0.join("run"),
        &plan,
        setup().stamp,
        &worker,
        limits.clone(),
    )
    .unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let name = service(&turn.attempt);
    let sentinel = Systemd
        .open(&Spec {
            extra: &Extra::default(),
            version: wire::SCRIPT,
            name: &name,
            worker: &worker,
            start: runner.visible(&turn.place).unwrap().1,
            limits: &limits,
            memory: memory(plan.draft().starts(), &limits, &worker).unwrap(),
            seconds: 30,
        })
        .unwrap();
    let refused = runner.run(turn, None, &never());
    assert!(matches!(
        refused,
        Err(Error::Admission(crate::admission::Error::Group))
    ));
    assert!(!sentinel.ended(&Watch::new(Reading::now(), TimeLimit::at(i64::MAX))));
    assert_eq!(sentinel.stop(None).unwrap().proof, Proof::Emptied);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 0);
}

#[test]
#[ignore = "requires a Linux user session, cgroups, local disk and Bubblewrap"]
fn pooled_recovery_keeps_exactly_one_receipt() {
    use crate::admission::{Controller, worker::tests::pool};
    use std::os::unix::process::ExitStatusExt;
    let plan = locked();
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = Path::new(&dir);
        let mut runner = Runner::open_pooled(dir.parent().unwrap(), dir, &plan).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        runner.run(turn, None, &never()).unwrap();
        panic!("coordinator survived");
    }
    let pool = pool();
    let observer = Controller::open(&pool.0).unwrap();
    for step in [
        "leased",
        "files",
        "opened",
        "launched",
        "answered",
        "stopped",
        "collected",
        "committed",
    ] {
        let dir = pool.0.join(step);
        let script = worker("answer(1)\ntime.sleep(60)");
        drop(
            Runner::create_pooled(&pool.0, &dir, &plan, setup().stamp, &script, setup().limits)
                .unwrap(),
        );
        let mut child = Command::new(std::env::current_exe().unwrap());
        if step == "files" {
            // Kill inside the transaction, after both mounts were filled.
            child
                .env("ADMISSION_DIR", &pool.0)
                .env("ADMISSION_KILL", "initial_files-false");
        }
        let status = child
            .args([
                "--ignored",
                "--exact",
                "trial::lab::pooled_recovery_keeps_exactly_one_receipt",
            ])
            .env(CHILD, &dir)
            .env("MFB_POOL_KILL", step)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9), "{step}");
        if step == "files" {
            let db = crate::broker::storage::connect(&pool.0.join("pool.sqlite3")).unwrap();
            assert!(
                !db.prepare("SELECT 1 FROM initial_files")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
        }
        let launched = !matches!(step, "leased" | "files" | "opened");
        for _ in 0..2 {
            let runner = Runner::open_pooled(&pool.0, &dir, &plan).unwrap();
            let receipts = runner.receipts().unwrap();
            assert_eq!(receipts.len(), 1);
            let trial = runner.trial(&receipts[0]).unwrap();
            let end = if step == "committed" {
                End::Collected
            } else if launched {
                End::Interrupted
            } else {
                End::NotStarted
            };
            assert_eq!(trial.report().end, end);
            assert_eq!(runner.turn().unwrap().unwrap().cell, usize::from(launched));
            assert!(observer.order().unwrap().is_empty());
            assert_eq!(
                Systemd.clear(&service(&trial.report().attempt)),
                Ok(Proof::Absent)
            );
        }
        eprintln!("recovered {step}");
    }
}

#[test]
#[ignore = "requires a Linux user session, cgroups, local disk and Bubblewrap"]
fn pooled_trials_preserve_synthetic_approvals_and_cancellation() {
    let pool = crate::admission::worker::tests::pool();
    let plan = locked();
    let account = Account::new(2, 1);
    let script = worker("answer(infer(1, 'input'))");
    let mut runner = Runner::create_pooled(
        &pool.0,
        &pool.0.join("run"),
        &plan,
        setup().stamp,
        &script,
        account.limits(),
    )
    .unwrap();
    let observer = crate::admission::Controller::open(&pool.0).unwrap();
    for (cancel, open_ms) in [(true, 0), (false, 21_000), (false, 0)] {
        tests::OPENING_MS.set(open_ms);
        let turn = runner.turn().unwrap().unwrap();
        let mut reply = |_: &str| (demand(), "reply".to_owned());
        let approval = account.inference(&turn, &mut reply).unwrap();
        let trial = runner
            .run(turn, Some(approval), &AtomicBool::new(cancel))
            .unwrap();
        assert_eq!(trial.report().cell, 0);
        if cancel || open_ms != 0 {
            assert_eq!(trial.report().end, End::NotStarted);
            assert!(trial.report().operations.is_empty());
        } else {
            assert_eq!(answer(&trial), "reply");
            assert_eq!(trial.report().operations.len(), 1);
        }
        assert!(observer.order().unwrap().is_empty());
    }
}

/// Run alone in release mode so VmHWM measures just this coordinator.
fn large_project() -> Fixture {
    let mut fixture = Fixture::load();
    let project = fixture.0["project"].as_object_mut().unwrap();
    let count = 20_000 - project.len();
    let used: usize = project
        .values()
        .map(|text| text.as_str().unwrap().len())
        .sum();
    // Leave room for the controls. The worker uses exactly the last KiB.
    let bytes = (96 << 20) - used - 1024;
    for i in 0..count {
        let size = bytes / count + usize::from(i < bytes % count);
        let text = format!("{i:08}{}", "x".repeat(size - 8));
        project.insert(format!("lib/{:04}/{i:05}.txt", i / 100), json!(text));
    }
    fixture
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_project_at_the_suite_limits() {
    use suite::fixture::{Parcel, request};
    let fixture = large_project();
    let start = Instant::now();
    let draft = fixture.propose(request(), &mut Parcel).unwrap();
    drop(fixture);
    let id = draft.digest().to_owned();
    let objects = draft.lock(&id).unwrap().objects();
    let lock = start.elapsed();
    let start = Instant::now();
    let plan = Locked::reopen(&id, |id| objects.get(id).map(<[u8]>::to_vec)).unwrap();
    let reopen = start.elapsed();
    drop(objects);
    let inputs = plan
        .schedule()
        .iter()
        .map(|cell| sandbox::memory(plan.start(&cell.arm_id).unwrap()))
        .max()
        .unwrap();
    let scratch = Scratch::new();
    let script = r#"
with open("lib/0000/00000.txt", "ab") as out:
    out.write(b"y" * 1024)
s = os.statvfs("/work")
answer((s.f_blocks - s.f_bfree) * s.f_frsize)
"#;
    let start = Instant::now();
    let mut runner = Runner::create(
        &scratch.0.join("run"),
        &plan,
        setup().stamp,
        &worker(script),
        setup().limits,
    )
    .unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let trial = runner.run(turn, None, &never()).unwrap();
    let elapsed = start.elapsed();
    let used = answer(&trial).as_u64().unwrap();
    let files = trial.result().unwrap().files();
    assert_eq!(files.len(), 20_000);
    assert_eq!(
        files.values().map(|file| file.bytes().len()).sum::<usize>(),
        96 << 20
    );
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap();
    println!(
        "Lock {lock:?}, reopen {reopen:?}, trial {elapsed:?}, {peak}, input allowance {inputs} bytes, /work used {used} bytes"
    );
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_worker_can_retarget_a_project_link_but_not_restore_build_output() {
    use suite::fixture::{Parcel, request};
    let mut fixture = Fixture::load();
    fixture.0["project"]["pkg/target/tool"] = json!("tracked");
    fixture.0["links"] = json!({"bin/tool":"../pkg/target/tool", "alias":"bin/tool"});
    let draft = fixture.propose(request(), &mut Parcel).unwrap();
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let body = r#"
assert os.readlink("alias") == "bin/tool"
assert os.readlink("bin/tool") == "../pkg/target/tool"
os.unlink("bin/tool")
os.symlink(".././src/rates.def","bin/tool")
if os.path.lexists("AGENTS.md"):
    os.unlink("AGENTS.md")
os.symlink("/" + "x" * 4094, "AGENTS.md")
os.mkdir("target")
os.symlink("/outside","target/tool")
answer("done")
"#;
    let trial = trial_of(&plan, body, &NEVER, &|_| {});
    assert_eq!(answer(&trial), "done");
    let omitted = trial.report().omitted.as_ref().unwrap();
    assert_eq!((omitted.files, omitted.bytes), (1, 8));
    let files = trial.result().unwrap().files();
    let edit = trial.edit().unwrap();
    assert_eq!(edit.managed(), ["AGENTS.md"]);
    let (_, entry) = edit
        .patch()
        .files()
        .find(|(path, _)| *path == "AGENTS.md")
        .unwrap();
    assert_eq!(entry.unwrap().target().unwrap().len(), 4095);
    assert_eq!(
        files["AGENTS.md"],
        fixture.tree().unwrap().files()["AGENTS.md"]
    );
    assert_eq!(files["alias"].target(), Some("bin/tool"));
    assert_eq!(files["bin/tool"].target(), Some(".././src/rates.def"));
    assert_eq!(files["pkg/target/tool"].bytes(), b"tracked");
    assert!(!files.contains_key("target/tool"));
}

/// Five paired measurements per arm. The two scripts, plans and worker
/// limits are identical. Only the coordinator's recording is switched off.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn activity_cost_at_the_suite_limits() {
    use std::collections::BTreeMap;
    use suite::fixture::{Parcel, request};
    let draft = large_project().propose(request(), &mut Parcel).unwrap();
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    // Arms start with different amounts of context. Add disposable padding
    // until the live project is exactly at both limits for both samples.
    let script = worker(
        r#"
paths = [os.path.join(d, name) for d, _, names in os.walk(".") for name in names]
extra = [f"pad{i}" for i in range(20000 - len(paths))]
for name in extra:
    open(name, "wb").close()
data = "lib/0000/00000.txt"
original = os.stat(data).st_size
with open(data, "ab") as f:
    f.write(b"x" * ((96 << 20) - sum(os.stat(path).st_size for path in paths)))
assert len(paths + extra) == 20000
assert sum(os.stat(path).st_size for path in paths + extra) == 96 << 20
infer(1, "first")
start = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1000000
with open(data, "r+b") as f:
    f.write(b"!")
end = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1000000
infer(2, "second")
for name in extra:
    os.unlink(name)
os.truncate(data, original)
with open("/tmp/mfb-activity-1.json", "w") as f:
    json.dump(dict(format="activity-report-1",commands=[dict(start_ms=start,end_ms=end,
        steps=["pytest"],cwd="/work",status="passed",start_state=1,end_state=2)],final_state=3),f)
answer("done")
time.sleep(2)
"#,
    );
    let mut rows = BTreeMap::<String, [_; 2]>::new();
    // Alternate which run goes first. Take the median of five pairs to
    // reduce the effect of isolated slow launches on a shared host.
    for recording in (0..5).flat_map(|pair| [pair % 2 == 1, pair % 2 == 0]) {
        let scratch = Scratch::new();
        let account = Account::new(6, 2);
        let mut runner = Runner::create(
            &scratch.0.join("run"),
            &plan,
            setup().stamp,
            &script,
            account.limits(),
        )
        .unwrap();
        for index in 0..3 {
            let turn = runner.turn().unwrap().unwrap();
            let arm = turn.place().arm_id.clone();
            let mut respond = |_: &str| {
                sleep(Duration::from_millis(800));
                (demand(), "ok".into())
            };
            let inference = account.inference(&turn, &mut respond).unwrap();
            let start = Instant::now();
            let trial =
                recording::recording(recording, || runner.run(turn, Some(inference), &never()))
                    .unwrap();
            let elapsed = start.elapsed();
            assert_eq!(answer(&trial), "done", "{:?}", trial.report());
            assert_eq!(trial.report().end, End::Collected);
            let ms = trial.report().duration_ms.unwrap();
            let pair = rows
                .entry(arm.clone())
                .or_insert_with(|| [Vec::new(), Vec::new()]);
            pair[recording as usize].push(ms);
            if recording {
                let activity = runner
                    .activity(&runner.receipts().unwrap()[index])
                    .unwrap()
                    .unwrap();
                assert_eq!(activity.commands().unwrap().len(), 1);
                let seen = activity.observed().get().unwrap();
                println!("{arm}: {ms} ms enabled, {elapsed:?} end to end");
                let costs = recording::sampler::COSTS.take();
                // Two during the calls and one after the stop.
                assert_eq!(costs.len(), 3);
                assert_eq!(seen.file_states.len(), 3);
                let mut next = 1;
                for (cost, (_, state)) in costs.iter().zip(&seen.file_states) {
                    println!(
                        "{arm} sample {} us elapsed {} us coordinator CPU, state {:?}",
                        cost.elapsed.as_micros(),
                        cost.cpu.as_micros(),
                        state.get()
                    );
                    match state.get() {
                        Ok(n) => {
                            assert_eq!(*n, next);
                            next += 1;
                        }
                        Err(why) => assert_eq!(why, suite::activity::Reason::Limit),
                    }
                }
            } else {
                println!("{arm}: {ms} ms disabled, {elapsed:?} end to end");
            }
        }
    }
    assert_eq!(rows.len(), 3);
    for (arm, [off, on]) in rows {
        assert_eq!((off.len(), on.len()), (5, 5));
        // Compare adjacent runs before taking the median. If the host
        // speeds up halfway through, sorting each mode loses the pairing.
        let mut changes: Vec<_> = on
            .into_iter()
            .zip(off)
            .map(|(on, off)| 100. * (on as f64 / off as f64 - 1.))
            .collect();
        changes.sort_unstable_by(f64::total_cmp);
        let change = changes[2];
        println!("{arm} median paired duration change {change:.3}%");
        assert!(change < 1.);
    }
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_second_mapped_write_between_replies_changes_the_observed_state() {
    use suite::activity::Reason;
    // The first write can dirty the page. A later write to the same mapping
    // can then leave every timestamp unchanged, even after several seconds.
    let script = worker(
        r#"
import mmap
with open("cache.db", "w+b") as data:
    data.truncate(1)
    with mmap.mmap(data.fileno(), 1, access=mmap.ACCESS_WRITE) as mapping:
        mapping[:] = b"a"
        time.sleep(2.1)
        start = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1000000
        infer(1, "before")
        mapping[:] = b"b"
        infer(2, "after")
        end = time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1000000
        with open("/tmp/mfb-activity-1.json", "w") as f:
            json.dump(dict(format="activity-report-1",commands=[dict(start_ms=start,end_ms=end,
                steps=["pytest"],cwd="/work",status="passed",start_state=1,end_state=1)],final_state=1),f)
        answer(os.pread(data.fileno(), 1, 0).decode())
        time.sleep(2)
"#,
    );
    let scratch = Scratch::new();
    let plan = locked();
    let account = Account::new(2, 2);
    let mut runner = Runner::create(
        &scratch.0.join("run"),
        &plan,
        setup().stamp,
        &script,
        account.limits(),
    )
    .unwrap();
    let turn = runner.turn().unwrap().unwrap();
    let mut respond = |_: &str| {
        sleep(Duration::from_millis(500));
        (demand(), "ok".into())
    };
    let inference = account.inference(&turn, &mut respond).unwrap();
    let trial = runner.run(turn, Some(inference), &never()).unwrap();
    assert_eq!(answer(&trial), "b");
    let activity = runner
        .activity(&runner.receipts().unwrap()[0])
        .unwrap()
        .unwrap();
    let states = &activity.observed().get().unwrap().file_states;
    let states: Vec<_> = states.iter().map(|(_, state)| state.get()).collect();
    assert_eq!(states, [Ok(&1), Ok(&2), Ok(&2)]);
    let summary = activity.summary();
    let checks = summary.checks.get().unwrap();
    assert_eq!(checks.passed, 1);
    assert_eq!(
        checks.final_version.get().unwrap_err(),
        Reason::ConcurrentChange
    );
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_subscription_resumes_in_a_clean_sandbox() {
    use tests::subscriptions::{accepted, limited, login, next};
    const KEY: &str = "MFB_PLANTED_ACCOUNT";
    // Plant an invented marker in the coordinator's environment without
    // changing the environment shared with other tests.
    let Ok(marker) = std::env::var(KEY) else {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.env(KEY, unused());
        ran_one_test(child.args([
            "--ignored",
            "--exact",
            "trial::lab::a_subscription_resumes_in_a_clean_sandbox",
        ]));
        return;
    };
    let scratch = Scratch::new();
    let file = scratch.0.join("account-marker");
    fs::write(&file, &marker).unwrap();
    let script = worker(
        &(format!("ACCOUNT_FILE = {}", json!(file))
            + r#"
assert not os.path.exists(ACCOUNT_FILE)
assert 'MFB_PLANTED_ACCOUNT' not in os.environ
with open('src/parcel.c', 'a') as source:
    source.write(infer(1, 'edit'))
with open('src/parcel.c') as source:
    assert source.read().endswith('/* lab */')
answer(infer(2, 'checked'))
"#),
    );
    let plan = subscription_plan(&script, 30);
    let dir = scratch.0.join("run");
    let (mut runner, ledger, broker, terms) = subscribed(&dir, &plan, &script);
    let first = next(&mut runner, &broker, |input| {
        assert_eq!(input, "edit");
        limited()
    })
    .unwrap();
    assert_eq!(first.report().end, End::Interrupted);
    assert!(matches!(
        next(&mut runner, &broker, |_| panic!()),
        Err(Error::Provider { .. })
    ));
    drop(runner);
    drop(broker);
    let broker = Broker::resume(&ledger.0, Id::of(b"lab")).unwrap();
    broker.sign_in(login(terms, b"two")).unwrap();
    let mut runner = Runner::open(&dir, &plan).unwrap();
    let mut replies = [("edit", "/* lab */"), ("checked", "done")]
        .into_iter()
        .enumerate();
    let second = next(&mut runner, &broker, |input| {
        assert!(!input.contains(&marker));
        let (n, (question, text)) = replies.next().unwrap();
        assert_eq!(input, question);
        (accepted(n as u8).0, text.into())
    })
    .unwrap();
    assert_eq!(answer(&second), "done");
    assert!(
        second.result().unwrap().files()["src/parcel.c"]
            .bytes()
            .ends_with(b"/* lab */")
    );
    assert_eq!(
        second.provider().unwrap().retry_of.as_ref(),
        Some(&first.report().attempt)
    );
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
    assert_eq!(runner.receipts().unwrap().len(), 2);
    assert_eq!(fs::read_to_string(file).unwrap(), marker);
}

fn subscription_plan(script: &[u8], seconds: u64) -> Locked {
    let mut request = suite::fixture::subscription_request();
    request.config.timeout_seconds = seconds;
    request
        .config
        .subscription
        .as_mut()
        .unwrap()
        .harness_build_digest = Id::of(script).hex().try_into().unwrap();
    tests::lock_plan(request)
}

fn subscribed<'p>(
    dir: &Path,
    plan: &'p Locked,
    script: &[u8],
) -> (Runner<'p>, Scratch, Broker, broker::Subscription) {
    use tests::subscriptions::{login, principal};
    let mut limits = setup().limits;
    limits.inference = Some(Quota::calls(3));
    let runner = Runner::create(dir, plan, setup().stamp, script, limits).unwrap();
    let terms = runner.subscription(principal()).unwrap();
    let ledger = Scratch::new();
    let broker = Broker::create(&ledger.0, Id::of(b"lab")).unwrap();
    broker.sign_in(login(terms, b"one")).unwrap();
    broker
        .approve_subscription(terms, true, true, true)
        .unwrap();
    (runner, ledger, broker, terms)
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_subscription_refusal_after_worker_exit_does_not_earn_a_repeat() {
    use tests::subscriptions::{limited, next};
    let script = worker("send(infer=dict(id=1, input='edit'))\nsys.exit(1)");
    let plan = subscription_plan(&script, 10);
    let scratch = Scratch::new();
    let (mut runner, _ledger, broker, _) = subscribed(&scratch.0.join("run"), &plan, &script);
    broker::tests::concurrent::before_reply(&broker, || sleep(Duration::from_millis(800)));
    let trial = next(&mut runner, &broker, |_| limited()).unwrap();
    assert_eq!(trial.report().exit_code, Some(1));
    assert_eq!(trial.report().end, End::Exited);
    assert_eq!(trial.provider().unwrap().provider_limit, None);
    assert_eq!(runner.receipts().unwrap().len(), 1);
    assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_subscription_pause_cannot_extend_to_a_late_wakeup() {
    use rustix::process::{Pid, Signal, kill_process};
    use tests::subscriptions::{pause, principal};
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = Path::new(&dir);
        let script = worker("infer(1, 'edit')");
        let plan = subscription_plan(&script, 3);
        let (mut runner, _ledger, broker, _) = subscribed(&dir.join("run"), &plan, &script);
        let turn = runner.turn().unwrap().unwrap();
        let trial = runner
            .run_subscription(
                turn,
                &broker,
                principal(),
                &mut |_: &str| pause(),
                &never(),
                |_| fs::write(dir.join("waiting"), "").unwrap(),
            )
            .unwrap();
        assert_eq!(trial.report().end, End::Interrupted);
        assert_eq!(
            trial.report().detail.as_deref(),
            Some("nobody listened for a while")
        );
        assert!(trial.report().paused_ms.unwrap() >= 3000);
        let provider = trial.provider().unwrap();
        assert_eq!(provider.provider_limit, None);
        // The time in which it was stopped is no wait, even if the pause
        // would have gone on then.
        assert!(*provider.allowance_wait_ms.value().unwrap() < 500);
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        return;
    }
    let scratch = Scratch::new();
    let name = "trial::lab::a_subscription_pause_cannot_extend_to_a_late_wakeup";
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", name])
        .env(CHILD, &scratch.0)
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !scratch.0.join("waiting").exists() {
        assert!(Instant::now() < end && child.try_wait().unwrap().is_none());
        sleep(Duration::from_millis(5));
    }
    let pid = Pid::from_child(&child);
    kill_process(pid, Signal::STOP).unwrap();
    sleep(Duration::from_millis(3500));
    kill_process(pid, Signal::CONT).unwrap();
    assert!(child.wait().unwrap().success());
}

/// Neither the sandbox nor the approval may end before the moved deadline.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_worker_gets_the_time_of_a_pause_back() {
    use tests::subscriptions::{accepted, next};
    for (sleep, end) in [(1, End::Collected), (60, End::Timeout)] {
        let script = worker(&format!(
            "open('src/parcel.c', 'a').write(infer(1, 'edit'))\ntime.sleep({sleep})\nanswer('done')"
        ));
        let plan = subscription_plan(&script, 3);
        let scratch = Scratch::new();
        let (mut runner, _ledger, broker, _) = subscribed(&scratch.0.join("run"), &plan, &script);
        // It goes on when its own time would already be over.
        let mut refused = false;
        let trial = next(&mut runner, &broker, |_| {
            if refused {
                return (accepted(1).0, "/* late */".into());
            }
            refused = true;
            let retry_at_boot_ms = Some(boot_ms() + 3000);
            let limit = broker::Refusal::Rate { retry_at_boot_ms };
            (broker::Simulated::Refused(limit), String::new())
        })
        .unwrap();
        assert_eq!(trial.report().end, end);
        let provider = trial.provider().unwrap();
        assert_eq!(provider.provider_limit, None);
        let waited = *provider.allowance_wait_ms.value().unwrap();
        assert!((2500..=3000).contains(&waited), "{waited}");
        let duration = trial.report().duration_ms.unwrap();
        assert!(duration > 3500, "{duration}");
        if end == End::Timeout {
            assert!((3000 + waited..8500).contains(&duration), "{duration}");
        } else {
            let work = &trial.result().unwrap().files()["src/parcel.c"];
            assert!(work.bytes().ends_with(b"/* late */"));
        }
        assert_eq!(
            (runner.turn().unwrap().unwrap().cell, broker.calls()),
            (1, Ok(2))
        );
    }
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_subscription_keeps_a_message_queued_during_inference() {
    use tests::subscriptions::{accepted, limited, next};
    // The worker stays alive after this, but nobody can finish the exchange.
    // Python closes the handle as well once nothing refers to the object.
    let shut = |how| format!("kept = socket.socket(fileno=1); kept.shutdown(socket.{how})");
    let (both, write, read) = (shut("SHUT_RDWR"), shut("SHUT_WR"), shut("SHUT_RD"));
    let answered = format!("send(answer='done'); {both}");
    let writing = format!("{read}\nwhile True: os.write(1, b' '); time.sleep(0.02)");
    for (message, reply, end) in [
        (&*both, limited(), End::Protocol),
        (&write, limited(), End::Protocol),
        (&read, limited(), End::Protocol),
        (&both, accepted(1), End::Protocol),
        (&writing, limited(), End::Protocol),
        (&writing, accepted(1), End::Protocol),
        (&answered, limited(), End::Collected),
        (&answered, accepted(1), End::Collected),
        ("send(answer='done')", limited(), End::Collected),
        ("print('nonsense', flush=True)", limited(), End::Protocol),
        (
            "send(answer='done'); sys.exit(0)",
            limited(),
            End::Collected,
        ),
        (
            "send(answer='done'); sys.exit(0)",
            accepted(1),
            End::Collected,
        ),
    ] {
        let script = worker(&format!(
            "send(infer=dict(id=1, input='edit'))\n{message}\ntime.sleep(60)"
        ));
        let plan = subscription_plan(&script, 10);
        let scratch = Scratch::new();
        let (mut runner, _ledger, broker, _) = subscribed(&scratch.0.join("run"), &plan, &script);
        broker::tests::concurrent::before_reply(&broker, || sleep(Duration::from_millis(400)));
        let mut reply = Some(reply);
        let trial = next(&mut runner, &broker, |_| reply.take().unwrap()).unwrap();
        assert_eq!(trial.report().end, end, "{message}");
        // It waits at most five seconds to see whether the worker ends.
        assert!(trial.report().duration_ms.unwrap() < 9_000, "{message}");
        if end == End::Collected {
            assert_eq!(trial.report().answer.as_deref(), Some("done"));
            // Nobody waits to see whether the worker ends as well.
            assert!(trial.report().duration_ms.unwrap() < 4_000, "{message}");
        }
        assert_eq!(trial.provider().unwrap().provider_limit, None);
        assert_eq!(runner.turn().unwrap().unwrap().cell, 1);
        assert_eq!(broker.calls(), Ok(1));
    }
}
