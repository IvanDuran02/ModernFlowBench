use super::*;

fn plan() -> Subscription {
    let scope = terms().scope;
    Subscription {
        principal: scope.principal,
        plan: scope.plan,
        data: scope.data,
        purpose: scope.purpose,
        route: Route {
            billing: Billing::Subscription,
            ..scope.route
        },
        calls_per_attempt: 2,
        broken_per_attempt: 0,
        plan_calls: 4,
        timeout_seconds: 10,
        provider_wait_seconds: None,
    }
}

fn window(plan: Subscription, number: u8) -> Session {
    Session {
        route: plan.route,
        window: id(number),
        expires_boot_ms: 1_000_000,
        proof: None,
        guaranteed_through_ms: 0,
    }
}

fn at(b: &Broker, now: i64) {
    b.state().unwrap().time = Some(now);
}

fn start_plan(p: Subscription) -> (Scratch, Broker, Lease) {
    let dir = Scratch::new();
    let b = Broker::create(&dir.0, id(0)).unwrap();
    at(&b, 100);
    b.sign_in(window(p, 10)).unwrap();
    b.approve_subscription(p, true, true, true).unwrap();
    let lease = b.reserve_subscription(p, id(11)).unwrap();
    (dir, b, lease)
}

fn call(lease: &Lease, n: u8) -> Request {
    request(lease.terms(), n, 1)
}

fn rate(at: Option<i64>) -> Simulated {
    Simulated::Refused(Refusal::Rate {
        retry_at_boot_ms: at,
    })
}

fn empty(reset_boot_ms: Option<i64>) -> Simulated {
    Simulated::Refused(Refusal::Allowance { reset_boot_ms })
}

#[test]
fn approval_needs_both_grants_and_an_exact_subscription() {
    let p = plan();
    let dir = Scratch::new();
    let b = Broker::create(&dir.0, id(0)).unwrap();
    at(&b, 100);
    assert_eq!(
        b.approve_subscription(p, true, true, true),
        Err(Error::Denied)
    );
    b.sign_in(window(p, 10)).unwrap();
    for (disclose, consume, resend) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        assert_eq!(
            b.approve_subscription(p, disclose, consume, resend),
            Err(Error::Denied)
        );
        assert_eq!(b.reserve_subscription(p, id(1)).err(), Some(Error::Denied));
    }
    for bad in [
        Subscription {
            calls_per_attempt: 0,
            ..p
        },
        Subscription { plan_calls: 1, ..p },
        Subscription {
            broken_per_attempt: 3,
            ..p
        },
        Subscription {
            broken_per_attempt: -1,
            ..p
        },
        Subscription {
            broken_per_attempt: 11,
            plan_calls: 13,
            ..p
        },
        Subscription {
            calls_per_attempt: 10_001,
            plan_calls: 10_001,
            ..p
        },
        Subscription {
            timeout_seconds: 0,
            ..p
        },
        Subscription {
            timeout_seconds: 86_341,
            ..p
        },
        Subscription {
            route: terms().scope.route,
            ..p
        },
    ] {
        assert_eq!(
            b.approve_subscription(bad, true, true, true),
            Err(Error::Unenforceable)
        );
    }
    b.approve_subscription(p, true, true, true).unwrap();
    for change in [
        Subscription {
            principal: id(33),
            ..p
        },
        Subscription { data: id(33), ..p },
        Subscription {
            purpose: Purpose::Authoring,
            ..p
        },
        Subscription { plan_calls: 5, ..p },
        Subscription {
            broken_per_attempt: 1,
            ..p
        },
        Subscription {
            calls_per_attempt: 1,
            ..p
        },
        Subscription {
            timeout_seconds: 11,
            ..p
        },
        Subscription {
            route: Route {
                destination: id(33),
                ..p.route
            },
            ..p
        },
    ] {
        assert_eq!(
            b.reserve_subscription(change, id(11)).err(),
            Some(Error::Denied)
        );
        assert_eq!(
            b.approve_subscription(change, true, true, true),
            Err(Error::Denied)
        );
    }
    let lease = b.reserve_subscription(p, id(11)).unwrap();
    assert_eq!(b.validate_new_lease(&lease, 1, 400), Err(Error::Denied));
    assert_eq!(
        b.reserve_subscription(p, id(11)).err(),
        Some(Error::Duplicate)
    );
    for bound in [0, 2] {
        assert_eq!(
            b.infer(&lease, request(lease.terms(), 1, bound), LOST),
            Err(Error::Unenforceable)
        );
    }
    assert_eq!(b.calls(), Ok(0));
}

#[test]
fn subscription_expiry_drift_and_per_use_evidence_stop_dispatch() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let req = call(&lease, 1);
    let auth = window(p, 10);
    b.refresh(Session {
        expires_boot_ms: 100,
        ..auth
    })
    .unwrap();
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Expired));
    assert_eq!(
        b.reserve_subscription(p, id(55)).err(),
        Some(Error::Expired)
    );
    b.refresh(Session {
        proof: session(terms()).proof,
        ..auth
    })
    .unwrap();
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Unenforceable));
    assert_eq!(
        b.end_window(p.route, id(10), None),
        Err(Error::Unenforceable)
    );
    assert_eq!(
        b.reserve_subscription(p, id(55)).err(),
        Some(Error::Unenforceable)
    );
    b.refresh(auth).unwrap();
    let changed = Subscription {
        route: Route {
            account: id(99),
            ..p.route
        },
        ..p
    };
    assert_eq!(b.refresh(window(changed, 12)), Err(Error::Denied));
    b.sign_in(window(changed, 12)).unwrap();
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Revoked));
    assert_eq!(b.reserve_subscription(p, id(13)).err(), Some(Error::Denied));
    assert_eq!(
        b.reserve_subscription(changed, id(13)).err(),
        Some(Error::Denied)
    );
    assert_eq!(
        b.approve_subscription(changed, true, true, true),
        Err(Error::Denied)
    );
    b.approve_subscription(
        Subscription {
            plan: id(44),
            ..changed
        },
        true,
        true,
        true,
    )
    .unwrap();
    assert_eq!(b.calls(), Ok(0));
}

#[test]
fn approval_survives_reset_but_plan_usage_and_old_leases_do_not_reset() {
    let p = plan();
    let (dir, b, lease) = start_plan(p);
    let first = call(&lease, 1);
    assert_eq!(
        b.infer(&lease, first, demand(1, 300)),
        Ok(Charge::Included(300))
    );
    let refused = call(&lease, 2);
    assert_eq!(
        b.infer(&lease, refused, empty(Some(500))),
        Err(Error::Allowance(Some(500)))
    );
    assert_eq!(
        b.entry(refused.operation()).unwrap().status,
        Status::Refused
    );
    at(&b, 600);
    assert_eq!(
        b.infer(&lease, call(&lease, 3), LOST),
        Err(Error::Allowance(Some(500)))
    );
    assert_eq!(
        b.reserve_subscription(p, id(12)).err(),
        Some(Error::Allowance(Some(500)))
    );
    assert_eq!(b.calls(), Ok(2));
    b.sign_out().unwrap();
    b.sign_in(window(p, 12)).unwrap();
    assert_eq!(b.infer(&lease, call(&lease, 4), LOST), Err(Error::Revoked));
    let next = b.reserve_subscription(p, id(13)).unwrap();
    assert_eq!(next.window(), id(12));
    assert_eq!(
        b.infer(&next, call(&next, 1), demand(2, 0)),
        Ok(Charge::Included(0))
    );
    drop(b);

    let b = Broker::resume(&dir.0, id(0)).unwrap();
    at(&b, 800);
    assert_eq!(b.reserve_subscription(p, id(14)).err(), Some(Error::Denied));
    b.sign_in(window(p, 10)).unwrap();
    assert_eq!(
        b.reserve_subscription(p, id(14)).err(),
        Some(Error::Allowance(Some(500)))
    );
    b.sign_out().unwrap();
    b.sign_in(window(p, 14)).unwrap();
    let last = b.reserve_subscription(p, id(14)).unwrap();
    assert_eq!(
        b.infer(&last, call(&last, 1), demand(3, 0)),
        Ok(Charge::Included(0))
    );
    b.revoke(&last).unwrap();
    // Three accepted calls (including two with zero reported usage). One
    // slot remains, too little to reserve the full next two-call attempt.
    assert_eq!(
        b.reserve_subscription(p, id(15)).err(),
        Some(Error::Exhausted)
    );
    assert_eq!(b.calls(), Ok(1));
    let entry = b.entry(first.operation()).unwrap();
    assert_eq!(entry.reserved_units, 1);
    assert_eq!(entry.status, Status::Settled(Charge::Included(300)));
    assert_eq!(entry.cost_usd_micros(), None);
    assert_eq!(
        b.entry(refused.operation()).unwrap().status,
        Status::Refused
    );
}

#[test]
fn proven_refusals_do_not_use_calls_but_have_a_fixed_ceiling() {
    let p = Subscription {
        calls_per_attempt: 1,
        ..plan()
    };
    let (_dir, b, lease) = start_plan(p);
    for (n, hint, expected) in [
        (1, None, 1100),
        (2, Some(1100), 3100),
        (3, Some(7200), 7200),
    ] {
        let req = call(&lease, n);
        assert_eq!(
            b.infer(&lease, req, rate(hint)),
            Err(Error::Throttled(expected))
        );
        assert_eq!(b.entry(req.operation()).unwrap().status, Status::Refused);
        at(&b, expected - 1);
        assert_eq!(
            b.infer(&lease, call(&lease, n + 1), LOST),
            Err(Error::Throttled(expected))
        );
        assert_eq!(
            b.reserve_subscription(p, id(13)).err(),
            Some(Error::Throttled(expected))
        );
        at(&b, expected);
        assert_eq!(b.infer(&lease, req, LOST), Err(Error::Duplicate));
    }
    // Each input is new. Dropping a refused request does not reset the count.
    let peer = Subscription {
        plan: id(65),
        plan_calls: 7,
        ..p
    };
    b.approve_subscription(peer, true, true, true).unwrap();
    assert_eq!(
        b.infer(&lease, call(&lease, 4), rate(Some(9000))),
        Err(Error::RateLimit)
    );
    assert_eq!(
        b.infer(&lease, call(&lease, 5), LOST),
        Err(Error::RateLimit)
    );
    assert_eq!(
        b.reserve_subscription(peer, id(15)).err(),
        Some(Error::Throttled(9000))
    );
    at(&b, 9000);
    let other = b.reserve_subscription(peer, id(15)).unwrap();
    assert_eq!(
        b.infer(&other, call(&other, 1), demand(8, 0)),
        Ok(Charge::Included(0))
    );
    assert_eq!(
        b.reserve_subscription(p, id(16)).err(),
        Some(Error::RateLimit)
    );
    assert_eq!(b.calls(), Ok(5));
    b.sign_out().unwrap();
    b.sign_in(window(p, 12)).unwrap();
    b.reserve_subscription(p, id(16)).unwrap();
}

#[test]
fn each_accepted_answer_starts_a_fresh_streak() {
    let p = Subscription {
        calls_per_attempt: 4,
        ..plan()
    };
    let (_dir, b, lease) = start_plan(p);
    for n in 1..=4 {
        let until = 100 + i64::from(n) * 1000;
        assert_eq!(
            b.infer(&lease, call(&lease, 2 * n - 1), rate(None)),
            Err(Error::Throttled(until))
        );
        at(&b, until);
        assert_eq!(
            b.infer(&lease, call(&lease, 2 * n), demand(n, 0)),
            Ok(Charge::Included(0))
        );
    }
    assert_eq!(
        b.infer(&lease, call(&lease, 9), LOST),
        Err(Error::Exhausted)
    );
    assert_eq!(b.calls(), Ok(8));
}

#[test]
fn refusals_are_counted_per_attempt_even_on_the_same_plan() {
    let p = plan();
    let (_dir, b, first) = start_plan(p);
    let other = b.reserve_subscription(p, id(33)).unwrap();
    for (n, until) in [(1, 1100), (2, 3100), (3, 7100)] {
        assert_eq!(
            b.infer(&first, call(&first, n), rate(None)),
            Err(Error::Throttled(until))
        );
        at(&b, until);
    }
    assert_eq!(
        b.infer(&other, call(&other, 1), rate(None)),
        Err(Error::Throttled(8100))
    );
    at(&b, 8100);
    assert_eq!(
        b.infer(&other, call(&other, 2), demand(2, 1)),
        Ok(Charge::Included(1))
    );
    assert_eq!(
        b.infer(&first, call(&first, 4), rate(None)),
        Err(Error::RateLimit)
    );
}

#[test]
fn only_a_confirmed_refusal_returns_the_call_slot() {
    let p = Subscription {
        calls_per_attempt: 1,
        plan_calls: 1,
        ..plan()
    };
    let (_dir, b, lease) = start_plan(p);
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(Some(0))),
        Err(Error::Throttled(1100))
    );
    at(&b, 1100);
    assert_eq!(
        b.infer(&lease, call(&lease, 2), demand(1, 0)),
        Ok(Charge::Included(0))
    );
    assert_eq!(
        b.infer(&lease, call(&lease, 3), LOST),
        Err(Error::Exhausted)
    );
    assert_eq!(b.calls(), Ok(2));
    b.revoke(&lease).unwrap();
    assert_eq!(
        b.reserve_subscription(p, id(12)).err(),
        Some(Error::Exhausted)
    );
}

#[test]
fn a_pause_as_long_as_a_fresh_attempt_stops_the_plan() {
    for retry in [10_100, 10_101, i64::MAX] {
        let p = plan();
        let (_dir, b, lease) = start_plan(p);
        assert_eq!(
            b.infer(&lease, call(&lease, 1), rate(Some(retry))),
            Err(Error::RateLimit)
        );
        assert_eq!(
            b.reserve_subscription(p, id(13)).err(),
            Some(Error::RateLimit)
        );
        assert_eq!(b.calls(), Ok(1));
    }
    let (_dir, b, lease) = start_plan(plan());
    at(&b, 10_100);
    assert_eq!(b.infer(&lease, call(&lease, 1), LOST), Err(Error::Expired));
    assert_eq!(b.calls(), Ok(0));
}

#[test]
fn an_account_stop_precedes_launch_but_preserves_an_accepted_answer() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let peer = Subscription { plan: id(56), ..p };
    b.approve_subscription(peer, true, true, true).unwrap();
    assert_eq!(b.end_window(p.route, id(33), None), Err(Error::Denied));
    assert_eq!(
        b.end_window(terms().scope.route, id(10), None),
        Err(Error::Denied)
    );
    let result = concurrent::while_pending(
        &b,
        || b.infer(&lease, call(&lease, 1), demand(1, 21)),
        || {
            b.end_window(p.route, id(10), None).unwrap();
            assert_eq!(
                b.reserve_subscription(peer, id(44)).err(),
                Some(Error::Allowance(None))
            );
        },
    );
    assert_eq!(result, Ok(Charge::Included(21)));
    assert_eq!(b.validate_lease(&lease), Err(Error::Allowance(None)));
    assert_eq!(
        b.infer(&lease, call(&lease, 2), LOST),
        Err(Error::Allowance(None))
    );
    b.sign_out().unwrap();
    b.sign_in(window(p, 42)).unwrap();
    b.end_window(p.route, id(42), None).unwrap();
    assert_eq!(
        b.reserve_subscription(p, id(13)).err(),
        Some(Error::Allowance(None))
    );
    assert_eq!(b.calls(), Ok(1));
}

/// Windows have no names, so they are counted from what the ledger knows.
#[test]
fn a_new_window_opens_only_after_a_known_end() {
    let p = plan();
    let dir = Scratch::new();
    let b = Broker::create(&dir.0, id(0)).unwrap();
    let time = |now| at(&b, now);
    let sign_in = |open: Id| {
        let _ = b.sign_out();
        let session = window(p, 10);
        b.sign_in(Session {
            window: open,
            ..session
        })
        .unwrap();
    };
    time(100);
    let first = b.open_window(p.route).unwrap();
    sign_in(first);
    assert_eq!(b.open_window(p.route), Ok(first));

    // The provider named a time. Before that, its other pages prove nothing.
    b.end_window(p.route, first, Some(5_000)).unwrap();
    time(4_999);
    let until = Err(Error::Allowance(Some(5_000)));
    assert_eq!(b.open_window(p.route), until);
    time(5_000);
    let second = b.open_window(p.route).unwrap();
    assert_ne!(first, second);

    // Without a time, whoever asks knows that the allowance is open again.
    sign_in(second);
    b.end_window(p.route, second, None).unwrap();
    let third = b.open_window(p.route).unwrap();
    assert!(third != first && third != second);

    // Another account has windows of its own.
    let other = Route {
        account: id(77),
        ..p.route
    };
    assert_eq!(b.open_window(other), Ok(first));

    // A pause ends with its time, but not if the computer was started again.
    sign_in(third);
    b.approve_subscription(p, true, true, true).unwrap();
    let lease = b.reserve_subscription(p, id(11)).unwrap();
    let paused = b.infer(&lease, call(&lease, 1), rate(None));
    assert_eq!(paused, Err(Error::Throttled(6_000)));
    assert_eq!(b.open_window(p.route), Ok(third));
    // Nor can anybody compare the first reset with the new clock.
    b.state().unwrap().store.boot = "next".into();
    time(100);
    let fourth = b.open_window(p.route).unwrap();
    assert_ne!(third, fourth);

    // Nothing opens the account again after a call that something else paid.
    sign_in(fourth);
    let lease = b.reserve_subscription(p, id(12)).unwrap();
    let request = call(&lease, 2);
    assert_eq!(b.infer(&lease, request, LOST), Err(Error::Uncertain));
    assert_eq!(b.open_window(p.route), Ok(fourth));
    let billed = b.reconcile(evidence(request, 55, Charge::Billed(20)));
    assert_eq!(billed, Err(Error::Quarantined));
    assert_eq!(b.open_window(p.route), Err(Error::Quarantined));
}

#[test]
fn an_unknown_result_holds_its_claim_across_a_reset_and_a_dispute_stops_the_plan() {
    let p = Subscription {
        plan_calls: 2,
        ..plan()
    };
    let (dir, b, lease) = start_plan(p);
    let req = call(&lease, 1);
    let uncertain = Simulated::Throttled {
        retry_at_boot_ms: 200,
    };
    assert_eq!(b.infer(&lease, req, uncertain), Err(Error::Uncertain));
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Uncertain);
    at(&b, 300);
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Duplicate));
    assert_eq!(
        b.infer(&lease, call(&lease, 2), LOST),
        Err(Error::Uncertain)
    );
    assert_eq!(b.calls(), Ok(1));
    drop(b);
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    at(&b, 400);
    b.sign_in(window(p, 14)).unwrap();
    assert_eq!(
        b.reserve_subscription(p, id(33)).err(),
        Some(Error::Exhausted)
    );
    assert_eq!(
        b.reconcile(evidence(req, 55, Charge::Billed(20))),
        Err(Error::Quarantined)
    );
    assert_eq!(
        b.reserve_subscription(p, id(33)).err(),
        Some(Error::Quarantined)
    );
    assert_eq!(
        b.dispute(req.operation(), 0).unwrap().unwrap().observations,
        [Charge::Billed(20)]
    );
    assert_eq!(b.calls(), Ok(0));
}

#[test]
fn withdrawal_fences_every_lease_but_never_discards_a_late_receipt() {
    let p = plan();
    let (dir, b, lease) = start_plan(p);
    let other = b.reserve_subscription(p, id(21)).unwrap();
    let peer = Subscription {
        plan: id(42),
        plan_calls: 6,
        ..p
    };
    b.approve_subscription(peer, true, true, true).unwrap();
    let active = b.reserve_subscription(peer, id(23)).unwrap();
    let req = call(&lease, 1);
    let result = concurrent::while_pending(
        &b,
        || b.infer(&lease, req, demand(8, 42)),
        || {
            b.withdraw_subscription(p.plan).unwrap();
            // Both leases are fenced. Only the unresolved one still holds
            // its account and plan claims. A peer keeps both permissions.
            for (l, revoked, held) in [(&lease, true, 2), (&other, true, 0), (&active, false, 2)] {
                let state: (bool, i64) = b
                    .state()
                    .unwrap()
                    .store
                    .db
                    .query_row(
                        "SELECT revoked,(SELECT count(*) FROM claim WHERE lease_id=id
                     AND release_proof IS NULL) FROM lease WHERE id=?",
                        [l.id.hex()],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(state, (revoked, held));
            }
            assert_eq!(
                b.infer(&active, call(&active, 1), demand(3, 1)),
                Ok(Charge::Included(1))
            );
            assert_eq!(b.infer(&other, call(&other, 2), LOST), Err(Error::Revoked));
            assert_eq!(
                b.reserve_subscription(p, id(22)).err(),
                Some(Error::Revoked)
            );
        },
    );
    assert_eq!(result, Err(Error::Revoked));
    assert_eq!(
        b.entry(req.operation()).unwrap().status,
        Status::Settled(Charge::Included(42))
    );
    drop(b);
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    at(&b, 600);
    b.sign_in(window(p, 12)).unwrap();
    assert_eq!(
        b.approve_subscription(p, true, true, true),
        Err(Error::Revoked)
    );
    assert_eq!(
        b.reserve_subscription(p, id(41)).err(),
        Some(Error::Revoked)
    );
}

fn v2_ledger() -> Scratch {
    let dir = Scratch::new();
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.file())
        .unwrap();
    let db = rusqlite::Connection::open(dir.file()).unwrap();
    db.execute_batch(storage::V1).unwrap();
    db.execute_batch(include_str!("../v2.sql")).unwrap();
    db.execute("INSERT INTO coordinator VALUES (1,?,1,NULL)", [id(0).hex()])
        .unwrap();
    dir
}

#[test]
fn reject_schema_drift_in_v2_ledgers() {
    for sql in [
        "DROP TRIGGER fence_lease",
        "CREATE TABLE refusal(operation TEXT PRIMARY KEY REFERENCES dispatch(operation)) STRICT",
        "PRAGMA user_version=3",
    ] {
        let dir = v2_ledger();
        rusqlite::Connection::open(dir.file())
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        assert!(
            matches!(Broker::resume(&dir.0, id(0)), Err(Error::Version)),
            "{sql}"
        );
    }
}

#[test]
fn old_ledgers_reopen_without_granting_the_new_route() {
    let dir = v2_ledger();
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    let t = terms();
    login(&b, t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 5);
    assert_eq!(b.infer(&lease, req, rate(None)), Err(Error::Denied));
    assert_eq!(b.infer(&lease, req, demand(15, 16)), Ok(Charge::Billed(5)));
    drop(b);
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    let p = plan();
    at(&b, 100);
    b.sign_in(window(p, 11)).unwrap();
    assert_eq!(
        b.approve_subscription(p, true, true, true),
        Err(Error::Version)
    );
    assert_eq!(
        b.reserve_subscription(p, id(11)).err(),
        Some(Error::Version)
    );
    assert_eq!(b.end_window(p.route, id(11), None), Err(Error::Version));
    assert_eq!(b.withdraw_subscription(p.plan), Err(Error::Version));
    assert_eq!(b.entry(req.operation()).unwrap().cost_usd_micros(), Some(5));
}

#[test]
fn original_handoff_checks_the_account_even_during_a_pause() {
    // Both ledgers must support original leases. Only v3 has window stops.
    for original in [true, false] {
        let dir = if original {
            v2_ledger()
        } else {
            Scratch::new()
        };
        let b = if original {
            Broker::resume(&dir.0, id(0))
        } else {
            Broker::create(&dir.0, id(0))
        }
        .unwrap();
        let t = Terms {
            allowance: 10,
            ..terms()
        };
        login(&b, t);
        let lease = reserve(&b, t).unwrap();
        assert_eq!(b.validate_lease(&lease), Ok(()));
        let peer = Terms {
            scope: Scope {
                plan: id(34),
                attempt: id(35),
                ..t.scope
            },
            ..t
        };
        let other = reserve(&b, peer).unwrap();
        let req = request(peer, 2, 1);
        let pause = Simulated::Throttled {
            retry_at_boot_ms: 140,
        };
        assert_eq!(b.infer(&other, req, pause), Err(Error::Throttled(140)));
        assert_eq!(b.validate_lease(&lease), Err(Error::Throttled(140)));
        assert_eq!(
            b.validate_new_lease(&lease, 1, 101),
            Err(Error::Throttled(140))
        );
        assert_eq!(b.handoff_deadline(&lease, 1), Ok(150));

        // The peer's dispute freezes the account and its own plan only.
        assert_eq!(
            b.reconcile(evidence(req, 3, Charge::Billed(2))),
            Err(Error::Quarantined)
        );
        let own_plan = Id::bind(("plan", t.scope.plan)).hex();
        assert!(
            !b.state()
                .unwrap()
                .store
                .db
                .prepare("SELECT 1 FROM frozen_pool WHERE pool_id=?")
                .unwrap()
                .exists([own_plan])
                .unwrap()
        );
        assert_eq!(b.handoff_deadline(&lease, 1), Err(Error::Quarantined));
    }
}

#[test]
fn a_peer_pause_past_the_deadline_stops_without_a_new_dispatch() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let peer = Subscription {
        plan: id(22),
        timeout_seconds: 1,
        ..p
    };
    b.approve_subscription(peer, true, true, true).unwrap();
    let short = b.reserve_subscription(peer, id(12)).unwrap();
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(Some(1200))),
        Err(Error::Throttled(1200))
    );
    let unsent = call(&short, 1);
    assert_eq!(b.infer(&short, unsent, LOST), Err(Error::RateLimit));
    assert_eq!(b.entry(unsent.operation()), Err(Error::Denied));
    at(&b, 1200);
    assert_eq!(
        b.reserve_subscription(peer, id(13)).err(),
        Some(Error::RateLimit)
    );
    assert_eq!(
        b.infer(&lease, call(&lease, 2), demand(8, 1)),
        Ok(Charge::Included(1))
    );
    assert_eq!(b.calls(), Ok(2));
}

#[test]
fn a_late_rate_limit_cannot_replace_an_exhaustion_notice() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let req = call(&lease, 1);
    let result = concurrent::while_pending(
        &b,
        || b.infer(&lease, req, rate(None)),
        || b.end_window(p.route, id(10), Some(56_000)).unwrap(),
    );
    assert_eq!(result, Err(Error::Allowance(Some(56_000))));
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Refused);
    b.state().unwrap().store.boot = "next".into();
    assert_eq!(
        b.reserve_subscription(p, id(13)).err(),
        Some(Error::Allowance(None))
    );
}

#[test]
fn a_confirmed_refusal_and_its_stop_commit_together() {
    let p = plan();
    let (dir, b, lease) = start_plan(p);
    let req = call(&lease, 1);
    let db = rusqlite::Connection::open(dir.file()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON window_stop
        BEGIN SELECT RAISE(ABORT, 'full'); END;",
    )
    .unwrap();
    assert_eq!(b.infer(&lease, req, empty(None)), Err(Error::Storage));
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Uncertain);
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Duplicate));
    assert_eq!(
        b.infer(&lease, call(&lease, 2), LOST),
        Err(Error::Uncertain)
    );
    assert_eq!(b.calls(), Ok(1));
}

#[test]
fn approval_refusal_and_window_evidence_cannot_be_rewritten() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    // Check the retention trigger before a rate stop adds a foreign key
    // that would independently prevent deletion of the grant.
    {
        let s = b.state().unwrap();
        assert!(s.store.db.execute("DELETE FROM subscription", []).is_err());
    }
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(Some(10_100))),
        Err(Error::RateLimit)
    );
    b.end_window(p.route, id(10), Some(50_000)).unwrap();
    b.withdraw_subscription(p.plan).unwrap();
    let s = b.state().unwrap();
    for sql in [
        "UPDATE subscription SET revoked=0",
        "UPDATE subscription SET plan_digest=plan_digest",
        "DELETE FROM refusal",
        "UPDATE refusal SET operation=operation",
        "DELETE FROM rate_stop",
        "UPDATE rate_stop SET plan_digest=plan_digest",
        "DELETE FROM window_stop",
        "UPDATE window_stop SET reset_boot_ms=10",
    ] {
        assert!(s.store.db.execute(sql, []).is_err(), "{sql}");
    }
}

#[test]
fn a_revoked_attempt_cannot_act_on_a_late_refusal() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let req = call(&lease, 1);
    let result = concurrent::while_pending(
        &b,
        || b.infer(&lease, req, rate(None)),
        || b.revoke(&lease).unwrap(),
    );
    assert_eq!(result, Err(Error::Revoked));
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Refused);
    assert_eq!(
        b.reserve_subscription(p, id(39)).err(),
        Some(Error::Throttled(1100))
    );
}

#[test]
fn each_dispatch_rechecks_the_plan_grant() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    // Model a withdrawn grant with an outstanding lease.
    b.state()
        .unwrap()
        .store
        .db
        .execute("UPDATE subscription SET revoked=1", [])
        .unwrap();
    assert_eq!(b.infer(&lease, call(&lease, 1), LOST), Err(Error::Revoked));
    assert_eq!(b.calls(), Ok(0));
}

#[test]
fn a_retry_time_never_supplies_or_hides_a_provider_reset() {
    let p = plan();
    let (dir, b, lease) = start_plan(p);
    let peer = Subscription {
        plan: id(55),
        timeout_seconds: 3600,
        ..p
    };
    b.approve_subscription(peer, true, true, true).unwrap();
    let long = b.reserve_subscription(peer, id(12)).unwrap();
    at(&b, 9500);
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(Some(19_500))),
        Err(Error::RateLimit)
    );
    assert_eq!(
        b.infer(&long, call(&long, 1), LOST),
        Err(Error::Throttled(19_500))
    );
    at(&b, 19_500);
    assert_eq!(
        b.infer(&long, call(&long, 1), demand(2, 3)),
        Ok(Charge::Included(3))
    );
    b.end_window(p.route, id(10), None).unwrap();
    assert_eq!(
        b.reserve_subscription(p, id(13)).err(),
        Some(Error::Allowance(None))
    );
    b.end_window(p.route, id(10), Some(18_000_000)).unwrap();
    b.end_window(p.route, id(10), Some(19_000_000)).unwrap();
    b.end_window(p.route, id(10), None).unwrap();
    drop(b);
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    at(&b, 3_600_000);
    b.sign_in(Session {
        expires_boot_ms: 20_000_000,
        ..window(p, 10)
    })
    .unwrap();
    for plan in [p, peer] {
        assert_eq!(
            b.reserve_subscription(plan, id(13)).err(),
            Some(Error::Allowance(Some(18_000_000)))
        );
    }
}

#[test]
fn a_pending_pause_survives_reboot_but_a_completed_wait_does_not() {
    let p = plan();
    for completed in [false, true] {
        let (_dir, b, lease) = start_plan(p);
        assert_eq!(
            b.infer(&lease, call(&lease, 1), rate(None)),
            Err(Error::Throttled(1100))
        );
        if completed {
            at(&b, 1100);
            assert_eq!(
                b.infer(&lease, call(&lease, 2), demand(2, 0)),
                Ok(Charge::Included(0))
            );
        }
        b.sign_out().unwrap();
        b.state().unwrap().store.boot = "next".into();
        at(&b, 5000);
        b.sign_in(window(p, 10)).unwrap();
        assert_eq!(
            b.reserve_subscription(p, id(32)).err(),
            (!completed).then_some(Error::NewWindowRequired)
        );
    }
}

#[test]
fn a_late_refusal_settles_even_if_the_attempt_expired() {
    let p = plan();
    for (response, stop) in [
        (rate(None), Error::Throttled(11_101)),
        (empty(None), Error::Allowance(None)),
    ] {
        let (_dir, b, lease) = start_plan(p);
        let req = call(&lease, 1);
        let result =
            concurrent::while_pending(&b, || b.infer(&lease, req, response), || at(&b, 10_101));
        assert_eq!(result, Err(Error::Expired));
        assert_eq!(b.entry(req.operation()).unwrap().status, Status::Refused);
        assert_eq!(b.reserve_subscription(p, id(19)).err(), Some(stop));
    }
}

#[test]
fn an_unproven_throttle_pauses_peers_without_retrying_the_unknown_call() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let peer = Subscription { plan: id(55), ..p };
    b.approve_subscription(peer, true, true, true).unwrap();
    let other = b.reserve_subscription(peer, id(12)).unwrap();
    let short = Subscription {
        plan: id(56),
        timeout_seconds: 1,
        ..p
    };
    b.approve_subscription(short, true, true, true).unwrap();
    let brief = b.reserve_subscription(short, id(13)).unwrap();
    let req = call(&lease, 1);
    assert_eq!(
        b.infer(
            &lease,
            req,
            Simulated::Throttled {
                retry_at_boot_ms: 1100
            }
        ),
        Err(Error::Uncertain)
    );
    assert_eq!(
        b.infer(&other, call(&other, 1), LOST),
        Err(Error::Throttled(1100))
    );
    assert_eq!(
        b.infer(&brief, call(&brief, 1), LOST),
        Err(Error::RateLimit)
    );
    at(&b, 1100);
    assert_eq!(
        b.infer(&other, call(&other, 1), demand(7, 1)),
        Ok(Charge::Included(1))
    );
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Duplicate));
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Uncertain);
    assert_eq!(b.calls(), Ok(2));
}

#[test]
fn account_exhaustion_also_fences_original_leases_but_peer_rate_stops_do_not() {
    let mut t = terms();
    t.scope.route.billing = Billing::Subscription;
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let p = Subscription {
        plan: id(55),
        ..plan()
    };
    b.approve_subscription(p, true, true, true).unwrap();
    // The original pool uses quota units. A call-counting plan cannot mix
    // units with it, even if the plan and grant are otherwise valid.
    assert_eq!(b.reserve_subscription(p, id(12)).err(), Some(Error::Denied));
    let until = t.deadline_boot_ms;
    assert_eq!(
        b.infer(
            &lease,
            request(t, 1, 1),
            Simulated::Throttled {
                retry_at_boot_ms: until
            }
        ),
        Err(Error::Throttled(until))
    );
    assert_eq!(
        b.infer(&lease, request(t, 2, 1), LOST),
        Err(Error::Throttled(until))
    );
    b.end_window(p.route, t.window, None).unwrap();
    assert_eq!(
        b.infer(&lease, request(t, 3, 1), LOST),
        Err(Error::Allowance(None))
    );
    assert_eq!(
        b.reserve_subscription(p, id(12)).err(),
        Some(Error::Allowance(None))
    );
    assert_eq!(b.calls(), Ok(1));
}

#[test]
fn a_reused_refusal_receipt_is_quarantined() {
    let (_dir, b, lease) = start_plan(plan());
    let req = call(&lease, 2);
    let collision = Simulated::Demand {
        provider_key: Id::bind(("refused", req.operation())),
        units: 1,
    };
    assert_eq!(
        b.infer(&lease, call(&lease, 1), collision),
        Ok(Charge::Included(1))
    );
    assert_eq!(b.infer(&lease, req, rate(None)), Err(Error::Quarantined));
    assert_eq!(
        b.entry(req.operation()).unwrap().status,
        Status::Quarantined
    );
    assert_eq!(
        b.dispute(req.operation(), 0).unwrap().unwrap().reasons,
        [DisputeReason::ReusedReceipt]
    );
}

#[test]
fn both_legacy_launch_checks_refuse_a_declared_lease() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    assert_eq!(b.validate_lease(&lease), Ok(()));
    assert_eq!(b.validate_new_lease(&lease, 1, 101), Err(Error::Denied));
    assert_eq!(b.handoff_deadline(&lease, 1), Err(Error::Denied));

    let peer = b.reserve_subscription(p, id(12)).unwrap();
    assert_eq!(
        b.infer(&peer, call(&peer, 1), rate(Some(10_100))),
        Err(Error::RateLimit)
    );
    assert_eq!(b.validate_lease(&lease), Err(Error::RateLimit));
    assert_eq!(b.handoff_deadline(&lease, 1), Err(Error::Denied));
}

#[test]
fn handoff_cannot_skip_a_plan_or_window_stop_behind_a_throttle() {
    let t = Terms {
        scope: Scope {
            route: plan().route,
            ..terms().scope
        },
        allowance: 10,
        ..terms()
    };
    let (_dir, b) = start(t);
    let unused = reserve(&b, t).unwrap();
    let peer = reserve(
        &b,
        Terms {
            scope: Scope {
                attempt: id(35),
                ..t.scope
            },
            ..t
        },
    )
    .unwrap();
    let pause = Simulated::Throttled {
        retry_at_boot_ms: 140,
    };
    assert_eq!(
        b.infer(&peer, call(&peer, 1), pause),
        Err(Error::Throttled(140))
    );
    assert_eq!(
        b.validate_new_lease(&unused, 1, 101),
        Err(Error::Throttled(140))
    );
    assert_eq!(b.handoff_deadline(&unused, 1), Ok(150));

    // Only declared plans can write rate stops. Present one on this test
    // connection to isolate the legacy handoff check for the same plan.
    let execute = |sql| b.state().unwrap().store.db.execute_batch(sql).unwrap();
    execute(
        "CREATE TEMP VIEW rate_stop AS
             SELECT account_pool,plan_digest FROM pause CROSS JOIN plan_binding",
    );
    assert_eq!(b.handoff_deadline(&unused, 1), Err(Error::RateLimit));
    execute("DROP VIEW temp.rate_stop");

    b.end_window(t.scope.route, t.window, Some(300)).unwrap();
    assert_eq!(
        b.handoff_deadline(&unused, 1),
        Err(Error::Allowance(Some(300)))
    );
    assert_eq!(
        b.validate_new_lease(&unused, 1, 101),
        Err(Error::Allowance(Some(300)))
    );
    assert_eq!(b.calls(), Ok(1));
}

#[test]
fn attempt_clock_starts_at_handoff_and_never_borrows_cleanup_time() {
    let p = plan();
    let (_dir, b, mut lease) = start_plan(p);
    assert_eq!(lease.terms().deadline_boot_ms, 70_100);
    lease.begin_attempt(1100);
    at(&b, 10_200);
    assert_eq!(
        b.infer(&lease, call(&lease, 1), demand(31, 1)),
        Ok(Charge::Included(1))
    );
    at(&b, 11_100);
    let late = call(&lease, 2);
    assert_eq!(b.infer(&lease, late, LOST), Err(Error::Expired));
    assert_eq!(b.entry(late.operation()), Err(Error::Denied));
    assert_eq!(b.validate_active(&lease, 1), Ok(()));
    at(&b, 70_100);
    assert_eq!(b.validate_active(&lease, 1), Err(Error::Expired));
    assert_eq!(b.calls(), Ok(1));

    let (_dir, b, lease) = start_plan(p);
    b.state().unwrap().after_commit = Some(10_100);
    let req = call(&lease, 1);
    assert_eq!(b.infer(&lease, req, LOST), Err(Error::Expired));
    assert_eq!(
        b.entry(req.operation()).unwrap().status,
        Status::Settled(Charge::ProvenUnsent)
    );
    assert_eq!(b.calls(), Ok(0));
}

#[test]
fn a_short_pause_near_the_deadline_only_ends_this_attempt() {
    for retry in [600_100, 610_100] {
        let p = Subscription {
            timeout_seconds: 600,
            ..plan()
        };
        let (_dir, b, lease) = start_plan(p);
        at(&b, 550_100);
        assert_eq!(
            b.infer(&lease, call(&lease, 1), rate(Some(retry))),
            Err(Error::RetryTooLate(retry))
        );
        assert_eq!(
            b.reserve_subscription(p, id(22)).err(),
            Some(Error::Throttled(retry))
        );
        at(&b, retry);
        let next = b.reserve_subscription(p, id(22)).unwrap();
        assert_eq!(
            b.infer(&next, call(&next, 1), demand(31, 4)),
            Ok(Charge::Included(4))
        );
    }
}

#[test]
fn a_pause_has_to_end_before_the_last_possible_deadline() {
    // Ten seconds for the attempt, which began at 100, and ten minutes on top.
    let p = Subscription {
        provider_wait_seconds: Some(600),
        ..plan()
    };
    let retry_at = |now, retry| {
        let (dir, b, lease) = start_plan(p);
        at(&b, now);
        let found = b.infer(&lease, call(&lease, 1), rate(Some(retry)));
        (found.unwrap_err(), dir, b, lease)
    };
    for (now, retry, expected) in [
        (100, 610_099, Error::Throttled(610_099)),
        (9_000, 610_100, Error::RetryTooLate(610_100)),
        (9_000, 618_999, Error::RetryTooLate(618_999)),
        // No attempt of this plan has time for that.
        (9_000, 619_000, Error::RateLimit),
        (100, 610_100, Error::RateLimit),
    ] {
        assert_eq!(retry_at(now, retry).0, expected, "{now} {retry}");
    }
    // The same for the next request and for a peer.
    let (_, _dir, b, lease) = retry_at(100, 610_099);
    assert_eq!(lease.terms().deadline_boot_ms, 670_100);
    let other = b.reserve_subscription(p, id(22));
    assert_eq!(other.err(), Some(Error::Throttled(610_099)));
    at(&b, 9_000);
    assert_eq!(b.subscription_ready(&lease), Err(Error::Throttled(610_099)));
    at(&b, 610_099);
    assert_eq!(b.subscription_ready(&lease), Ok(()));
    // Only a coordinator can say that a wait has moved the deadline. Nobody
    // moves it beyond the last possible one.
    let late = call(&lease, 2);
    let send = |deadline, reply: Simulated| {
        let send = |call: &Call<'_>| reply.outcome(call, String::new());
        b.infer_while(&lease, late, &Moved(deadline), send)
    };
    assert_eq!(b.infer(&lease, late, LOST), Err(Error::Expired));
    assert_eq!(send(None, LOST), Err(Error::Expired));
    assert_eq!(send(Some(610_099), LOST), Err(Error::Expired));
    at(&b, 610_100);
    assert_eq!(send(Some(700_000), LOST), Err(Error::Expired));
    at(&b, 610_099);
    assert_eq!(b.entry(late.operation()).err(), Some(Error::Denied));
    let sent = send(Some(700_000), demand(31, 1));
    assert_eq!(sent, Ok(Charge::Included(1)));
    // It can also get another pause in the time that came back.
    at(&b, 609_000);
    let refused = b.infer_while(&lease, call(&lease, 3), &Moved(Some(610_100)), |call| {
        rate(Some(610_050)).outcome(call, String::new())
    });
    assert_eq!(refused, Err(Error::Throttled(610_050)));
}

/// A coordinator that has measured how long its attempt had to wait.
struct Moved(Option<i64>);

impl CallMonitor for Moved {
    fn allowed(&self) -> bool {
        true
    }
    fn deadline(&self) -> Option<i64> {
        self.0
    }
    fn left(&self) -> Option<Left> {
        ().left()
    }
    fn during_reply(&self, reply: impl FnOnce() -> Outcome) -> Outcome {
        reply()
    }
}

/// The time can run out while the request is written down. Then it stays here,
/// whether or not a coordinator has a say in it.
#[test]
fn no_request_leaves_after_the_deadline_of_that_moment() {
    let p = Subscription {
        provider_wait_seconds: Some(600),
        ..plan()
    };
    for (deadline, after, sent) in [
        (None, 10_099, true),
        (None, 10_100, false),
        (Some(20_000), 19_999, true),
        (Some(20_000), 20_000, false),
        // The coordinator got less than that from the plan.
        (Some(9_000), 9_000, false),
    ] {
        let (_dir, b, lease) = start_plan(p);
        b.0.lock().unwrap().after_commit = Some(after);
        let request = call(&lease, 1);
        let result = b.infer_while(&lease, request, &Moved(deadline), |call| {
            demand(1, 1).outcome(call, String::new())
        });
        let found = (result, b.calls().unwrap());
        let expected = match sent {
            true => (Ok(Charge::Included(1)), 1),
            false => (Err(Error::Expired), 0),
        };
        assert_eq!(found, expected, "{deadline:?} {after}");
        let entry = b.entry(request.operation()).unwrap();
        let proven = entry.status == Status::Settled(Charge::ProvenUnsent);
        assert_eq!(proven, !sent, "{deadline:?} {after}");
    }
}

/// An approval binds all of these. One for a plan of an earlier version has to
/// stay what it was.
#[test]
fn only_a_plan_that_gives_time_back_has_that_in_its_approval() {
    let p = plan();
    let back = Subscription {
        provider_wait_seconds: Some(600),
        ..p
    };
    let field = |p: &Subscription| {
        serde_json::to_value(p)
            .unwrap()
            .get("provider_wait_seconds")
            .cloned()
    };
    assert_eq!(field(&p), None);
    assert_eq!(field(&back), Some(600.into()));
    let (_dir, b, _) = start_plan(p);
    assert_eq!(
        b.reserve_subscription(back, id(22)).err(),
        Some(Error::Denied)
    );
    let seconds = |timeout_seconds, provider_wait_seconds| {
        let p = Subscription {
            timeout_seconds,
            provider_wait_seconds,
            ..p
        };
        b.reserve_subscription(p, id(22)).err() != Some(Error::Unenforceable)
    };
    // With the usual minute, each fits into the longest lease.
    assert!(seconds(86_340, None) && !seconds(86_341, None));
    assert!(seconds(85_740, Some(600)) && !seconds(85_741, Some(600)));
    assert!(!seconds(10, Some(601)));
}

#[test]
fn a_peer_with_time_left_can_continue_on_the_same_plan() {
    let p = plan();
    let (_dir, b, first) = start_plan(p);
    at(&b, 7_600);
    let peer = b.reserve_subscription(p, id(22)).unwrap();
    at(&b, 9_600);
    assert_eq!(
        b.infer(&peer, call(&peer, 1), rate(None)),
        Err(Error::Throttled(10_600))
    );
    let request = call(&first, 1);
    assert_eq!(
        b.infer(&first, request, LOST),
        Err(Error::RetryTooLate(10_600))
    );
    assert_eq!(b.entry(request.operation()), Err(Error::Denied));
    at(&b, 10_600);
    assert_eq!(
        b.infer(&peer, call(&peer, 2), demand(31, 1)),
        Ok(Charge::Included(1))
    );
    assert_eq!(b.calls(), Ok(2));
}

#[test]
fn a_revoked_or_expired_refusal_only_pauses_peers() {
    for (revoked, now, retry, until) in [
        (true, 10_200, None, 11_200),
        (true, 100, Some(50_000), 50_000),
        (false, 10_200, Some(50_000), 50_000),
    ] {
        let p = plan();
        let (_dir, b, lease) = start_plan(p);
        let req = call(&lease, 1);
        let result = concurrent::while_pending(
            &b,
            || b.infer(&lease, req, rate(retry)),
            || {
                if revoked {
                    b.revoke(&lease).unwrap();
                }
                at(&b, now);
            },
        );
        assert_eq!(
            result,
            Err(if revoked {
                Error::Revoked
            } else {
                Error::Expired
            })
        );
        assert_eq!(b.entry(req.operation()).unwrap().status, Status::Refused);
        assert_eq!(
            b.reserve_subscription(p, id(22)).err(),
            Some(Error::Throttled(until))
        );
        at(&b, until);
        b.revoke(&lease).unwrap();
        b.reserve_subscription(p, id(22)).unwrap();
    }
}

#[test]
fn an_unsent_request_preserves_both_call_budget_and_refusal_streak() {
    struct Cancel;
    impl CallMonitor for Cancel {
        fn allowed(&self) -> bool {
            false
        }
        fn left(&self) -> Option<Left> {
            None
        }
        fn during_reply(&self, _: impl FnOnce() -> Outcome) -> Outcome {
            panic!("a cancelled operation cannot be sent")
        }
    }
    let p = Subscription {
        calls_per_attempt: 1,
        ..plan()
    };
    let (_dir, b, lease) = start_plan(p);
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(None)),
        Err(Error::Throttled(1100))
    );
    at(&b, 1100);
    let req = call(&lease, 2);
    assert_eq!(
        b.infer_while(&lease, req, &Cancel, |_| panic!()),
        Err(Error::Expired)
    );
    assert_eq!(
        b.entry(req.operation()).unwrap().status,
        Status::Settled(Charge::ProvenUnsent)
    );
    assert_eq!(
        b.infer(&lease, call(&lease, 3), rate(None)),
        Err(Error::Throttled(3100))
    );
    at(&b, 3100);
    assert_eq!(
        b.infer(&lease, call(&lease, 4), demand(54, 1)),
        Ok(Charge::Included(1))
    );
    assert_eq!(b.calls(), Ok(3));
}

#[test]
fn two_plans_keep_separate_durable_stops_in_one_window() {
    let a = plan();
    let (dir, b, lease) = start_plan(a);
    let peer = Subscription { plan: id(22), ..a };
    b.approve_subscription(peer, true, true, true).unwrap();
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(Some(10_100))),
        Err(Error::RateLimit)
    );
    at(&b, 10_100);
    let other = b.reserve_subscription(peer, id(23)).unwrap();
    assert_eq!(
        b.infer(&other, call(&other, 1), rate(Some(20_100))),
        Err(Error::RateLimit)
    );
    drop(b);
    let b = Broker::resume(&dir.0, id(0)).unwrap();
    at(&b, 20_100);
    b.sign_in(window(a, 10)).unwrap();
    for p in [a, peer] {
        assert_eq!(
            b.reserve_subscription(p, id(24)).err(),
            Some(Error::RateLimit)
        );
    }
}

#[test]
fn a_fourth_refusal_without_a_hint_still_pauses_peers() {
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let peer = Subscription { plan: id(55), ..p };
    b.approve_subscription(peer, true, true, true).unwrap();
    let other = b.reserve_subscription(peer, id(22)).unwrap();
    for (n, until) in [(1, 1100), (2, 3100), (3, 7100)] {
        assert_eq!(
            b.infer(&lease, call(&lease, n), rate(None)),
            Err(Error::Throttled(until))
        );
        at(&b, until);
    }
    assert_eq!(
        b.infer(&lease, call(&lease, 4), rate(None)),
        Err(Error::RateLimit)
    );
    at(&b, 8099);
    assert_eq!(
        b.infer(&other, call(&other, 1), LOST),
        Err(Error::Throttled(8100))
    );
    at(&b, 8100);
    assert_eq!(
        b.infer(&other, call(&other, 1), demand(42, 0)),
        Ok(Charge::Included(0))
    );
}

#[test]
fn own_call_limit_precedes_an_exhausted_window() {
    let p = Subscription {
        calls_per_attempt: 1,
        ..plan()
    };
    let (_dir, b, lease) = start_plan(p);
    assert_eq!(
        b.infer(&lease, call(&lease, 1), demand(23, 0)),
        Ok(Charge::Included(0))
    );
    b.end_window(p.route, id(10), None).unwrap();
    assert_eq!(
        b.infer(&lease, call(&lease, 2), LOST),
        Err(Error::Exhausted)
    );
    assert_eq!(b.calls(), Ok(1));
}

#[test]
fn an_original_lease_cannot_clear_a_pause_for_another_boot() {
    let mut t = terms();
    t.scope.route.billing = Billing::Subscription;
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    assert_eq!(
        b.infer(
            &lease,
            request(t, 1, 1),
            Simulated::Throttled {
                retry_at_boot_ms: 110
            }
        ),
        Err(Error::Throttled(110))
    );
    at(&b, 110);
    assert_eq!(
        b.infer(&lease, request(t, 2, 1), demand(42, 1)),
        Ok(Charge::Included(1))
    );
    b.sign_out().unwrap();
    b.state().unwrap().store.boot = "after reboot".into();
    login(&b, t);
    t.scope.attempt = id(44);
    assert_eq!(reserve(&b, t).err(), Some(Error::NewWindowRequired));
}

#[test]
fn a_cancelled_controller_settles_the_refusal_without_stopping_the_plan() {
    struct Cancel(std::cell::Cell<bool>);
    impl CallMonitor for Cancel {
        fn allowed(&self) -> bool {
            !self.0.get()
        }
        fn left(&self) -> Option<Left> {
            None
        }
        fn during_reply(&self, reply: impl FnOnce() -> Outcome) -> Outcome {
            self.0.set(true);
            reply()
        }
    }
    let p = plan();
    let (_dir, b, lease) = start_plan(p);
    let req = call(&lease, 1);
    let controller = Cancel(std::cell::Cell::new(false));
    let send = |call: &Call<'_>| rate(Some(15_000)).outcome(call, String::new());
    assert_eq!(
        b.infer_while(&lease, req, &controller, send),
        Err(Error::Expired)
    );
    assert_eq!(b.entry(req.operation()).unwrap().status, Status::Refused);
    assert_eq!(
        b.reserve_subscription(p, id(22)).err(),
        Some(Error::Throttled(15_000))
    );
    at(&b, 15_000);
    b.reserve_subscription(p, id(22)).unwrap();
}

#[test]
fn a_pause_cannot_land_between_the_last_check_and_the_launch_record() {
    let (_dir, b, lease) = start_plan(plan());
    let held = b.record_launch(&lease, || b.0.try_lock().is_err()).unwrap();
    assert!(held);
    assert!(b.0.try_lock().is_ok());
    b.end_window(lease.scope().route, lease.window(), None)
        .unwrap();
    assert_eq!(
        b.record_launch(&lease, || panic!()),
        Err(Error::Allowance(None))
    );
}

#[test]
fn a_provider_sees_a_request_after_its_record_and_never_a_refused_one() {
    let p = Subscription {
        calls_per_attempt: 1,
        ..plan()
    };
    let (dir, b, lease) = start_plan(p);
    let sent = std::cell::Cell::new(0);
    let send = |call: &Call<'_>| {
        sent.set(sent.get() + 1);
        // Another program can read it already, and others can use the broker.
        let ledger = rusqlite::Connection::open(dir.file()).unwrap();
        let known = "SELECT count(*) FROM dispatch WHERE operation=?";
        let known = ledger.query_row(known, [call.operation().hex()], |row| row.get(0));
        assert_eq!(known, Ok(1));
        assert_eq!(b.entry(call.operation()).unwrap().status, Status::Uncertain);
        demand(1, 1).outcome(call, String::new())
    };
    let ask = |n| b.infer_while(&lease, call(&lease, n), &(), send);
    assert_eq!(ask(1), Ok(Charge::Included(1)));
    assert_eq!(ask(1), Err(Error::Duplicate));
    assert_eq!(ask(2), Err(Error::Exhausted));
    b.withdraw_subscription(p.plan).unwrap();
    assert_eq!(ask(3), Err(Error::Revoked));
    assert_eq!((sent.get(), b.calls()), (1, Ok(1)));
}

#[test]
fn every_outcome_is_settled_by_its_own_evidence() {
    let accepted = |units| Outcome::Accepted {
        provider_key: id(1),
        units,
        reply: "text".into(),
    };
    let billed = |usd_micros| Outcome::Billed {
        provider_key: id(1),
        usd_micros,
        reply: "text".into(),
    };
    let refused = || {
        Outcome::Refused(Refusal::Rate {
            retry_at_boot_ms: None,
        })
    };
    let unclear = |retry_at_boot_ms| Outcome::Uncertain { retry_at_boot_ms };
    let settled = |charge| (Ok(charge), Status::Settled(charge));
    let unsent = || {
        (
            Err(Error::Unreachable),
            Status::Settled(Charge::ProvenUnsent),
        )
    };
    let lost = || (Err(Error::Uncertain), Status::Uncertain);
    let frozen = || (Err(Error::Quarantined), Status::Quarantined);
    // Nothing cuts what a real provider reports, although this cap is 1. The
    // last two columns are the next request of this attempt and another one.
    let waiting = |until| Err(Error::Throttled(until));
    let (unresolved, disputed) = (Err(Error::Uncertain), Err(Error::Quarantined));
    let plenty = Charge::Included(5_000_000);
    for (outcome, expected, next, peer) in [
        (accepted(Some(5_000_000)), settled(plenty), Ok(()), Ok(())),
        (accepted(None), settled(Charge::Included(0)), Ok(()), Ok(())),
        (billed(7), frozen(), unresolved, disputed),
        (billed(0), frozen(), unresolved, disputed),
        (
            refused(),
            (waiting(1100).map(|()| plenty), Status::Refused),
            waiting(1100),
            waiting(1100),
        ),
        (Outcome::Unsent, unsent(), Ok(()), Ok(())),
        (unclear(None), lost(), unresolved, Ok(())),
        (unclear(Some(900)), lost(), unresolved, waiting(900)),
    ] {
        let (_dir, b, lease) = start_plan(plan());
        let first = call(&lease, 1);
        assert_eq!(b.infer_while(&lease, first, &(), |_| outcome), expected.0);
        assert_eq!(b.entry(first.operation()).unwrap().status, expected.1);
        let mut sent = false;
        let second = b.infer_while(&lease, call(&lease, 2), &(), |_| {
            sent = true;
            Outcome::Unsent
        });
        assert_eq!(second, Err(next.err().unwrap_or(Error::Unreachable)));
        assert_eq!(sent, next.is_ok());
        assert_eq!(b.reserve_subscription(plan(), id(22)).map(drop), peer);
        if expected.1 == Status::Quarantined {
            let dispute = b.dispute(first.operation(), 0).unwrap().unwrap();
            assert_eq!(dispute.reasons, [DisputeReason::WrongBasisOrUnits]);
        }
    }
    // An older plan has no contract for refusals or missing numbers.
    for (outcome, expected) in [
        (accepted(None), lost()),
        (refused(), lost()),
        (billed(7), frozen()),
        (Outcome::Unsent, unsent()),
        (broke(None), lost()),
        (
            broke(Some(900)),
            (waiting(900).map(|()| plenty), Status::Uncertain),
        ),
    ] {
        let mut t = terms();
        t.scope.route.billing = Billing::Subscription;
        let (_dir, b) = start(t);
        let lease = reserve(&b, t).unwrap();
        let first = request(t, 1, 1);
        assert_eq!(b.infer_while(&lease, first, &(), |_| outcome), expected.0);
        assert_eq!(b.entry(first.operation()).unwrap().status, expected.1);
    }
}

/// Both calls of each attempt, and this many whose replies break off.
fn breaking(broken_per_attempt: i64) -> Subscription {
    Subscription {
        broken_per_attempt,
        plan_calls: 2 * (2 + broken_per_attempt),
        ..plan()
    }
}

fn broke(retry_at_boot_ms: Option<i64>) -> Outcome {
    Outcome::Broken { retry_at_boot_ms }
}

/// Send this request, unless the broker refuses it first.
fn send(b: &Broker, lease: &Lease, n: u8, outcome: Outcome) -> (Result<Charge>, bool) {
    let mut sent = false;
    let result = b.infer_while(lease, call(lease, n), &(), |_| {
        sent = true;
        outcome
    });
    (result, sent)
}

fn answered(n: u8) -> Outcome {
    Outcome::Accepted {
        provider_key: id(n),
        units: None,
        reply: "text".into(),
    }
}

#[test]
fn only_replies_that_broke_off_leave_room_for_another_request() {
    let (accepted, lost) = (Ok(Charge::Included(0)), Err(Error::Broken(None)));
    let p = breaking(3);
    // They take nothing from the calls of the attempt.
    let (_dir, b, lease) = start_plan(p);
    assert_eq!(send(&b, &lease, 1, broke(None)), (lost, true));
    assert_eq!(send(&b, &lease, 2, answered(1)), (accepted, true));
    assert_eq!(send(&b, &lease, 3, broke(None)), (lost, true));
    assert_eq!(send(&b, &lease, 4, answered(2)), (accepted, true));
    let more = send(&b, &lease, 5, answered(3));
    assert_eq!(more, (Err(Error::Exhausted), false));
    for (n, status) in [
        (1, Status::Uncertain),
        (2, Status::Settled(Charge::Included(0))),
    ] {
        let entry = b.entry(call(&lease, n).operation()).unwrap();
        assert_eq!(entry.status, status);
    }

    // The approval limits their number.
    let (_dir, b, lease) = start_plan(p);
    for n in 1..=3 {
        assert_eq!(send(&b, &lease, n, broke(None)), (lost, true));
    }
    let open = (Err(Error::Uncertain), false);
    assert_eq!(send(&b, &lease, 4, answered(1)), open);

    // Nobody knows whether another reply is still on its way.
    let unclear = Outcome::Uncertain {
        retry_at_boot_ms: None,
    };
    for outcome in [unclear, Outcome::Late] {
        let (_dir, b, lease) = start_plan(p);
        let peer = b.reserve_subscription(p, id(22)).unwrap();
        assert_eq!(send(&b, &peer, 1, broke(None)), (lost, true));
        assert_eq!(send(&b, &lease, 2, broke(None)), (lost, true));
        let result = send(&b, &lease, 3, outcome);
        assert_eq!(result, (Err(Error::Uncertain), true));
        assert_eq!(send(&b, &lease, 4, answered(1)), open);
        assert_eq!(send(&b, &peer, 5, answered(1)), (accepted, true));
    }
}

/// Until when the ledger wants to wait, and until when a new attempt has to.
#[track_caller]
fn waits(b: &Broker, p: Subscription) -> Option<i64> {
    let known = b.pause(p.plan).unwrap();
    let reserved = match b.reserve_subscription(p, id(99)) {
        Ok(lease) => panic!("nothing in the way, {known:?}, {:?}", b.revoke(&lease)),
        Err(Error::Throttled(until)) => Some(until),
        Err(_) => None,
    };
    assert_eq!(known, reserved);
    known
}

#[test]
fn a_known_pause_lasts_as_long_as_no_attempt_can_start() {
    let p = plan();
    let other = Subscription { plan: id(77), ..p };
    let (_dir, b, lease) = start_plan(p);
    b.approve_subscription(other, true, true, true).unwrap();
    assert_eq!(b.pause(p.plan), Ok(None));
    let refused = b.infer(&lease, call(&lease, 1), rate(Some(5_000)));
    assert_eq!(refused, Err(Error::Throttled(5_000)));
    b.revoke(&lease).unwrap();
    for now in [100, 4_999] {
        at(&b, now);
        // It belongs to the account.
        assert_eq!([waits(&b, p), waits(&b, other)], [Some(5_000); 2]);
    }
    at(&b, 5_000);
    assert_eq!(b.pause(p.plan), Ok(None));
    b.revoke(&b.reserve_subscription(p, id(12)).unwrap())
        .unwrap();

    // Nobody waits for something that does not end with the pause.
    at(&b, 200);
    let sql = |text: &str| {
        let changed = b.state().unwrap().store.db.execute(text, []);
        assert_eq!(changed, Ok(1), "{text}");
    };
    let lease = b.reserve_subscription(other, id(13)).err();
    assert_eq!(lease, Some(Error::Throttled(5_000)));
    let account = subscription::account(p.route, id(10));
    sql(&format!(
        "INSERT INTO rate_stop VALUES('{account}','{}')",
        p.plan.hex()
    ));
    assert_eq!([waits(&b, p), waits(&b, other)], [None, Some(5_000)]);
    sql("UPDATE pause SET boot_id='another'");
    assert_eq!(waits(&b, other), None);
    let boot = b.state().unwrap().store.boot.clone();
    sql(&format!("UPDATE pause SET boot_id='{boot}'"));
    assert_eq!(waits(&b, other), Some(5_000));
    b.end_window(p.route, id(10), None).unwrap();
    assert_eq!(waits(&b, other), None);

    // Without a sign-in nobody knows which pause counts.
    b.sign_out().unwrap();
    assert_eq!(b.pause(p.plan), Ok(None));
    b.sign_in(window(p, 11)).unwrap();
    assert_eq!(b.pause(p.plan), Ok(None));
}

#[test]
fn a_reply_that_broke_off_can_pause_the_window() {
    let p = breaking(3);
    let (_dir, b, lease) = start_plan(p);
    let peer = b.reserve_subscription(p, id(22)).unwrap();
    let lost = Err(Error::Broken(Some(900)));
    assert_eq!(send(&b, &lease, 1, broke(Some(900))), (lost, true));
    at(&b, 899);
    let waiting = (Err(Error::Throttled(900)), false);
    assert_eq!(send(&b, &lease, 2, answered(1)), waiting);
    assert_eq!(send(&b, &peer, 1, answered(1)), waiting);
    at(&b, 900);
    let accepted = (Ok(Charge::Included(0)), true);
    assert_eq!(send(&b, &lease, 3, answered(1)), accepted);
}

/// Otherwise its number could no longer tell what the attempt has used.
#[test]
fn a_call_whose_reply_broke_off_stays_open_while_its_lease_is_in_use() {
    let p = breaking(3);
    let (_dir, b, lease) = start_plan(p);
    let peer = b.reserve_subscription(p, id(22)).unwrap();
    let lost = (Err(Error::Broken(None)), true);
    assert_eq!(send(&b, &lease, 1, broke(None)), lost);
    let operation = call(&lease, 1).operation();
    let receipt = Receipt {
        operation,
        route: p.route,
        provider_key: id(9),
        charge: Charge::Included(5),
    };
    assert_eq!(b.reconcile(receipt), Err(Error::Busy));
    b.revoke(&peer).unwrap();
    assert_eq!(b.reconcile(receipt), Err(Error::Busy));
    b.revoke(&lease).unwrap();
    // It holds five calls of the plan, and the other five are free again.
    let next = b.reserve_subscription(p, id(23)).unwrap();
    let more = b.reserve_subscription(p, id(24));
    assert_eq!(more.err(), Some(Error::Exhausted));
    b.revoke(&next).unwrap();
    b.reconcile(receipt).unwrap();
    let settled = Status::Settled(Charge::Included(5));
    assert_eq!(b.entry(operation).unwrap().status, settled);
}

#[test]
fn a_reply_that_broke_off_ends_no_row_of_refusals() {
    let (_dir, b, lease) = start_plan(breaking(3));
    let refused = || {
        Outcome::Refused(Refusal::Rate {
            retry_at_boot_ms: None,
        })
    };
    let waiting = |until| (Err(Error::Throttled(until)), true);
    assert_eq!(send(&b, &lease, 1, refused()), waiting(1100));
    at(&b, 1100);
    let lost = (Err(Error::Broken(None)), true);
    assert_eq!(send(&b, &lease, 2, broke(None)), lost);
    assert_eq!(send(&b, &lease, 3, refused()), waiting(3100));
    at(&b, 3100);
    let accepted = (Ok(Charge::Included(0)), true);
    assert_eq!(send(&b, &lease, 4, answered(1)), accepted);
    assert_eq!(send(&b, &lease, 5, refused()), waiting(4100));
}
