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
    assert_eq!(result.err(), Some(Error::Insufficient(Pool::Processes, 1)));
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
        s.hook = Some(|stage| {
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
        s.release(&lease.attempt, None).unwrap();
        assert_eq!(count(&s, "active"), 0);
    }
    assert_eq!(artifacts[0], artifacts[1]);
    assert_ne!(artifacts[0], artifacts[2]);
    assert_eq!(count(&s, "cache"), 1);
}
