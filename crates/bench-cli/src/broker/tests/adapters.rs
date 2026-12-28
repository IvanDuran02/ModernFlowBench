//! Contract tests across the private adapter and trusted broker boundary.
use super::*;
use crate::adapters::{Error as Failure, selection::*, *};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const TRACE: &str = include_str!("../../adapters/fixtures/codex.jsonl");
const GENERIC: &str = include_str!("../../adapters/fixtures/adapter.py");

fn inputs(adapter: Adapter) -> (Preset, Installation, Connection, Requirement) {
    let (harness, version, binary, model, effort, requirement) = match adapter {
        Adapter::GenericV1 => (
            "example-cli",
            "1",
            Id::of(GENERIC.as_bytes()),
            "example",
            None,
            Requirement::Descriptive,
        ),
        Adapter::Codex0180 => (
            "codex",
            "0.180.0",
            Id(std::array::from_fn(|i| {
                u8::from_str_radix(&CODEX_SHA256[i * 2..i * 2 + 2], 16).unwrap()
            })),
            "gpt-5.1-codex",
            Some("medium".to_string()),
            Requirement::ExactRelease(id(14)),
        ),
    };
    let challenge = Challenge {
        owner: Owner {
            principal: id(1),
            project: id(19),
        },
        nonce: id(20),
    };
    let d = Declaration {
        provider: "lab".into(),
        harness: harness.into(),
        model: model.into(),
        effort,
        tier: None,
    };
    let (mut slot, r) = Slot::issue(challenge, d).unwrap();
    let p = resolve(challenge, None, Some((&mut slot, r)), &[], |_, _| true).unwrap();
    (
        p,
        Installation {
            adapter,
            harness: harness.into(),
            version: version.into(),
            binary,
        },
        Connection {
            provider: Id::of(b"lab"),
            account: id(6),
            destination: id(7),
            billing: Billing::Api,
        },
        requirement,
    )
}

fn prepare(adapter: Adapter) -> (Scratch, Broker, Plan, Terms, Observation) {
    let (p, i, c, r) = inputs(adapter);
    let plan = Plan::negotiate(p, i, c, r, &[]).unwrap();
    let mut t = terms();
    t.allowance = 100;
    t.scope.route = plan.route();
    t.deadline_boot_ms = boot_ms() + 120_000;
    t.settle_by_boot_ms = t.deadline_boot_ms + 1000;
    let dir = Scratch::new();
    let b = Broker::create(&dir.0, id(0)).unwrap();
    b.sign_in(Session {
        expires_boot_ms: t.deadline_boot_ms,
        guaranteed_through_ms: t.settle_by_boot_ms,
        ..session(t)
    })
    .unwrap();
    let e = Observation {
        scope: t.scope,
        binary: plan.installation().binary,
        auth: Support::Supported,
        fresh: Support::Supported,
        confined: Support::Supported,
        controls: (adapter == Adapter::Codex0180).then(|| plan.selection().requested().clone()),
        release: (adapter == Adapter::Codex0180).then(|| id(14)),
    };
    (dir, b, plan, t, e)
}

fn begin<'a>(p: &'a mut Plan, b: &'a Broker, t: Terms, e: &Observation) -> (Attempt<'a>, Launch) {
    let mut a = p.start(b, t, b.approve(t, true, true).unwrap(), e).unwrap();
    let l = a.take_launch(e).unwrap();
    assert!(a.take_launch(e).is_err());
    (a, l)
}

#[test]
fn capability_and_binding_refusals_precede_dispatch() {
    for f in [
        Feature::HostTools,
        Feature::T3Execution,
        Feature::Parallel,
        Feature::Memory,
        Feature::Skills,
        Feature::Tier,
        Feature::ModelEvidence,
        Feature::Effort,
        Feature::StructuredUsage,
    ] {
        let (p, i, c, r) = inputs(Adapter::GenericV1);
        assert!(matches!(
            Plan::negotiate(p, i, c, r, &[f]),
            Err(Failure::Unsupported)
        ));
    }
    let (p, mut i, c, r) = inputs(Adapter::Codex0180);
    i.binary = id(99);
    assert!(matches!(
        Plan::negotiate(p, i, c, r, &[]),
        Err(Failure::Unsupported)
    ));
    let (_dir, b, mut p, t, mut e) = prepare(Adapter::Codex0180);
    let mut denied = |ev: &Observation| {
        assert!(
            p.start(&b, t, b.approve(t, true, true).unwrap(), ev)
                .is_err()
        )
    };
    e.fresh = Support::Unknown;
    denied(&e);
    e.fresh = Support::Supported;
    e.auth = Support::Unknown;
    denied(&e);
    e.auth = Support::Supported;
    e.confined = Support::Unsupported;
    denied(&e);
    e.confined = Support::Supported;
    e.binary = id(31);
    denied(&e);
    e.binary = pinned();
    e.release = None;
    denied(&e);
    e.release = Some(id(14));
    e.controls = None;
    denied(&e);
    assert_eq!(b.calls(), Ok(0));
    assert!(b.journal(None).unwrap().is_empty());
}
fn pinned() -> Id {
    inputs(Adapter::Codex0180).1.binary
}

#[test]
fn drift_stops_the_route_without_erasing_spend() {
    let (_dir, b, mut p, t, mut e) = prepare(Adapter::Codex0180);
    let (mut a, l) = begin(&mut p, &b, t, &e);
    assert_eq!(l.executable, "/codex");
    assert!(
        !l.argv
            .iter()
            .any(|arg| arg.contains("fixture") || arg == "resume")
    );
    assert_eq!(a.infer(&e, id(1), 3, demand(1, 5)), Ok(Charge::Billed(3)));
    e.controls.as_mut().unwrap().effort = Some("low".into());
    assert_eq!(a.infer(&e, id(2), 3, LOST), Err(Failure::Mismatch));
    e.controls.as_mut().unwrap().effort = Some("medium".into());
    assert_eq!(a.infer(&e, id(3), 3, LOST), Err(Failure::Stopped));
    drop(a);
    let mut next = t;
    next.scope.attempt = id(33);
    e.scope = next.scope;
    assert!(matches!(
        p.start(&b, next, b.approve(next, true, true).unwrap(), &e),
        Err(Failure::Stopped)
    ));
    assert_eq!(b.calls(), Ok(1));
    assert_eq!(
        b.entry(request(t, 1, 3).operation())
            .unwrap()
            .cost_usd_micros(),
        Some(3)
    );
}

#[test]
fn lost_reply_cannot_be_retried_or_claim_identity() {
    let (dir, b, mut p, t, e) = prepare(Adapter::Codex0180);
    let (mut a, _) = begin(&mut p, &b, t, &e);
    assert_eq!(
        a.infer(&e, id(1), 3, LOST),
        Err(Failure::Broker(super::Error::Uncertain))
    );
    assert!(a.finish(&e, TRACE.as_bytes()).is_err());
    drop(b);
    for _ in 0..2 {
        let b = Broker::resume(&dir.0, id(0)).unwrap();
        assert_eq!(b.journal(None).unwrap().len(), 1);
        assert_eq!(
            b.entry(request(t, 1, 3).operation())
                .unwrap()
                .cost_usd_micros(),
            None
        );
        assert_eq!(b.calls(), Ok(0));
    }
}

#[test]
fn terminal_warning_and_reuse_block_identity() {
    let (_dir, b, mut p, mut t, mut e) = prepare(Adapter::Codex0180);
    let clean = TRACE
        .lines()
        .filter(|s| !s.contains("warning"))
        .map(|s| format!("{s}\n"))
        .collect::<String>();
    for n in 1..=3 {
        t.scope.attempt = id(n);
        e.scope = t.scope;
        let (mut a, _) = begin(&mut p, &b, t, &e);
        a.infer(&e, id(1), 3, demand(n, 1)).unwrap();
        match n {
            1 => assert_eq!(a.finish(&e, TRACE.as_bytes()).unwrap().1, Identity::Unknown),
            3 => assert!(matches!(
                a.finish(&e, clean.as_bytes()),
                Err(Failure::Mismatch)
            )),
            2 => assert_eq!(
                a.finish(&e, clean.replace("fixture-1", "fixture-2").as_bytes())
                    .unwrap()
                    .1,
                Identity::SyntheticRelease(id(14))
            ),
            _ => unreachable!(),
        }
    }
}

#[test]
fn generic_process_gets_fresh_state_and_only_declared_identity() {
    let (_dir, b, mut p, mut t, mut e) = prepare(Adapter::GenericV1);
    let mut prior = None;
    for n in 1..=2 {
        t.scope.attempt = id(n);
        e.scope = t.scope;
        let (mut a, l) = begin(&mut p, &b, t, &e);
        assert_eq!(l.executable, "/adapter");
        let home = Scratch::new();
        // Only this fixed, trusted fixture executes on the test host.
        let mut child = Command::new("/usr/bin/python3")
            .args(["-I", "-S", "-c", GENERIC])
            .args(&l.argv)
            .env_clear()
            .env("HOME", &home.0)
            .current_dir(&home.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&l.stdin).unwrap();
        let reply = child.wait_with_output().unwrap();
        assert!(reply.status.success());
        assert_ne!(prior.as_ref(), Some(&reply.stdout));
        a.infer(&e, id(1), 5, demand(n, 3)).unwrap();
        let (out, identity) = a.finish(&e, &reply.stdout).unwrap();
        assert_eq!(identity, Identity::Unknown);
        assert_eq!(out.answer, "done");
        prior = Some(reply.stdout);
    }
    assert_eq!(b.calls(), Ok(2));
}

#[test]
#[ignore = "requires a reviewed standalone binary and isolated Linux lab"]
fn isolated_codex() {
    let binary = fs::canonicalize(std::env::var_os("MFB_LAB_CODEX").unwrap()).unwrap();
    let mut digest = Sha256::new();
    std::io::copy(&mut fs::File::open(&binary).unwrap(), &mut digest).unwrap();
    assert_eq!(Id(digest.finalize().into()), pinned());
    let (_dir, b, mut p, mut t, mut e) = prepare(Adapter::Codex0180);
    for n in 1..=2 {
        t.scope.attempt = id(n);
        e.scope = t.scope;
        let (mut a, l) = begin(&mut p, &b, t, &e);
        assert_eq!(l.executable, "/codex");
        // Synthetic authorization and transport are independent lab checks.
        a.infer(&e, id(1), 3, demand(n, 1)).unwrap();
        let mut child = Command::new("/usr/bin/python3")
            .args(["-I", "../../scripts/lab/probe-codex.py", "--adapter"])
            .arg(&binary)
            .args(&l.argv)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&l.stdin).unwrap();
        let reply = child.wait_with_output().unwrap();
        assert!(reply.status.success());
        let (out, identity) = a.finish(&e, &reply.stdout).unwrap();
        assert_eq!(out.answer, "fixture complete");
        assert_eq!(identity, Identity::Unknown);
        let u = out.usage.unwrap();
        assert_eq!((u.input_tokens, u.output_tokens), (8, 4));
    }
}

#[test]
fn cancellation_and_revocation_fence_launch_and_completion() {
    let (_dir, b, mut p, mut t, mut e) = prepare(Adapter::Codex0180);
    let (mut a, _) = begin(&mut p, &b, t, &e);
    a.stop().unwrap();
    assert_eq!(a.infer(&e, id(1), 3, LOST), Err(Failure::Stopped));
    drop(a);
    t.scope.attempt = id(33);
    e.scope = t.scope;
    let (mut a, _) = begin(&mut p, &b, t, &e);
    a.infer(&e, id(1), 3, demand(1, 2)).unwrap();
    b.sign_out().unwrap();
    assert!(matches!(
        a.finish(&e, TRACE.as_bytes()),
        Err(Failure::Broker(super::Error::Revoked))
    ));
    assert_eq!(b.calls(), Ok(1));

    let (_dir, b, mut p, t, e) = prepare(Adapter::GenericV1);
    let mut a = p
        .start(&b, t, b.approve(t, true, true).unwrap(), &e)
        .unwrap();
    b.sign_out().unwrap();
    assert!(matches!(
        a.take_launch(&e),
        Err(Failure::Broker(super::Error::Revoked))
    ));
    assert_eq!(b.calls(), Ok(0));
}
