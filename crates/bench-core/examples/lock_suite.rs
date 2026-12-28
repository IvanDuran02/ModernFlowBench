//! Lock two plans for the synthetic parcel project and print every object
//! behind them. `scripts/check-suite.py` derives the same results on its own.
use modernflowbench_core::suite::{
    Locked, Profile, Request, Result,
    fixture::{Fixture, Parcel, request},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn lock(fixture: &Fixture, request: Request) -> Result<Value> {
    let draft = fixture.propose(request, &mut Parcel)?;
    let (digest, review) = (draft.digest().to_owned(), draft.review().clone());
    let objects = draft.lock(&digest)?.objects();
    // Reopening has to work from the digest and these objects alone.
    let plan = Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec()))?;
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).expect("UTF-8 fixture");
    let objects: BTreeMap<_, _> = objects.iter().map(|(id, b)| (id, text(b))).collect();
    Ok(json!({"plan_digest":plan.draft().digest(),"review":review,"objects":objects}))
}

fn main() -> Result<()> {
    let fixture = Fixture::load();
    let mut three = request();
    three.config.repetitions = 3;
    let portable = lock(&fixture, three)?;

    // The same project after its owner decided that nothing blocked matters.
    let mut two = Request {
        portable: false,
        ..request()
    };
    two.config.profiles = vec![Profile::Ordinary, Profile::Current];
    two.config.repetitions = 2;
    let full = lock(&fixture.without_material_gaps(), two)?;
    println!("{}", json!({"portable":portable,"full":full}));
    Ok(())
}
