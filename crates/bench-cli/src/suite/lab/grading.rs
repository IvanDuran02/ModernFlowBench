use super::{Fixture, Lab, Parcel, Stamp, request};
use modernflowbench_core::suite::{Grade, Grader, Run, fixture::setup};

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and GCC 15"]
fn compiled_trials_reproduce_scripted_grades() {
    let fixture = Fixture::load();
    let mut request = request();
    request.config.repetitions = 3;
    let draft = fixture.propose(request, &mut Parcel).unwrap();
    let confirmed = draft.digest().to_owned();
    let plan = draft.lock(&confirmed).unwrap();
    let run = Run::new(&plan, setup()).unwrap();
    let stamp = |digit: &str| Stamp {
        namespace: digit.repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let (mut parcel, mut lab) = (Parcel, Lab::new(true));
    let mut scripted = Grader::check(&plan, &run, stamp("c"), &mut parcel).unwrap();
    let mut compiled = Grader::check(&plan, &run, stamp("e"), &mut lab).unwrap();
    for trial in fixture.trials(&plan, &run).unwrap() {
        let Some(first) = scripted.grade(&trial).unwrap() else {
            continue;
        };
        let again = compiled.regrade(&trial, &first).unwrap();
        assert_ne!(
            first.record()["verifier_digest"],
            again.record()["verifier_digest"]
        );
        for field in ["build", "outcome", "completion_ppm"] {
            assert_eq!(first.record()[field], again.record()[field]);
        }
        let stored = |id: &str| {
            Some(
                again
                    .objects()
                    .get(id)
                    .or_else(|| first.objects().get(id))?
                    .to_vec(),
            )
        };
        let reopened = Grade::reopen(&plan, &run, &trial, again.digest(), stored).unwrap();
        assert_eq!(reopened.record(), again.record());
    }
}
