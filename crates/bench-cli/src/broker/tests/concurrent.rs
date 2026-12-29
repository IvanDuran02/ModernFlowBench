//! Hold a synthetic reply until another caller has finished its work.
use super::*;
use std::{sync::mpsc, thread, time::Duration};

pub(crate) fn before_reply(b: &Broker, wait: impl FnOnce() + Send + 'static) {
    b.state().unwrap().provider.before_reply = Some(Box::new(wait));
}

pub(crate) fn with_pending_calls(
    b: &Broker,
    count: u8,
    call: &(impl Fn(u8) + Sync),
    peer: impl FnOnce(),
) {
    if count == 0 {
        peer();
    } else {
        while_pending(
            b,
            || call(count),
            || with_pending_calls(b, count - 1, call, peer),
        );
    }
}

pub(crate) fn while_pending<T: Send>(
    b: &Broker,
    call: impl FnOnce() -> T + Send,
    peer: impl FnOnce(),
) -> T {
    // Timeouts only guard against a broken test hanging the suite.
    const LIMIT: Duration = Duration::from_secs(60);
    thread::scope(|scope| {
        let (accepted, wait) = mpsc::channel();
        let (reply, pending) = mpsc::channel();
        before_reply(b, move || {
            accepted.send(()).unwrap();
            // A failed peer drops the sender while unwinding.
            assert_ne!(
                pending.recv_timeout(LIMIT),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
        });
        let caller = scope.spawn(call);
        wait.recv_timeout(LIMIT).unwrap();
        assert!(b.0.try_lock().is_ok(), "the provider holds the broker lock");
        peer();
        reply.send(()).unwrap();
        caller.join().unwrap()
    })
}

#[test]
fn approval_and_handoff_share_one_lock() {
    let t = terms();
    let (_dir, b) = start(t);
    let lease = reserve(&b, t).unwrap();
    let req = request(t, 1, 1);
    // Count acquisitions up to handoff, without relying on another thread
    // winning a race between a mistaken unlock and relock.
    let before = AtomicUsize::new(0);
    let result = while_pending(
        &b,
        || {
            before.store(b.state().unwrap().acquisitions.get(), Ordering::Relaxed);
            b.infer(&lease, req, demand(1, 1))
        },
        || {
            let s = b.0.try_lock().unwrap();
            assert!(s.provider.in_flight.contains(&req.operation()));
            assert_eq!(s.acquisitions.get(), before.load(Ordering::Relaxed) + 1);
        },
    );
    assert_eq!(result, Ok(Charge::Billed(1)));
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
        let t = Terms {
            allowance: 4,
            ..terms()
        };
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
            let req = request(t, n, 1);
            assert_eq!(b.entry(req.operation()).unwrap().status, Status::Uncertain);
            // The reply ended the call. Its missing receipt can now arrive
            // twice without charging twice or clearing the account pause.
            let receipt = evidence(req, n, Charge::Billed(1));
            b.reconcile(receipt).unwrap();
            b.reconcile(receipt).unwrap();
            assert_eq!(
                b.entry(req.operation()).unwrap().status,
                Status::Settled(Charge::Billed(1))
            );
        }
        assert_eq!(
            b.infer(&lease, request(t, 4, 1), LOST),
            Err(Error::Throttled(140))
        );
        b.state().unwrap().time = Some(140);
        b.infer(&lease, request(t, 4, 1), demand(4, 1)).unwrap();
        assert_eq!(
            b.infer(&lease, request(t, 5, 1), LOST),
            Err(Error::Exhausted)
        );
        assert_eq!(b.calls(), Ok(4));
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
