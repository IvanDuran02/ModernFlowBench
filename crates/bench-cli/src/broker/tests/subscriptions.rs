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
        plan_calls: 4,
        timeout_seconds: 10,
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
    b.approve_subscription(p, true, true).unwrap();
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
    assert_eq!(b.approve_subscription(p, true, true), Err(Error::Denied));
    b.sign_in(window(p, 10)).unwrap();
    for (disclose, consume) in [(false, true), (true, false)] {
        assert_eq!(
            b.approve_subscription(p, disclose, consume),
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
            b.approve_subscription(bad, true, true),
            Err(Error::Unenforceable)
        );
    }
    b.approve_subscription(p, true, true).unwrap();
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
            b.approve_subscription(change, true, true),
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
        b.approve_subscription(changed, true, true),
        Err(Error::Denied)
    );
    b.approve_subscription(
        Subscription {
            plan: id(44),
            ..changed
        },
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
    assert_eq!(
        b.infer(&lease, call(&lease, 4), rate(None)),
        Err(Error::Allowance(None))
    );
    assert_eq!(
        b.infer(&lease, call(&lease, 5), LOST),
        Err(Error::Allowance(None))
    );
    assert_eq!(b.calls(), Ok(4));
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
fn retry_at_or_after_the_deadline_stops_the_window() {
    for retry in [10_100, 10_101, i64::MAX] {
        let p = plan();
        let (_dir, b, lease) = start_plan(p);
        assert_eq!(
            b.infer(&lease, call(&lease, 1), rate(Some(retry))),
            Err(Error::Allowance(Some(retry)))
        );
        assert_eq!(
            b.reserve_subscription(p, id(13)).err(),
            Some(Error::Allowance(Some(retry)))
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
    b.approve_subscription(peer, true, true).unwrap();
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
    let req = call(&lease, 1);
    let result = concurrent::while_pending(
        &b,
        || b.infer(&lease, req, demand(8, 42)),
        || {
            b.withdraw_subscription(p.plan).unwrap();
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
    assert_eq!(b.approve_subscription(p, true, true), Err(Error::Revoked));
    assert_eq!(
        b.reserve_subscription(p, id(41)).err(),
        Some(Error::Revoked)
    );
}

#[test]
fn old_ledgers_reopen_without_granting_the_new_route() {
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
    drop(db);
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
    assert_eq!(b.approve_subscription(p, true, true), Err(Error::Version));
    assert_eq!(
        b.reserve_subscription(p, id(11)).err(),
        Some(Error::Version)
    );
    assert_eq!(b.end_window(p.route, id(11), None), Err(Error::Version));
    assert_eq!(b.withdraw_subscription(p.plan), Err(Error::Version));
    assert_eq!(b.entry(req.operation()).unwrap().cost_usd_micros(), Some(5));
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
    b.approve_subscription(peer, true, true).unwrap();
    let short = b.reserve_subscription(peer, id(12)).unwrap();
    assert_eq!(
        b.infer(&lease, call(&lease, 1), rate(Some(1200))),
        Err(Error::Throttled(1200))
    );
    let unsent = call(&short, 1);
    assert_eq!(
        b.infer(&short, unsent, LOST),
        Err(Error::Allowance(Some(1200)))
    );
    assert_eq!(b.entry(unsent.operation()), Err(Error::Denied));
    at(&b, 1200);
    assert_eq!(
        b.reserve_subscription(peer, id(13)).err(),
        Some(Error::Allowance(Some(1200)))
    );
    assert_eq!(b.calls(), Ok(1));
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
    assert_eq!(
        b.infer(&lease, call(&lease, 1), empty(None)),
        Err(Error::Allowance(None))
    );
    b.withdraw_subscription(p.plan).unwrap();
    let s = b.state().unwrap();
    for sql in [
        "DELETE FROM subscription",
        "UPDATE subscription SET revoked=0",
        "UPDATE subscription SET plan_digest=plan_digest",
        "DELETE FROM refusal",
        "UPDATE refusal SET operation=operation",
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
