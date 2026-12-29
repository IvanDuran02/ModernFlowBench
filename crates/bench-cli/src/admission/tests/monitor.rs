use super::*;

#[test]
fn disappearing_group_counters_require_a_new_reading() {
    for name in ["populated", "memory.stat", "pids.current", "memory.max"] {
        let error = Unmeasured(name);
        let mut missing = Some(error);
        let result = worker::fresh(|| missing.take().map_or(Ok(()), Err));
        assert_eq!(
            result,
            if name == "memory.max" {
                Err(error)
            } else {
                Ok(())
            }
        );
    }
}

fn report_during_every_read(owner: &Controller) {
    open(&owner.dir).pressure().unwrap();
    HOOK.set(Some(report_during_every_read));
}

#[test]
fn running_jobs_survive_competing_pressure_reports() {
    let (dir, a, attempt) = pending_handoff();
    // Every time the monitor samples the pool another controller wins.
    HOOK.set(Some(report_during_every_read));
    assert_eq!(a.monitor(attempt, false), Ok(Capture::Suppress));
    assert_eq!(revision(&a.db().unwrap()).unwrap().pressure, 1);
    // Even a repeated emergency must still reach the newest job.
    group(&dir.0, "memory.current", "106");
    assert_eq!(a.monitor(attempt, false), Err(Error::Interrupted));
    HOOK.take();
}

#[test]
fn a_competing_report_cannot_authorize_a_handoff_or_clear_a_warning() {
    let dir = setup();
    let a = open(&dir.0);
    let c = memory_job(&dir.0, 1);
    a.reserve(&c).unwrap();
    // The monitor sees free space. The peer already committed a pause.
    fn pause(owner: &Controller) {
        let mut b = open(&owner.dir);
        b.computer.disk = Some((25, 1000));
        assert_eq!(b.pressure().unwrap()[3].1, Pressure::Pause);
    }
    HOOK.set(Some(pause));
    assert_eq!(a.monitor(c.attempt, false), Ok(Capture::Suppress));
    let mut b = open(&dir.0);
    b.computer.disk = Some((35, 1000));
    assert_eq!(b.pressure().unwrap()[3].1, Pressure::Pause);
    HOOK.set(Some(pause));
    assert_eq!(a.monitor(c.attempt, true), Ok(Capture::Keep));
    assert_eq!(b.pressure().unwrap()[3].1, Pressure::SuppressDiagnostics);
}

#[test]
fn a_monitor_remeasures_if_the_emergency_changed() {
    let dir = setup();
    let mut a = open(&dir.0);
    let job = memory_job(&dir.0, 1);
    a.reserve(&job).unwrap();
    // The competing controller reports a warning. The local measurement
    // already shows an emergency, so the monitor needs a fresh decision.
    HOOK.set(Some(|owner| {
        let mut b = open(&owner.dir);
        b.computer.disk = Some((35, 1000));
        b.pressure().unwrap();
    }));
    a.computer.disk = Some((9, 1000));
    assert_eq!(a.monitor(job.attempt, false), Err(Error::Interrupted));
    // The opposite race must not use a superseded reading to cancel.
    a.computer.disk = Some((1000, 1000));
    HOOK.set(Some(|owner| {
        let mut b = open(&owner.dir);
        b.computer.disk = Some((9, 1000));
        b.pressure().unwrap();
    }));
    assert_eq!(a.monitor(job.attempt, false), Ok(Capture::Keep));
}

#[test]
fn shedding_checks_again_after_recovering_a_lost_job() {
    let dir = setup();
    let a = open(&dir.0);
    let lost = open(&dir.0);
    lost.reserve(&memory_job(&dir.0, 1)).unwrap();
    let newest = memory_job(&dir.0, 2);
    a.reserve(&newest).unwrap();
    drop(lost);
    group(&dir.0, "memory.max", "115");
    group(&dir.0, "memory.current", "106");
    HOOK.set(Some(|_| {
        HOOK.set(Some(|a| {
            assert!(
                a.db()
                    .unwrap()
                    .prepare("SELECT 1 FROM release")
                    .unwrap()
                    .exists([])
                    .unwrap()
            );
            group(&a.dir, "memory.current", "0");
        }));
    }));
    // Even the newest job survives if recovery ends the emergency.
    assert_eq!(a.monitor(newest.attempt, false), Ok(Capture::Keep));
}

#[test]
fn a_slow_handoff_commit_requires_another_reading() {
    for after in [false, true] {
        let dir = setup();
        let owner = open(&dir.0);
        let mut job = memory_job(&dir.0, 1);
        job.deadline_boot_ms = 5000;
        owner.reserve(&job).unwrap();
        DELAY.set(Some((after, 1201)));
        assert_eq!(owner.observe(job.attempt, true), Err(Busy));
        group(&dir.0, "memory.max", "9");
        assert_eq!(owner.observe(job.attempt, true), Err(Error::Interrupted));
    }
}

#[test]
fn monitoring_still_requires_ownership_a_live_lease_and_a_fresh_sample() {
    let dir = setup();
    let a = open(&dir.0);
    let job = memory_job(&dir.0, 1);
    a.reserve(&job).unwrap();
    let b = open(&dir.0);
    assert_eq!(b.monitor(job.attempt, false), Err(Ownership));
    DELAY.set(Some((true, 100)));
    assert_eq!(a.monitor(job.attempt, false), Err(Expired));
    a.clock.override_ms.set(Some(10));
    assert_eq!(a.monitor(job.attempt, false), Ok(Capture::Keep));
    let db = a.db().unwrap();
    let earlier = a.measure(&db).unwrap();
    group(&dir.0, "memory.max", "30");
    b.pressure().unwrap();
    assert_eq!(earlier.assess(&db, 1011, Check::Running), Err(Busy));
    let other = memory_job(&dir.0, 2);
    b.reserve(&other).unwrap();
    b.release(other.attempt).unwrap();
    assert_eq!(earlier.assess(&db, 20, Check::Pressure), Err(Busy));
    assert_eq!(
        earlier.assess(&db, 20, Check::Running).unwrap().0[1].1,
        Pressure::SuppressDiagnostics
    );
    fs::remove_file(dir.0.join("proc/meminfo")).unwrap();
    assert_eq!(
        a.monitor(job.attempt, false),
        Err(Unmeasured("MemAvailable:"))
    );
}

#[test]
fn an_emergency_measurement_cannot_shed_two_jobs() {
    let dir = setup();
    let mut a = open(&dir.0);
    let b = open(&dir.0);
    let old = memory_job(&dir.0, 1);
    let new = memory_job(&dir.0, 2);
    a.reserve(&old).unwrap();
    b.reserve(&new).unwrap();
    a.computer.disk = Some((9, 1000));
    a.pressure().unwrap();
    let db = a.db().unwrap();
    let earlier = a.measure(&db).unwrap();
    b.release(new.attempt).unwrap();
    assert_eq!(earlier.assess(&db, 20, Check::Running), Err(Busy));
    a.computer.disk = Some((1000, 1000));
    assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Keep));
}

#[test]
fn running_jobs_still_fence_older_admission_checks() {
    let dir = setup();
    let a = open(&dir.0);
    let b = open(&dir.0);
    let old = memory_job(&dir.0, 1);
    let new = memory_job(&dir.0, 2);
    a.reserve(&old).unwrap();
    b.reserve(&new).unwrap();
    group(&dir.0, "memory.max", "115");
    let db = a.db().unwrap();
    for (used, level) in [
        ("85", Pressure::SuppressDiagnostics),
        ("95", Pressure::Pause),
    ] {
        group(&dir.0, "memory.current", used);
        let before = revision(&db).unwrap().pressure;
        assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Suppress));
        assert_eq!(b.monitor(new.attempt, false), Ok(Capture::Suppress));
        assert_eq!(revision(&db).unwrap().pressure, before + 2);
        // An explicit report still supersedes a concurrent capacity check.
        let prior = a.measure(&db).unwrap();
        assert_eq!(b.pressure().unwrap()[1].1, level);
        assert_eq!(prior.assess(&db, 10, Check::Start(all(1))), Err(Busy));
    }
    group(&dir.0, "memory.current", "106");
    b.pressure().unwrap();
    let prior = b.measure(&db).unwrap();
    assert_eq!(a.monitor(old.attempt, false), Ok(Capture::Suppress));
    assert_eq!(prior.assess(&db, 10, Check::Pressure), Err(Busy));
}

#[test]
fn a_slow_first_measurement_still_gets_a_retry() {
    let dir = setup();
    let owner = open(&dir.0);
    owner.clock.override_ms.set(None);
    let mut job = memory_job(&dir.0, 1);
    job.deadline_boot_ms = crate::broker::boot_ms() + 60_000;
    owner.reserve(&job).unwrap();
    HOOK.set(Some(|_| {
        std::thread::sleep(std::time::Duration::from_millis(1010))
    }));
    assert_eq!(owner.monitor(job.attempt, false), Ok(Capture::Keep));
}

#[test]
fn pool_connections_use_bounded_short_lock_retries() {
    let dir = setup();
    let db = open(&dir.0).db().unwrap();
    // SQLite clears its built-in busy timeout when the handler is installed.
    let timeout: i64 = db
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert_eq!(timeout, 0);
    assert!(retry_lock_with(0, |d| assert_eq!(
        d,
        std::time::Duration::from_millis(1)
    )));
    assert!(retry_lock(4999));
    assert!(!retry_lock(5000));
}
