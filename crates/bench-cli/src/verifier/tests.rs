use super::*;
use crate::rewards::{DOWN, HEADER, policy, rewards};
use modernflowbench_core::suite::{
    End, File, Grade, Grader, Proof, Report, Run, Stamp,
    fixture::{request, setup},
};

#[test]
fn neither_recipe_can_send_link_text_to_a_build() {
    let mut fixture = modernflowbench_core::suite::fixture::Fixture::load();
    fixture.0["links"] = json!({"CLAUDE.md":"AGENTS.md"});
    let tree = fixture.tree().unwrap();
    for recipe in [Recipe::Parcel, Recipe::Rewards] {
        assert!(super::request(recipe, &tree, &[], 7).is_none());
    }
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

#[test]
fn a_program_gets_no_keys_and_only_four_kinds_of_sockets() {
    for limit in [
        "LimitCORE=0",
        "KeyringMode=private",
        "SystemCallFilter=~@keyring syslog perf_event_open \
         io_uring_setup io_uring_enter io_uring_register",
        "SystemCallErrorNumber=EPERM",
        "SystemCallArchitectures=native",
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
    ] {
        assert!(LIMITS.contains(&limit), "{limit}");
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
            paused_ms: Some(0),
            omitted: Some(Default::default()),
            operations: vec![],
            answer: Some("PASS".into()),
            exit_code: Some(0),
            oom_kills: Some(0),
            refused_processes: Some(0),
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

mod project;
