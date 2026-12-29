//! Lock two plans for the synthetic parcel project, record a run of one, and
//! print every object behind them. `scripts/check-suite.py` derives the same
//! results on its own.
use modernflowbench_core::suite::{
    CellRecord, Driver, Grader, Locked, Objects, Observation, Profile, Query, Request, Result, Run,
    Stamp, Tree,
    fixture::{Fixture, Parcel, request, setup},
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
    let draft = fixture.propose(request, &mut Parcel)?;
    let (digest, review) = (draft.digest().to_owned(), draft.review().clone());
    let objects = draft.lock(&digest)?.objects();
    // Reopening has to work from the digest and these objects alone.
    let plan = Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec()))?;
    let bundle =
        json!({"plan_digest":plan.draft().digest(),"review":review,"objects":texts(&objects)});
    Ok((plan, bundle))
}

fn cell(row: &CellRecord) -> Value {
    json!({"digest":row.digest(),"objects":texts(row.objects())})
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
    let mut trials = Vec::new();
    for trial in fixture.trials(&plan, &run)? {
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
    println!(
        "{}",
        json!({"portable":portable,"full":full,"run":run,"linked":linked,"verifier":verifier,"verifier_digest":verifier.digest()})
    );
    Ok(())
}
