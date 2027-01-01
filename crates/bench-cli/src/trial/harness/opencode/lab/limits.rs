//! The limits of the example file have to be enough for what an agent does.
use super::*;
use crate::{
    preset,
    trial::tests::subscriptions::{accepted, next, quota, signed_in},
};
use std::path::Path;

/// A project with registry packages, for an agent with a subscription.
fn plan(root: &Path) -> Locked {
    let (mut project, mut request) = (Fixture::load(), subscription_request());
    tests::portable(&mut project);
    request.expected = self::request().expected;
    request.expected.model_id = Some(model_id(MODEL).unwrap());
    request.expected.effort = Some("high".to_owned().try_into().unwrap());
    request.config.timeout_seconds = 120;
    let agent = program(&request.expected, MODEL);
    let terms = request.config.subscription.as_mut().unwrap();
    terms.settings_digest = agent.settings_digest().clone();
    terms.harness_build_digest = agent.build_digest().clone();
    library(root, archives(), project, request)
}

/// All of them run at the same time, two of them with a compiler.
#[test]
#[ignore = "requires OpenCode 2.6.7, installed Rust and the dedicated Linux lab for trials"]
fn opencode_runs_eight_commands_at_once_within_the_limits_of_the_example() {
    let root = toolchain();
    let plan = plan(&root);
    let example = preset::tests::preset().limits();
    let long = "python3 -c 'import time; time.sleep(8)' && echo fine";
    let mut commands = vec![
        "cargo test && echo fine".to_owned(),
        "CARGO_TARGET_DIR=/tmp/lints cargo clippy && echo fine".into(),
    ];
    commands.resize(8, long.into());
    let commands: Vec<_> = commands
        .iter()
        .map(|c| ("shell", json!({"command":c})))
        .collect();
    let script = [calls(&commands), shell("echo alive"), says("ok")];
    let attempt = |tasks| {
        let limits = Limits {
            tasks,
            inference: quota(&plan).inference,
            ..example.clone()
        };
        let scratch = Scratch::new();
        let (_, tools) = rust::library(&root, "units").unwrap();
        let (dir, stamp, agent) = (scratch.0.join("run"), setup().stamp, agent(&plan));
        let runner = Runner::create_installed(&dir, &plan, stamp, agent, tools, limits).unwrap();
        let (mut runner, _ledger, broker, _) = signed_in(runner);
        let mut seen: Vec<Value> = Vec::new();
        let trial = next(&mut runner, &broker, |input| {
            seen.push(serde_json::from_str(input).unwrap());
            let (demand, _) = accepted(u8::try_from(seen.len()).unwrap());
            let choice = &script[seen.len().min(3) - 1];
            let usage = json!({"prompt_tokens":9,"completion_tokens":3,"total_tokens":12});
            let reply = json!({"model":MODEL,"choices":[choice],"usage":usage});
            (demand, reply.to_string())
        });
        let trial = trial.unwrap();
        println!("{tasks}: {:?}", trial.report());
        (trial, seen)
    };

    let (trial, seen) = attempt(example.tasks);
    let report = trial.report();
    assert_eq!(report.end, End::Collected, "{report:?}");
    assert_eq!(
        (report.refused_processes, report.oom_kills),
        (Some(0), Some(0))
    );
    let told = results(&seen[1]);
    assert_eq!(told.len(), 8);
    assert!(told.iter().all(|text| text.contains("fine")), "{told:?}");
    assert!(told[0].contains("test outside ... ok"), "{told:?}");
    assert!(results(&seen[2])[0].contains("alive"), "{}", seen[2]);

    // Without a compiler they already need about a hundred. Whatever happens to
    // the commands then, the record has it.
    let (trial, _) = attempt(96);
    let report = trial.report();
    assert!(
        report.refused_processes.is_some_and(|n| n > 0),
        "{report:?}"
    );
    assert_eq!(report.oom_kills, Some(0), "{report:?}");
}
