use super::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mfb-broker-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("runner.sqlite3")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn id(n: u8) -> Id {
    Id::of(&[n])
}
fn terms() -> Terms {
    Terms {
        scope: Scope {
            principal: id(1),
            plan: id(2),
            attempt: id(3),
            data: id(4),
            purpose: Purpose::Evaluation,
            route: Route {
                provider: id(5),
                account: id(6),
                destination: id(7),
                harness_build: id(8),
                model_controls: id(9),
                billing: Billing::Api,
            },
        },
        window: id(10),
        plan_limit: 500_000,
        account_limit: 500_000,
        allowance: 500_000,
        max_calls: 8,
        deadline_boot_ms: 200,
        settle_by_boot_ms: 210,
    }
}
fn session(t: Terms) -> Session {
    Session {
        route: t.scope.route,
        window: t.window,
        expires_boot_ms: 150,
        guaranteed_through_ms: 210,
        proof: Some(match t.scope.route.billing {
            Billing::Api => Enforcement::Metered {
                per_request_micros: 500_000,
            },
            Billing::Subscription => Enforcement::IncludedOnly,
        }),
    }
}
fn request(t: Terms, n: u8, bound: i64) -> Request {
    Request {
        scope: t.scope,
        request: id(n),
        worst_case: bound,
    }
}
fn reply(n: u8, charge: Charge) -> Simulated {
    Simulated::Reply {
        provider_key: id(n),
        charge,
    }
}
fn evidence(req: Request, n: u8, charge: Charge) -> Receipt {
    Receipt {
        operation: req.operation(),
        route: req.scope.route,
        provider_key: id(n),
        charge,
    }
}
fn reserve(b: &Broker, t: Terms) -> Result<Lease> {
    b.reserve(t, b.approve(t, true, true)?)
}
fn login(b: &Broker, t: Terms) {
    b.state().unwrap().time = Some(100);
    b.sign_in(session(t)).unwrap();
}
fn start(t: Terms) -> (Scratch, Broker) {
    let dir = Scratch::new();
    let b = Broker::create(&dir.0, id(0)).unwrap();
    login(&b, t);
    (dir, b)
}

#[test]
fn capped_dispatch_reconciles_once() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let second = request(t, 2, 200_000);
    let third = request(t, 3, 150_000);
    assert_eq!(
        b.infer(
            &lease,
            request(t, 1, 180_000),
            reply(1, Charge::Billed(180_000))
        ),
        Ok(Charge::Billed(180_000))
    );
    assert_eq!(
        b.infer(&lease, second, Simulated::Lost),
        Err(Error::Uncertain)
    );
    assert_eq!(
        b.infer(&lease, second, Simulated::Lost),
        Err(Error::Duplicate)
    );
    assert_eq!(
        b.infer(&lease, third, Simulated::Lost),
        Err(Error::Exhausted)
    );
    assert_eq!(b.entry(second.operation()).unwrap().cost_usd_micros(), None);
    assert_eq!(b.calls(), Ok(2));
    let receipt = evidence(second, 2, Charge::Billed(130_000));
    b.reconcile(receipt).unwrap();
    b.reconcile(receipt).unwrap();
    assert_eq!(
        b.entry(second.operation()).unwrap().cost_usd_micros(),
        Some(130_000)
    );
    b.infer(&lease, third, reply(3, Charge::Billed(150_000)))
        .unwrap();
    b.revoke(&lease).unwrap();
    let mut next = t;
    next.scope.attempt = id(11);
    next.allowance = 40_001;
    assert_eq!(reserve(&b, next).err(), Some(Error::Exhausted));
    next.allowance = 40_000;
    reserve(&b, next).unwrap();
    assert_eq!(b.calls(), Ok(3));
}

#[test]
fn untrusted_policy_is_not_consent() {
    let t = terms();
    let (_dir, b) = start(t);
    for flags in [(false, true), (true, false), (false, false)] {
        assert_eq!(b.approve(t, flags.0, flags.1).err(), Some(Error::Denied));
    }
    let consent = b.approve(t, true, true).unwrap();
    b.sign_out().unwrap();
    login(&b, t);
    assert_eq!(b.reserve(t, consent).err(), Some(Error::Denied));
    let mut changed = t;
    changed.max_calls += 1;
    assert_eq!(
        b.reserve(changed, b.approve(t, true, true).unwrap()).err(),
        Some(Error::Denied)
    );
    let lease = reserve(&b, t).unwrap();
    let other = id(77);
    let scope = t.scope;
    for altered in [
        Scope {
            principal: other,
            ..scope
        },
        Scope {
            plan: other,
            ..scope
        },
        Scope {
            attempt: other,
            ..scope
        },
        Scope {
            data: other,
            ..scope
        },
        Scope {
            purpose: Purpose::Pilot,
            ..scope
        },
        Scope {
            route: Route {
                destination: other,
                ..scope.route
            },
            ..scope
        },
        Scope {
            route: Route {
                model_controls: other,
                ..scope.route
            },
            ..scope
        },
        Scope {
            route: Route {
                harness_build: other,
                ..scope.route
            },
            ..scope
        },
        Scope {
            route: Route {
                account: other,
                ..scope.route
            },
            ..scope
        },
        Scope {
            route: Route {
                provider: other,
                ..scope.route
            },
            ..scope
        },
        Scope {
            route: Route {
                billing: Billing::Subscription,
                ..scope.route
            },
            ..scope
        },
    ] {
        let req = Request {
            scope: altered,
            ..request(t, 1, 1)
        };
        assert_eq!(b.infer(&lease, req, Simulated::Lost), Err(Error::Denied));
    }
    b.revoke(&lease).unwrap();
    assert_eq!(
        b.infer(&lease, request(t, 1, 1), Simulated::Lost),
        Err(Error::Revoked)
    );
    assert_eq!(reserve(&b, t).err(), Some(Error::Duplicate));
    assert_eq!(b.calls(), Ok(0));
    assert!(b.journal(None).unwrap().is_empty());
}

#[test]
fn subscription_never_falls_back_to_credits() {
    let mut t = terms();
    t.scope.route.billing = Billing::Subscription;
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 7);
    let mut auth = session(t);
    for proof in [
        None,
        Some(Enforcement::Metered {
            per_request_micros: 100,
        }),
    ] {
        auth.proof = proof;
        b.refresh(auth).unwrap();
        assert_eq!(
            b.infer(&lease, req, Simulated::Lost),
            Err(Error::Unenforceable)
        );
    }
    auth = session(t);
    auth.guaranteed_through_ms = 209;
    b.refresh(auth).unwrap();
    assert_eq!(
        b.infer(&lease, req, Simulated::Lost),
        Err(Error::Unenforceable)
    );
    assert_eq!(b.calls(), Ok(0));
    b.refresh(session(t)).unwrap();
    b.infer(&lease, req, reply(1, Charge::Included(4))).unwrap();
    let e = b.entry(req.operation()).unwrap();
    assert_eq!(e.cost_usd_micros(), None);
    assert_eq!(e.status, Status::Settled(Charge::Included(4)));
    // No account balance, reset or unrelated traffic enters this receipt.
    assert_eq!(
        b.infer(&lease, request(t, 2, 7), reply(2, Charge::Billed(1))),
        Err(Error::Quarantined)
    );
    assert_eq!(
        b.infer(&lease, request(t, 3, 1), Simulated::Lost),
        Err(Error::Quarantined)
    );
    assert_eq!(b.calls(), Ok(2));
}

#[test]
fn expiry_renewal_drift_and_throttle() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 2);
    b.state().unwrap().time = Some(150);
    assert_eq!(b.infer(&lease, req, Simulated::Lost), Err(Error::Expired));
    let mut fresh = session(t);
    fresh.expires_boot_ms = 250;
    fresh.proof = None;
    b.refresh(fresh).unwrap();
    assert_eq!(
        b.infer(&lease, req, Simulated::Lost),
        Err(Error::Unenforceable)
    );
    fresh.proof = Some(Enforcement::Metered {
        per_request_micros: 1,
    });
    b.refresh(fresh).unwrap();
    assert_eq!(
        b.infer(&lease, req, Simulated::Lost),
        Err(Error::Unenforceable)
    );
    assert_eq!(b.calls(), Ok(0));
    fresh.proof = session(t).proof;
    b.refresh(fresh).unwrap();
    assert_eq!(
        b.infer(
            &lease,
            req,
            Simulated::Throttled {
                retry_at_boot_ms: 180
            }
        ),
        Err(Error::Throttled(180))
    );
    let second = request(t, 2, 2);
    assert_eq!(
        b.infer(&lease, second, Simulated::Lost),
        Err(Error::Throttled(180))
    );
    assert_eq!(b.calls(), Ok(1));
    b.state().unwrap().time = Some(180);
    b.infer(&lease, second, reply(2, Charge::Billed(2)))
        .unwrap();
    b.state().unwrap().time = Some(200);
    assert_eq!(
        b.infer(&lease, request(t, 3, 1), Simulated::Lost),
        Err(Error::Expired)
    );
    assert_eq!(b.calls(), Ok(2));
    // Provider refusal alone is not evidence of a zero charge.
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Uncertain);
}

#[test]
fn account_substitution_stops_dispatch_and_requires_new_plan() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let mut changed = t;
    changed.scope.route.account = id(11);
    changed.scope.attempt = id(22);
    assert_eq!(b.refresh(session(changed)), Err(Error::Denied));
    login(&b, changed);
    assert_eq!(
        b.infer(&lease, request(t, 1, 1), Simulated::Lost),
        Err(Error::Revoked)
    );
    assert_eq!(reserve(&b, changed).err(), Some(Error::Denied));
    assert_eq!(b.calls(), Ok(0));
    changed.scope.plan = id(33);
    reserve(&b, changed).unwrap();
}

#[test]
fn race_for_last_reservation_and_last_call() {
    let mut t = terms();
    t.max_calls = 1;
    let (dir, b) = start(t);
    assert!(matches!(Broker::resume(&dir.0, id(0)), Err(Error::Busy)));
    let barrier = std::sync::Barrier::new(2);
    let mut other = t;
    other.scope.attempt = id(90);
    other.scope.plan = id(91);
    let mut results = std::thread::scope(|s| {
        let launch = |terms| {
            let b = &b;
            let barrier = &barrier;
            s.spawn(move || {
                barrier.wait();
                reserve(b, terms)
            })
        };
        let a = launch(t);
        let c = launch(other);
        [a.join().unwrap(), c.join().unwrap()]
    });
    if results[0].is_err() {
        results.swap(0, 1);
    }
    let [lease, denied] = results;
    assert_eq!(denied.err(), Some(Error::Exhausted));
    let lease = lease.unwrap();
    let results = std::thread::scope(|s| {
        let launch = |n| {
            let barrier = &barrier;
            let lease = &lease;
            let b = &b;
            s.spawn(move || {
                barrier.wait();
                b.infer(
                    lease,
                    request(lease.terms, n, 1),
                    reply(n, Charge::Billed(1)),
                )
            })
        };
        let a = launch(1);
        let c = launch(2);
        [a.join().unwrap(), c.join().unwrap()]
    });
    assert!(results.contains(&Ok(Charge::Billed(1))));
    assert!(results.contains(&Err(Error::Exhausted)));
    assert_eq!(b.calls(), Ok(1));
}

#[test]
fn receipts_are_immutable_and_late_conflicts_freeze_released_pools() {
    let mut t = terms();
    t.allowance = 100;
    let (dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let first = request(t, 1, 50);
    b.infer(&lease, first, reply(1, Charge::Billed(20)))
        .unwrap();
    b.revoke(&lease).unwrap();
    let mut next = t;
    next.scope.attempt = id(12);
    let active = reserve(&b, next).unwrap();
    let mut swapped = evidence(first, 1, Charge::Billed(21));
    swapped.route.account = id(88);
    assert_eq!(b.reconcile(swapped), Err(Error::Denied));
    assert_eq!(
        b.reconcile(evidence(first, 1, Charge::Billed(21))),
        Err(Error::Quarantined)
    );
    assert_eq!(
        b.infer(&active, request(next, 2, 5), Simulated::Lost),
        Err(Error::Quarantined)
    );
    assert_eq!(b.calls(), Ok(1));
    drop(b);
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    login(&b, t);
    next.scope.plan = id(55);
    next.scope.attempt = id(13);
    assert_eq!(reserve(&b, next).err(), Some(Error::Quarantined));
    assert_eq!(
        b.entry(first.operation()).unwrap().status,
        Status::Quarantined
    );
    let s = b.state().unwrap();
    let db = &s.store.db;
    assert_eq!(
        db.query_row("SELECT count(*) FROM receipt", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    for sql in [
        "UPDATE lease SET attempt='replacement'",
        "UPDATE lease SET revoked=0",
        "DELETE FROM lease",
        "UPDATE claim SET amount=1",
        "DELETE FROM claim",
        "UPDATE claim SET release_proof='different'",
        "UPDATE pool SET ceiling=1",
        "UPDATE receipt SET units=1",
        "DELETE FROM receipt",
        "INSERT OR REPLACE INTO receipt SELECT * FROM receipt",
        "INSERT OR REPLACE INTO claim SELECT * FROM claim",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
}

#[test]
fn overcharge_and_cross_request_reuse_stay_visible() {
    for (key, charge) in [(1, Charge::Billed(40)), (2, Charge::Billed(999))] {
        let t = terms();
        let (_dir, b) = start(t);
        let lease = reserve(&b, t).unwrap();
        b.infer(&lease, request(t, 1, 50), reply(1, Charge::Billed(40)))
            .unwrap();
        let second = request(t, 2, 50);
        assert_eq!(
            b.infer(&lease, second, reply(key, charge)),
            Err(Error::Quarantined)
        );
        assert_eq!(
            b.entry(second.operation()).unwrap().status,
            Status::Quarantined
        );
        assert_eq!(
            b.journal(None)
                .unwrap()
                .iter()
                .filter(|e| e.status == Status::Quarantined)
                .count(),
            if key == 1 { 2 } else { 1 }
        );
    }
}

#[test]
fn abrupt_exit_reconciles_twice_without_replay() {
    let t = terms();
    let req = request(t, 1, 50);
    // A separate test process exits without unwinding, leaving the directory
    // lock and the SQLite handle to the OS. No test hooks in the writer.
    if let Some(dir) = std::env::var_os("MFB_TEST_BROKER_CHILD") {
        let b = Broker::create(Path::new(&dir), id(0)).unwrap();
        login(&b, t);
        let lease = reserve(&b, t).unwrap();
        match std::env::var("MFB_TEST_STAGE").unwrap().as_str() {
            "reserved" => (),
            "intent" => b.state().unwrap().store.dispatch(&lease, req, 100).unwrap(),
            "sent" => assert_eq!(b.infer(&lease, req, Simulated::Lost), Err(Error::Uncertain)),
            "settled" => {
                b.infer(&lease, req, reply(1, Charge::Billed(25))).unwrap();
            }
            _ => panic!(),
        }
        std::process::exit(73);
    }
    for stage in ["reserved", "intent", "sent", "settled"] {
        let dir = Scratch::new();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "broker::tests::abrupt_exit_reconciles_twice_without_replay",
            ])
            .env_clear()
            .env("MFB_TEST_BROKER_CHILD", &dir.0)
            .env("MFB_TEST_STAGE", stage)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(73), "{output:?}");
        let mut next = t;
        next.scope.attempt = id(33);
        for _ in 0..2 {
            let b = Broker::resume(&dir.0, id(0)).unwrap();
            assert_eq!(b.approve(t, true, true).err(), Some(Error::Denied));
            login(&b, t);
            assert_eq!(reserve(&b, t).err(), Some(Error::Duplicate));
            let journal = b.journal(None).unwrap();
            match stage {
                "reserved" => assert!(journal.is_empty()),
                "settled" => assert_eq!(journal[0].cost_usd_micros(), Some(25)),
                _ => {
                    assert_eq!(journal[0].status, Status::Uncertain);
                    assert_eq!(reserve(&b, next).err(), Some(Error::Exhausted));
                }
            }
            assert_eq!(b.calls(), Ok(0));
        }
        let b = Broker::resume(&dir.0, id(0)).unwrap();
        login(&b, t);
        if matches!(stage, "sent" | "intent") {
            b.reconcile(evidence(req, 1, Charge::Billed(25))).unwrap();
        }
        if stage != "reserved" {
            next.allowance -= 25;
        }
        reserve(&b, next).unwrap();
        assert_eq!(b.calls(), Ok(0));
    }
}

#[test]
fn private_storage_rejects_rebinding_and_schema_drift() {
    let (dir, b) = start(terms());
    assert_eq!(dir.file().metadata().unwrap().mode() & 0o777, 0o600);
    drop(b);
    assert!(Broker::resume(&dir.0, id(9)).is_err());
    assert!(Broker::create(&dir.0, id(0)).is_err());
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Broker::resume(&dir.0, id(0)).is_err());
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
    fs::hard_link(dir.file(), dir.0.join("alias")).unwrap();
    assert!(Broker::resume(&dir.0, id(0)).is_err());
    fs::remove_file(dir.0.join("alias")).unwrap();
    std::os::unix::fs::symlink(&dir.0, dir.0.join("alias")).unwrap();
    assert!(Broker::resume(&dir.0.join("alias"), id(0)).is_err());
    let change = |sql: &str| {
        rusqlite::Connection::open(dir.file())
            .unwrap()
            .execute_batch(sql)
            .unwrap()
    };
    change("PRAGMA user_version=900");
    assert!(matches!(Broker::resume(&dir.0, id(0)), Err(Error::Version)));
    change("PRAGMA user_version=2; DROP TRIGGER fence_lease");
    assert!(matches!(Broker::resume(&dir.0, id(0)), Err(Error::Version)));
}

#[test]
fn migrate_only_empty_v1_under_exclusive_lock() {
    for populated in [true, false] {
        let dir = Scratch::new();
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.file())
            .unwrap();
        let db = rusqlite::Connection::open(dir.file()).unwrap();
        db.execute_batch(storage::V1).unwrap();
        if populated {
            db.execute("INSERT INTO pool VALUES ('old','bytes',100,0)", [])
                .unwrap();
        }
        drop(db);
        let source = fs::read(dir.file()).unwrap();
        assert!(matches!(Broker::resume(&dir.0, id(0)), Err(Error::Version)));
        if populated {
            assert!(matches!(
                Broker::migrate_empty_v1(&dir.0, id(0)),
                Err(Error::Version)
            ));
            assert_eq!(fs::read(dir.file()).unwrap(), source);
            continue;
        }
        // A failed staging attempt must not replace the source or erase debris.
        let old = dir.0.join("runner.new");
        fs::write(&old, b"old").unwrap();
        assert!(Broker::migrate_empty_v1(&dir.0, id(0)).is_err());
        assert_eq!(fs::read(dir.file()).unwrap(), source);
        assert_eq!(fs::read(&old).unwrap(), b"old");
        fs::remove_file(old).unwrap();
        let b = Broker::migrate_empty_v1(&dir.0, id(0)).unwrap();
        let digest: String = b
            .state()
            .unwrap()
            .store
            .db
            .query_row("SELECT migrated_from_digest FROM coordinator", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(digest, Id::of(&source).hex());
        drop(b);
        Broker::resume(&dir.0, id(0)).unwrap();
    }
}

#[test]
fn zero_budget_overflow_and_malformed_evidence_fail_closed() {
    let t = terms();
    let (_dir, b) = start(t);
    for denied in [
        Terms { allowance: 0, ..t },
        Terms {
            account_limit: 0,
            ..t
        },
        Terms { plan_limit: 0, ..t },
        Terms { max_calls: 0, ..t },
    ] {
        assert_eq!(reserve(&b, denied).err(), Some(Error::Unenforceable));
    }
    let lease = reserve(&b, t).unwrap();
    for bound in [-1, 0, i64::MAX] {
        assert_eq!(
            b.infer(&lease, request(t, 1, bound), Simulated::Lost),
            Err(Error::Unenforceable)
        );
    }
    assert_eq!(b.calls(), Ok(0));
    for (n, charge) in [(1, Charge::Billed(-1)), (2, Charge::ProvenUnsent)] {
        let req = request(t, n, 50);
        assert_eq!(
            b.infer(&lease, req, reply(n, charge)),
            Err(Error::Uncertain)
        );
        assert_eq!(b.entry(req.operation()).unwrap().status, Status::Uncertain);
    }
    b.revoke(&lease).unwrap();
    let s = b.state().unwrap();
    assert!(
        s.store
            .db
            .execute("UPDATE claim SET release_proof='premature'", [])
            .is_err()
    );
}

#[test]
fn replay_is_paginated_and_has_no_transport_side_effects() {
    let t = Terms {
        max_calls: 130,
        ..terms()
    };
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    for n in 0..130 {
        b.infer(&lease, request(t, n, 1), reply(n, Charge::Billed(1)))
            .unwrap();
    }
    let first = b.journal(None).unwrap();
    assert_eq!(first.len(), 128);
    let second = b.journal(Some(first.last().unwrap().operation)).unwrap();
    assert_eq!(second.len(), 2);
    assert!(
        b.journal(Some(second.last().unwrap().operation))
            .unwrap()
            .is_empty()
    );
    assert_eq!(b.calls(), Ok(130));
}

/// Test-only pipe framing. The worker can request one prebound operation.
/// Neither the auth session, request identity nor receipt comes from the pipe.
fn handle_frame(b: &Broker, lease: &Lease, req: Request, frame: &[u8]) -> Result<Charge> {
    if frame != b"infer" {
        return Err(Error::Denied);
    }
    b.infer(lease, req, reply(1, Charge::Billed(1)))
}

#[test]
fn scope_is_bound_by_supervisor() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    for frame in [
        b"exec".as_slice(),
        b"refresh",
        b"infer\0",
        b"receipt",
        &[0; 1024],
    ] {
        assert_eq!(
            handle_frame(&b, &lease, request(t, 1, 5), frame),
            Err(Error::Denied)
        );
    }
    assert_eq!(b.calls(), Ok(0));
    assert!(b.journal(None).unwrap().is_empty());
}

#[test]
#[ignore = "lab only, requires Bubblewrap and unprivileged Linux namespaces"]
fn separate_worker_namespace() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let t = terms();
    let (dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 5);
    let marker = dir.0.join("marker");
    const CANARY: &[u8] = b"synthetic-private-marker";
    fs::write(&marker, CANARY).unwrap();
    assert!(dir.file().exists() && marker.exists());
    // Give the worker the exact lab paths, so success doesn't depend on
    // guessing a name. No HOME, host account files, arbitrary sockets or PATH.
    let mut child = Command::new("/usr/bin/timeout")
        .env_clear()
        .args([
            "15s",
            "/usr/bin/bwrap",
            "--die-with-parent",
            "--new-session",
            "--unshare-all",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--clearenv",
            "/bin/sh",
            "-eu",
            "-c",
            r#"
                test ! -e "$1" && test ! -e "$2" || exit 4
                test -z "${HOME-}" && test -z "${CODEX_HOME-}" || exit 5
                for frame in exec refresh receipt infer infer infer; do
                    printf '%s\n' "$frame"
                    read -r answer
                    case "$answer" in denied|accepted) ;; *) exit 6 ;; esac
                done
            "#,
            "fixture",
        ])
        .arg(&marker)
        .arg(dir.file())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    for (index, expected) in [
        Err(Error::Denied),
        Err(Error::Denied),
        Err(Error::Denied),
        Ok(Charge::Billed(1)),
        Err(Error::Duplicate),
        Err(Error::Revoked),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 5 {
            b.revoke(&lease).unwrap();
        }
        let mut frame = Vec::new();
        (&mut output)
            .take(32)
            .read_until(b'\n', &mut frame)
            .unwrap();
        assert_eq!(frame.pop(), Some(b'\n'));
        let result = handle_frame(&b, &lease, req, &frame);
        assert_eq!(result, expected);
        writeln!(
            input,
            "{}",
            if result.is_ok() { "accepted" } else { "denied" }
        )
        .unwrap();
    }
    drop(input);
    let finished = child.wait_with_output().unwrap();
    assert!(
        finished.status.success() && finished.stderr.is_empty(),
        "{finished:?}"
    );
    assert_eq!(b.calls(), Ok(1));
    assert_eq!(b.journal(None).unwrap().len(), 1);
    drop(b);
    let bytes = fs::read(dir.file()).unwrap();
    assert!(!bytes.windows(CANARY.len()).any(|part| part == CANARY));
}

#[test]
fn expired_lease_releases_only_after_settlement() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 50);
    assert_eq!(b.infer(&lease, req, Simulated::Lost), Err(Error::Uncertain));
    b.state().unwrap().time = Some(201);
    let mut fresh = session(t);
    fresh.expires_boot_ms = 400;
    fresh.guaranteed_through_ms = 400;
    b.refresh(fresh).unwrap();
    let mut next = Terms {
        deadline_boot_ms: 300,
        settle_by_boot_ms: 310,
        ..t
    };
    next.scope.attempt = id(24);
    assert_eq!(reserve(&b, next).err(), Some(Error::Exhausted));
    b.reconcile(evidence(req, 1, Charge::Billed(20))).unwrap();
    next.allowance -= 20;
    reserve(&b, next).unwrap();
    assert_eq!(b.calls(), Ok(1));
}

#[test]
fn duplicate_receipt_checks_fields_even_if_digest_matches() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 50);
    let receipt = evidence(req, 1, Charge::Billed(25));
    b.infer(&lease, req, reply(1, receipt.charge)).unwrap();
    // Simulate a broken earlier writer that reused the digest for other fields.
    b.state()
        .unwrap()
        .store
        .db
        .execute_batch(
            "DROP TRIGGER immutable_receipt; UPDATE receipt SET usd_micros=24, units=24;",
        )
        .unwrap();
    assert_eq!(b.reconcile(receipt), Err(Error::Storage));
    assert_eq!(b.calls(), Ok(1));
}
