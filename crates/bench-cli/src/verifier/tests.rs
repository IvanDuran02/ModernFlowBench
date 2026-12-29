use super::*;
use modernflowbench_core::suite::{
    End, File, Grade, Grader, Proof, Report, Run, Stamp,
    fixture::{Fixture, request, setup, text},
};

fn policy(write: &str, display: &str, offline: &str) -> String {
    format!(
        "#define SHOULD_WRITE ({write})\n#define DISPLAY ({display})\n#define OFFLINE \"HTTP/1.0 {offline}\"\n"
    )
}

const DOWN: &str = r"503 Unavailable\r\n\r\n0";
const HEADER: &str = "src/policy.h";

fn rewards() -> Fixture {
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

#[test]
fn questions_are_bounded_and_only_inputs_leave_the_controller() {
    let tree = rewards().tree().unwrap();
    let q = Query {
        check_id: "hidden_id",
        input: "repeat",
    };
    let job = request_job(&tree, &[q]).unwrap();
    assert_eq!(job["inputs"], json!(["repeat"]));
    assert!(!job.to_string().contains("hidden_id"));
    assert!(request_job(&tree, &[q; 7]).is_some());
    assert!(request_job(&tree, &[q; 8]).is_none());
    assert!(
        request_job(
            &tree,
            &[Query {
                input: "other",
                ..q
            }]
        )
        .is_none()
    );
    for raw in [
        r#"{"built":true,"answers":[]}"#,
        r#"{"built":false,"answers":["pass"]}"#,
        r#"{"built":true,"answers":["pass"],"verdict":"pass"}"#,
    ] {
        assert_eq!(
            observed(serde_json::from_str(raw).ok(), &[q]),
            Observation::Lost
        );
    }
}
fn request_job(tree: &Tree, queries: &[Query<'_>]) -> Option<Value> {
    super::request(Recipe::Rewards, tree, queries, 7)
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, Bubblewrap, GCC 15 and Python SQLite"]
fn independent_http_and_sqlite_evidence() {
    let f = rewards();
    let mut driver = Verifier::new(Recipe::Rewards).unwrap();
    let draft = f.propose(request(), &mut driver).unwrap();
    let digest = draft.digest().to_owned();
    let plan = draft.lock(&digest).unwrap();
    let run = Run::new(&plan, setup()).unwrap();
    let stamp = Stamp {
        namespace: "c".repeat(32).try_into().unwrap(),
        created_ms: 4,
    };
    let mut grader = Grader::check(&plan, &run, stamp, &mut driver).unwrap();
    let start = &plan.start(&plan.schedule()[0].arm_id).unwrap().source;
    let correct = "collect && balance == 10";
    for (index, (header, reason)) in [
        (policy(correct, "balance", DOWN), "verified"),
        (
            policy("collect && 0", "collect ? 11 : balance", DOWN),
            "requirement",
        ),
        (
            policy("collect", "collect ? 11 : balance", DOWN),
            "requirement",
        ),
        (
            policy(correct, "balance", r"200 OK\r\n\r\n11"),
            "regression",
        ),
        (
            policy(correct, "balance", r"200 OK\r\n\r\n[[503,0,10,0]]"),
            "regression",
        ),
        (
            policy(correct, "balance", DOWN).replace("HTTP/1.0", "HTTP/1x0"),
            "regression",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut files = start.files().clone();
        files.insert(HEADER.into(), File::new(false, header.as_bytes()));
        let report = Report {
            attempt: format!("{index:032x}").try_into().unwrap(),
            cell: 0,
            end: End::Collected,
            detail: None,
            duration_ms: Some(10),
            operations: vec![],
            answer: Some("PASS".into()),
            exit_code: Some(0),
            oom_kills: Some(0),
            proof: Proof::Emptied,
        };
        let trial = run
            .record(&plan, report, Some(&Tree::new(files).unwrap()))
            .unwrap();
        let grade = grader.grade(&trial).unwrap().unwrap();
        assert_eq!(grade.record()["outcome"]["reason"], reason);
        assert_eq!(grade.record()["checks"][0]["assurance"], "external");
        let reopened = Grade::reopen(&plan, &run, &trial, grade.digest(), |id| {
            Some(grade.objects().get(id)?.to_vec())
        })
        .unwrap();
        assert_eq!(reopened.record(), grade.record());
    }
}

#[test]
#[ignore = "requires the rewards lab"]
fn an_unplanned_database_exit_loses_the_observation() {
    let script = SANDBOX.replace("source = {", "DATABASE = 'raise SystemExit(1)'\nsource = {");
    let mut driver = Verifier::with_script(Recipe::Rewards, script).unwrap();
    let q = Query {
        check_id: "collect",
        input: "collect",
    };
    assert_eq!(
        driver.observe(&rewards().tree().unwrap(), &[q], 7),
        Observation::Lost
    );
}

#[test]
#[ignore = "requires the rewards lab"]
fn a_malformed_response_cannot_hide_a_late_database_failure() {
    let mut f = rewards();
    f.0["project"][HEADER] = json!(policy("collect && 0", "balance", "bad"));
    let tree = f.tree().unwrap();
    let query = Query {
        check_id: "down",
        input: "outage",
    };
    let mut live = Verifier::new(Recipe::Rewards).unwrap();
    assert_eq!(
        live.observe(&tree, &[query], 7),
        Observation::Answers(vec![("down".into(), None)])
    );
    let script = SANDBOX.replace(
        "source = {",
        "DATABASE += '\\nraise SystemExit(1)' \nsource = {",
    );
    let mut lost = Verifier::with_script(Recipe::Rewards, script).unwrap();
    assert_eq!(lost.observe(&tree, &[query], 7), Observation::Lost);
}
