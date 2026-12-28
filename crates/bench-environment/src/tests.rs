use super::*;
use Condition::{Completed, Ready};
use Role::{Android, Client, Job, Service};

fn node(id: u8, role: Role, requires: &[(u8, Condition)]) -> Node<'_> {
    Node {
        id,
        role,
        timeout_ms: 100,
        requires,
    }
}

#[test]
fn target_closure_is_stable_and_never_substitutes_for_android() {
    let mut nodes = [
        node(5, Android, &[(3, Ready)]),
        node(4, Client, &[(3, Ready)]),
        node(3, Service, &[(2, Completed), (1, Ready)]),
        node(2, Job, &[(1, Ready)]),
        node(1, Service, &[]),
        node(0, Job, &[]),
    ];
    for _ in 0..nodes.len() {
        let plan = Plan::compile(&nodes, 4).unwrap();
        assert_eq!(
            plan.steps().iter().map(|n| n.id).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(plan.startup_ms(), 400);
        let mut run = plan.begin(0);
        for (id, result) in [(1, Ready), (2, Completed), (3, Ready), (4, Completed)] {
            assert_eq!(run.next_step().unwrap().id, id);
            run.observe(id, Some(result), u64::from(id) * 99).unwrap();
        }
        assert!(run.complete());
        assert!(run.next_step().is_none());
        assert_eq!(run.observe(4, Some(Completed), 400), Err(Failure::Order));
        assert_eq!(
            Plan::compile(&nodes, 5).unwrap_err(),
            Refusal::AndroidUnavailable
        );
        nodes.rotate_left(1);
    }
}

#[test]
fn invalid_graphs_do_not_produce_plans() {
    let db = node(1, Service, &[]);
    let refuse = |nodes: &[Node<'_>]| Plan::compile(nodes, 1).unwrap_err();
    assert_eq!(refuse(&[]), Refusal::Size);
    assert_eq!(refuse(&[db; 65]), Refusal::Size);
    assert_eq!(refuse(&[db, db]), Refusal::Duplicate(1));
    assert_eq!(refuse(&[node(2, Job, &[])]), Refusal::Unknown(1));
    assert_eq!(
        refuse(&[db, node(2, Job, &[(3, Ready)])]),
        Refusal::Unknown(3)
    );
    assert_eq!(
        refuse(&[db, node(2, Job, &[(1, Completed)])]),
        Refusal::Edge(2)
    );
    assert_eq!(
        refuse(&[db, node(2, Job, &[(1, Ready), (1, Ready)])]),
        Refusal::Edge(2)
    );
    assert_eq!(
        refuse(&[
            db,
            node(2, Job, &[(3, Ready)]),
            node(3, Service, &[(2, Completed)])
        ]),
        Refusal::Cycle
    );
    assert_eq!(
        refuse(&[Node {
            timeout_ms: 0,
            ..db
        }]),
        Refusal::Deadline
    );
    let dep = Node {
        timeout_ms: 15_000,
        ..node(0, Job, &[])
    };
    assert_eq!(
        refuse(&[dep, node(1, Service, &[(0, Completed)])]),
        Refusal::Deadline
    );
}

#[test]
fn only_a_completed_migration_unlocks_the_api() {
    let plan = Plan::compile(&[node(1, Job, &[]), node(2, Service, &[(1, Completed)])], 2).unwrap();
    for (id, evidence, now, error) in [
        (1, None, 10, Failure::Unhealthy),
        (1, Some(Ready), 10, Failure::Unhealthy),
        (2, Some(Ready), 10, Failure::Order),
        (1, Some(Completed), 110, Failure::Deadline),
        (1, Some(Completed), 9, Failure::Deadline),
    ] {
        let mut run = plan.begin(10);
        assert_eq!(run.observe(id, evidence, now), Err(error));
        assert!(run.next_step().is_none());
        assert!(!run.complete());
        assert_eq!(run.observe(1, Some(Completed), 11), Err(Failure::Order));
    }
}

#[test]
fn device_loss_fences_and_never_releases_another_session() {
    use device::{Error::*, Slot};
    for (now, connected) in [(10, true), (9, false), (1, true)] {
        let mut slot = Slot::default();
        let mut other = Slot::default();
        let lease = slot.reserve(5, 2, 10).unwrap();
        let foreign = other.reserve(5, 2, 10).unwrap();
        assert_eq!(slot.reconcile(&foreign, true, true), Err(Stale));
        assert_eq!(slot.check(&lease, 3, true), Ok(()));
        assert_eq!(slot.check(&lease, now, connected), Err(Expired));
        assert_eq!(slot.check(&lease, 9, true), Err(Expired));
        assert_eq!(slot.reconcile(&lease, false, true), Err(Unclean));
        assert_eq!(slot.reconcile(&lease, true, false), Err(Unclean));
        assert_eq!(slot.reserve(7, 12, 20).unwrap_err(), Busy);
        slot.reconcile(&lease, true, true).unwrap();
        let next = slot.reserve(5, 12, 20).unwrap();
        assert_eq!(slot.reconcile(&lease, true, true), Err(Stale));
        assert_eq!(slot.check(&next, 13, true), Ok(()));
        assert_eq!(slot.check(&next, 20, true), Err(Expired));
    }
}

#[test]
fn device_reservations_and_checks_reject_expiry_and_clock_rollback() {
    use device::{Error::*, Slot};
    let mut slot = Slot::default();
    assert_eq!(slot.reserve(1, 2, 2).unwrap_err(), Expired);
    assert_eq!(slot.reserve(1, 2, 1).unwrap_err(), Expired);
    let lease = slot.reserve(1, 2, 10).unwrap();
    slot.check(&lease, 5, true).unwrap();
    assert_eq!(slot.check(&lease, 4, true), Err(Expired));
    assert_eq!(slot.check(&lease, 6, true), Err(Expired));
    slot.reconcile(&lease, true, true).unwrap();
    assert_eq!(slot.reserve(2, 4, 10).unwrap_err(), Expired);
}

#[test]
fn incomplete_cleanup_fences_a_healthy_device() {
    use device::{Error::*, Slot};
    for (detached, reset) in [(false, true), (true, false)] {
        let mut slot = Slot::default();
        let lease = slot.reserve(1, 2, 10).unwrap();
        slot.check(&lease, 3, true).unwrap();
        assert_eq!(slot.reconcile(&lease, detached, reset), Err(Unclean));
        assert_eq!(slot.check(&lease, 4, true), Err(Expired));
        assert_eq!(slot.reserve(2, 5, 10).unwrap_err(), Busy);
        slot.reconcile(&lease, true, true).unwrap();
        slot.reserve(2, 6, 10).unwrap();
    }
}
