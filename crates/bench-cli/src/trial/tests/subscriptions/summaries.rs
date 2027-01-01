//! Requests of OpenCode for a summary of the conversation. They count like any
//! other, and the coordinator marks them.
use super::*;
use modernflowbench_core::suite::Identity;
use tests::installed::{long_reply, pinned, start as start_installed};

const FIRST: &str = "You MUST summarize the conversation above into a structured summary of it.";
const AGAIN: &str = "The previous response did not fill in the required summary template.";
/// The program does not wait for the reply to this one.
const LAST: &str = "You MUST summarize the conversation above into a structured summary. Bye.";
const PROGRAM: &str = "/usr/bin/true";

fn opencode(expected: &Identity) -> Installed {
    let path = Path::new(PROGRAM);
    Installed::like_opencode(path, expected, "gpt-5", harness::WINDOW).unwrap()
}

/// No arm has a skill, because this route would ignore it.
fn plan() -> Locked {
    let mut request = fixture::subscription_request();
    request.expected.model_id = Some("gpt-5".to_owned().try_into().unwrap());
    let agent = opencode(&request.expected);
    let terms = request.config.subscription.as_mut().unwrap();
    terms.settings_digest = agent.settings_digest().clone();
    terms.harness_build_digest = agent.build_digest().clone();
    let mut fixture = Fixture::load();
    fixture.component("rates_skill")["state"] = json!("blocked_host");
    let draft = fixture.propose(request, &mut Parcel).unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

/// The program sends these texts after its task, one by one, and ends.
fn run(
    (plan, agent): (&Locked, Installed),
    texts: &'static [&str],
    code: u64,
    reply: impl FnMut(&str) -> (Simulated, String),
) -> Trial {
    let fake = Fake::new(move |worker, _| {
        for (id, text) in (1..).zip(texts) {
            let task = json!({"role":"user","content":"The task."});
            let body = json!({"model":"gpt-5","reasoning_effort":"low",
                "max_completion_tokens":32000,"stream":true,
                "stream_options":{"include_usage":true},
                "messages":[task,{"role":"user","content":text}]});
            let input = json!({"id":id,"input":body.to_string()});
            let line = json!({"version":3,"session":worker.session,"infer":input});
            worker.write(format!("{line}\n").as_bytes());
            if *text == LAST {
                return;
            }
            assert!(worker.line().is_some());
        }
    });
    *fake.0.exit.lock().unwrap() = (Some(code), Some(0));
    let (mut runner, _dir, broker, _) = signed_in(start_installed(&fake, plan, agent, quota(plan)));
    next(&mut runner, &broker, reply).unwrap()
}

fn answers() -> impl FnMut(&str) -> (Simulated, String) {
    let mut calls = 0;
    move |_| {
        calls += 1;
        (accepted(calls).0, long_reply())
    }
}

fn marks(trial: &Trial) -> Vec<Option<bool>> {
    let calls = trial.provider().unwrap().calls.iter();
    calls.map(|call| call.summary).collect()
}

/// After a good summary OpenCode always asks for the next step. So nobody has
/// to look for a fault of this program.
#[test]
fn an_end_after_a_summary_says_so_and_belongs_to_the_arm() {
    let plan = plan();
    let (failed, quiet) = ("no answer after a summary of the conversation", "no answer");
    let table: [(&[&str], u64, End, &str); 6] = [
        (&["Go on.", FIRST], 1, End::Exited, failed),
        (&["Go on.", FIRST, AGAIN], 1, End::Exited, failed),
        (&["Go on."], 1, End::Exited, quiet),
        (&["Go on.", FIRST, "Go on."], 1, End::Exited, quiet),
        // Something else can be the reason.
        (
            &["Go on.", FIRST],
            137,
            End::Interrupted,
            "ended by a signal",
        ),
        (
            &["Go on.", FIRST],
            127,
            End::Interrupted,
            "may not have started",
        ),
    ];
    for (texts, code, end, detail) in table {
        let agent = opencode(plan.expected());
        let trial = run((&plan, agent), texts, code, answers());
        let report = trial.report();
        let found = (report.end, report.detail.as_deref());
        assert_eq!(found, (end, Some(detail)), "{texts:?} {code}");
        let asked = |text: &&str| Some([FIRST, AGAIN].contains(text));
        assert_eq!(marks(&trial), texts.iter().map(asked).collect::<Vec<_>>());
    }
}

/// The mark belongs to the request, whatever becomes of it.
#[test]
fn a_summary_that_was_sent_again_is_marked_each_time() {
    let plan = plan();
    let mut replies = answers();
    let mut calls = 0;
    let trial = run(
        (&plan, opencode(plan.expected())),
        &["Go on.", FIRST, "Go on."],
        1,
        |input| {
            calls += 1;
            if calls == 2 { pause() } else { replies(input) }
        },
    );
    let [no, yes] = [Some(false), Some(true)];
    assert_eq!(marks(&trial), [no, yes, yes, no]);
    let outcomes = trial.provider().unwrap().calls.iter();
    let outcomes: Vec<_> = outcomes.map(|call| call.outcome).collect();
    use CallOutcome::{Accepted, Refused};
    assert_eq!(outcomes, [Accepted, Refused, Accepted, Accepted]);
}

/// Nobody knows how another program would ask. Its record has no mark, as in
/// an earlier version.
#[test]
fn another_program_gets_no_mark() {
    let program = Path::new(PROGRAM);
    let plan = pinned(program);
    let agent = Installed::labelled(program, plan.expected(), None).unwrap();
    let trial = run((&plan, agent), &["Go on.", FIRST], 1, answers());
    let report = trial.report();
    let found = (report.end, report.detail.as_deref());
    assert_eq!(found, (End::Exited, Some("no answer")));
    assert_eq!(marks(&trial), [None, None]);
    let call = json!(trial.provider().unwrap().calls[1]);
    assert_eq!(call.get("summary"), None);
    assert_eq!(
        serde_json::from_value(call).ok().as_ref(),
        trial.provider().unwrap().calls.get(1)
    );
}

/// Without the reply it was no summary that failed.
#[test]
fn a_program_that_leaves_before_its_summary_arrives_did_not_fail_at_it() {
    let plan = plan();
    let agent = opencode(plan.expected());
    let mut answers = answers();
    let mut calls = 0;
    let replies = |input: &str| {
        calls += 1;
        if calls == 2 {
            limited()
        } else {
            answers(input)
        }
    };
    let trial = run((&plan, agent), &["Go on.", LAST], 1, replies);
    let report = trial.report();
    let found = (report.end, report.detail.as_deref());
    assert_eq!(found, (End::Exited, Some("no answer")));
    assert_eq!(marks(&trial), [Some(false), Some(true)]);
}
