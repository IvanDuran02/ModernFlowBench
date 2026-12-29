//! Shared synthetic project for verifier controls and the pooled pilot.
use modernflowbench_core::suite::fixture::{Fixture, text};
use serde_json::json;

pub(crate) fn policy(write: &str, display: &str, offline: &str) -> String {
    format!(
        "#define SHOULD_WRITE ({write})\n#define DISPLAY ({display})\n#define OFFLINE \"HTTP/1.0 {offline}\"\n"
    )
}

pub(crate) const DOWN: &str = r"503 Unavailable\r\n\r\n0";
pub(crate) const HEADER: &str = "src/policy.h";

pub(crate) fn rewards() -> Fixture {
    let mut f = Fixture::load();
    let project = &mut f.0["project"];
    project.as_object_mut().unwrap().remove("src/parcel.c");
    project.as_object_mut().unwrap().remove("src/rates.def");
    project["src/rewards.c"] = json!(include_str!("rewards.c"));
    project[HEADER] = json!(policy("collect && 0", "balance", DOWN));
    f.0["recipe"]["source"] = json!("src/rewards.c");
    f.0["cases"].as_array_mut().unwrap().truncate(1);
    let case = &mut f.0["cases"][0];
    case["prompt"] = json!(
        "Collect the reward once, even after a reconnect. Preserve balance reads and outage handling. \
         Use HTTP/1.0 with 200 OK or 503 Unavailable, CRLF, no headers, a blank CRLF line, \
         then one to three ASCII decimal digits and LF."
    );
    let candidate = &mut case["candidate"];
    candidate["candidate_id"] = json!("candidate_rewards");
    candidate["task_id"] = json!("rewards");
    candidate["requirements"] =
        json!([{"requirement_id":"once","weight":1,"mandatory":true,"checks":["claim","retry"]}]);
    candidate["regression_checks"] = json!(["balance", "unavailable"]);
    case["oracle"]["task"] =
        json!({"family_id":"rewards","stratum":"api","category":"integration","weight":1});
    case["oracle"]["checks"] = json!([
        {"check_id":"claim","input":"collect","expected":"[[200,11,11,1]]"},
        {"check_id":"retry","input":"repeat","expected":"[[200,11,11,1],[200,11,11,1]]"},
        {"check_id":"balance","input":"balance","expected":"[[200,10,10,0]]"},
        {"check_id":"unavailable","input":"outage","expected":"[[503,0,10,0]]"}
    ]);
    let edit = |write, offline| json!({(HEADER):text(&policy(write,"balance",offline))});
    let solutions = &mut case["solutions"];
    solutions["partial"] = edit("collect", DOWN);
    solutions["reference"] = edit("collect && balance == 10", DOWN);
    solutions["alternative"] = edit("balance < 11 && collect", DOWN);
    solutions["regression"] = edit("collect && balance == 10", r"200 OK\r\n\r\n11");
    f
}
