//! Real, fixed synthetic jobs. The only program inside the sandbox is the
//! resource probe. A pipe carries a bounded response followed by diagnostics.
use super::*;
use crate::broker::boot_ms;
use crate::supervisor::Fixture;
use std::{
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_millis(40);
const MEMORY: u64 = 128 << 20;
const TASKS: u64 = 32;
const MAX_LOG: u64 = 512 << 20;
const WORKER: &str = include_str!("worker.py");

/// One independent test job. Never a worker verdict or a scoring input.
#[derive(Debug)]
pub struct Observation {
    pub usage: Usage,
    pub memory_peak: u64,
    pub process_peak: u64,
    pub oom_kills: u64,
    pub throttled_periods: u64,
}

struct Scope {
    client: Child,
    kill: Option<File>,
    stream: UnixStream,
}

pub(crate) fn verify_limits(group: &Path, memory: u64, tasks: u64, percent: u64) -> Result<()> {
    let read = |name: &str| fs::read_to_string(group.join(name)).map_err(|_| Error::Group);
    let equals = |name, expected: u64| read(name).is_ok_and(|s| s.trim() == expected.to_string());
    let quota = read("cpu.max")?;
    let mut fields = quota.split_whitespace();
    let mut number = || {
        fields
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or(Error::Group)
    };
    let (cpu, period) = (number()?, number()?);
    if !equals("memory.max", memory)
        || !equals("memory.swap.max", 0)
        || !equals("pids.max", tasks)
        || fields.next().is_some()
        || cpu == 0
        || u128::from(cpu) * 100 != u128::from(period) * u128::from(percent)
    {
        return Err(Error::Group);
    }
    Ok(())
}

fn event(group: &Path, file: &str, key: &str) -> Result<u64> {
    fs::read_to_string(group.join(file))?
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(' ')?;
            (name == key).then(|| value.parse().ok()).flatten()
        })
        .ok_or(Error::Unmeasured("event"))
}

impl Scope {
    fn command(name: &str, mode: &str, bytes: u64, runtime: &std::ffi::OsStr) -> Command {
        let mut command = Command::new("/usr/bin/systemd-run");
        command
            .env_clear()
            .env("XDG_RUNTIME_DIR", runtime)
            .current_dir("/")
            .args([
                "--user",
                "--scope",
                "--collect",
                "--quiet",
                "--slice=app.slice",
                "--unit",
                name,
                "-p",
                "MemoryMax=128M",
                "-p",
                "MemorySwapMax=0",
                // The memory probe loses a child and must still report the result.
                "-p",
                "OOMPolicy=continue",
                "-p",
                "TasksMax=32",
                "-p",
                "CPUQuota=100%",
                "-p",
                "RuntimeMaxSec=30s",
                "-p",
                "TimeoutStopSec=1",
                "/usr/bin/bwrap",
                "--die-with-parent",
                "--new-session",
                "--unshare-all",
                "--unshare-user",
                "--disable-userns",
                "--clearenv",
                "--setenv",
                "PATH",
                "/usr/bin",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib64",
                "/lib64",
                "--symlink",
                "usr/bin",
                "/bin",
                "--dev",
                "/dev",
                "--size",
                "4194304",
                "--tmpfs",
                "/tmp",
                "--remount-ro",
                "/dev",
                "--remount-ro",
                "/",
                "--chdir",
                "/tmp",
                "/usr/bin/python3",
                "-I",
                "-S",
                "-c",
                WORKER,
                mode,
                &bytes.to_string(),
            ]);
        command
    }

    fn launch(name: &str, input: File, mode: &str, bytes: u64) -> Result<Self> {
        let (stream, peer) = UnixStream::pair()?;
        stream.set_read_timeout(Some(TICK))?;
        stream.set_write_timeout(Some(TICK))?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or(Error::Group)?;
        let client = Self::command(name, mode, bytes, &runtime)
            .stdin(input)
            .stdout(Stdio::from(OwnedFd::from(peer)))
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self {
            client,
            kill: None,
            stream,
        })
    }

    // Refuse a different slice or a silently ignored quota. Pin the kill
    // descriptor while the child is still blocked at the handshake.
    fn verify(&mut self, group: &Path) -> Result<()> {
        let membership = fs::read_to_string(format!("/proc/{}/cgroup", self.client.id()))?;
        if membership.trim_end().strip_prefix("0::")
            != group
                .to_str()
                .and_then(|p| p.strip_prefix("/sys/fs/cgroup"))
        {
            return Err(Error::Group);
        }
        verify_limits(group, MEMORY, TASKS, 100)?;
        self.kill = Some(
            OpenOptions::new()
                .write(true)
                .open(group.join("cgroup.kill"))?,
        );
        Ok(())
    }

    fn receive(
        &mut self,
        mut buf: &mut [u8],
        check: &mut impl FnMut() -> Result<Capture>,
    ) -> Result<()> {
        while !buf.is_empty() {
            if check()? == Capture::Cancel {
                return Err(Error::Interrupted);
            }
            match self.stream.read(buf) {
                Ok(0) => return Err(Error::Interrupted),
                Ok(n) => buf = &mut buf[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(_) => return Err(Error::Interrupted),
            }
        }
        Ok(())
    }

    fn wait(&mut self) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if let Some(status) = self.client.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(Error::Interrupted)
                };
            }
            sleep(TICK);
        }
        Err(Error::Running)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(file) = &mut self.kill {
            let _ = file.write_all(b"1");
        }
        let _ = self.client.kill();
        let _ = self.client.wait();
    }
}

// A group can disappear between reading its population and its counters.
// Only a new measurement can tell whether the pool is ready.
pub(crate) fn retry_reading(error: Error) -> bool {
    matches!(
        error,
        Error::Busy | Error::Unmeasured("populated" | "memory.stat" | "pids.current")
    )
}

// A peer may be between writing its private mounts and recording the bytes.
// Give it the same brief retry window as publication and teardown. Every
// retry measures again, before any handoff. Emergencies stop immediately.
pub(crate) fn fresh<T>(mut operation: impl FnMut() -> Result<T>) -> Result<T> {
    // The first sample can itself expire waiting for a writer. Start the
    // retry window when the first failure arrives so we always sample again.
    let mut until = None;
    loop {
        let error = match operation() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let copying = matches!(
            error,
            Error::Short(Pool::RamBytes, _) | Error::Paused(Pool::RamBytes, _)
        );
        let now = boot_ms();
        if !(retry_reading(error) || copying) || now >= *until.get_or_insert(now + 1000) {
            return Err(error);
        }
        sleep(TICK);
    }
}

impl Controller {
    // Never hand off a new task in an emergency. Running controllers
    // shed the most recent job first and sample again before the next.
    pub(crate) fn monitor(&self, attempt: Id, pending: bool) -> Result<Capture> {
        fresh(|| self.observe(attempt, pending))
    }

    pub(crate) fn observe(&self, attempt: Id, pending: bool) -> Result<Capture> {
        let mut db = self.db()?;
        let mut recovered = false;
        loop {
            let reading = self.measure(&db)?;
            let tx = self.begin(&mut db)?;
            let (deadline, _, _) = self.owned(&tx, attempt)?;
            let now = self.clock.now();
            self.valid(attempt, deadline, now)?;
            let check = if pending {
                Check::Pressure
            } else {
                Check::Running
            };
            let levels = reading.assess(&tx, now, check)?.0;
            let emergency = levels
                .iter()
                .any(|(_, level)| *level == Pressure::Emergency);
            let stop = emergency
                && (pending || (recovered && self.ordered(&tx)?.first() == Some(&attempt)));
            self.checked_commit(tx, "pressure", None, Some(&reading))?;
            self.valid(attempt, deadline, self.clock.now())?;
            if stop {
                return Err(Error::Interrupted);
            }
            if emergency && !recovered {
                // Recovery may release the newest job. Measure again and
                // choose the next one in the same transaction as the check.
                self.recover(&mut db)?;
                recovered = true;
                continue;
            }
            return Ok(
                if levels.iter().any(|(_, level)| *level != Pressure::Normal) {
                    Capture::Suppress
                } else {
                    Capture::Keep
                },
            );
        }
    }

    pub(crate) fn return_job(&self, attempt: Id) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match self.release(attempt) {
                Err(Error::Running | Error::Busy) if Instant::now() < until => sleep(TICK),
                result => return result,
            }
        }
    }

    pub(crate) fn reserve_job(&self, claim: &Claim) -> Result<Levels> {
        match fresh(|| self.reserve(claim)) {
            Err(Error::Interrupted) => {
                self.release(claim.attempt)?;
                Err(Error::Interrupted)
            }
            result => result,
        }
    }

    pub(crate) fn prepare_job(&self, attempt: Id, job: &str) -> Result<Levels> {
        fresh(|| self.prepare(attempt, job))
    }

    /// Run in separate controllers to exercise concurrent jobs. An attempt
    /// can be used once, including after a lost connection to its worker.
    pub fn run_fixture(
        &self,
        attempt: Id,
        fixture: Fixture,
        bytes: u64,
        cancel: &AtomicBool,
    ) -> Result<Observation> {
        self.probe(attempt, fixture, bytes, cancel, "worker")
    }

    fn probe(
        &self,
        attempt: Id,
        fixture: Fixture,
        bytes: u64,
        cancel: &AtomicBool,
        mode: &str,
    ) -> Result<Observation> {
        if bytes > MAX_LOG || !self.parent.ends_with("/app.slice") {
            return Err(Error::Invalid);
        }
        let deadline = boot_ms().checked_add(30000).ok_or(Error::Expired)?;
        let claim = Claim {
            attempt,
            limits: Limits {
                cpu_millis: 1000,
                ram_bytes: MEMORY,
                processes: TASKS,
                scratch_bytes: 1 << 20,
                files: 4,
            },
            scratch: Some(self.dir.clone()),
            deadline_boot_ms: deadline,
        };
        let levels = self.reserve_job(&claim)?;
        let execute = || {
            let snapshot = fixture.snapshot();
            let data = [snapshot.source(), snapshot.dependency()].concat();
            let input = fresh(|| self.stage_input(attempt, &data))?;
            let name = format!("mfb-probe-{}.scope", Id::of(&random()?).hex());
            let job = format!("{}/{}", self.parent, name);
            let path = self.computer.groups()?.join(&job[1..]);
            let prepared = self.prepare_job(attempt, &job)?;
            point("spawn", false);
            let mut room = Scope::launch(&name, input, mode, bytes)?;
            point("spawn", true);
            let mut last = 0;
            let suppress = std::cell::Cell::new(
                levels
                    .iter()
                    .chain(&prepared)
                    .any(|(_, l)| *l != Pressure::Normal),
            );
            let pending = std::cell::Cell::new(true);
            let mut check = || {
                let now = boot_ms();
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Capture::Cancel);
                }
                self.valid(attempt, deadline, now)?;
                if pending.get() || now - last >= 100 {
                    if self.monitor(attempt, pending.get())? == Capture::Suppress {
                        suppress.set(true);
                    }
                    last = boot_ms();
                }
                self.valid(attempt, deadline, boot_ms())?;
                Ok(if cancel.load(Ordering::Relaxed) {
                    Capture::Cancel
                } else if suppress.get() {
                    Capture::Suppress
                } else {
                    Capture::Keep
                })
            };
            let mut ready = [0];
            room.receive(&mut ready, &mut check)?;
            if ready != *b"R" {
                return Err(Error::Group);
            }
            room.verify(&path)?;
            let peak = |key: &str| File::open(path.join(key));
            let mut memory = peak("memory.peak")?;
            let mut processes = peak("pids.peak")?;
            let started = fresh(|| self.start(attempt))?;
            suppress.set(suppress.get() || started.iter().any(|(_, l)| *l != Pressure::Normal));
            if check()? == Capture::Cancel {
                return Err(Error::Interrupted);
            }
            point("handoff", false);
            room.stream.write_all(b"G")?;
            pending.set(false);
            point("handoff", true);
            let mut digest = [0; 32];
            room.receive(&mut digest, &mut check)?;
            if Id(digest) != Id::of(&data) {
                return Err(Error::Interrupted);
            }
            let mut output = Output::drain(attempt, (&room.stream).take(bytes), bytes, &mut check)?;
            if output.bytes() != bytes {
                return Err(Error::Interrupted);
            }
            let counter = |file: &mut File| -> Result<u64> {
                let mut buf = String::new();
                file.take(64).read_to_string(&mut buf)?;
                buf.trim().parse().map_err(|_| Error::Unmeasured("peak"))
            };
            let peaks = (
                counter(&mut memory)?,
                counter(&mut processes)?,
                event(&path, "memory.events", "oom_kill")?,
                event(&path, "cpu.stat", "nr_throttled")?,
            );
            if check()? == Capture::Cancel {
                return Err(Error::Interrupted);
            }
            room.stream.write_all(b"A")?;
            Output::drain(attempt, &room.stream, 0, &mut check)?;
            point("stop", false);
            room.wait()?;
            // The scope can still be draining after the client exits.
            let until = Instant::now() + Duration::from_secs(3);
            while self.computer.populated(&job) != Ok(false) {
                if Instant::now() >= until {
                    return Err(Error::Running);
                }
                sleep(TICK);
            }
            point("stop", true);
            if check()? == Capture::Cancel {
                return Err(Error::Interrupted);
            }
            if suppress.get() {
                output.suppressed = true;
                output.excerpt.clear();
            }
            drop(room);
            self.retain(output)?;
            Ok(peaks)
        };
        let outcome = execute();
        // Drop the room and any launch handle before testing for quiescence.
        self.return_job(attempt)?;
        let (memory_peak, process_peak, oom_kills, throttled_periods) = outcome?;
        Ok(Observation {
            usage: self.usage(attempt)?.ok_or(Error::Storage)?,
            memory_peak,
            process_peak,
            oom_kills,
            throttled_periods,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::broker::tests::Scratch;
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn probe_survives_its_child_running_out_of_memory() {
        let command = Scope::command("test", "memory", 512, "/run".as_ref());
        let scope: Vec<_> = command
            .get_args()
            .take_while(|s| *s != "/usr/bin/bwrap")
            .collect();
        assert!(scope.windows(2).any(|p| p == ["-p", "OOMPolicy=continue"]));
    }

    #[test]
    fn require_all_cgroup_limits() {
        let dir = Scratch::new();
        for (file, value) in [
            ("memory.max", "128"),
            ("memory.swap.max", "0"),
            ("pids.max", "32"),
            ("cpu.max", "50000 100000"),
        ] {
            fs::write(dir.0.join(file), value).unwrap();
        }
        assert_eq!(verify_limits(&dir.0, 128, 32, 50), Ok(()));
        for (memory, tasks, cpu) in [(129, 32, 50), (128, 33, 50), (128, 32, 100)] {
            assert_eq!(verify_limits(&dir.0, memory, tasks, cpu), Err(Error::Group));
        }
        for invalid in ["max 1", "0 0", "50 100 1", "50"] {
            fs::write(dir.0.join("cpu.max"), invalid).unwrap();
            assert_eq!(verify_limits(&dir.0, 128, 32, 50), Err(Error::Group));
        }
        fs::write(dir.0.join("cpu.max"), "50 100").unwrap();
        fs::write(dir.0.join("memory.swap.max"), "1").unwrap();
        assert_eq!(verify_limits(&dir.0, 128, 32, 50), Err(Error::Group));
    }

    pub(crate) fn pool() -> Scratch {
        let dir = Scratch(PathBuf::from(format!(
            "/var/tmp/mfb-probe-{}",
            Id::of(&random().unwrap()).hex()
        )));
        fs::DirBuilder::new().mode(0o700).create(&dir.0).unwrap();
        let shown = Command::new("/usr/bin/systemctl")
            .args(["--user", "show", "-p", "ControlGroup", "--value"])
            .output()
            .unwrap();
        assert!(shown.status.success());
        let parent = format!(
            "{}/app.slice",
            std::str::from_utf8(&shown.stdout).unwrap().trim()
        );
        let ceilings = Limits {
            cpu_millis: 4000,
            ram_bytes: 512 << 20,
            processes: 128,
            scratch_bytes: 512 << 20,
            files: 128,
        };
        let emergency = Limits {
            cpu_millis: 100,
            ram_bytes: 256 << 20,
            processes: 64,
            scratch_bytes: 64 << 20,
            files: 512,
        };
        create(
            &dir.0,
            &Policy {
                parent,
                ceilings,
                emergency,
                growth: Limits {
                    scratch_bytes: 32 << 20,
                    files: 128,
                    ..Limits::default()
                },
            },
        )
        .unwrap();
        dir
    }

    #[test]
    #[ignore = "requires a Linux lab with a user session, cgroup v2 and Bubblewrap"]
    fn concurrent_scopes() {
        let dir = pool();
        let gate = std::sync::Barrier::new(4);
        let began = Instant::now();
        let total = if cfg!(debug_assertions) {
            2 << 20
        } else {
            MAX_LOG
        };
        std::thread::scope(|s| {
            for i in 0..4 {
                let (gate, dir) = (&gate, &dir.0);
                s.spawn(move || {
                    let a = Controller::open(dir).unwrap();
                    gate.wait();
                    let id = Id::of(&[i]);
                    let result =
                        a.run_fixture(id, Fixture::Ordinary, total, &AtomicBool::new(false));
                    if let Ok(r) = &result {
                        eprintln!(
                            "job {i}: peak {} bytes, {} tasks",
                            r.memory_peak, r.process_peak
                        );
                    }
                    let usage = result.unwrap().usage;
                    assert_eq!(usage.streamed, Some(total));
                    assert_eq!(usage.reclaimed, Some(usage.staged));
                    assert!(usage.digest.is_some());
                    assert_eq!(usage.discarded, None);
                    // A peer can release its claim during the last reading.
                    assert_eq!(usage.retained, if usage.suppressed { 0 } else { 4096 });
                });
            }
        });
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let peak: u64 = status
            .lines()
            .find(|l| l.starts_with("VmHWM:"))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        eprintln!(
            "{} bytes in {:?}, controller peak {peak} KiB",
            4 * total,
            began.elapsed()
        );
        assert!(peak < 100 * 1024);
        assert!(
            Controller::open(&dir.0)
                .unwrap()
                .order()
                .unwrap()
                .is_empty()
        );
    }
    pub(crate) fn active(a: &Controller, id: Id) -> Option<String> {
        a.db()
            .unwrap()
            .query_row(
                "SELECT job FROM active JOIN ready USING(attempt) WHERE attempt=?",
                [id.0],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
    }

    fn live(a: &Controller, id: Id) -> String {
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            if let Some(job) = active(a, id)
                && a.computer.populated(&job) == Ok(true)
            {
                return job;
            }
            sleep(TICK);
        }
        panic!("no active worker")
    }

    #[test]
    #[ignore = "requires a Linux lab with a user session, cgroup v2 and Bubblewrap"]
    fn quotas_and_tree_shutdown() {
        let dir = pool();
        let a = Controller::open(&dir.0).unwrap();
        let cancel = AtomicBool::new(false);
        for mode in [
            "storage",
            "files",
            "processes",
            "memory",
            "cpu",
            "wait",
            "verify",
        ] {
            let id = Id::of(mode.as_bytes());
            let result = std::thread::scope(|scope| {
                if matches!(mode, "wait" | "verify") {
                    scope.spawn(|| {
                        let observer = Controller::open(&dir.0).unwrap();
                        let job = live(&observer, id);
                        sleep(Duration::from_millis(100));
                        if mode == "wait" {
                            cancel.store(true, Ordering::Relaxed);
                        } else {
                            let path = observer.computer.groups().unwrap().join(&job[1..]);
                            fs::write(path.join("cgroup.kill"), b"1").unwrap();
                        }
                    });
                }
                a.probe(id, Fixture::Changed, 512, &cancel, mode)
            });
            cancel.store(false, Ordering::Relaxed);
            eprintln!("{mode}: {result:?}");
            if matches!(mode, "wait" | "verify") {
                assert_eq!(result.unwrap_err(), Error::Interrupted);
                assert_eq!(a.usage(id).unwrap().unwrap().streamed, None);
            } else {
                let report = result.unwrap();
                assert_eq!(report.oom_kills, u64::from(mode == "memory"));
                if mode == "cpu" {
                    assert!(report.throttled_periods > 0);
                }
                if mode == "processes" {
                    assert_eq!(report.process_peak, TASKS);
                }
            }
            assert!(a.order().unwrap().is_empty());
        }
    }

    #[test]
    #[ignore = "child of real_crashes"]
    fn crash_child() {
        let Some(dir) = std::env::var_os("ADMISSION_DIR") else {
            return;
        };
        let a = Controller::open(Path::new(&dir)).unwrap();
        let id = Id::of(std::env::var("ADMISSION_KILL").unwrap().as_bytes());
        a.run_fixture(id, Fixture::Ordinary, 65536, &AtomicBool::new(false))
            .unwrap();
        panic!("missed crash boundary");
    }

    #[test]
    #[ignore = "requires a Linux lab with a user session, cgroup v2 and Bubblewrap"]
    fn real_crashes() {
        use std::os::unix::process::ExitStatusExt;
        let dir = pool();
        let cancel = AtomicBool::new(false);
        let peer = Id::of(b"live peer");
        let observer = Controller::open(&dir.0).unwrap();
        std::thread::scope(|scope| {
            let running = scope.spawn(|| {
                let a = Controller::open(&dir.0).unwrap();
                a.probe(peer, Fixture::Ordinary, 0, &cancel, "wait")
            });
            let job = live(&observer, peer);
            for step in [
                "reserve",
                "allocate",
                "register",
                "publish",
                "published",
                "prepare",
                "spawn",
                "start",
                "handoff",
                "stop",
                "retain",
                "removing",
                "unlink",
                "reclaimed",
                "release",
            ] {
                for after in [false, true] {
                    let kill = format!("{step}-{after}");
                    let id = Id::of(kill.as_bytes());
                    let status = Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "admission::worker::tests::crash_child",
                            "--ignored",
                            "--nocapture",
                        ])
                        .env("ADMISSION_DIR", &dir.0)
                        .env("ADMISSION_KILL", &kill)
                        .stdout(Stdio::null())
                        .status()
                        .unwrap();
                    assert_eq!(status.signal(), Some(9), "{kill}");
                    let until = Instant::now() + Duration::from_secs(5);
                    let first = loop {
                        let opened = Controller::open(&dir.0);
                        match opened {
                            Ok(a) if a.order().unwrap() == [peer] => break a,
                            Ok(_) | Err(Error::Busy) if Instant::now() < until => sleep(TICK),
                            _ => panic!("did not reconcile {kill}"),
                        }
                    };
                    let usage = first.usage(id).unwrap();
                    let db = first.db().unwrap();
                    let count = |table: &str| {
                        db.query_row(
                            &format!("SELECT count(*) FROM {table} WHERE attempt=?"),
                            [id.0],
                            |r| r.get::<_, u64>(0),
                        )
                        .unwrap()
                    };
                    assert_eq!(count("lease"), count("release"));
                    assert_eq!(count("lease"), u64::from(step != "reserve" || after));
                    let recorded = matches!(step, "removing" | "unlink" | "reclaimed" | "release")
                        || (step == "retain" && after);
                    assert_eq!(
                        usage.as_ref().and_then(|u| u.streamed),
                        recorded.then_some(65536)
                    );
                    if let Some(path) = db
                        .query_row("SELECT job FROM start WHERE attempt=?", [id.0], |r| {
                            r.get::<_, String>(0)
                        })
                        .optional()
                        .unwrap()
                    {
                        assert!(!observer.computer.populated(&path).unwrap());
                    }
                    assert!(!dir.0.join(staging::name(id)).exists());
                    drop(first);
                    let second = Controller::open(&dir.0).unwrap();
                    assert_eq!(second.usage(id).unwrap(), usage);
                    assert!(observer.computer.populated(&job).unwrap());
                    assert_eq!(second.order().unwrap(), [peer]);
                    eprintln!("reconciled {kill}");
                }
            }
            cancel.store(true, Ordering::Relaxed);
            assert_eq!(running.join().unwrap().unwrap_err(), Error::Interrupted);
        });
        assert!(observer.order().unwrap().is_empty());
    }
}
