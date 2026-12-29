use super::*;

#[test]
fn both_arms_get_only_the_pages_written_outside_the_group_limit() {
    // Every arm gets the same group limit of 60 out of a claim of 100.
    // If files are deleted, the group can still grow to 60, but no further.
    for (written, credit) in [(0, 0), (8, 8), (40, 40), (41, 40)] {
        let dir = setup();
        let a = open(&dir.0);
        let c = claim(&dir.0, 1, 100);
        group(&dir.0, "memory.max", "115");
        a.reserve(&c).unwrap();
        waiting(&a, c.attempt);
        assert_eq!(a.record_files(c.attempt, written, 101), Err(Group));
        let before = a.measure(&a.db().unwrap()).unwrap();
        a.record_files(c.attempt, written, 60).unwrap();
        let db = a.db().unwrap();
        assert_eq!(before.assess(&db, 10, Check::Pressure), Err(Busy));
        let bytes: u64 = db
            .query_row("SELECT bytes FROM initial_files", [], |r| r.get(0))
            .unwrap();
        assert!(bytes + 60 <= c.limits.ram_bytes);
        assert_eq!(bytes, credit);
        assert!(db.execute("DELETE FROM initial_files", []).is_err());
        usage(&dir.0, 10, 2, 0);
        let used = |n: u64| group(&dir.0, "memory.current", &n.to_string());
        used(credit + 12 + 1);
        assert_eq!(a.start(c.attempt), Err(Short(RamBytes, 1)));
        used(credit + 12);
        a.start(c.attempt).unwrap();
    }
}

#[test]
fn initial_files_cannot_hide_a_memory_emergency() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 100);
    group(&dir.0, "memory.max", "115");
    a.reserve(&c).unwrap();
    waiting(&a, c.attempt);
    a.record_files(c.attempt, 90, 10).unwrap();
    group(&dir.0, "memory.current", "106");
    let mut calls = 0;
    let result = worker::fresh(|| {
        calls += 1;
        a.start(c.attempt)
    });
    assert_eq!(result, Err(Emergency(RamBytes, 17)));
    assert_eq!(calls, 1);
}

#[test]
fn a_waiting_trial_rechecks_memory_after_a_peer_finishes_writing() {
    let dir = setup();
    group(&dir.0, "memory.max", "115");
    let (a, b) = (open(&dir.0), open(&dir.0));
    let (one, two) = (claim(&dir.0, 1, 50), claim(&dir.0, 2, 50));
    a.reserve(&one).unwrap();
    b.reserve(&two).unwrap();
    waiting(&a, one.attempt);
    b.prepare(two.attempt, "/user/jobs/two").unwrap();
    group(&dir.0, "two/cgroup.events", "populated 1");
    group(&dir.0, "two/memory.stat", "active_anon 0\ninactive_anon 0");
    group(&dir.0, "two/pids.current", "1");
    // Both copies are in memory. Only the second has been recorded.
    group(&dir.0, "memory.current", "60");
    b.record_files(two.attempt, 30, 20).unwrap();
    assert_eq!(b.record_files(one.attempt, 30, 20), Err(Ownership));
    let mut calls = 0;
    worker::fresh(|| {
        let result = b.start(two.attempt);
        calls += 1;
        if calls == 1 {
            assert_eq!(result, Err(Short(RamBytes, 30)));
            a.record_files(one.attempt, 30, 20).unwrap();
        }
        result
    })
    .unwrap();
    assert_eq!(calls, 2);
    a.start(one.attempt).unwrap();
}

#[test]
fn a_new_claim_rechecks_a_pause_during_a_peer_write() {
    let dir = setup();
    group(&dir.0, "memory.max", "115");
    let (a, b) = (open(&dir.0), open(&dir.0));
    let one = claim(&dir.0, 1, 96);
    a.reserve(&one).unwrap();
    waiting(&a, one.attempt);
    group(&dir.0, "memory.current", "95");
    let two = claim(&dir.0, 2, 4);
    let mut calls = 0;
    worker::fresh(|| {
        let result = b.reserve(&two);
        calls += 1;
        if calls == 1 {
            assert_eq!(result, Err(Paused(RamBytes, 16)));
            a.record_files(one.attempt, 95, 1).unwrap();
        }
        result
    })
    .unwrap();
    assert_eq!(calls, 2);
}

#[test]
fn two_large_projects_fit_exactly_across_controllers() {
    let dir = files();
    let mut p = policy();
    let ram = 256 << 20;
    p.ceilings.ram_bytes = 2 * ram;
    initialize(&dir.0, &p, &fake(&dir.0)).unwrap();
    write(
        &dir.0,
        "proc/meminfo",
        "MemTotal: 1048576 kB\nMemAvailable: 1048576 kB\n",
    );
    group(&dir.0, "memory.max", &(2 * ram + 15).to_string());
    let (a, b) = (open(&dir.0), open(&dir.0));
    // 20,000 files with 96 MiB of content on a 4 KiB page host.
    let allocated = 163_790_848;
    let cap = ram - 184_516_608;
    for (i, (owner, name)) in [(&a, "one"), (&b, "two")].into_iter().enumerate() {
        let mut c = memory_job(&dir.0, i as u8);
        c.limits.ram_bytes = ram;
        let job = format!("{PARENT}/{name}");
        owner.reserve(&c).unwrap();
        owner.prepare(c.attempt, &job).unwrap();
        for (file, value) in [
            ("cgroup.events", "populated 1"),
            ("memory.stat", "active_anon 0\ninactive_anon 0"),
            ("pids.current", "1"),
        ] {
            group(&dir.0, &format!("{name}/{file}"), value);
        }
        group(
            &dir.0,
            "memory.current",
            &((i as u64 + 1) * allocated).to_string(),
        );
        owner.record_files(c.attempt, allocated, cap).unwrap();
        owner.start(c.attempt).unwrap();
    }
    assert_eq!(b.order().unwrap().len(), 2);
}

#[test]
fn a_crash_cannot_create_or_transfer_file_credit() {
    for after in [false, true] {
        let dir = setup();
        group(&dir.0, "memory.max", "115");
        let status = child(&dir.0, "initial_files")
            .env("ADMISSION_KILL", format!("initial_files-{after}"))
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9));
        let b = open(&dir.0);
        let next = claim(&dir.0, 2, 50);
        if after {
            b.reserve(&next).unwrap();
            b.release(next.attempt).unwrap();
        } else {
            assert_eq!(b.reserve(&next), Err(Short(RamBytes, 30)));
        }
        group(&dir.0, "one/cgroup.events", "populated 0");
        assert!(b.order().unwrap().is_empty());
        // Unrelated usage of the same size remains after recovery.
        assert_eq!(b.reserve(&claim(&dir.0, 3, 100)), Err(Short(RamBytes, 30)));
        group(&dir.0, "memory.current", "0");
        let c = claim(&dir.0, 4, 100);
        b.reserve(&c).unwrap();
        group(&dir.0, "memory.current", "30");
        assert_eq!(
            b.prepare(c.attempt, "/user/jobs/new"),
            Err(Short(RamBytes, 30))
        );
    }
}

#[test]
fn a_live_version_six_pool_is_left_intact() {
    let dir = setup();
    let a = open(&dir.0);
    let c = claim(&dir.0, 1, 100);
    a.reserve(&c).unwrap();
    waiting(&a, c.attempt);
    a.start(c.attempt).unwrap();
    let db = a.db().unwrap();
    db.execute_batch("DROP TABLE initial_files; PRAGMA user_version=6")
        .unwrap();
    drop(db);
    let path = dir.0.join(DATABASE);
    let before = fs::read(&path).unwrap();
    let error = Controller::on(&dir.0, fake(&dir.0)).err().unwrap();
    assert_eq!(error, Version);
    assert!(error.to_string().contains("create a new pool"));
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(a.computer.populated(JOB).unwrap());
}
