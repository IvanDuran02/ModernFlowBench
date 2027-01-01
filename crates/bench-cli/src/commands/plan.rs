//! `bench plan`: read the options, show the plan and ask whether to lock it.
use super::Problem;
use modernflowbench::{
    output, permission, stages,
    workflow::{
        plan::{
            Selection, Stop,
            answer::{failed, list, points},
            lock, propose,
        },
        suite::{self, check::time},
    },
};
use modernflowbench_core::suite::{MAX_TIMEOUT_SECONDS, Namespace, Profile};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

pub struct Request {
    selection: Selection,
    /// A person reads the error output and can answer.
    attended: bool,
    json: bool,
}

/// Valid in the command contract, but nothing here can keep the promise yet.
const LATER: [&str; 5] = [
    "--config",
    "--out",
    "--max-workers",
    "--max-spend-usd-micros",
    "--fail-on-new-regression",
];

pub const TIME: &str = "--timeout-seconds is 1 to 85740. Waiting for the provider can add 10 minutes to a run, and all of it has to fit into one day.";

/// A log or a program never gets a question, even in a terminal.
fn asks(ci: bool, json: bool, person: bool) -> bool {
    person && !ci && !json
}

fn profiles(list: &str) -> Option<Vec<Profile>> {
    let mut chosen = BTreeSet::new();
    for name in list.split(',') {
        let profile = match name {
            "bare" => Profile::Bare,
            "ordinary" => Profile::Ordinary,
            "current" => Profile::Current,
            _ => return None,
        };
        if !chosen.insert(profile) {
            return None;
        }
    }
    let fine = chosen.len() > 1 && chosen.contains(&Profile::Ordinary);
    fine.then(|| chosen.into_iter().collect())
}

pub fn parse(args: &[String], ci: bool, json: bool) -> Result<Request, &'static str> {
    if args.iter().any(|arg| LATER.contains(&arg.as_str())) {
        return Err("unsupported");
    }
    let mut found = [const { None }; 6];
    let [suite, agent, setup, arms, repetitions, seconds] = &mut found;
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("usage");
        };
        let slot = match flag.as_str() {
            "--suite" => &mut *suite,
            "--agent" => &mut *agent,
            "--setup" => &mut *setup,
            "--profiles" => &mut *arms,
            "--repetitions" => &mut *repetitions,
            "--timeout-seconds" => &mut *seconds,
            _ => return Err("usage"),
        };
        if value.is_empty() || value.starts_with('-') || slot.replace(value.as_str()).is_some() {
            return Err("usage");
        }
    }
    let number = |text: Option<&str>, default, most| {
        let value = text.map_or(Ok(default), str::parse::<u64>);
        value.ok().filter(|n| (1..=most).contains(n)).ok_or("usage")
    };
    let id = suite.and_then(|id| id.strip_prefix("suite_"));
    let id = id.ok_or("usage")?.to_owned();
    Ok(Request {
        selection: Selection {
            suite: Namespace::try_from(id).map_err(|_| "usage")?,
            agent: PathBuf::from(agent.ok_or("usage")?),
            setup: PathBuf::from(setup.ok_or("usage")?),
            profiles: profiles(arms.unwrap_or("bare,ordinary,current")).ok_or("usage")?,
            repetitions: number(*repetitions, 1, 100)?,
            timeout_seconds: number(*seconds, 900, MAX_TIMEOUT_SECONDS).map_err(|_| TIME)?,
        },
        attended: asks(ci, json, permission::attended()),
        json,
    })
}

/// Only the author's own terminal shows names. JSON gets one word per fault.
fn seen(stop: &Stop, request: &Request) -> Option<String> {
    list(stop, &request.selection.profiles).filter(|_| request.attended)
}

fn problem(stop: &Stop, request: &Request, result: &mut Value) -> Problem {
    let faults = points(stop, &request.selection.profiles).into_iter();
    let faults: BTreeSet<_> = faults.map(|point| (point.file, point.reason)).collect();
    if !faults.is_empty() {
        let row = |(file, reason)| json!({"file":file,"reason":reason});
        result["faults"] = faults.into_iter().map(row).collect();
    }
    let list = seen(stop, request);
    if let Some(list) = &list {
        eprintln!("{list}\n");
    }
    if let Stop::Suite(suite::Stop::Room(Some(lack))) = stop {
        eprintln!("{lack}");
    }
    let problem = failed(stop, list.is_some());
    result["next"] = match problem.1 {
        "approval_required" => json!(["authorize"]),
        "missing_dependency" => json!(["review_dependencies"]),
        "config" => json!(["check_config"]),
        _ => json!([]),
    };
    problem
}

/// Only a person can lock a plan, so a JSON result never has an ID.
pub fn execute(request: &Request, result: &mut Value) -> Result<(&'static str, String), Problem> {
    let Request {
        selection,
        attended,
        json,
    } = request;
    debug_assert!(!(*attended && *json));
    let locked = output::state_root()
        .map_err(|_| stages::Error::Storage.into())
        .and_then(|state| {
            let proposal = propose(&state, selection, *attended, |(builds, seconds)| {
                eprintln!(
                    "Trying every task in every arm, at most {builds} builds in {} …",
                    time(seconds)
                );
            })?;
            let mut ask = |screen: &str| permission::terminal(screen, "Lock this plan?");
            lock(&state, selection, proposal, &mut ask)
        });
    let id = locked.map_err(|stop| problem(&stop, request, result))?;
    Ok((
        "Plan locked. Nothing was sent and no agent has started.",
        format!("Plan        {id}   Local only\nNext        bench run --plan {id}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_time_gets_the_range() {
        let given = |seconds: &str| {
            let suite = format!("suite_{}", "a".repeat(32));
            let args = [
                "--suite",
                &suite,
                "--agent",
                "a",
                "--setup",
                "s",
                "--timeout-seconds",
                seconds,
            ];
            let args: Vec<_> = args.map(str::to_owned).into();
            parse(&args, false, false).map(|request| request.selection.timeout_seconds)
        };
        assert!(TIME.contains(&format!("1 to {MAX_TIMEOUT_SECONDS}.")));
        assert_eq!(given("85740"), Ok(85_740));
        for wrong in ["0", "85741", "x"] {
            assert_eq!(given(wrong), Err(TIME), "{wrong}");
        }
    }

    #[test]
    fn a_log_of_a_plan_gets_no_names() {
        let suite = format!("suite_{}", "a".repeat(32));
        let args = ["--suite", &suite, "--agent", "a.json", "--setup", "s.json"];
        let args = args.map(str::to_owned);
        assert!(asks(false, false, true));
        assert!(!asks(true, false, true) && !asks(false, true, true) && !asks(false, false, false));
        let stop = Stop::Blocked(vec!["private_notes".into()]);
        for (ci, json) in [(true, false), (false, true)] {
            let mut request = parse(&args, ci, json).unwrap();
            assert_eq!(seen(&stop, &request), None, "{ci} {json}");
            let mut result = json!({});
            problem(&stop, &request, &mut result);
            assert_eq!(
                result["faults"],
                json!([{"file":"setup","reason":"blocked"}])
            );
            request.attended = true;
            assert!(seen(&stop, &request).unwrap().contains("private_notes"));
        }
    }
}
