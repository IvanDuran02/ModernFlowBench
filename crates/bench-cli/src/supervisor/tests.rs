use super::*;
use crate::broker::tests::Scratch;
use std::{fs, os::unix::fs::symlink, process::Command};

fn id(n: u8) -> Id {
    Id::of(&[n])
}
fn job(n: u8) -> Job {
    Job {
        principal: id(1),
        plan: id(2),
        attempt: id(n),
        suite: id(3),
        profile: id(4),
        fixture: Fixture::Ordinary,
        cache: CacheKey {
            trust: id(5),
            platform: id(6),
            recipe: id(7),
            toolchain: id(8),
        },
        limits: Limits::FIXTURE,
        deadline_boot_ms: boot_ms() + 60_000,
    }
}
fn live() -> Capacity {
    Capacity {
        available: Limits::FIXTURE,
        emergency: Limits::default(),
        committed: Limits::default(),
        enforced: true,
    }
}
fn run(s: &mut Supervisor, j: Job, provision: bool) -> Result<Receipt> {
    let approval = s.approve(j, live(), true, provision)?;
    s.run(approval, live, Load::default())
}
fn setup() -> (Scratch, Supervisor) {
    let d = Scratch::new();
    let s = Supervisor::create(&d.0, id(0)).unwrap();
    (d, s)
}
fn count(s: &Supervisor, table: &str) -> i64 {
    s.db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn cold_warm_and_changed_source_never_promote_outputs() {
    let (d, mut s) = setup();
    let first = job(10);
    assert_eq!(
        s.approve(first, live(), false, true).err(),
        Some(Error::Approval)
    );
    assert_eq!(run(&mut s, first, false).err(), Some(Error::Approval));
    assert_eq!(count(&s, "job"), 0);
    let a = run(&mut s, first, true).unwrap();
    assert!(!a.warm);
    assert_eq!(a.artifact, Id::of(b"int answer(void){return 35+7;}\n"));
    assert!(s.verify(first, &a).unwrap());
    assert_eq!(s.status(first.attempt).unwrap(), Some(Status::Finished));
    assert_eq!(run(&mut s, first, true).err(), Some(Error::Duplicate));
    drop(s);
    let mut s = Supervisor::resume(&d.0, id(0)).unwrap();
    let second = job(11);
    let b = run(&mut s, second, false).unwrap();
    assert!(b.warm);
    assert_eq!(a.artifact, b.artifact);
    assert!(!s.verify(first, &b).unwrap());
    assert!(
        !s.verify(
            Job {
                profile: id(44),
                ..first
            },
            &a
        )
        .unwrap()
    );
    let mut third = job(12);
    third.cache.trust = id(34);
    assert_eq!(run(&mut s, third, false).err(), Some(Error::Approval));
    let c = run(
        &mut s,
        Job {
            fixture: Fixture::Changed,
            ..job(13)
        },
        false,
    )
    .unwrap();
    assert!(c.warm);
    assert_ne!(c.artifact, a.artifact);
    assert_eq!(count(&s, "cache"), 1);
    assert_eq!(count(&s, "active"), 0);
    assert!(s.db.execute("UPDATE cache SET header=x'01'", []).is_err());
    assert!(s.db.execute("DELETE FROM released", []).is_err());
    assert!(!d.0.join("snapshot.img").exists());
}

#[test]
fn poison_is_refused_before_reservation() {
    let (_d, mut s) = setup();
    let j = job(1);
    s.db.execute(
        "INSERT INTO cache VALUES(?,?)",
        params![j.cache.digest().hex(), b"#define ADDEND 8\n"],
    )
    .unwrap();
    assert_eq!(run(&mut s, j, true).err(), Some(Error::Ownership));
    assert_eq!(count(&s, "job"), 0);
}

#[test]
fn runner_fences_contention_replay_and_unsupported_revisions() {
    let (d, s) = setup();
    let j = job(2);
    let a = s.approve(j, live(), true, true).unwrap();
    assert_eq!(Supervisor::resume(&d.0, id(0)).err(), Some(Error::Busy));
    assert_eq!(
        s.approve(
            Job {
                deadline_boot_ms: boot_ms(),
                ..j
            },
            live(),
            true,
            true
        )
        .err(),
        Some(Error::Expired)
    );
    drop(s);
    assert!(Supervisor::resume(&d.0, id(88)).is_err());
    let mut s = Supervisor::resume(&d.0, id(0)).unwrap();
    assert_eq!(s.run(a, live, Load::default()).err(), Some(Error::Approval));
    s.db.execute_batch("PRAGMA user_version=42").unwrap();
    drop(s);
    assert_eq!(Supervisor::resume(&d.0, id(0)).err(), Some(Error::Version));
}

#[test]
fn shrinking_capacity_abandons_before_allocation() {
    let (_d, mut s) = setup();
    let mut n = 0;
    let a = s.approve(job(1), live(), true, true).unwrap();
    let result = s.run(
        a,
        || {
            n += 1;
            let mut c = live();
            if n == 2 {
                c.available.processes -= 1;
            }
            c
        },
        Load::default(),
    );
    let Some(Error::Insufficient(lack)) = result.err() else {
        panic!("one process is missing");
    };
    assert_eq!((lack.pool, lack.needs - lack.free), (Pool::Processes, 1));
    assert_eq!(count(&s, "image"), 0);
    assert_eq!(count(&s, "dispatch"), 0);
    assert_eq!(s.status(id(1)).unwrap(), Some(Status::Abandoned));
}

#[test]
fn every_hard_limit_stops_capture_and_reclaims() {
    let (d, mut s) = setup();
    for (n, pool) in [
        Pool::CpuMillis,
        Pool::RamBytes,
        Pool::Processes,
        Pool::ScratchBytes,
        Pool::Files,
        Pool::Writes,
        Pool::Output,
    ]
    .into_iter()
    .enumerate()
    {
        let mut load = Load {
            peak: Limits::FIXTURE,
            ..Load::default()
        };
        match pool {
            Pool::CpuMillis => load.peak.cpu_millis += 1,
            Pool::RamBytes => load.peak.ram_bytes += 1,
            Pool::Processes => load.peak.processes += 1,
            Pool::ScratchBytes => load.peak.scratch_bytes += 1,
            Pool::Files => load.peak.files += 1,
            Pool::Writes => load.written_bytes = u64::MAX,
            Pool::Output => load.output_bytes = 1 << 30,
        }
        let a = s.approve(job(n as u8), live(), true, true).unwrap();
        assert_eq!(s.run(a, live, load).err(), Some(Error::Quota(pool)));
        assert_eq!(count(&s, "active"), 0);
        assert!(!d.0.join("snapshot.img").exists());
    }
    assert_eq!(count(&s, "usage"), 7);
    assert_eq!(count(&s, "capture"), 0);
    assert_eq!(count(&s, "released"), 7);
}

#[test]
fn replacement_files_are_quarantined_without_deletion() {
    for mode in ["file", "link", "hardlink", "missing", "edited"] {
        let (d, mut s) = setup();
        let sentinel = d.0.join("unrelated");
        fs::write(&sentinel, b"private").unwrap();
        let a = s.approve(job(1), live(), true, true).unwrap();
        let lease = s.reserve(&a, live()).unwrap();
        s.allocate(&lease).unwrap();
        let slot = d.0.join("snapshot.img");
        match mode {
            "hardlink" => fs::hard_link(&slot, d.0.join("copy")).unwrap(),
            "edited" => fs::write(&slot, b"changed").unwrap(),
            _ => {
                fs::rename(&slot, d.0.join("moved")).unwrap();
                if mode == "link" {
                    symlink(&sentinel, &slot).unwrap();
                }
                if mode == "file" {
                    fs::copy(d.0.join("moved"), &slot).unwrap();
                }
            }
        }
        assert_eq!(s.recover(), Err(Error::Ownership));
        assert_eq!(s.status(id(1)).unwrap(), Some(Status::Held));
        drop(s);
        assert_eq!(
            Supervisor::resume(&d.0, id(0)).err(),
            Some(Error::Ownership)
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"private");
        assert_eq!(slot.exists(), mode != "missing");
    }
}

#[test]
fn abrupt_exit_reconciles_each_transition_twice() {
    if let Some(path) = std::env::var_os("MFB_SUPERVISOR_TEST_DIR") {
        let mut s = Supervisor::create(Path::new(&path), id(0)).unwrap();
        s.hook = Some(|stage, _| {
            if std::env::var("MFB_SUPERVISOR_STOP").unwrap() == stage {
                std::process::exit(73);
            }
        });
        run(&mut s, job(1), true).unwrap();
        panic!("missed fault point");
    }
    for stage in [
        "reserved",
        "anonymous",
        "registered",
        "linked",
        "published",
        "dispatch",
        "measured",
        "captured",
        "stopping",
        "removed",
        "released",
    ] {
        let d = Scratch::new();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "supervisor::tests::abrupt_exit_reconciles_each_transition_twice",
            ])
            .env_clear()
            .env("MFB_SUPERVISOR_TEST_DIR", &d.0)
            .env("MFB_SUPERVISOR_STOP", stage)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(73), "{stage}: {output:?}");
        for _ in 0..2 {
            let mut s = Supervisor::resume(&d.0, id(0)).unwrap();
            assert_eq!(
                s.status(id(1)).unwrap(),
                Some(if stage == "released" {
                    Status::Finished
                } else {
                    Status::Abandoned
                })
            );
            assert_eq!(count(&s, "released"), 1);
            assert!(count(&s, "dispatch") <= 1);
            assert_eq!(run(&mut s, job(1), true).err(), Some(Error::Duplicate));
            assert!(!d.0.join("snapshot.img").exists());
        }
    }
}

fn isolated_build(snapshot: &Snapshot) -> Id {
    use std::{io::Write, process::Stdio};
    let mut child = Command::new("/usr/bin/systemd-run")
        .args([
            "--user",
            "--pipe",
            "--wait",
            "--collect",
            "--quiet",
            "--expand-environment=no",
            "--working-directory=/",
            "-p",
            "CPUQuota=50%",
            "-p",
            "MemoryMax=128M",
            "-p",
            "MemorySwapMax=0",
            "-p",
            "TasksMax=16",
            "-p",
            "RuntimeMaxSec=10",
            "-p",
            "TimeoutStopSec=1",
            "-p",
            "KillMode=control-group",
            "/usr/bin/env",
            "-i",
            "PATH=/usr/bin",
            "/usr/bin/python3",
            "-I",
            "-S",
            "-c",
            include_str!("lab.py"),
        ])
        .env_clear()
        .env(
            "XDG_RUNTIME_DIR",
            std::env::var_os("XDG_RUNTIME_DIR").unwrap(),
        )
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(snapshot.dependency()).unwrap();
    input.write_all(snapshot.source()).unwrap();
    drop(input);
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout.len(), 64);
    let digest: String = result.stdout[..32]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(digest, snapshot.build().hex());
    Id::of(&result.stdout[32..])
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and GCC"]
fn isolated_cold_warm_build() {
    let (_d, mut s) = setup();
    let mut artifacts = Vec::new();
    for n in 1..=3 {
        let mut j = job(n);
        if n == 3 {
            j.fixture = Fixture::Changed;
        }
        let grant = s.approve(j, live(), true, n == 1).unwrap();
        let lease = s.reserve(&grant, live()).unwrap();
        assert_eq!(lease.warm, n != 1);
        s.allocate(&lease).unwrap();
        s.verify_image(&lease.attempt, false).unwrap().unwrap();
        s.fence(&lease).unwrap();
        s.db.execute("INSERT INTO dispatch VALUES(?)", [&lease.attempt])
            .unwrap();
        artifacts.push(isolated_build(&lease.snapshot));
        s.fence(&lease).unwrap();
        // Lab-only evidence. Never grant a worker receipt from this probe.
        s.release(&lease.attempt, None, None).unwrap();
        assert_eq!(count(&s, "active"), 0);
    }
    assert_eq!(artifacts[0], artifacts[1]);
    assert_ne!(artifacts[0], artifacts[2]);
    assert_eq!(count(&s, "cache"), 1);
}

#[test]
fn expiry_never_issues_a_receipt_or_strands_a_slot() {
    for when in ["before", "dispatch", "removed"] {
        let (d, mut s) = setup();
        s.clock.override_ms.set(Some(1));
        let j = Job {
            deadline_boot_ms: 10,
            ..job(1)
        };
        let grant = s.approve(j, live(), true, true).unwrap();
        match when {
            "before" => s.clock.override_ms.set(Some(10)),
            "dispatch" => {
                s.hook = Some(|stage, clock| {
                    if stage == "dispatch" {
                        clock.override_ms.set(Some(10))
                    }
                })
            }
            "removed" => {
                s.hook = Some(|stage, clock| {
                    if stage == "removed" {
                        clock.override_ms.set(Some(10))
                    }
                })
            }
            _ => unreachable!(),
        }
        assert_eq!(
            s.run(grant, live, Load::default()).err(),
            Some(Error::Expired),
            "{when}"
        );
        assert_eq!(count(&s, "dispatch"), i64::from(when != "before"));
        assert_eq!(count(&s, "capture"), i64::from(when == "removed"));
        assert_eq!(
            s.status(j.attempt).unwrap(),
            (when != "before").then_some(Status::Abandoned)
        );
        assert_eq!(count(&s, "active"), 0);
        assert!(!d.0.join("snapshot.img").exists());
    }
}

#[test]
fn admission_is_checked_before_and_after_approval() {
    let (_d, mut s) = setup();
    s.clock.override_ms.set(Some(1));
    let j = Job {
        deadline_boot_ms: 300_001,
        ..job(1)
    };
    let mut small = live();
    small.available.ram_bytes -= 1;
    let free = small.available.ram_bytes;
    let denied = Some(Error::Insufficient(Lack {
        pool: Pool::RamBytes,
        needs: free + 1,
        free,
    }));
    assert_eq!(s.approve(j, small, true, true).err(), denied);
    assert_eq!(
        s.approve(
            Job {
                deadline_boot_ms: 300_002,
                ..j
            },
            live(),
            true,
            true
        )
        .err(),
        Some(Error::Expired)
    );
    let mut custom = j;
    custom.limits.cpu_millis -= 1;
    assert_eq!(
        s.approve(custom, live(), true, true).err(),
        Some(Error::Unsupported)
    );
    let grant = s.approve(j, live(), true, true).unwrap();
    assert_eq!(s.run(grant, || small, Load::default()).err(), denied);
    assert_eq!(count(&s, "job"), 0);
    assert_eq!(count(&s, "cache"), 0);
}

#[test]
fn storage_floor_and_unknown_inode_count() {
    let check = Supervisor::check_space;
    assert_eq!(check(16 << 20, 100, 16), Ok(()));
    assert_eq!(check((16 << 20) - 1, 100, 16), Err(Error::Storage));
    assert_eq!(check(16 << 20, 100, 15), Err(Error::Storage));
    assert_eq!(check(16 << 20, 0, 0), Err(Error::Unsupported));
}

#[test]
fn changed_seal_is_rejected_and_full_cache_allows_only_hits() {
    let (_d, mut s) = setup();
    let first = job(1);
    let mut receipt = run(&mut s, first, true).unwrap();
    receipt.seal = id(98);
    assert!(!s.verify(first, &receipt).unwrap());
    let tx = s.db.transaction().unwrap();
    for n in 1..64 {
        tx.execute(
            "INSERT INTO cache VALUES(?,?)",
            params![id(n).hex(), first.fixture.snapshot().dependency()],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let mut miss = job(2);
    miss.cache.trust = id(88);
    assert_eq!(run(&mut s, miss, true).err(), Some(Error::Storage));
    assert!(run(&mut s, job(3), false).unwrap().warm);
}

#[test]
fn full_job_history_refuses_before_dispatch() {
    let (_d, mut s) = setup();
    let first = job(1);
    run(&mut s, first, true).unwrap();
    // Populate closed jobs in one transaction without allocating thousands of files.
    let tx = s.db.transaction().unwrap();
    {
        let mut job = tx
            .prepare(
                "INSERT INTO job SELECT ?,?,binding,epoch,boot,deadline,cpu_millis,
            ram_bytes,processes,scratch_bytes,files,cache_key,warm FROM job WHERE attempt=?",
            )
            .unwrap();
        let mut stop = tx.prepare("INSERT INTO stopping VALUES(?)").unwrap();
        let mut release = tx
            .prepare("INSERT INTO released VALUES(?,NULL,'abandoned')")
            .unwrap();
        let original = first.attempt.hex();
        for n in 1..4096 {
            let key = format!("{n:064x}");
            job.execute(params![key, key, original]).unwrap();
            stop.execute([&key]).unwrap();
            release.execute([&key]).unwrap();
        }
    }
    tx.commit().unwrap();
    assert_eq!(run(&mut s, job(2), false).err(), Some(Error::Storage));
    assert_eq!(count(&s, "dispatch"), 1);
}

#[test]
fn local_completion_survives_a_concurrent_fork() {
    let (dir, mut s) = setup();
    let j = job(12);
    let grant = s.approve(j, live(), true, true).unwrap();
    let mut lease = s.reserve(&grant, live()).unwrap();
    s.dispatch(&mut lease, j.limits, &mut live).unwrap();
    // A child between fork and exec retains the same open description.
    let inherited = lease.held.as_ref().unwrap().try_clone().unwrap();
    let result = s.execute(&lease, j.limits, Load::default());
    let receipt = s.finish_local(lease, result).unwrap();
    assert!(s.verify(j, &receipt).unwrap());
    assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Finished));
    assert_eq!(count(&s, "active"), 0);
    assert!(!dir.0.join("snapshot.img").exists());
    drop(inherited);
}

#[test]
fn surviving_runtime_holds_slot_across_coordinator_loss() {
    let (dir, mut s) = setup();
    let j = job(33);
    let grant = s.approve(j, live(), true, true).unwrap();
    let lease = s.reserve(&grant, live()).unwrap();
    s.allocate(&lease).unwrap();
    let runtime = s.claim_image(&lease.attempt, false).unwrap().unwrap();
    let inherited = runtime.try_clone().unwrap();
    s.db.execute("INSERT INTO dispatch VALUES(?)", [&lease.attempt])
        .unwrap();
    drop(runtime);
    assert_eq!(s.recover(), Err(Error::Busy));
    assert_eq!(count(&s, "stopping"), 0);
    assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Held));
    drop(s);
    assert_eq!(Supervisor::resume(&dir.0, id(0)).err(), Some(Error::Busy));
    assert!(dir.0.join("snapshot.img").is_file());
    drop(inherited);
    for _ in 0..2 {
        let s = vm::retry_busy(|| Supervisor::resume(&dir.0, id(0))).unwrap();
        assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Abandoned));
        assert_eq!(count(&s, "released"), 1);
        assert_eq!(count(&s, "dispatch"), 1);
        assert_eq!(count(&s, "capture"), 0);
        assert!(!dir.0.join("snapshot.img").exists());
    }
}

fn vm_capacity() -> Capacity {
    Capacity {
        available: vm::LIMITS,
        ..live()
    }
}
fn vm_job(n: u8, ms: i64) -> Job {
    Job {
        limits: vm::LIMITS,
        deadline_boot_ms: boot_ms() + ms,
        ..job(n)
    }
}
fn installation() -> vm::Installation {
    vm::Installation {
        root: std::env::var_os("MFB_VM_ROOT")
            .expect("trusted MFB_VM_ROOT")
            .into(),
        kernel: std::env::var_os("MFB_VM_KERNEL")
            .expect("trusted MFB_VM_KERNEL")
            .into(),
    }
}

#[test]
fn vm_lab_needs_explicit_approval_and_exact_outcomes() {
    use vm::{Installation, Probe};
    let (_d, s) = setup();
    let lab = || Installation {
        root: "/test".into(),
        kernel: "/kernel".into(),
    };
    let j = vm_job(1, 10_000);
    assert_eq!(
        s.approve(j, vm_capacity(), true, true).err(),
        Some(Error::Unsupported)
    );
    assert_eq!(
        lab()
            .approve(&s, j, vm_capacity(), Probe::Disk, false, true)
            .err(),
        Some(Error::Approval)
    );
    assert_eq!(
        lab()
            .approve(
                &s,
                vm_job(1, 30_000),
                vm_capacity(),
                Probe::Disk,
                true,
                true
            )
            .err(),
        Some(Error::Expired)
    );
    let mut small = vm_capacity();
    small.available.scratch_bytes -= 1;
    assert_eq!(
        lab().approve(&s, j, small, Probe::Disk, true, true).err(),
        Some(Error::Insufficient(Lack {
            pool: Pool::ScratchBytes,
            needs: small.available.scratch_bytes + 1,
            free: small.available.scratch_bytes,
        }))
    );
    assert_eq!(count(&s, "dispatch"), 0);
    for probe in [
        Probe::Disk,
        Probe::Inodes,
        Probe::Noise,
        Probe::Hang,
        Probe::Stacks,
    ] {
        for invalid in [
            b"".as_slice(),
            b"passed",
            b"passed\npassed\n",
            b"expired\nextra",
        ] {
            assert_eq!(probe.outcome(invalid), Err(Error::Invalid));
        }
    }
    assert_eq!(Probe::Noise.outcome(b"passed\n"), Err(Error::Invalid));
    assert_eq!(Probe::Disk.outcome(b"expired\n"), Err(Error::Invalid));
    assert_eq!(Probe::Stacks.outcome(b"expired\n"), Err(Error::Invalid));
    assert_eq!(
        Probe::Stacks.outcome(b"passed\n"),
        Ok(vm::Observation::StacksIsolated)
    );
}

#[test]
fn vm_timeout_and_busy_protocol_failure_preserve_the_slot() {
    use vm::Failure;
    for reason in [Failure::Timeout, Failure::Protocol] {
        let (dir, mut s) = setup();
        let j = vm_job(1, 10_000);
        let grant = s
            .approve_class(j, vm_capacity(), true, true, vm::LIMITS, 15_000)
            .unwrap();
        let mut lease = s.reserve(&grant, vm_capacity()).unwrap();
        s.dispatch(&mut lease, vm::LIMITS, &mut vm_capacity)
            .unwrap();
        let mut runtime = lease.held.take();
        let expected = if reason == Failure::Timeout {
            // Even with no lock contention, timeout requires explicit recovery.
            drop(runtime.take());
            Error::Vm(reason)
        } else {
            Error::VmBusy(reason)
        };
        assert_eq!(s.finish_probe(lease, Err(Error::Vm(reason))), Err(expected));
        assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Held));
        assert_eq!(count(&s, "stopping"), 0);
        assert!(dir.0.join("snapshot.img").is_file());
        drop(runtime);
        vm::retry_busy(|| s.recover()).unwrap();
        assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Abandoned));
        assert_eq!(count(&s, "released"), 1);
        assert!(!dir.0.join("snapshot.img").exists());
    }
}

#[test]
#[ignore = "requires the pinned KVM lab and a dedicated user systemd session"]
fn vm_resource_probes() {
    use vm::{Observation, Probe};
    let (dir, mut s) = setup();
    // A wrong digest must stop before boot and return only the fixed stage.
    let mut wrong = installation();
    wrong.kernel = wrong.root.join("usr/bin/busybox");
    let refused = wrong
        .approve(
            &s,
            vm_job(9, 10_000),
            vm_capacity(),
            Probe::Disk,
            true,
            true,
        )
        .unwrap();
    assert_eq!(
        s.probe_vm(refused, vm_capacity),
        Err(Error::Vm(vm::Failure::Installation))
    );
    assert_eq!(count(&s, "active"), 0);
    assert!(!dir.0.join("snapshot.img").exists());
    for (n, (probe, expected)) in [
        (Probe::Disk, Observation::GuestQuota),
        (Probe::Inodes, Observation::GuestQuota),
        (Probe::Noise, Observation::OutputStopped),
        (Probe::Hang, Observation::DeadlineStopped),
    ]
    .into_iter()
    .enumerate()
    {
        let j = vm_job(n as u8, if probe == Probe::Hang { 3000 } else { 12000 });
        let a = installation()
            .approve(&s, j, vm_capacity(), probe, true, n == 0)
            .unwrap();
        assert_eq!(s.probe_vm(a, vm_capacity), Ok(expected), "{probe:?}");
        assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Abandoned));
        assert_eq!(count(&s, "active"), 0);
        assert_eq!(count(&s, "capture"), 0);
        assert!(!dir.0.join("snapshot.img").exists());
    }
}

#[test]
#[ignore = "kills a disposable coordinator after a pinned KVM guest is ready"]
fn vm_outlives_controller_then_expires() {
    use rustix::process::{Signal, getpid, kill_process};
    use std::os::unix::process::ExitStatusExt;
    if let Some(path) = std::env::var_os("MFB_VM_CHILD_DIR") {
        let mut s = Supervisor::create(Path::new(&path), id(0)).unwrap();
        let j = vm_job(1, 6000);
        s.vm_ready = Some(|launcher| {
            use rustix::process::{Pid, kill_process_group};
            let pid = launcher.id();
            let client = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
            let client: u32 = client.trim().parse().unwrap();
            let stdin = std::path::PathBuf::from(format!("/proc/{client}/fd/0"));
            assert!(stdin.is_file());
            kill_process_group(Pid::from_child(launcher), Signal::KILL).unwrap();
            assert_eq!(launcher.wait().unwrap().signal(), Some(9));
            let until = boot_ms() + 500;
            while stdin.try_exists().unwrap() && boot_ms() < until {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(!stdin.try_exists().unwrap());
            kill_process(getpid(), Signal::KILL).unwrap();
        });
        let grant = installation()
            .approve(&s, j, vm_capacity(), vm::Probe::Hang, true, true)
            .unwrap();
        panic!(
            "monitor did not report ready: {:?}",
            s.probe_vm(grant, vm_capacity)
        );
    }
    let dir = Scratch::new();
    let install = installation();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "supervisor::tests::vm_outlives_controller_then_expires",
        ])
        .env_clear()
        .env("MFB_VM_ROOT", install.root)
        .env("MFB_VM_KERNEL", install.kernel)
        .env("MFB_VM_CHILD_DIR", &dir.0)
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(9));
    let db = crate::broker::storage::connect(&dir.0.join("supervisor.sqlite3")).unwrap();
    let (nonce, deadline): (String, i64) = db
        .query_row("SELECT nonce,deadline FROM active", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    drop(db);
    let unit = format!("mfb-{nonce}.service");
    let path = Command::new("/usr/bin/systemctl")
        .args(["--user", "show", "-p", "ControlGroup", "--value", &unit])
        .output()
        .unwrap();
    assert!(path.status.success());
    let group = String::from_utf8(path.stdout).unwrap();
    assert!(group.trim().ends_with(&unit));
    let group = std::path::PathBuf::from(format!("/sys/fs/cgroup{}", group.trim()));
    assert!(
        fs::read_to_string(group.join("cgroup.procs"))
            .unwrap()
            .lines()
            .count()
            >= 2
    );
    // The launcher was reaped before the coordinator died. Only the
    // independent service can still be protecting the image.
    assert_eq!(Supervisor::resume(&dir.0, id(0)).err(), Some(Error::Busy));
    assert!(dir.0.join("snapshot.img").is_file());
    assert!(boot_ms() < deadline);
    // Wait for the independent deadline, never send a stop command from the test.
    while group.exists() && boot_ms() < deadline + 3000 {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!group.try_exists().unwrap());
    assert!(boot_ms() >= deadline);
    for _ in 0..2 {
        let s = vm::retry_busy(|| Supervisor::resume(&dir.0, id(0))).unwrap();
        assert_eq!(s.status(id(1)).unwrap(), Some(Status::Abandoned));
        assert_eq!(count(&s, "dispatch"), 1);
        assert_eq!(count(&s, "released"), 1);
        assert_eq!(count(&s, "capture"), 0);
        assert!(!dir.0.join("snapshot.img").exists());
    }
}

#[test]
#[ignore = "requires the pinned KVM lab and the static stack guest"]
fn stack_isolation_cold_and_warm() {
    let (dir, mut s) = setup();
    for n in 1..=2 {
        let j = vm_job(n, 14_000);
        let grant = installation()
            .approve(&s, j, vm_capacity(), vm::Probe::Stacks, true, n == 1)
            .unwrap();
        assert_eq!(
            s.probe_vm(grant, vm_capacity),
            Ok(vm::Observation::StacksIsolated)
        );
        assert_eq!(s.status(j.attempt).unwrap(), Some(Status::Abandoned));
        assert_eq!(count(&s, "cache"), 1);
        assert_eq!(count(&s, "active"), 0);
        assert_eq!(count(&s, "capture"), 0);
        assert!(!dir.0.join("snapshot.img").exists());
    }
    assert_eq!(count(&s, "dispatch"), 2);
    assert_eq!(count(&s, "released"), 2);
}
