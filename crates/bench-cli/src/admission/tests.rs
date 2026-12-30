use super::Output;
use super::*;
use crate::broker::tests::Scratch;
use Error::{
    Busy, Duplicate, Emergency, Expired, Group, Invalid, Lost, Ownership, Paused, Running, Short,
    Unmeasured, Version, Volume,
};
use Pool::*;
use std::{cell::Cell, os::unix::fs::DirBuilderExt};

mod initial_files;
mod monitor;

const PARENT: &str = "/user/jobs";
const JOB: &str = "/user/jobs/one";
const GROUPS: &str = "sys/fs/cgroup";
const BOOT: &str = "proc/sys/kernel/random/boot_id";
const MACHINE: &str = "etc/machine-id";

fn write(root: &Path, key: &str, value: &str) {
    let path = root.join(key);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Another process may read this file now, so it never sees it half written.
    let new = root.join(format!("{key}.{}", std::process::id()));
    fs::write(&new, value).unwrap();
    fs::rename(new, path).unwrap();
}
pub(crate) fn group(root: &Path, key: &str, value: &str) {
    write(root, &format!("{GROUPS}{PARENT}/{key}"), value);
}

pub(crate) fn miss_one_counter(owner: &Controller) {
    group(&owner.dir, "pids.current", "");
    HOOK.set(Some(|owner| group(&owner.dir, "pids.current", "0")));
}

fn fake(dir: &Path) -> Computer {
    Computer {
        root: dir.into(),
        disk: Some((1000, 1000)),
    }
}
fn files() -> Scratch {
    let dir = Scratch::new();
    for (key, value) in [
        (BOOT, "00000000-0000-0000-0000-000000000001\n"),
        (MACHINE, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n"),
        ("proc/meminfo", "MemTotal: 4 kB\nMemAvailable: 2 kB\n"),
        ("proc/sys/kernel/pid_max", "2100"),
        ("proc/sys/kernel/threads-max", "2000"),
        ("proc/loadavg", "0.0 0.1 1.2 2/20 50"),
        ("sys/devices/system/cpu/online", "0-2,4"),
        ("sys/fs/cgroup/cgroup.controllers", "cpu memory pids cpuset"),
        ("sys/fs/cgroup/user/cgroup.controllers", ""),
    ] {
        write(&dir.0, key, value)
    }
    for (key, value) in [
        ("cgroup.controllers", "cpu memory pids cpuset"),
        ("cpu.max", "max 1000"),
        ("cpuset.cpus.effective", "0-1,4"),
        ("memory.max", "max"),
        ("memory.high", "max"),
        ("memory.current", "0"),
        ("memory.stat", "inactive_file 0"),
        ("pids.max", "max"),
        ("pids.current", "0"),
        ("one/cgroup.events", "populated 0"),
        ("one/memory.stat", "active_anon 0\ninactive_anon 0"),
        ("one/pids.current", "0"),
    ] {
        group(&dir.0, key, value)
    }
    dir
}
pub(crate) fn pending_handoff() -> (Scratch, Controller, Id) {
    let dir = setup();
    let a = open(&dir.0);
    let job = memory_job(&dir.0, 1);
    a.reserve(&job).unwrap();
    waiting(&a, job.attempt);
    a.start(job.attempt).unwrap();
    group(&dir.0, "memory.max", "115");
    group(&dir.0, "memory.current", "85");
    (dir, a, job.attempt)
}

fn waiting(a: &Controller, id: Id) {
    a.prepare(id, JOB).unwrap();
    group(&a.dir, "one/cgroup.events", "populated 1");
}

// Publish the peer's file credit just after the first refusal at each
// launch step. A retry must take a new measurement to see it.
thread_local! {
    static WRITING: Cell<Option<(Controller, u8)>> = const { Cell::new(None) };
}

pub(crate) fn waiting_trial() -> (Scratch, Controller, Id) {
    let dir = files();
    let mut p = policy();
    p.ceilings = all(160);
    p.ceilings.cpu_millis = 2000;
    p.ceilings.scratch_bytes = 256 << 20;
    initialize(&dir.0, &p, &fake(&dir.0)).unwrap();
    group(&dir.0, "memory.max", "175"); // claims of 100 + 3 × 20 and a margin of 15
    let controller = || {
        let mut machine = fake(&dir.0);
        machine.disk = Some((512 << 20, 1000));
        Controller::on(&dir.0, machine).unwrap()
    };
    let owner = controller();
    let peer = controller();
    for n in 2..=4 {
        let mut c = memory_job(&dir.0, n);
        c.limits.ram_bytes = 20;
        c.deadline_boot_ms = crate::broker::boot_ms() + 60_000;
        peer.reserve(&c).unwrap();
        peer.prepare(c.attempt, &format!("{PARENT}/peer-{n}"))
            .unwrap();
        populate(&dir.0, &format!("peer-{n}"));
    }
    let pool = instance(&owner.db().unwrap()).unwrap();
    group(&dir.0, "memory.current", "10");
    WRITING.set(Some((peer, 2)));
    (dir, owner, pool)
}

pub(crate) fn populate(dir: &Path, name: &str) {
    group(dir, &format!("{name}/cgroup.events"), "populated 1");
    group(
        dir,
        &format!("{name}/memory.stat"),
        "active_anon 0\ninactive_anon 0",
    );
    group(dir, &format!("{name}/pids.current"), "1");
}

fn all(n: u64) -> Limits {
    Limits {
        cpu_millis: n,
        ram_bytes: n,
        processes: n,
        scratch_bytes: n,
        files: n,
    }
}
fn policy() -> Policy {
    Policy {
        parent: PARENT.into(),
        ceilings: all(100),
        emergency: all(10),
        growth: all(5),
    }
}
fn setup() -> Scratch {
    let dir = files();
    initialize(&dir.0, &policy(), &fake(&dir.0)).unwrap();
    dir
}
fn open(dir: &Path) -> Controller {
    let owner = Controller::on(dir, fake(dir)).unwrap();
    owner.clock.override_ms.set(Some(10));
    owner
}
fn claim(dir: &Path, n: u8, amount: u64) -> Claim {
    Claim {
        attempt: Id::of(&[n]),
        limits: all(amount),
        deadline_boot_ms: 100,
        scratch: Some(dir.into()),
    }
}
fn memory_job(dir: &Path, n: u8) -> Claim {
    let mut c = claim(dir, n, 1);
    c.limits.files = 0;
    c.limits.scratch_bytes = 0;
    c.scratch = None;
    c
}

#[test]
fn each_ceiling_and_live_limit_reports_the_first_exact_deficit() {
    for (pool, _) in all(1).fields() {
        let dir = setup();
        let mut a = open(&dir.0);
        let b = open(&dir.0);
        let mut c = claim(&dir.0, 1, 1);
        let amount = match pool {
            CpuMillis => &mut c.limits.cpu_millis,
            RamBytes => &mut c.limits.ram_bytes,
            Processes => &mut c.limits.processes,
            ScratchBytes => &mut c.limits.scratch_bytes,
            Files => &mut c.limits.files,
            _ => unreachable!(),
        };
        *amount = 70;
        let first = claim(&dir.0, 2, 37);
        b.reserve(&first).unwrap();
        assert_eq!(a.reserve(&c), Err(Short(pool, 7)));
        b.release(first.attempt).unwrap();
        match pool {
            CpuMillis => group(&dir.0, "cpu.max", "73 1000"),
            RamBytes => group(&dir.0, "memory.high", "73"),
            Processes => group(&dir.0, "pids.max", "73"),
            ScratchBytes => a.computer.disk = Some((73, 1000)),
            Files => a.computer.disk = Some((1000, 73)),
            _ => unreachable!(),
        }
        assert_eq!(a.reserve(&c), Err(Short(pool, 12)));
        assert!(b.order().unwrap().is_empty());
        let mut small = claim(&dir.0, 3, 10);
        small.scratch = Some(dir.0.join("proc"));
        b.reserve(&small).unwrap();
        assert_eq!(a.reserve(&c), Err(Short(pool, 22)));
    }
}

#[test]
fn invalid_vectors_and_large_numbers() {
    let dir = files();
    let mut p = policy();
    for parent in ["/", "/a/", "/a//b", "/a/../b", "a", "/./a"] {
        p.parent = parent.into();
        assert_eq!(initialize(&dir.0, &p, &fake(&dir.0)), Err(Invalid));
    }
    p = policy();
    for (c, e, g) in [
        (0, 1, 0),
        (1, 0, 0),
        (i64::MAX as u64, 1, 0),
        (1, 1, u64::MAX),
    ] {
        p.ceilings = all(c);
        p.emergency = all(e);
        p.growth = all(g);
        assert_eq!(initialize(&dir.0, &p, &fake(&dir.0)), Err(Invalid));
    }
    p = policy();
    p.growth = all(0);
    initialize(&dir.0, &p, &fake(&dir.0)).unwrap();
    let a = open(&dir.0);
    let mut c = claim(&dir.0, 1, 1);
    for l in [
        Limits {
            cpu_millis: 0,
            ..all(1)
        },
        Limits {
            ram_bytes: 0,
            ..all(1)
        },
        Limits {
            processes: 0,
            ..all(1)
        },
        Limits {
            scratch_bytes: 0,
            ..all(1)
        },
        Limits { files: 0, ..all(1) },
        all(u64::MAX),
    ] {
        c.limits = l;
        assert_eq!(a.reserve(&c), Err(Invalid));
    }
    c.limits = all(1);
    c.scratch = None;
    assert_eq!(a.reserve(&c), Err(Invalid));
    c.scratch = Some(dir.0.join(DATABASE));
    assert_eq!(a.reserve(&c), Err(Volume));
    c.scratch = Some("/proc".into());
    assert_eq!(a.reserve(&c), Err(Volume));
    a.reserve(&claim(&dir.0, 2, 100)).unwrap();
    let max = i64::MAX as u64;
    assert_eq!(
        a.reserve(&claim(&dir.0, 3, max)),
        Err(Short(CpuMillis, max))
    );
}

#[test]
fn a_job_without_a_pool_gets_what_all_groups_above_it_leave() {
    let dir = files();
    let machine = fake(&dir.0);
    let folder = File::open(&dir.0).unwrap();
    let uid = rustix::process::geteuid().as_raw();
    assert_eq!(machine.free(&folder), Err(Unmeasured("cgroup.controllers")));
    let mut group = "sys/fs/cgroup".to_owned();
    for (part, ram, expected) in [
        ("user.slice".into(), "max", 2048),
        (format!("user-{uid}.slice"), "900", 900),
        (format!("user@{uid}.service"), "max", 900),
        ("app.slice".into(), "300", 300),
    ] {
        group = format!("{group}/{part}");
        for (key, value) in [
            ("cgroup.controllers", "memory"),
            ("memory.max", ram),
            ("memory.high", "max"),
            ("memory.current", "0"),
            ("memory.stat", "inactive_file 0"),
        ] {
            write(&dir.0, &format!("{group}/{key}"), value);
        }
        if group.contains('@') {
            let free = machine.free(&folder).unwrap();
            assert_eq!((free.ram_bytes, free.scratch_bytes), (expected, 1000));
        }
    }
    // A group that cannot be looked at may have a lower limit.
    let group = dir.0.join(group);
    fs::rename(&group, group.with_extension("old")).unwrap();
    std::os::unix::fs::symlink(&group, &group).unwrap();
    assert_eq!(machine.free(&folder), Err(Unmeasured("app.slice")));
}

#[test]
fn ancestor_limits_and_bad_measurements() {
    let dir = setup();
    let a = open(&dir.0);
    let free = || a.computer.available(&a.folder, PARENT).map(|v| v.0);
    assert_eq!(
        free().unwrap(),
        Limits {
            cpu_millis: 3000,
            ram_bytes: 2048,
            processes: 1980,
            ..all(1000)
        }
    );
    write(&dir.0, "sys/devices/system/cpu/online", "2-3");
    assert_eq!(free().unwrap().cpu_millis, 2000);
    write(&dir.0, "proc/sys/kernel/pid_max", "1000");
    assert_eq!(free().unwrap().processes, 980);
    write(
        &dir.0,
        "sys/fs/cgroup/user/cgroup.controllers",
        "memory cpu pids",
    );
    assert_eq!(free(), Err(Unmeasured("memory.max")));
    for (key, value) in [
        ("memory.max", "600"),
        ("memory.high", "550"),
        ("memory.current", "200"),
        ("memory.stat", "inactive_file 60"),
        ("pids.max", "200"),
        ("pids.current", "50"),
        ("cpu.max", "1001 2000"),
    ] {
        write(&dir.0, &format!("{GROUPS}/user/{key}"), value);
    }
    assert_eq!(
        free().unwrap(),
        Limits {
            cpu_millis: 500,
            ram_bytes: 410,
            processes: 150,
            ..all(1000)
        }
    );
    group(&dir.0, "memory.max", "300");
    assert_eq!(free().unwrap().ram_bytes, 300);
    for (key, value, name) in [
        ("cpu.max", "100 0", "cpu.max"),
        ("memory.high", "-1", "memory.high"),
        ("cpuset.cpus.effective", "1-4,4", "cpuset.cpus.effective"),
        ("pids.current", "18446744073709551616", "pids.current"),
        (
            "memory.stat",
            "inactive_file 0\ninactive_file 1",
            "inactive_file",
        ),
    ] {
        let path = dir.0.join(format!("{GROUPS}{PARENT}/{key}"));
        let original = fs::read(&path).unwrap();
        fs::write(&path, value).unwrap();
        assert_eq!(a.reserve(&claim(&dir.0, 1, 1)), Err(Unmeasured(name)));
        fs::write(path, original).unwrap();
    }
    for (file, input, key) in [
        ("proc/loadavg", "0 0 0 2/1 5", "loadavg"),
        ("proc/loadavg", "0 0 0 0/0 5", "loadavg"),
        ("proc/meminfo", "MemAvailable: 2 MB", "MemAvailable:"),
    ] {
        let original = fs::read(dir.0.join(file)).unwrap();
        write(&dir.0, file, input);
        assert_eq!(free(), Err(Unmeasured(key)));
        fs::write(dir.0.join(file), original).unwrap();
    }
    write(&dir.0, "sys/fs/cgroup/cgroup.type", "domain");
    assert_eq!(
        Controller::on(&dir.0, fake(&dir.0)).err(),
        Some(Unmeasured("cgroup root"))
    );
    assert_eq!(free(), Err(Unmeasured("cgroup root")));
    fs::remove_file(dir.0.join("sys/fs/cgroup/cgroup.type")).unwrap();
    write(
        &dir.0,
        "proc/meminfo",
        "MemAvailable: 18446744073709551615 kB",
    );
    assert_eq!(free(), Err(Unmeasured("MemAvailable:")));
}

#[test]
fn pressure_has_memory_across_controllers() {
    use Pressure::{Normal, Pause, SuppressDiagnostics};
    let dir = setup();
    let mut a = open(&dir.0);
    let mut b = open(&dir.0);
    let c = claim(&dir.0, 1, 1);
    for (available, expected) in [
        (36, Normal),
        (35, SuppressDiagnostics),
        (25, Pause),
        (35, Pause),
        (36, SuppressDiagnostics),
        (45, SuppressDiagnostics),
        (46, Normal),
        (10, Pause),
        (9, Pressure::Emergency),
        (25, Pressure::Emergency),
        (26, Pause),
        (46, Normal),
    ] {
        a.computer.disk = Some((available, 1000));
        assert_eq!(a.pressure().unwrap()[3], (ScratchBytes, expected));
        std::mem::swap(&mut a, &mut b);
    }
    a.computer.disk = Some((25, 1000));
    assert_eq!(a.reserve(&c), Err(Paused(ScratchBytes, 11)));
    b.computer.disk = Some((35, 1000));
    assert_eq!(b.reserve(&c), Err(Paused(ScratchBytes, 1)));
    let no_disk = memory_job(&dir.0, 2);
    b.reserve(&no_disk).unwrap();
    waiting(&b, no_disk.attempt);
    b.computer.disk = Some((9, 1000));
    assert_eq!(
        b.reserve(&memory_job(&dir.0, 3)),
        Err(Emergency(ScratchBytes, 17))
    );
    assert_eq!(b.start(no_disk.attempt), Err(Emergency(ScratchBytes, 17)));
    b.computer.disk = Some((26, 1000));
    b.start(no_disk.attempt).unwrap();
    b.computer.disk = Some((36, 1000));
    assert_eq!(b.reserve(&c).unwrap()[3].1, SuppressDiagnostics);
}

#[test]
fn a_small_jobs_quota_can_pause_a_large_disk() {
    use Pressure::{Normal, Pause, SuppressDiagnostics};
    let dir = setup();
    let a = open(&dir.0);
    let b = open(&dir.0);
    let c = claim(&dir.0, 1, 10);
    let next = claim(&dir.0, 2, 1);
    a.reserve(&c).unwrap();
    assert_eq!(a.report_scratch(c.attempt, 0, 0), Err(Invalid));
    waiting(&a, c.attempt);
    assert_eq!(b.report_scratch(c.attempt, 0, 0), Err(Ownership));
    for (usage, level) in [
        (7, Normal),
        (8, SuppressDiagnostics),
        (9, Pause),
        (8, Pause),
        (7, SuppressDiagnostics),
        (6, Normal),
    ] {
        assert_eq!(
            a.report_scratch(c.attempt, usage, 0).unwrap(),
            [level, Normal]
        );
        assert_eq!(b.pressure().unwrap()[3].1, level);
        if level == Pause {
            assert_eq!(b.reserve(&next), Err(Paused(ScratchBytes, usage - 7)));
        }
    }
    a.report_scratch(c.attempt, 0, 10).unwrap();
    assert_eq!(b.reserve(&next), Err(Paused(Files, 3)));
    b.reserve(&memory_job(&dir.0, 3)).unwrap();
    a.start(c.attempt).unwrap();
    drop(a);
    let observer = open(&dir.0);
    assert_eq!(observer.reserve(&next), Err(Paused(Files, 3)));
    group(&dir.0, "one/cgroup.events", "populated 0");
    assert_eq!(observer.reserve(&next).unwrap()[4].1, Normal);
}

#[test]
fn only_the_owner_can_extend_or_return_a_live_claim() {
    let dir = setup();
    let a = open(&dir.0);
    let b = open(&dir.0);
    let mut c = claim(&dir.0, 1, 1);
    for time in [10, DAY + 11] {
        c.deadline_boot_ms = time;
        assert_eq!(a.reserve(&c), Err(Expired));
    }
    c.deadline_boot_ms = 100;
    let id = c.attempt;
    a.reserve(&c).unwrap();
    assert_eq!(b.renew(id, 200), Err(Ownership));
    assert_eq!(b.start(id), Err(Ownership));
    assert_eq!(b.release(id), Err(Ownership));
    assert_eq!(a.renew(id, DAY + 11), Err(Expired));
    assert_eq!(a.renew(id, 100), Err(Expired));
    a.renew(id, 200).unwrap();
    a.clock.override_ms.set(Some(100));
    a.renew(id, 300).unwrap();
    waiting(&a, id);
    a.clock.override_ms.set(Some(300));
    assert_eq!(a.start(id), Err(Expired));
    assert_eq!(a.renew(id, 400), Err(Expired));
    assert_eq!(b.reserve(&c), Err(Duplicate));
    assert_eq!(b.order().unwrap(), vec![id]);
    group(&dir.0, "one/cgroup.events", "populated 0");
    a.release(id).unwrap();
    assert_eq!(b.reserve(&c), Err(Duplicate));
    assert_eq!(a.start(id), Err(Ownership));
}

#[test]
fn start_rechecks_headroom_and_requires_disjoint_populated_groups() {
    let dir = setup();
    let mut a = open(&dir.0);
    let c = claim(&dir.0, 1, 5);
    a.reserve(&c).unwrap();
    for job in [PARENT, "/user/jobs2", "/user/jobs/../one", "/user/jobs/"] {
        assert_eq!(a.prepare(c.attempt, job), Err(Group));
    }
    assert_eq!(a.start(c.attempt), Err(Group));
    group(&dir.0, "one/cgroup.events", "populated 1");
    assert_eq!(a.prepare(c.attempt, JOB), Err(Group));
    group(&dir.0, "one/cgroup.events", "populated 0");
    a.prepare(c.attempt, JOB).unwrap();
    assert_eq!(a.prepare(c.attempt, JOB), Err(Duplicate));
    assert_eq!(a.start(c.attempt), Err(Group));
    group(&dir.0, "one/cgroup.events", "populated 1");
    a.computer.disk = Some((19, 1000));
    assert_eq!(a.start(c.attempt), Err(Short(ScratchBytes, 1)));
    a.computer.disk = Some((20, 1000));
    a.start(c.attempt).unwrap();
    assert_eq!(a.start(c.attempt), Err(Duplicate));
    a.computer.disk = Some((1000, 1000));
    let other = claim(&dir.0, 2, 5);
    a.reserve(&other).unwrap();
    group(&dir.0, "one/child/cgroup.events", "populated 0");
    for job in [JOB, "/user/jobs/one/child"] {
        assert_eq!(a.prepare(other.attempt, job), Err(Group));
    }
    assert_eq!(a.release(c.attempt), Err(Running));
    group(&dir.0, "one/cgroup.events", "populated 0\npopulated 1");
    assert_eq!(a.release(c.attempt), Err(Running));
    group(&dir.0, "one/cgroup.events", "populated 0");
    a.release(c.attempt).unwrap();
    assert_eq!(a.prepare(other.attempt, JOB), Err(Group));
    a.prepare(other.attempt, "/user/jobs/two/child").unwrap();
    group(&dir.0, "two/child/cgroup.events", "populated 1");
    group(
        &dir.0,
        "two/child/memory.stat",
        "active_anon 0\ninactive_anon 0",
    );
    group(&dir.0, "two/child/pids.current", "0");
    a.start(other.attempt).unwrap();
    group(&dir.0, "two/cgroup.events", "populated 0");
    let third = claim(&dir.0, 3, 5);
    a.reserve(&third).unwrap();
    assert_eq!(a.prepare(third.attempt, "/user/jobs/two"), Err(Group));
}

thread_local! {
    static DELAY: Cell<Option<(bool, i64)>> = const { Cell::new(None) };
    pub(crate) static HOOK: Cell<Option<fn(&Controller)>> = const { Cell::new(None) };
}
pub fn delay(owner: &Controller, after: bool) {
    if let Some((phase, now)) = DELAY.get()
        && phase == after
    {
        DELAY.take();
        owner.clock.override_ms.set(Some(now));
    }
}

#[test]
fn a_delayed_commit_cannot_authorize_work() {
    for after in [false, true] {
        let dir = setup();
        let a = open(&dir.0);
        let c = claim(&dir.0, 1, 10);
        DELAY.set(Some((after, 100)));
        let expected = if after { Error::Interrupted } else { Expired };
        assert_eq!(a.reserve(&c), Err(expected));
        assert_eq!(a.order().unwrap().len(), usize::from(after));
        let mut next = claim(&dir.0, 2, 10);
        next.deadline_boot_ms = 200;
        a.reserve(&next).unwrap();
        DELAY.set(Some((after, 200)));
        assert_eq!(a.renew(next.attempt, 300), Err(expected));
        assert_eq!(a.renew(next.attempt, 400), Err(expected));
        a.release(next.attempt).unwrap();
        next.attempt = Id::of(&[3]);
        next.deadline_boot_ms = 250;
        a.reserve(&next).unwrap();
        waiting(&a, next.attempt);
        DELAY.set(Some((after, 250)));
        assert_eq!(a.start(next.attempt), Err(expected));
        group(&dir.0, "one/cgroup.events", "populated 0");
        a.release(next.attempt).unwrap();
        let dir = setup();
        let a = open(&dir.0);
        next.scratch = Some(dir.0.clone());
        next.deadline_boot_ms = 10000;
        a.reserve(&next).unwrap();
        waiting(&a, next.attempt);
        DELAY.set(Some((after, 1201)));
        let error = if after { Error::Interrupted } else { Busy };
        assert_eq!(a.start(next.attempt), Err(error));
        if after {
            assert_eq!(a.start(next.attempt), Err(Duplicate));
        } else {
            a.start(next.attempt).unwrap();
        }
    }
}

#[test]
fn repeated_emergencies_invalidate_older_readings() {
    let dir = setup();
    let a = open(&dir.0);
    let mut b = open(&dir.0);
    b.computer.disk = Some((5, 1000));
    assert_eq!(b.pressure().unwrap()[3].1, Pressure::Emergency);
    let mut db = a.db().unwrap();
    let earlier = a.measure(&db).unwrap();
    assert_eq!(b.pressure().unwrap()[3].1, Pressure::Emergency);
    let tx = a.begin(&mut db).unwrap();
    assert_eq!(earlier.assess(&tx, 20, Check::Reserve(all(5))), Err(Busy));
}

pub fn during_measure(owner: &Controller) {
    if let Some(hook) = HOOK.take() {
        hook(owner)
    }
}
pub fn interrupt(step: &str, after: bool) {
    if after && let Some((peer, mut n)) = WRITING.take() {
        match (step, n) {
            ("pressure", _) => {
                peer.record_files(Id::of(&[n]), 10, 10).unwrap();
                n += 1;
            }
            // Begin another copy just before prepare, then again before
            // start. The last reading includes the launcher's own 40.
            ("published", 3) => group(&peer.dir, "memory.current", "20"),
            ("prepare", 4) => group(&peer.dir, "memory.current", "70"),
            _ => (),
        }
        if n <= 4 {
            WRITING.set(Some((peer, n)));
        }
    }
    // All four databases must be staged before anyone can publish.
    if step == "create"
        && !after
        && std::env::var("ADMISSION_TASK").is_ok_and(|s| s.starts_with("race"))
    {
        send("ready");
        receive();
    }
    if std::env::var_os("ADMISSION_DIR").is_some()
        && std::env::var("ADMISSION_KILL").is_ok_and(|v| v == format!("{step}-{after}"))
    {
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL)
            .unwrap();
    }
}

#[test]
fn measurement_is_unlocked_and_expires() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 1);
    HOOK.set(Some(|a| {
        let db = a.db().unwrap();
        db.execute_batch("BEGIN IMMEDIATE; UPDATE pressure SET revision=revision+1; COMMIT")
            .unwrap();
    }));
    assert_eq!(a.reserve(&c), Err(Busy));
    HOOK.set(Some(|a| a.clock.override_ms.set(Some(1011))));
    assert_eq!(a.pressure(), Err(Busy));
    let mut db = a.db().unwrap();
    let other = a.db().unwrap();
    other.busy_timeout(std::time::Duration::ZERO).unwrap();
    let _tx = a.begin(&mut db).unwrap();
    assert_eq!(
        other.execute_batch("BEGIN IMMEDIATE").map_err(Error::from),
        Err(Busy)
    );
}

fn usage(dir: &Path, active: u64, inactive: u64, pids: u64) {
    group(
        dir,
        "one/memory.stat",
        &format!("anon 99\nactive_anon {active}\ninactive_anon {inactive}"),
    );
    group(dir, "one/pids.current", &pids.to_string());
}

#[test]
fn running_usage_counts_once_and_only_up_to_the_claim() {
    let dir = setup();
    let a = open(&dir.0);
    let b = open(&dir.0);
    let c = claim(&dir.0, 1, 40);
    a.reserve(&c).unwrap();
    waiting(&a, c.attempt);
    a.start(c.attempt).unwrap();
    group(&dir.0, "memory.max", "115");
    group(&dir.0, "memory.current", "50");
    group(&dir.0, "pids.max", "115");
    group(&dir.0, "pids.current", "50");
    let next = claim(&dir.0, 2, 41);
    assert_eq!(b.reserve(&next), Err(Short(RamBytes, 31)));
    usage(&dir.0, 20, 10, 29);
    assert_eq!(b.reserve(&next), Err(Short(RamBytes, 1)));
    usage(&dir.0, 20, 11, 29);
    assert_eq!(b.reserve(&next), Err(Short(Processes, 2)));
    usage(&dir.0, 20, 11, 31);
    HOOK.set(Some(|a| usage(&a.dir, 2, 1, 0)));
    assert_eq!(b.reserve(&next), Err(Short(RamBytes, 28)));
    HOOK.set(Some(|a| usage(&a.dir, 25, 25, 50)));
    assert_eq!(b.reserve(&next), Err(Short(RamBytes, 28)));
    assert_eq!(b.reserve(&claim(&dir.0, 3, 51)), Err(Short(RamBytes, 1)));
    b.reserve(&next).unwrap();
    assert_eq!(b.reserve(&claim(&dir.0, 4, 20)), Err(Short(CpuMillis, 1)));
}

#[test]
fn waiting_usage_cannot_inflate_capacity_or_hide_an_emergency() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 90);
    let next = claim(&dir.0, 2, 10);
    group(&dir.0, "memory.max", "115");
    group(&dir.0, "pids.max", "115");
    a.reserve(&c).unwrap();
    waiting(&a, c.attempt);
    group(&dir.0, "memory.current", "90");
    group(&dir.0, "pids.current", "90");
    usage(&dir.0, 60, 30, 90);
    assert_eq!(a.start(c.attempt).unwrap()[1].1, Pressure::Normal);
    let b = open(&dir.0);
    b.reserve(&next).unwrap();
    b.release(next.attempt).unwrap();
    group(&dir.0, "memory.current", "106");
    assert_eq!(
        b.reserve(&claim(&dir.0, 3, 1)),
        Err(Emergency(RamBytes, 17))
    );
    group(&dir.0, "memory.current", "0");
    group(&dir.0, "pids.current", "0");
    group(&dir.0, "memory.max", "110");
    group(&dir.0, "pids.max", "110");
    assert_eq!(b.reserve(&claim(&dir.0, 3, 10)), Err(Short(RamBytes, 5)));
    group(&dir.0, "memory.max", "115");
    assert_eq!(b.reserve(&claim(&dir.0, 3, 10)), Err(Short(Processes, 5)));
    group(&dir.0, "one/pids.current", "bad");
    assert_eq!(b.pressure(), Err(Unmeasured("pids.current")));
    usage(&dir.0, u64::MAX, 1, 1);
    assert_eq!(b.pressure(), Err(Unmeasured("anon")));
}

#[test]
fn loss_fences_the_owner_and_orders_unusable_results_first() {
    let dir = setup();
    let a = open(&dir.0);
    let b = open(&dir.0);
    let one = claim(&dir.0, 1, 10);
    let mut two = claim(&dir.0, 2, 10);
    two.deadline_boot_ms = 20;
    let three = claim(&dir.0, 3, 10);
    let four = claim(&dir.0, 4, 10);
    a.reserve(&one).unwrap();
    waiting(&a, one.attempt);
    a.start(one.attempt).unwrap();
    for c in [&two, &three, &four] {
        b.reserve(c).unwrap();
    }
    b.clock.override_ms.set(Some(20));
    linux::flock(a._lock.folder(), linux::FlockOperation::Unlock).unwrap();
    assert_eq!(
        b.order().unwrap(),
        [two.attempt, one.attempt, four.attempt, three.attempt]
    );
    assert_eq!(a.reserve(&one), Err(Lost));
    assert_eq!(a.renew(one.attempt, 200), Err(Lost));
    assert_eq!(a.release(one.attempt), Err(Lost));
    assert_eq!(a.pressure(), Err(Lost));
    assert_eq!(a.order(), Err(Lost));
    group(&dir.0, "one/cgroup.events", "unknown");
    assert_eq!(b.order().unwrap().len(), 4);
    fs::remove_dir_all(dir.0.join(format!("{GROUPS}{JOB}"))).unwrap();
    b.reserve(&claim(&dir.0, 5, 70)).unwrap();
    assert_eq!(b.order().unwrap().len(), 4);
}

#[test]
fn a_reading_from_the_future_is_stale() {
    let dir = setup();
    let a = open(&dir.0);
    HOOK.set(Some(|a| a.clock.override_ms.set(Some(9))));
    assert_eq!(a.pressure(), Err(Busy));
}

fn abandoned(dir: &Path) -> (Id, PathBuf) {
    let a = open(dir);
    let c = claim(dir, 1, 100);
    a.reserve(&c).unwrap();
    (c.attempt, dir.join(format!("controller-{}", a.id)))
}

#[test]
fn recovery_skips_a_lock_with_an_extra_link() {
    let dir = setup();
    let (id, lock) = abandoned(&dir.0);
    fs::hard_link(lock, dir.0.join("other")).unwrap();
    assert_eq!(open(&dir.0).order().unwrap(), [id]);
}

#[test]
fn recovery_skips_a_lock_with_trailing_bytes() {
    let dir = setup();
    let (id, lock) = abandoned(&dir.0);
    OpenOptions::new()
        .write(true)
        .open(lock)
        .unwrap()
        .set_len(33)
        .unwrap();
    assert_eq!(open(&dir.0).order().unwrap(), [id]);
}

thread_local! {
    static MOVE_LOCK: Cell<bool> = const { Cell::new(false) };
    static BIND_JOB: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn after_lock(path: &Path) {
    if MOVE_LOCK.take() {
        fs::rename(path, path.with_file_name("moved")).unwrap();
    }
}

#[test]
fn recovery_skips_a_lock_moved_after_open() {
    let dir = setup();
    let b = open(&dir.0);
    let (id, _) = abandoned(&dir.0);
    MOVE_LOCK.set(true);
    assert_eq!(b.order().unwrap(), [id]);
    assert!(dir.0.join("moved").exists());
}

fn outside_job(a: &Controller) -> Id {
    let c = claim(&a.dir, 1, 100);
    a.reserve(&c).unwrap();
    a.db()
        .unwrap()
        .execute(
            "INSERT INTO start VALUES(?, '/user/jobs-other/one')",
            [c.attempt.0],
        )
        .unwrap();
    c.attempt
}

#[test]
fn recovery_requires_a_job_inside_the_pool() {
    let dir = setup();
    let id = outside_job(&open(&dir.0));
    assert_eq!(open(&dir.0).order().unwrap(), [id]);
}

#[test]
fn only_reboot_recovery_can_return_a_claim_from_another_boot() {
    let dir = setup();
    let b = open(&dir.0);
    let mut db = b.db().unwrap();
    // A stale row left over after the reboot pass must still get the
    // correct proof. An empty group on this boot says nothing about it.
    let owner = Id::of(b"former owner").hex();
    db.execute(
        "INSERT INTO lease(attempt,controller,boot,cpu,ram,processes,scratch,files)
         VALUES(zeroblob(32),?,?,1,1,1,0,0)",
        (&owner, Id::of(b"other boot").hex()),
    )
    .unwrap();
    db.execute("INSERT INTO term VALUES(zeroblob(32),100)", [])
        .unwrap();
    db.execute("INSERT INTO start VALUES(zeroblob(32),?)", [JOB])
        .unwrap();
    b.reconcile(&mut db, &owner).unwrap();
    assert!(b.order().unwrap().is_empty());
    let proof: String = db
        .query_row("SELECT proof FROM release", [], |r| r.get(0))
        .unwrap();
    assert_eq!(proof, "restarted");
}

#[test]
fn release_requires_a_job_inside_the_pool() {
    let dir = setup();
    let a = open(&dir.0);
    assert_eq!(a.release(outside_job(&a)), Err(Running));
}

pub(super) fn after_proof(a: &Controller, id: Id) {
    if BIND_JOB.take() {
        waiting(a, id);
    }
}

#[test]
fn release_rechecks_the_job_before_committing() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 100);
    a.reserve(&c).unwrap();
    BIND_JOB.set(true);
    assert_eq!(a.release(c.attempt), Err(Running));
    assert_eq!(a.order().unwrap(), [c.attempt]);
}

#[test]
fn a_controller_cannot_switch_parent_groups() {
    let dir = setup();
    let a = open(&dir.0);
    let other = files();
    let mut p = policy();
    p.parent = "/user/other".into();
    initialize(&other.0, &p, &fake(&other.0)).unwrap();
    // Restoring another pool in place keeps the original inode.
    fs::copy(other.0.join(DATABASE), dir.0.join(DATABASE)).unwrap();
    assert_eq!(a.order(), Err(Lost));
}

#[test]
fn opening_a_pool_requires_a_deadline_for_every_active_claim() {
    let dir = setup();
    let a = open(&dir.0);
    a.db()
        .unwrap()
        .execute(
            "INSERT INTO lease(attempt,controller,boot,cpu,ram,processes,scratch,files)
         VALUES(zeroblob(32),?,?,1,1,1,0,0)",
            (&a.id, &a.boot),
        )
        .unwrap();
    assert_eq!(
        Controller::on(&dir.0, fake(&dir.0)).err(),
        Some(Error::Storage)
    );
}

#[test]
fn missing_lock_is_no_proof_and_only_a_local_reboot_ends_every_job() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 100);
    a.reserve(&c).unwrap();
    waiting(&a, c.attempt);
    a.start(c.attempt).unwrap();
    let name = dir.0.join(format!("controller-{}", a.id));
    fs::remove_file(&name).unwrap();
    drop(a);
    let b = open(&dir.0);
    assert_eq!(b.order().unwrap(), [c.attempt]);
    group(&dir.0, "one/cgroup.events", "populated 0");
    fs::write(name, [0; 32]).unwrap();
    assert_eq!(b.order().unwrap(), [c.attempt]);
    write(&dir.0, BOOT, "00000000-0000-0000-0000-000000000002");
    write(&dir.0, MACHINE, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    assert_eq!(
        Controller::on(&dir.0, fake(&dir.0)).err(),
        Some(Error::Computer)
    );
    write(&dir.0, MACHINE, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    assert_eq!(b.order(), Err(Unmeasured("machine-id")));
    write(&dir.0, MACHINE, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(b.order(), Err(Lost));
    assert!(open(&dir.0).order().unwrap().is_empty());
}

#[test]
fn journal_rules_and_version_are_checked() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 1);
    a.reserve(&c).unwrap();
    let db = a.db().unwrap();
    assert!(
        db.execute("INSERT INTO release SELECT attempt,'ended' FROM lease", [])
            .is_err()
    );
    a.release(c.attempt).unwrap();
    for sql in [
        "UPDATE policy SET ceiling=2",
        "DELETE FROM release",
        "INSERT INTO start SELECT attempt,'/user/jobs/x' FROM lease",
        "INSERT INTO term SELECT attempt,200 FROM lease",
    ] {
        assert!(db.execute_batch(sql).is_err(), "{sql}");
    }
    db.execute_batch("PRAGMA user_version=1").unwrap();
    assert_eq!(a.order(), Err(Version));
    db.execute_batch("PRAGMA user_version=7; DROP TRIGGER proof")
        .unwrap();
    assert_eq!(a.order(), Err(Version));
}

#[test]
#[ignore = "requires a local disk and the host cgroup v2 hierarchy"]
fn real_measurements() {
    let dir = Scratch(PathBuf::from(format!(
        "/var/tmp/admission-{}",
        Id::of(&random().unwrap()).hex()
    )));
    fs::DirBuilder::new().mode(0o700).create(&dir.0).unwrap();
    let text = fs::read_to_string("/proc/self/cgroup").unwrap();
    let mut p = policy();
    p.parent = text.trim().strip_prefix("0::").unwrap().into();
    create(&dir.0, &p).unwrap();
    let owner = Controller::open(&dir.0).unwrap();
    owner.pressure().unwrap();
    assert!(owner.computer.populated(&p.parent).unwrap());
}

use std::{
    io::{BufRead, BufReader},
    os::unix::process::ExitStatusExt,
    process::{Child, ChildStdout, Command, Stdio},
};

fn child(dir: &Path, task: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "admission::tests::child_process", "--nocapture"])
        .env("ADMISSION_DIR", dir)
        .env("ADMISSION_TASK", task);
    command
}

fn receive() {
    let mut byte = [0];
    io::stdin().read_exact(&mut byte).unwrap();
}
fn send(value: &str) {
    println!("\nreply {value}");
    io::stdout().flush().unwrap();
}

#[test]
fn child_process() {
    let Some(dir) = std::env::var_os("ADMISSION_DIR").map(PathBuf::from) else {
        return;
    };
    let task = std::env::var("ADMISSION_TASK").unwrap();
    if let Some(index) = task.strip_prefix("race") {
        let index = index.parse::<u8>().unwrap();
        match initialize(&dir, &policy(), &fake(&dir)) {
            Ok(()) => send("created"),
            Err(Error::Exists) => send("exists"),
            e => panic!("{e:?}"),
        }
        let a = open(&dir);
        for round in 0..33 {
            send("ready");
            receive();
            let size = if (16..32).contains(&round) { 50 } else { 100 };
            let c = claim(&dir, round * 4 + index, size);
            match a.reserve(&c) {
                Ok(_) => {
                    if round == 32 {
                        waiting(&a, c.attempt);
                        a.start(c.attempt).unwrap();
                    }
                    send("won");
                    receive();
                    a.release(c.attempt).unwrap();
                }
                Err(Short(CpuMillis, n)) if n == size => send("short"),
                e => panic!("{e:?}"),
            }
        }
        return;
    }
    if task == "initial_files" {
        let a = open(&dir);
        let c = claim(&dir, 1, 50);
        a.reserve(&c).unwrap();
        waiting(&a, c.attempt);
        group(&dir, "memory.current", "30");
        a.record_files(c.attempt, 30, 20).unwrap();
        panic!("missed initial_files")
    }
    if task == "disk" || task == "discard" {
        let a = disk_owner(&dir);
        let c = disk_claim(&dir);
        a.reserve(&c).unwrap();
        a.stage(c.attempt, b"input").unwrap();
        waiting(&a, c.attempt);
        a.start(c.attempt).unwrap();
        group(&dir, "one/cgroup.events", "populated 0");
        a.retain(output(c.attempt)).unwrap();
        a.release(c.attempt).unwrap();
        a.discard_excerpt(c.attempt).unwrap();
        panic!("missed disk transition")
    }
    if task == "stage" || task == "create" {
        initialize(&dir, &policy(), &fake(&dir)).unwrap();
        panic!("missed create")
    }
    let mut a = open(&dir);
    if task == "pressure" {
        a.computer.disk = Some((25, 1000));
        a.pressure().unwrap();
    }
    let c = claim(&dir, 1, 1);
    a.reserve(&c).unwrap();
    if task != "unstarted" {
        waiting(&a, c.attempt);
        a.start(c.attempt).unwrap();
        if task == "scratch" {
            a.report_scratch(c.attempt, 1, 0).unwrap();
        }
        a.renew(c.attempt, 200).unwrap();
        if task != "restarted" {
            group(&dir, "one/cgroup.events", "populated 0");
        }
        if task == "release" {
            a.release(c.attempt).unwrap();
        }
    }
    drop(a);
    if task == "restarted" {
        write(&dir, BOOT, "00000000-0000-0000-0000-000000000002");
    }
    open(&dir);
    panic!("missed {task}")
}

struct Racer(Child, BufReader<ChildStdout>);
impl Racer {
    fn reply(&mut self) -> String {
        for line in self.1.by_ref().lines() {
            if let Some(value) = line.unwrap().strip_prefix("reply ") {
                return value.to_string();
            }
        }
        panic!("child exited early")
    }
    fn go(&mut self) {
        self.0.stdin.as_mut().unwrap().write_all(&[1]).unwrap();
    }
}

#[test]
fn processes_share_the_last_slots_and_keep_a_killed_winners_claim() {
    let dir = files();
    let mut racers: Vec<_> = (0..4)
        .map(|i| {
            let mut process = child(&dir.0, &format!("race{i}"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let reader = BufReader::new(process.stdout.take().unwrap());
            Racer(process, reader)
        })
        .collect();
    for r in &mut racers {
        assert_eq!(r.reply(), "ready");
    }
    for r in &mut racers {
        r.go();
    }
    assert_eq!(
        racers
            .iter_mut()
            .map(Racer::reply)
            .filter(|s| s == "created")
            .count(),
        1
    );
    let observer = open(&dir.0);
    for round in 0..33 {
        for r in &mut racers {
            assert_eq!(r.reply(), "ready");
        }
        assert!(observer.order().unwrap().is_empty());
        for r in &mut racers {
            r.go();
        }
        let winners: Vec<_> = racers
            .iter_mut()
            .enumerate()
            .filter_map(|(i, r)| (r.reply() == "won").then_some(i))
            .collect();
        assert_eq!(winners.len(), if (16..32).contains(&round) { 2 } else { 1 });
        assert_eq!(observer.order().unwrap().len(), winners.len());
        let total: i64 = observer
            .db()
            .unwrap()
            .query_row("SELECT sum(cpu) FROM active", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 100);
        for i in winners {
            if round == 32 {
                racers[i].0.kill().unwrap();
            } else {
                racers[i].go();
            }
        }
    }
    let mut killed = 0;
    for r in &mut racers {
        let status = r.0.wait().unwrap();
        if status.signal() == Some(9) {
            killed += 1;
        } else {
            assert!(status.success());
        }
    }
    assert_eq!(killed, 1);
    let c = claim(&dir.0, 200, 100);
    assert_eq!(observer.reserve(&c), Err(Short(CpuMillis, 100)));
    group(&dir.0, "one/cgroup.events", "populated 0");
    observer.reserve(&c).unwrap();
}

fn state(db: &Connection) -> HashMap<&'static str, Vec<Vec<rusqlite::types::Value>>> {
    [
        "pool",
        "instance",
        "policy",
        "pressure",
        "lease",
        "term",
        "start",
        "release",
        "lost",
        "ready",
        "initial_files",
        "scratch_pressure",
    ]
    .map(|table| {
        let mut q = db
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let n = q.column_count();
        let rows = q
            .query_map([], |r| (0..n).map(|i| r.get(i)).collect())
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        (table, rows)
    })
    .into()
}

#[test]
fn sigkill_around_each_commit_recovers_twice() {
    for step in [
        "stage",
        "create",
        "link",
        "reserve",
        "prepare",
        "scratch",
        "start",
        "renew",
        "release",
        "lost",
        "unstarted",
        "ended",
        "restarted",
        "remove",
        "pressure",
    ] {
        for after in [false, true] {
            let creating = matches!(step, "stage" | "create");
            let dir = if creating { files() } else { setup() };
            let status = child(&dir.0, step)
                .env("ADMISSION_KILL", format!("{step}-{after}"))
                .stdout(Stdio::null())
                .status()
                .unwrap();
            assert_eq!(status.signal(), Some(9), "{step} {after}");
            if creating {
                let published = step == "create" && after;
                assert_eq!(dir.0.join(DATABASE).exists(), published);
                if !published {
                    initialize(&dir.0, &policy(), &fake(&dir.0)).unwrap();
                }
            }
            let first = open(&dir.0);
            let db = first.db().unwrap();
            let mut before = state(&db);
            let previous = first.id.clone();
            drop(first);
            let second = open(&dir.0);
            if step == "link" {
                assert_eq!(before["lost"].len(), usize::from(after));
            }
            // Only the session we just closed has been added to the loss history.
            before.get_mut("lost").unwrap().push(vec![previous.into()]);
            assert_eq!(state(&db), before, "{step} {after}");
            let count = |table: &str| {
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                    r.get::<_, usize>(0)
                })
                .unwrap()
            };
            let held = matches!(step, "start" | "renew" | "scratch");
            if step == "scratch" {
                assert_eq!(count("scratch_pressure"), 2 * usize::from(after));
                assert_eq!(second.pressure().unwrap()[3].1 == Pressure::Pause, after);
            }
            if step == "prepare" {
                assert_eq!(count("start"), usize::from(after));
            }
            if step == "start" {
                assert_eq!(count("ready"), usize::from(after));
                assert_eq!(
                    second.reserve(&claim(&dir.0, 2, 100)),
                    Err(Short(CpuMillis, 1))
                );
                group(&dir.0, "one/cgroup.events", "populated 0");
                assert!(second.order().unwrap().is_empty());
                continue;
            }
            assert_eq!(count("active"), usize::from(held), "{step} {after}");
            assert_eq!(count("lease"), count("release") + count("active"));
            if step == "reserve" {
                assert_eq!(count("lease"), usize::from(after));
            }
            if step == "renew" {
                assert_eq!(count("term"), 1 + usize::from(after));
            }
            if step == "pressure" {
                assert_eq!(
                    db.query_row("SELECT level FROM pressure WHERE resource=3", [], |r| r
                        .get::<_, u8>(0))
                        .unwrap(),
                    if after { 2 } else { 0 }
                );
            }
            if count("release") > 0 {
                let proof: String = db
                    .query_row("SELECT proof FROM release", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(
                    proof,
                    if step == "restarted" {
                        "restarted"
                    } else if count("start") == 0 {
                        "unstarted"
                    } else {
                        "ended"
                    }
                );
            }
        }
    }
}

#[test]
fn disk_requires_a_device_and_an_inode_count() {
    let dir = setup();
    let mut stat = linux::fstatvfs(File::open(&dir.0).unwrap()).unwrap();
    let dev = linux::makedev(8, 1);
    stat.f_files = 100;
    stat.f_favail = 11;
    stat.f_bavail = 7;
    stat.f_frsize = 4096;
    assert_eq!(Computer::disk_space(dev, &stat), Ok((28672, 11)));
    assert_eq!(Computer::disk_space(0, &stat), Err(Unmeasured("scratch")));
    stat.f_favail = u64::MAX;
    assert_eq!(Computer::disk_space(dev, &stat), Err(Unmeasured("scratch")));
    stat.f_favail = 0;
    stat.f_files = 0;
    assert_eq!(Computer::disk_space(dev, &stat), Err(Unmeasured("scratch")));
}

#[test]
fn replacement_and_damage_cannot_authorize_work() {
    let dir = setup();
    let a = open(&dir.0);
    let other = setup();
    fs::rename(dir.0.join(DATABASE), dir.0.join("old")).unwrap();
    fs::rename(other.0.join(DATABASE), dir.0.join(DATABASE)).unwrap();
    assert_eq!(a.order(), Err(Error::Storage));
    fs::rename(dir.0.join("old"), dir.0.join(DATABASE)).unwrap();
    let replacement = setup();
    let old = dir.0.with_extension("original");
    fs::rename(&dir.0, &old).unwrap();
    fs::rename(&replacement.0, &dir.0).unwrap();
    fs::rename(old.join(DATABASE), dir.0.join(DATABASE)).unwrap();
    let _original = Scratch(old);
    assert_eq!(a.order(), Err(Error::Storage));
    let db = storage::connect(&dir.0.join(DATABASE)).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO term VALUES(zeroblob(32),1)")
        .unwrap();
    assert_eq!(
        Controller::on(&dir.0, fake(&dir.0)).err(),
        Some(Error::Storage)
    );
    let clean = setup();
    let db = storage::connect(&clean.0.join(DATABASE)).unwrap();
    db.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE pressure SET level=9")
        .unwrap();
    assert_eq!(
        Controller::on(&clean.0, fake(&clean.0)).err(),
        Some(Error::Storage)
    );
}

#[test]
fn a_fence_during_measurement_prevents_a_commit() {
    let dir = setup();
    let a = open(&dir.0);
    HOOK.set(Some(|a| {
        linux::flock(a._lock.folder(), linux::FlockOperation::Unlock).unwrap();
        open(&a.dir);
    }));
    assert_eq!(a.reserve(&claim(&dir.0, 1, 1)), Err(Lost));
}

fn disk_pool() -> Scratch {
    let dir = files();
    let mut p = policy();
    p.ceilings.scratch_bytes = 1 << 20;
    initialize(&dir.0, &p, &fake(&dir.0)).unwrap();
    dir
}

fn disk_owner(dir: &Path) -> Controller {
    let mut a = open(dir);
    a.computer.disk = Some((2 << 20, 1000));
    a
}

fn disk_claim(dir: &Path) -> Claim {
    let mut c = claim(dir, 1, 10);
    c.limits.scratch_bytes = 1 << 19;
    c
}

fn output(id: Id) -> Output {
    Output::drain(id, io::repeat(17).take(10000), 10000, || Ok(Capture::Keep)).unwrap()
}

#[test]
fn cleanup_measures_the_inode_and_keeps_the_excerpt_charged() {
    let dir = disk_pool();
    let a = disk_owner(&dir.0);
    let b = disk_owner(&dir.0);
    let c = disk_claim(&dir.0);
    let id = c.attempt;
    a.reserve(&c).unwrap();
    assert_eq!(b.stage(id, b"input"), Err(Ownership));
    a.stage(id, &[3; 65536]).unwrap();
    let path = dir.0.join(format!("stage-{}", id.hex()));
    let held = File::open(&path).unwrap();
    let allocated = held.metadata().unwrap().blocks() * 512;
    assert!(allocated >= 65536);
    assert!(
        a.db()
            .unwrap()
            .execute("INSERT INTO release VALUES(?,'unstarted')", [id.0])
            .is_err()
    );
    waiting(&a, id);
    a.start(id).unwrap();
    assert_eq!(b.retain(output(id)), Err(Ownership));
    assert_eq!(a.retain(output(id)), Err(Running));
    // The first end check could have preceded a delayed spawn.
    assert_eq!(a.cleanup(&mut a.db().unwrap(), id), Err(Running));
    assert!(path.exists());
    group(&dir.0, "one/cgroup.events", "populated 0");
    a.retain(output(id)).unwrap();
    assert!(a.retain(output(id)).is_err());
    let lock = DirectoryLock::new(held.try_clone().unwrap()).unwrap();
    assert_eq!(a.release(id), Err(Busy));
    drop(lock);
    assert_eq!(a.usage(id).unwrap(), None);
    let mut db = b.db().unwrap();
    let reading = b.measure(&db).unwrap();
    a.release(id).unwrap();
    assert_eq!(
        reading.assess(&b.begin(&mut db).unwrap(), 10, Check::Pressure),
        Err(Busy)
    );
    assert_eq!(held.metadata().unwrap().blocks(), 0);
    assert_eq!(held.metadata().unwrap().nlink(), 0);
    assert!(!path.exists());
    let usage = b.usage(id).unwrap().unwrap();
    assert_eq!(
        usage,
        Usage {
            staged: allocated,
            reclaimed: Some(allocated),
            retained: 4096,
            discarded: None,
            streamed: Some(10000),
            digest: Some(Id::of(&[17; 10000])),
            suppressed: false
        }
    );
    let mut next = claim(&dir.0, 2, 1);
    next.limits.scratch_bytes = 1 << 20;
    assert_eq!(b.reserve(&next), Err(Short(ScratchBytes, 4096)));
    b.discard_excerpt(id).unwrap();
    b.discard_excerpt(id).unwrap();
    let after = a.usage(id).unwrap().unwrap();
    assert_eq!(after.discarded, Some(4096));
    assert_eq!(after.retained, 0);
    assert_eq!(after.digest, usage.digest);
    b.reserve(&next).unwrap();
    // This lease has no stage. Release alone must invalidate earlier
    // readings, independently of the removal-intent revision.
    let reading = a.measure(&db).unwrap();
    b.release(next.attempt).unwrap();
    assert_eq!(
        reading.assess(&a.begin(&mut db).unwrap(), 10, Check::Pressure),
        Err(Busy)
    );
}

#[test]
fn no_replacement_can_authorize_deletion_even_after_reboot() {
    for kind in ["missing", "changed", "replacement", "link", "hardlink"] {
        let dir = disk_pool();
        let a = disk_owner(&dir.0);
        let c = disk_claim(&dir.0);
        a.reserve(&c).unwrap();
        a.stage(c.attempt, b"private").unwrap();
        let path = dir.0.join(format!("stage-{}", c.attempt.hex()));
        let other = dir.0.join("unrelated");
        fs::write(&other, b"keep").unwrap();
        match kind {
            "missing" => fs::remove_file(&path).unwrap(),
            "changed" => fs::write(&path, [0; 39]).unwrap(),
            "replacement" => {
                fs::rename(&path, dir.0.join("old")).unwrap();
                fs::copy(dir.0.join("old"), &path).unwrap();
            }
            "link" => {
                fs::remove_file(&path).unwrap();
                std::os::unix::fs::symlink(&other, &path).unwrap();
            }
            _ => fs::hard_link(&path, dir.0.join("also")).unwrap(),
        }
        assert_eq!(a.release(c.attempt), Err(Ownership), "{kind}");
        drop(a);
        write(&dir.0, BOOT, "00000000-0000-0000-0000-000000000002");
        assert_eq!(Controller::on(&dir.0, fake(&dir.0)).err(), Some(Ownership));
        assert_eq!(path.exists(), kind != "missing");
        assert_eq!(fs::read(other).unwrap(), b"keep");
    }
}

#[test]
fn interrupt_staging_and_reclamation_with_a_live_peer() {
    for step in [
        "allocate",
        "register",
        "publish",
        "published",
        "retain",
        "removing",
        "unlink",
        "reclaimed",
        "release",
        "discard",
    ] {
        for after in [false, true] {
            let dir = disk_pool();
            let peer = disk_owner(&dir.0);
            let mut other = claim(&dir.0, 2, 10);
            other.limits.scratch_bytes = 1 << 18;
            peer.reserve(&other).unwrap();
            peer.stage(other.attempt, b"peer").unwrap();
            let live = dir.0.join(format!("stage-{}", other.attempt.hex()));
            let before = fs::read(&live).unwrap();
            let status = child(&dir.0, if step == "discard" { "discard" } else { "disk" })
                .env("ADMISSION_KILL", format!("{step}-{after}"))
                .stdout(Stdio::null())
                .status()
                .unwrap();
            assert_eq!(status.signal(), Some(9), "{step}-{after}");
            let id = disk_claim(&dir.0).attempt;
            let first = disk_owner(&dir.0);
            let receipt = first.usage(id).unwrap().unwrap();
            let kept = matches!(step, "removing" | "unlink" | "reclaimed" | "release")
                || (step == "retain" && after);
            assert_eq!(
                receipt.retained,
                if kept || (step == "discard" && !after) {
                    4096
                } else {
                    0
                }
            );
            assert_eq!(
                receipt.discarded,
                (step == "discard" && after).then_some(4096)
            );
            assert_eq!(first.order().unwrap(), [other.attempt]);
            assert!(!dir.0.join(format!("stage-{}", id.hex())).exists());
            drop(first);
            let second = disk_owner(&dir.0);
            assert_eq!(second.usage(id).unwrap(), Some(receipt));
            assert_eq!(second.order().unwrap(), [other.attempt]);
            assert_eq!(fs::read(live).unwrap(), before);
            peer.release(other.attempt).unwrap();
        }
    }
}

#[test]
fn staging_checks_again_and_counts_its_own_blocks_once() {
    let dir = disk_pool();
    let mut a = disk_owner(&dir.0);
    let c = disk_claim(&dir.0);
    a.reserve(&c).unwrap();
    a.computer.disk = Some((0, 1000));
    assert!(matches!(
        a.stage(c.attempt, b"input"),
        Err(Emergency(ScratchBytes, _))
    ));
    a.computer.disk = Some((c.limits.scratch_bytes + 15, 1000));
    let input = a.stage_input(c.attempt, &[1; 65536]).unwrap();
    let bytes = input.metadata().unwrap().blocks() * 512;
    a.computer.disk = Some((c.limits.scratch_bytes + 15 - bytes, 1000));
    assert_eq!(a.stage(c.attempt, b"second"), Err(Duplicate));
    a.prepare(c.attempt, JOB).unwrap();
    drop(a);
    assert_eq!(Controller::on(&dir.0, fake(&dir.0)).err(), Some(Busy));
    drop(input);
    assert!(disk_owner(&dir.0).order().unwrap().is_empty());
}

#[test]
fn late_reservation_is_returned_before_launch() {
    let dir = setup();
    let a = open(&dir.0);
    DELAY.set(Some((true, 100)));
    assert_eq!(
        a.reserve_job(&claim(&dir.0, 1, 10)),
        Err(Error::Interrupted)
    );
    assert!(a.order().unwrap().is_empty());
}

#[test]
fn only_the_recorded_pool_and_group_can_prove_a_return() {
    let dir = disk_pool();
    let owner = disk_owner(&dir.0);
    let claim = disk_claim(&dir.0);
    let id = claim.attempt;
    let pool = instance(&owner.db().unwrap()).unwrap();
    owner.reserve(&claim).unwrap();
    assert_eq!(owner.verify_returned(pool, &[id]), Err(Running));
    assert!(owner.binding(pool, id, "one").unwrap().is_none());
    let db = owner.db().unwrap();
    let before = owner.measure(&db).unwrap();
    owner.stage(id, b"pin").unwrap();
    assert_eq!(before.assess(&db, 10, Check::Pressure), Err(Busy));
    waiting(&owner, id);
    assert_eq!(
        owner.binding(pool, id, "elsewhere/one").unwrap_err(),
        Ownership
    );
    assert_eq!(owner.binding(id, id, "one").unwrap_err(), Error::Computer);
    let (job, file) = owner.binding(pool, id, "one").unwrap().unwrap();
    assert_eq!(job, JOB);
    assert!(storage::is_at(&file, &dir.0.join(staging::name(id))));
    let published = owner.measure(&db).unwrap();
    owner
        .db()
        .unwrap()
        .execute("INSERT INTO removing VALUES(?)", [id.0])
        .unwrap();
    assert_eq!(published.assess(&db, 10, Check::Pressure), Err(Busy));
    assert_eq!(owner.binding(pool, id, "one").unwrap_err(), Ownership);
    group(&dir.0, "one/cgroup.events", "populated 0");
    owner.release(id).unwrap();
    assert_eq!(owner.verify_returned(id, &[id]), Err(Error::Computer));
    assert_eq!(owner.verify_returned(pool, &[pool]), Err(Running));
    owner.verify_returned(pool, &[id]).unwrap();
}

#[test]
fn emergency_blocks_every_handoff_and_sheds_running_jobs_in_order() {
    let dir = setup();
    let mut a = open(&dir.0);
    let mut b = open(&dir.0);
    let old = memory_job(&dir.0, 1);
    let new = memory_job(&dir.0, 2);
    a.reserve(&old).unwrap();
    b.reserve(&new).unwrap();
    assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Keep));
    a.computer.disk = Some((35, 1000));
    assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Suppress));
    a.computer.disk = Some((9, 1000));
    b.computer.disk = a.computer.disk;
    assert_eq!(a.monitor(old.attempt, true), Err(Error::Interrupted));
    assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Suppress));
    assert_eq!(b.monitor(new.attempt, false), Err(Error::Interrupted));
    b.return_job(new.attempt).unwrap();
    assert_eq!(a.monitor(old.attempt, false), Err(Error::Interrupted));
    a.computer.disk = Some((1000, 1000));
    assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Keep));
}

#[test]
fn the_longest_trial_and_shutdown_fit_one_lease() {
    let dir = setup();
    let owner = open(&dir.0);
    let mut job = claim(&dir.0, 1, 1);
    // The test clock starts at 10 ms. One full day fits exactly.
    let seconds = 86_340 + modernflowbench_core::suite::TRIAL_GRACE_SECONDS as i64;
    assert_eq!(seconds, 86_400);
    job.deadline_boot_ms = 10 + seconds * 1000 + 1;
    assert_eq!(owner.reserve(&job), Err(Expired));
    job.deadline_boot_ms -= 1;
    owner.reserve(&job).unwrap();
}
