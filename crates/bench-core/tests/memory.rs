//! A project decides how much it prints, and an author what a document holds.
//! This is the only test in its process, so the peak memory belongs to it.
#![cfg(target_os = "linux")]
use modernflowbench_core::suite::{
    Driver, Observation, Query, Refusal, Tree,
    fixture::{Fixture, Parcel, SEED},
};
use serde_json::json;

/// Gives the same long answer to every question.
struct Long(&'static str);

impl Driver for Long {
    fn identity(&self) -> String {
        Parcel.identity()
    }
    fn observe(&mut self, _: &Tree, queries: &[Query<'_>], _: u64) -> Observation {
        let text = self.0.repeat((64 << 10) / self.0.len());
        let answer = |query: &Query<'_>| (query.check_id.to_owned(), Some(text.clone()));
        Observation::Answers(queries.iter().map(answer).collect())
    }
}

/// The parcel project with one case that has `count` checks.
fn case(count: usize) -> Fixture {
    let mut fixture = Fixture::load();
    let cases = fixture.0["cases"].as_array_mut().unwrap();
    cases.retain(|case| case["candidate"]["task_id"] == "heavy");
    let given = cases[0]["oracle"]["checks"].as_array().unwrap().len();
    for id in (given..count).map(|n| format!("extra_{n}")) {
        let check = json!({"check_id":id,"input":"5\n","expected":"4\n"});
        let checks = cases[0]["oracle"]["checks"].as_array_mut().unwrap();
        checks.push(check);
        let guards = cases[0]["candidate"]["regression_checks"].as_array_mut();
        guards.unwrap().push(json!(id));
    }
    fixture
}

/// Highest resident memory of this process so far, in MiB.
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u64>()
        .unwrap()
        / 1024
}

#[test]
fn answers_and_documents_never_fill_the_memory() {
    let found = |count, text| {
        let cases = case(count).import(&mut Parcel).unwrap();
        cases.validate(&mut Long(text), SEED).err()
    };
    // Ten equal calls with 16 MiB each. Only one copy of them is kept.
    assert_eq!(found(256, "9"), None);
    let equal = peak();
    // JSON needs six bytes for each of these, or 375 MiB for this one call.
    assert_eq!(found(1_000, "\u{1}"), Some(Refusal::Limit("answers")));
    let huge = peak();
    // Every small object takes about 90 times its size in memory.
    let small = format!("[{}0]", r#"{"a":0},"#.repeat(1_000_000));
    let project = Fixture::load().environment(&mut Parcel).unwrap();
    let found = project.import(small.as_bytes(), |_| None).err();
    assert_eq!(found, Some(Refusal::Limit("values")));
    let small = peak();
    println!("{equal} MiB for equal answers, {huge} for a huge one, {small} for small values");
    assert!(equal < 110, "{equal} MiB");
    assert!(huge < 160, "{huge} MiB");
    assert!(small < 160, "{small} MiB");
}
