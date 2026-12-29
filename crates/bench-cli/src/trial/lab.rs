//! Hostile workers in the real sandbox. None of them uses the network or any
//! account, and nothing here is started by ordinary tests.
use super::{
    tests::{Account, demand, hasty, never},
    *,
};
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{
    self,
    fixture::{Fixture, locked, setup},
};
use serde_json::{Value, json};
use std::{
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

const WORKER: &str = include_str!("lab.py");
/// Set in the process of a coordinator that will be killed.
const CHILD: &str = "MFB_TRIAL_LAB";

fn worker(body: &str) -> Vec<u8> {
    format!("{WORKER}\n{body}").into_bytes()
}

/// Run one worker with the limits of the fixture.
fn trial(body: &str) -> Trial {
    trial_of(&locked(), body, &never())
}
fn trial_of(plan: &Locked, body: &str, cancel: &AtomicBool) -> Trial {
    let scratch = Scratch::new();
    let trial = {
        let dir = scratch.0.join("run");
        let limits = setup().limits;
        let mut runner = Runner::create(&dir, plan, setup().stamp, &worker(body), limits).unwrap();
        let turn = runner.turn().unwrap().unwrap();
        runner.run(turn, None, cancel).unwrap()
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
    let limits = setup().limits;
    let worker = worker(body);
    let mut runner = Runner::create(&dir, &plan, setup().stamp, &worker, limits).unwrap();
    let account = Account::new(plan.schedule().len() as i64, 1);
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
    let secrets = [
        fixture.0["cases"][0]["oracle"]["canary"]
            .as_str()
            .unwrap()
            .to_owned(),
        std::env::var("HOME").unwrap(),
        std::env::temp_dir().display().to_string(),
    ];
    // The worker must not find its own list.
    let secrets = secrets.map(|text| text.chars().rev().collect::<String>());
    let body = format!("SECRETS = {}", json!(secrets))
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

with open("/proc/net/unix") as file:
    names = [line.split()[7] for line in file.readlines()[1:] if len(line.split()) > 7]
answer({
    "found": found,
    "root": tree["/"],
    "environ": sorted(set(sum(environ.values(), []))),
    "processes": len(environ),
    # Three for the worker, and one to list them.
    "handles": len(os.listdir("/proc/self/fd")),
    "home": os.listdir("/home"),
    "scratch": os.listdir("/tmp"),
    "ids": [os.getuid(), os.getgid(), socket.gethostname()],
    "capabilities": [l.split()[1] for l in open("/proc/self/status") if l.startswith("CapEff")],
    "links": [name for _, name in socket.if_nameindex()],
    "sockets": names,
    "internet": errno(lambda: connect(socket.AF_INET, ("192.0.2.1", 443))),
    "manager": errno(lambda: connect(socket.AF_UNIX, "/run/user/1000/bus")),
    "usr": errno(lambda: open("/usr/new", "w")),
    "slash": errno(lambda: open("/new", "w")),
    "adapter": errno(lambda: open("/adapter", "a")),
    "keys": errno(lambda: syscall(250, 0, -4, 0)),
    "key names": errno(lambda: open("/proc/keys")),
    "namespace": errno(lambda: syscall(272, 0x10000000)) is not None,
    "mount": errno(lambda: syscall(165, b"x", b"/tmp", b"tmpfs", 0, None)),
    "parent": errno(lambda: syscall(101, 16, 1, 0, 0)),
    "groups": errno(lambda: os.listdir("/sys/fs/cgroup")),
})
"#;
    let trial = trial(&body);
    let seen = answer(&trial);
    let denied = "Operation not permitted";
    let expected = json!({
        "found": [],
        "root": ["adapter","bin","dev","home","lib","lib64","proc","sbin","tmp","usr","work"],
        "processes": 2,
        "environ": ["HOME=/home","LANG=C.UTF-8","PATH=/usr/bin","PWD=/work","SHLVL=0"],
        "handles": 4,
        "home": [],
        "scratch": [],
        "ids": [1000, 1000, "sandbox"],
        "capabilities": ["0000000000000000"],
        "links": ["lo"],
        "sockets": [],
        "internet": "Network is unreachable",
        "manager": "No such file or directory",
        "usr": "Read-only file system",
        "slash": "Read-only file system",
        "keys": denied,
        "key names": "Permission denied",
        "namespace": true,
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
    let name = service(&"a".repeat(32));
    let start = plan.start(&plan.schedule()[0].arm_id).unwrap();
    let limits = &setup().limits;
    let spec = Spec {
        name: &name,
        worker: &worker,
        start,
        limits,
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
            let stopped = room.stop().unwrap();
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
        let mut limits = setup().limits;
        limits.memory_bytes = 96 << 20;
        let name = service(&format!("{megabytes:032x}"));
        let room = Systemd.open(&Spec {
            name: &name,
            worker: &worker(body),
            start: &start,
            limits: &limits,
            seconds: 60,
        });
        let room = room.unwrap();
        start_talking(&*room, &name);
        let left = files::read(&room.stop().unwrap().project, &start.source).unwrap();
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
    let (long, short) = (locked(), hasty());
    std::thread::scope(|scope| {
        for (plan, last, end) in [
            (&long, "send(answer='done')", End::Collected),
            (&long, full, End::Unusable),
            (&long, "sys.exit(1)", End::Exited),
            (&long, "send(run='id')", End::Protocol),
            (&long, "infer(1, 'text')", End::Refused),
            (&short, "", End::Timeout),
            (&long, "", End::Cancelled),
        ] {
            scope.spawn(move || {
                let cancel = never();
                let trial = std::thread::scope(|scope| {
                    if end == End::Cancelled {
                        scope.spawn(|| {
                            sleep(Duration::from_secs(1));
                            cancel.store(true, Ordering::Relaxed);
                        });
                    }
                    let body = format!("{WRITERS}\n{last}\ntime.sleep(60)");
                    trial_of(plan, &body, &cancel)
                });
                let report = trial.report();
                assert_eq!(report.end, end, "{:?}", report.detail);
            });
        }
    });
}

/// Give a worker its task, wait for its answer, and return its folder.
fn start_talking(room: &dyn sandbox::Room, name: &str) -> PathBuf {
    let (db, cancel) = (rusqlite::Connection::open_in_memory().unwrap(), never());
    let session = name.strip_prefix("mfb-trial-").unwrap();
    let session = session.strip_suffix(".service").unwrap();
    let mut talk = Talk {
        db: &db,
        stream: room.stream(),
        session,
        received: Vec::new(),
        deadline: boot_ms() + 30_000,
        cancel: &cancel,
    };
    let task = wire::task(session, None, "prompt").unwrap();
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
    "sizes": [fill(folder) for folder in ("/work", "/home", "/tmp")],
})
"#,
    );
    let seen = answer(&trial);
    assert_eq!(seen["stopped"], "Resource temporarily unavailable");
    let children = seen["children"].as_u64().unwrap();
    assert!((8..limits.tasks).contains(&children), "{children}");
    assert_eq!(seen["killed"], -9);
    let sizes: [u64; 3] = serde_json::from_value(seen["sizes"].clone()).unwrap();
    let allowed = [
        limits.project_bytes,
        limits.home_bytes,
        limits.scratch_bytes,
    ];
    for (size, allowed) in sizes.into_iter().zip(allowed) {
        assert!((allowed / 2..=allowed).contains(&size), "{sizes:?}");
    }
    assert_eq!(trial.report().end, End::Collected);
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

        let runner = Runner::open(&dir, &plan).unwrap();
        let receipts = runner.receipts().unwrap();
        assert_eq!(receipts.len(), round + 1);
        let trial = runner.trial(&receipts[round]).unwrap();
        let launched = count("launch") - launches;
        launches += launched;
        let end = [End::NotStarted, End::Interrupted][launched];
        assert_eq!(trial.report().end, end);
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

/// Nobody has to come back for a sandbox to end.
#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn a_sandbox_without_a_coordinator_ends_in_time() {
    let (plan, worker) = (
        locked(),
        worker(&format!("{WRITERS}\nsend(answer='done')\ntime.sleep(60)")),
    );
    let name = service(&"b".repeat(32));
    let room = Systemd.open(&Spec {
        name: &name,
        worker: &worker,
        start: plan.start(&plan.schedule()[0].arm_id).unwrap(),
        limits: &setup().limits,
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
    let stopped = room.stop().unwrap();
    assert!(
        files::read(&stopped.project, &Tree::default())
            .unwrap()
            .files()
            .len()
            > 10
    );
}
