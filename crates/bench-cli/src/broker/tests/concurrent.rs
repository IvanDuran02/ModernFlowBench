//! Hold a synthetic reply until another caller has finished its work.
use super::*;
use std::{sync::mpsc, thread, time::Duration};

pub(crate) fn while_pending<T: Send>(
    b: &Broker,
    call: impl FnOnce() -> T + Send,
    peer: impl FnOnce(),
) -> T {
    // Timeouts only guard against a broken test hanging the suite.
    const LIMIT: Duration = Duration::from_secs(10);
    thread::scope(|scope| {
        let (accepted, wait) = mpsc::channel();
        let (reply, pending) = mpsc::channel();
        b.state().unwrap().provider.before_reply = Some(Box::new(move || {
            accepted.send(()).unwrap();
            pending.recv_timeout(LIMIT).unwrap();
        }));
        let caller = scope.spawn(call);
        wait.recv_timeout(LIMIT).unwrap();
        assert!(b.0.try_lock().is_ok(), "the provider holds the broker lock");
        peer();
        reply.send(()).unwrap();
        caller.join().unwrap()
    })
}

#[test]
fn pending_caps_count_until_their_own_receipts_arrive() {
    for billing in [Billing::Api, Billing::Subscription] {
        let mut t = Terms {
            allowance: 10,
            plan_limit: 10,
            account_limit: 10,
            ..terms()
        };
        t.scope.route.billing = billing;
        let charge = match billing {
            Billing::Api => Charge::Billed,
            Billing::Subscription => Charge::Included,
        };
        let (dir, b) = start(t);
        let lease = reserve(&b, t).unwrap();
        let first = request(t, 1, 7);
        let second = request(t, 2, 3);
        let third = request(t, 3, 4);
        let result = while_pending(
            &b,
            || b.infer(&lease, first, demand(1, 4)),
            || {
                // Another connection must already see both committed claims.
                let db = rusqlite::Connection::open(dir.file()).unwrap();
                let links: i64 = db
                    .query_row(
                        "SELECT count(*) FROM dispatch_claim JOIN claim USING(lease_id,pool_id)
                         WHERE operation=? AND amount=10 AND release_proof IS NULL",
                        [first.operation().hex()],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(links, 2);
                assert_eq!(
                    b.entry(first.operation()).unwrap().status,
                    Status::Uncertain
                );
                assert_eq!(b.infer(&lease, first, LOST), Err(Error::Duplicate));
                assert_eq!(
                    b.reconcile(evidence(first, 1, Charge::ProvenUnsent)),
                    Err(Error::Busy)
                );
                assert_eq!(b.infer(&lease, second, demand(2, 2)), Ok(charge(2)));
                b.reconcile(evidence(second, 2, charge(2))).unwrap();
                assert_eq!(b.reconcile(evidence(first, 1, charge(4))), Err(Error::Busy));
                assert_eq!(b.infer(&lease, third, LOST), Err(Error::Exhausted));
                assert_eq!(b.calls(), Ok(2));
            },
        );
        assert_eq!(result, Ok(charge(4)));
        b.reconcile(evidence(first, 1, charge(4))).unwrap();
        assert_eq!(b.infer(&lease, third, demand(3, 50)), Ok(charge(4)));
        assert_eq!(
            b.infer(&lease, request(t, 4, 1), LOST),
            Err(Error::Exhausted)
        );
        assert_eq!(b.calls(), Ok(3));
        assert_eq!(*b.state().unwrap().provider.consumed.lock().unwrap(), 10);
    }
}

#[test]
fn a_weaker_refresh_cannot_authorize_a_pending_answer() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 100);
    let result = while_pending(
        &b,
        || b.infer(&lease, req, demand(1, 25)),
        || {
            let mut fresh = session(t);
            fresh.proof = Some(Enforcement::Metered {
                max_enforceable_request_micros: 99,
            });
            b.refresh(fresh).unwrap();
        },
    );
    assert_eq!(result, Err(Error::Unenforceable));
    assert_eq!(
        b.entry(req.operation()).unwrap().cost_usd_micros(),
        Some(25)
    );
}

#[test]
fn revocation_withholds_the_answer_but_settles_the_original_charge() {
    for sign_out in [false, true] {
        let t = terms();
        let (_dir, b) = start(t);
        let lease = reserve(&b, t).unwrap();
        let req = request(t, 1, 100);
        let mut next = t;
        next.scope.attempt = id(44);
        next.scope.plan = id(45);
        next.allowance = 1;
        let result = while_pending(
            &b,
            || b.infer(&lease, req, demand(1, 25)),
            || {
                if sign_out {
                    b.sign_out().unwrap();
                    login(&b, t);
                } else {
                    b.revoke(&lease).unwrap();
                }
                assert_eq!(b.validate_active(&lease, 1), Err(Error::Revoked));
                assert_eq!(reserve(&b, next).err(), Some(Error::Exhausted));
            },
        );
        assert_eq!(result, Err(Error::Revoked));
        assert_eq!(
            b.entry(req.operation()).unwrap().cost_usd_micros(),
            Some(25)
        );
        b.reconcile(evidence(req, 1, Charge::Billed(25))).unwrap();
        next.allowance = t.account_limit - 24;
        assert_eq!(reserve(&b, next).err(), Some(Error::Exhausted));
        next.allowance -= 1;
        reserve(&b, next).unwrap();
        assert_eq!(b.calls(), Ok(1));
    }
}

#[test]
fn overlapping_throttles_keep_the_longest_pause_without_losing_a_reply() {
    for (slow, fast) in [(110, 140), (140, 110)] {
        let t = terms();
        let (_dir, b) = start(t);
        let lease = reserve(&b, t).unwrap();
        let throttle = |n, retry_at_boot_ms| {
            b.infer(
                &lease,
                request(t, n, 1),
                Simulated::Throttled { retry_at_boot_ms },
            )
        };
        let result = while_pending(
            &b,
            || b.infer(&lease, request(t, 1, 1), demand(1, 1)),
            || {
                let later = while_pending(
                    &b,
                    || throttle(2, slow),
                    || assert_eq!(throttle(3, fast), Err(Error::Throttled(fast))),
                );
                assert_eq!(later, Err(Error::Throttled(140)));
                b.state().unwrap().time = Some(120);
                assert_eq!(b.validate_active(&lease, 1), Ok(()));
                assert_eq!(
                    b.infer(&lease, request(t, 4, 1), LOST),
                    Err(Error::Throttled(140))
                );
            },
        );
        assert_eq!(result, Ok(Charge::Billed(1)));
        assert_eq!(b.calls(), Ok(3));
        for n in [2, 3] {
            assert_eq!(
                b.entry(request(t, n, 1).operation()).unwrap().status,
                Status::Uncertain
            );
        }
        b.state().unwrap().time = Some(140);
        b.infer(&lease, request(t, 4, 1), demand(4, 1)).unwrap();
    }
}

#[test]
fn a_late_throttle_belongs_to_the_original_account_window() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let mut other = t;
    other.scope.plan = id(31);
    other.scope.attempt = id(32);
    other.window = id(33);
    let result = while_pending(
        &b,
        || {
            b.infer(
                &lease,
                request(t, 1, 1),
                Simulated::Throttled {
                    retry_at_boot_ms: 140,
                },
            )
        },
        || {
            b.sign_out().unwrap();
            login(&b, other);
        },
    );
    assert_eq!(result, Err(Error::Throttled(140)));
    let fresh = reserve(&b, other).unwrap();
    b.infer(&fresh, request(other, 2, 1), demand(2, 1)).unwrap();
    b.sign_out().unwrap();
    login(&b, t);
    let mut next = t;
    next.scope.attempt = id(34);
    assert_eq!(reserve(&b, next).err(), Some(Error::Throttled(140)));
}

#[test]
fn a_full_provider_refuses_before_dispatch_and_returns_each_slot() {
    fn fill(b: &Broker, lease: &Lease, n: u8) {
        let t = lease.terms;
        let req = request(t, n, 1);
        if usize::from(n) == SYNTHETIC_SLOTS {
            assert_eq!(b.infer(lease, req, LOST), Err(Error::Busy));
            assert_eq!(b.entry(req.operation()), Err(Error::Denied));
            assert_eq!(b.calls(), Ok(SYNTHETIC_SLOTS as u64));
            return;
        }
        let result = while_pending(b, || b.infer(lease, req, LOST), || fill(b, lease, n + 1));
        assert_eq!(result, Err(Error::Uncertain));
        b.reconcile(evidence(req, n, Charge::Billed(1))).unwrap();
    }
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    fill(&b, &lease, 0);
    b.infer(&lease, request(t, SYNTHETIC_SLOTS as u8, 1), demand(9, 1))
        .unwrap();
}
