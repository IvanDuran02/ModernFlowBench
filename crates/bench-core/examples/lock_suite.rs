//! Lock plans for the synthetic parcel project, record two runs, and
//! print every object behind them. `scripts/check-suite.py` derives the same
//! results on its own.
use modernflowbench_core::inventory::digest;
use modernflowbench_core::suite::{
    CallOutcome, CellRecord, Draft, Driver, End, File, Grade, Grader, Locked, Measure, Missing,
    Objects, Observation, ObservedControls, Omitted, Profile, Proof, ProviderCall, ProviderLimit,
    ProviderReport, Query, Quota, Report, Request, Result, Run, Sha, Stamp, Tree, Trial,
    fixture::{
        Fixture, Parcel, Prepared, earlier_subscription_plan, request, setup, subscription_request,
    },
    prepared::LIMITS,
    verification::{Probe, RustTests, Verification},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn texts(objects: &Objects) -> BTreeMap<&str, &str> {
    let text = |bytes| str::from_utf8(bytes).expect("UTF-8 fixture");
    objects.iter().map(|(id, b)| (id, text(b))).collect()
}

fn lock(fixture: &Fixture, request: Request) -> Result<(Locked, Value)> {
    confirm(fixture.propose(request, &mut Parcel)?)
}

fn confirm(draft: Draft) -> Result<(Locked, Value)> {
    let (digest, review) = (draft.digest().to_owned(), draft.review().clone());
    let objects = draft.lock(&digest)?.objects();
    // Reopening has to work from the digest and these objects alone.
    let plan = Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec()))?;
    let bundle = bundle(&plan);
    assert_eq!(bundle["review"], review);
    Ok((plan, bundle))
}

fn bundle(plan: &Locked) -> Value {
    let draft = plan.draft();
    json!({"plan_digest":draft.digest(),"review":draft.review(),"objects":texts(&plan.objects())})
}

fn cell(row: &CellRecord) -> Value {
    json!({"digest":row.digest(),"objects":texts(row.objects())})
}

fn graded(trial: &Trial, grade: &Grade) -> Value {
    let grades = [
        json!({"digest":grade.digest(),"objects":texts(grade.objects()),"cell":cell(grade.cell())}),
    ];
    json!({"attempt":trial.attempt(),"objects":texts(trial.objects()),
        "capture":trial.capture(),"result":null,"grades":grades})
}

/// A worker that answered while its last model call was still open. Nobody
/// knows what the call used, and the edit counts anyway.
fn finished(plan: &Locked, run: &Run) -> Result<(Trial, String)> {
    let cell = 3;
    let missing = Measure::unknown(Missing::Missing);
    let id = |digit: &str| digit.repeat(64).try_into();
    let mut accepted = ProviderCall::unreported(id("8")?, CallOutcome::Accepted, Measure::known(1));
    accepted.input_tokens = Measure::known(8);
    let open = ProviderCall::unreported(id("9")?, CallOutcome::Uncertain, missing);
    let calls = vec![accepted, open];
    let start = plan.start(&plan.schedule()[cell].arm_id).expect("arm");
    let mut left = start.source.files().clone();
    let band = "UPTO(5, \"4\")\nUPTO(20, \"9\")\nUPTO(30, \"15\")\n";
    left.insert("src/rates.def".into(), File::new(false, band.as_bytes()));
    let report = Report {
        attempt: "9".repeat(32).try_into()?,
        cell,
        end: End::Collected,
        detail: None,
        duration_ms: Some(2500),
        paused_ms: Some(0),
        omitted: Some(Omitted::default()),
        operations: calls.iter().map(|c| c.operation.clone()).collect(),
        answer: Some("done".into()),
        exit_code: None,
        oom_kills: Some(0),
        refused_processes: Some(2),
        proof: Proof::Emptied,
    };
    let provider = ProviderReport {
        window_digest: id("8")?,
        retry_of: None,
        gap_ms: Measure::unknown(Missing::NotApplicable),
        allowance_wait_ms: Measure::known(0),
        provider_limit: None,
        observed: ObservedControls::default(),
        calls,
    };
    let trial = run.record_subscription(plan, report, Some(&left), provider)?;
    let result = trial.result().expect("an edit to grade").digest().into();
    Ok((trial, result))
}

/// Two of these attempts ran out of time after waiting this long.
fn subscribed(plan: &Locked, waits: [u64; 2]) -> Result<Value> {
    let mut settings = setup();
    settings.limits.inference = Some(Quota::calls(3));
    let run = Run::new(plan, settings)?;
    let mut trials = Vec::new();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into()?,
        created_ms: 4,
    };
    let mut parcel = Parcel;
    let mut grader = Grader::check(plan, &run, stamp, &mut parcel)?;
    let mut launched = Vec::new();
    for repeat in [false, true] {
        let mut calls = Vec::new();
        let outcomes = if repeat {
            vec![("d", CallOutcome::Accepted), ("e", CallOutcome::Accepted)]
        } else {
            vec![
                ("a", CallOutcome::Refused),
                ("b", CallOutcome::Accepted),
                ("c", CallOutcome::Refused),
            ]
        };
        for (id, outcome) in outcomes {
            let charged = outcome == CallOutcome::Accepted;
            let mut call = ProviderCall::unreported(
                id.repeat(64).try_into()?,
                outcome,
                Measure::known(u64::from(charged)),
            );
            if charged {
                call.model = Measure::known("model".into());
                call.input_tokens = Measure::known(8);
                call.output_tokens = Measure::known(4);
                call.summary = Some(id == "e");
            }
            calls.push(call);
        }
        let report = Report {
            attempt: (if repeat { "2" } else { "1" }).repeat(32).try_into()?,
            cell: 0,
            end: if repeat {
                End::Exited
            } else {
                End::Interrupted
            },
            detail: None,
            duration_ms: Some(if repeat { 3000 } else { 2000 }),
            paused_ms: Some(0),
            omitted: None,
            operations: calls.iter().map(|c| c.operation.clone()).collect(),
            answer: None,
            exit_code: repeat.then_some(1),
            oom_kills: Some(0),
            refused_processes: Some(if repeat { 3 } else { 0 }),
            proof: Proof::Emptied,
        };
        let provider = ProviderReport {
            window_digest: (if repeat { "8" } else { "7" }).repeat(64).try_into()?,
            retry_of: repeat.then(|| "1".repeat(32).try_into()).transpose()?,
            gap_ms: if repeat {
                Measure::known(60_000)
            } else {
                Measure::unknown(Missing::NotApplicable)
            },
            allowance_wait_ms: Measure::known(if repeat { 0 } else { 1000 }),
            provider_limit: (!repeat).then_some(ProviderLimit::Allowance),
            observed: ObservedControls::default(),
            calls,
        };
        let trial = run.record_subscription(plan, report, None, provider)?;
        let grade = grader.grade(&trial)?.expect("a launched attempt");
        launched.push(grade.cell().clone());
        trials.push(graded(&trial, &grade));
    }
    // The model was still busy at the deadline, so nobody knows what the last
    // call used. A wait before that moved the deadline, if the plan says so. Only
    // what did not come back is not the worker's fault. In the second one a
    // reply broke off, and the same request was sent again.
    for (cell, waited) in [(1, waits[0]), (2, waits[1])] {
        let ids = [2 * cell + 1, 2 * cell + 2].map(|n| n.to_string().repeat(64));
        let [first, last] = ids.map(Sha::try_from);
        let missing = Measure::unknown(Missing::Missing);
        let mut accepted =
            ProviderCall::unreported(first?, CallOutcome::Accepted, Measure::known(1));
        accepted.input_tokens = Measure::known(8);
        let open = ProviderCall::unreported(last?, CallOutcome::Uncertain, missing);
        let mut calls = vec![accepted, open];
        if cell == 2 {
            let id = "7".repeat(64).try_into()?;
            let broken = ProviderCall::unreported(id, CallOutcome::Broken, missing);
            calls.insert(1, broken);
        }
        let report = Report {
            attempt: ["5", "6"][cell - 1].repeat(32).try_into()?,
            cell,
            end: End::Timeout,
            detail: None,
            duration_ms: Some(
                plan.timeout_seconds() * 1000
                    + plan.given_back_ms(waited)
                    + if cell == 1 { 20_000 } else { 0 },
            ),
            paused_ms: Some(0),
            omitted: None,
            operations: calls.iter().map(|c| c.operation.clone()).collect(),
            answer: None,
            exit_code: None,
            oom_kills: Some(0),
            // Nobody could read it in the first one.
            refused_processes: (cell == 2).then_some(0),
            proof: Proof::Emptied,
        };
        let provider = ProviderReport {
            window_digest: "8".repeat(64).try_into()?,
            retry_of: None,
            gap_ms: Measure::unknown(Missing::NotApplicable),
            allowance_wait_ms: Measure::known(waited),
            provider_limit: None,
            observed: ObservedControls::default(),
            calls,
        };
        let trial = run.record_subscription(plan, report, None, provider)?;
        let grade = grader.grade(&trial)?.expect("a launched attempt");
        launched.push(grade.cell().clone());
        trials.push(graded(&trial, &grade));
    }
    let (trial, result) = finished(plan, &run)?;
    let grade = grader.grade(&trial)?.expect("a launched attempt");
    launched.push(grade.cell().clone());
    let mut row = graded(&trial, &grade);
    row["result"] = json!(result);
    trials.push(row);
    let cells = run.cells(plan, launched)?;
    Ok(
        json!({"digest":run.digest(),"setup":run.setup(),"trials":trials,"objects":texts(run.objects()),
        "combined":cell(&cells[0])}),
    )
}

// This second driver loses its identity after the controls. No answer
// from the changed driver can become evidence against the edit.
struct Drift(std::cell::Cell<bool>);
impl Driver for &Drift {
    fn identity(&self) -> String {
        if self.0.get() {
            "f".repeat(64)
        } else {
            Parcel.identity()
        }
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        Parcel.observe(tree, queries, seed)
    }
}

// The same answers from a pinned verifier that names a package it could not
// get for every project that does not build.
struct Pinned(Value);
impl Driver for Pinned {
    fn identity(&self) -> String {
        digest(&self.0)
    }
    fn verifier(&self) -> Option<Value> {
        Some(self.0.clone())
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        match Parcel.observe(tree, queries, seed) {
            Observation::Broken => Observation::Unresolved("spare-part".into()),
            seen => seen,
        }
    }
}

fn main() -> Result<()> {
    let fixture = Fixture::load();
    let mut three = request();
    three.config.repetitions = 3;
    let (plan, portable) = lock(&fixture, three)?;

    let run = Run::new(&plan, setup())?;
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into()?,
        created_ms: 4,
    };
    let mut parcel = Parcel;
    let mut grader = Grader::check(&plan, &run, stamp.clone(), &mut parcel)?;
    let pin = json!({"format":"verifier-1","recipe":"parcel","script_digest":"a".repeat(64),
        "toolchain_digest":"b".repeat(64),"isolation":"bubblewrap","memory_bytes":256<<20,
        "tasks":32,"timeout_seconds":60,"cpu_percent":100});
    let mut pinned = Pinned(pin);
    let mut other = Grader::check(&plan, &run, stamp.clone(), &mut pinned)?;
    let mut explained = Vec::new();
    let mut trials = Vec::new();
    for trial in fixture.trials(&plan, &run)? {
        if let Some(grade) = other.grade(&trial)? {
            explained.push(
                json!({"digest":grade.digest(),"objects":texts(grade.objects()),
                "cell":cell(grade.cell()),"explanation":grade.explanation()}),
            );
        }
        let result = trial.result().map(|tree| tree.digest());
        let mut grades = Vec::new();
        if let Some(first) = grader.grade(&trial)? {
            let again = if first.record()["build"] == false {
                let drift = Drift(std::cell::Cell::new(false));
                let mut driver = &drift;
                let mut checked = Grader::check(&plan, &run, stamp.clone(), &mut driver)?;
                drift.0.set(true);
                checked.regrade(&trial, &first)?
            } else {
                grader.regrade(&trial, &first)?
            };
            for grade in [first, again] {
                grades.push(json!({"digest":grade.digest(),"objects":texts(grade.objects()),"cell":cell(grade.cell())}));
            }
        }
        trials.push(json!({"attempt":trial.attempt(),"capture":trial.capture(),
            "result":result,"objects":texts(trial.objects()),"grades":grades}));
    }
    let unrun = plan
        .schedule()
        .iter()
        .position(|p| p.task_id == "heavy" && p.repetition == 3 && p.arm_id == "bare")
        .expect("unused place");
    let run = json!({"unrun":cell(&run.cells(&plan, vec![])?[unrun]),"digest":run.digest(),"setup":run.setup(),"trials":trials,
        "objects":texts(run.objects())});

    // The same project after its owner decided that nothing blocked matters.
    let mut two = Request {
        portable: false,
        ..request()
    };
    two.config.profiles = vec![Profile::Ordinary, Profile::Current];
    two.config.repetitions = 2;
    let (_, full) = lock(&fixture.without_material_gaps(), two)?;
    let mut linked = fixture.clone();
    linked.0["links"] = json!({"CLAUDE.md":"./AGENTS.md"});
    linked.component("project_rules")["paths"] = json!(["AGENTS.md", "CLAUDE.md"]);
    let (_, linked) = lock(&linked, request())?;
    let (_, prepared) = confirm(Prepared::load().propose(request())?)?;
    let verifier = Verification::new(
        "a".repeat(64).try_into()?,
        "b".repeat(64).try_into()?,
        "c".repeat(64).try_into()?,
        LIMITS,
        2,
        Probe::RustFunction("cost".into()),
        Some(RustTests {
            target: "rates".into(),
            names: ["small".into(), "zero".into()].into(),
        }),
    )?;
    let (subscription_plan, subscription) = lock(&fixture, subscription_request())?;
    let mut unset = subscription_request();
    unset.expected.effort = None;
    let (_, unset_effort) = lock(&fixture, unset)?;
    let subscription_run = subscribed(&subscription_plan, [600_000, 600_001])?;
    let earlier_plan = earlier_subscription_plan(subscription_request());
    let earlier_run = subscribed(&earlier_plan, [0, 1000])?;
    println!(
        "{}",
        json!({"portable":portable,"full":full,"run":run,"linked":linked,"prepared":prepared,"subscription":subscription,
            "unset_effort":unset_effort,
            "subscription_run":subscription_run,"earlier":bundle(&earlier_plan),"earlier_run":earlier_run,"pinned":explained,"verifier":verifier,"verifier_digest":verifier.digest()})
    );
    Ok(())
}
