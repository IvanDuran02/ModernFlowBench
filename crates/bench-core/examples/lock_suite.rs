//! Lock two plans for the synthetic parcel project, record a run of one, and
//! print every object behind them. `scripts/check-suite.py` derives the same
//! results on its own.
use modernflowbench_core::suite::{
    CellRecord, Grader, Locked, Objects, Profile, Request, Result, Run, Stamp,
    fixture::{Fixture, Parcel, request, setup},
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
    let mut grader = Grader::check(&plan, &run, stamp, &mut parcel)?;
    let mut trials = Vec::new();
    for trial in fixture.trials(&plan, &run)? {
        let result = trial.result().map(|tree| tree.digest());
        let mut grades = Vec::new();
        if let Some(first) = grader.grade(&trial)? {
            let again = grader.regrade(&trial, &first)?;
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
    println!("{}", json!({"portable":portable,"full":full,"run":run}));
    Ok(())
}
