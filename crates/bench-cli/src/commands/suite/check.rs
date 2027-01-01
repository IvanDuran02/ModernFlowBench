//! `bench suite validate` and `bench suite freeze`: read the IDs, ask in the
//! terminal, print what the example edits showed and what they do not.
use super::{CONFIG, INTERNAL, Problem};
use modernflowbench::{
    output,
    permission::{self, Ask},
    stages,
    workflow::{
        prepare::shown,
        suite::{
            Stop,
            answer::{self, failed},
            check::{Eligible, Rejected, Selection, Shown, Tight, freeze, review, time, validate},
        },
    },
};
use modernflowbench_core::suite::Namespace;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

enum Step {
    Validate(Selection),
    /// Candidates of several files. One question and one suite cover one file.
    Mixed,
    Freeze(Namespace, BTreeSet<String>),
}

pub struct Request {
    step: Step,
    /// A person reads the error output and can answer.
    attended: bool,
    /// The same person reads the output, and nobody else.
    private: bool,
    json: bool,
}

/// The number and the common name in an ID such as `candidate2_<32 digits>`.
fn numbered(id: &str, kind: &str) -> Option<(usize, Namespace)> {
    let (number, name) = id.strip_prefix(kind)?.split_once('_')?;
    let position: usize = number.parse().ok()?;
    let exact = position > 0 && position.to_string() == number;
    let name = Namespace::try_from(name.to_owned()).ok()?;
    exact.then_some((position, name))
}

pub fn parse(step: &str, args: &[String], ci: bool, json: bool) -> Result<Request, &'static str> {
    let kind = match step {
        "validate" => "candidate",
        _ => "validation",
    };
    let mut chosen = BTreeSet::new();
    let mut found = Vec::new();
    for pair in args.chunks(2) {
        let [flag, id] = pair else {
            return Err("usage");
        };
        if flag.strip_prefix("--") != Some(kind) || !chosen.insert(id.clone()) {
            return Err("usage");
        }
        found.push(numbered(id, kind).ok_or("usage")?);
    }
    let (_, name) = found.first().cloned().ok_or("usage")?;
    let step = if kind == "validation" {
        Step::Freeze(name, chosen)
    } else if found.iter().any(|(_, other)| *other != name) {
        Step::Mixed
    } else {
        Step::Validate(Selection {
            set: name,
            positions: found.into_iter().map(|(position, _)| position).collect(),
        })
    };
    Ok(Request {
        step,
        attended: !ci && !json && permission::attended(),
        private: !ci && !json && permission::private(),
        json,
    })
}

fn stage(error: &stages::Error, freezing: bool) -> Problem {
    const DAMAGED: &str =
        "The saved validation is damaged or cannot be read. Run bench suite validate again.";
    let text = |cases, validation| if freezing { validation } else { cases };
    match error {
        stages::Error::Busy => super::stage(error),
        stages::Error::Unknown => (
            2,
            "invalid_artifact",
            text(
                "No saved case has one of these IDs. Run bench suite build again and use the new ones.",
                "No saved validation has this ID, or its cases are gone. Run bench suite validate again and use the new IDs.",
            ),
        ),
        stages::Error::Version | stages::Error::SuiteVersion => (
            4,
            INTERNAL,
            text(
                "Another version of ModernFlowBench saved these cases. Use that version or start again with bench prepare.",
                "Another version of ModernFlowBench saved this validation. Use that version or run bench suite validate again.",
            ),
        ),
        stages::Error::Damaged => (
            4,
            INTERNAL,
            text(
                "The saved cases or their environment are damaged. Start again with bench prepare.",
                DAMAGED,
            ),
        ),
        // Validate only writes a new store.
        stages::Error::SuiteStorage if freezing => (4, INTERNAL, DAMAGED),
        _ => super::stage(&stages::Error::Storage),
    }
}

fn rows(result: &mut Value, rejected: &[Rejected]) {
    let row = |row: &Rejected| json!({"candidate_id":row.candidate_id,"reason":row.reason});
    result["rejected"] = rejected.iter().map(row).collect();
}

/// Only the author's own terminal shows names. JSON has the IDs already.
fn left(list: &[Rejected], request: &Request) -> Option<String> {
    let shown = !request.json && !list.is_empty();
    shown.then(|| answer::rejected(list, request.attended))
}

/// Why nothing was saved.
fn problem(stop: &Stop, request: &Request, result: &mut Value) -> Problem {
    match stop {
        Stop::NoneEligible(list) | Stop::Lost(list) => {
            rows(result, list);
            if let Some(text) = left(list, request) {
                eprintln!("{text}\n");
            }
        }
        Stop::Part(all) => {
            result["refs"]["validation_ids"] = json!(all);
            if !request.json {
                eprintln!("Together    {}\n", command(all));
            }
        }
        Stop::Tool(Some(name)) if request.attended => {
            // The sandbox shows the toolchain in a folder of its own.
            let part = name.strip_prefix("/tools/");
            eprintln!("Changed     {}\n", shown(part.unwrap_or(name)));
        }
        _ => {}
    }
    super::lost(stop, request.json);
    let freezing = matches!(request.step, Step::Freeze(..));
    let problem = match stop {
        Stop::Stage(error) => stage(error, freezing),
        other => failed(other).unwrap_or_else(|| super::problem(other, false)),
    };
    result["next"] = match problem.1 {
        "approval_required" => json!(["authorize"]),
        "missing_dependency" => json!(["review_dependencies"]),
        CONFIG => json!(["check_config"]),
        _ => json!([]),
    };
    problem
}

fn command<'a>(ids: impl IntoIterator<Item = &'a String>) -> String {
    let ids = ids.into_iter().map(|id| format!(" --validation {id}"));
    format!("bench suite freeze{}", ids.collect::<String>())
}

/// Returns the message for JSON and the text for people.
pub fn execute(request: &Request, result: &mut Value) -> Result<(&'static str, String), Problem> {
    let state = output::state_root().map_err(|_| super::stage(&stages::Error::Storage))?;
    match &request.step {
        Step::Mixed => {
            result["next"] = json!(["check_config"]);
            Err((
                2,
                CONFIG,
                "These candidates come from several runs of bench suite build. Use the IDs of one run.",
            ))
        }
        Step::Validate(selection) => {
            let shown = check(&state, selection, request.attended);
            let shown = shown.map_err(|stop| problem(&stop, request, result))?;
            let ids: Vec<_> = shown
                .eligible
                .iter()
                .map(|case| &case.validation_id)
                .collect();
            list(result, &shown);
            result["tight"] = shown.tight.iter().map(tight).collect();
            result["next"] = json!(["freeze_suite"]);
            let text = answer::result(&shown, request.private);
            Ok((
                "Cases tried. They told the example edits apart, which does not show that they notice every mistake. No worker has run.",
                format!("{text}\nNext        {}", command(ids)),
            ))
        }
        Step::Freeze(validation, chosen) => {
            let frozen = freeze(&state, validation, chosen);
            let (id, shown) = frozen.map_err(|stop| problem(&stop, request, result))?;
            list(result, &shown);
            result["refs"]["suite_id"] = json!(id);
            let text = answer::result(&shown, request.private);
            Ok((
                "Suite frozen. Its cases told the example edits apart, which does not show that they notice every mistake. No worker has run.",
                format!(
                    "{text}\nSuite       {id}   Local only\nNext        bench plan --suite {id} --agent FILE --setup FILE"
                ),
            ))
        }
    }
}

fn check(state: &Path, selection: &Selection, attended: bool) -> Result<Shown, Stop> {
    let mut ask =
        |screen: &str| permission::terminal(screen, "Run these example edits and checks?");
    let ask: Option<Ask> = if attended { Some(&mut ask) } else { None };
    let check = review(state, selection, ask)?;
    if attended {
        let (builds, seconds) = check.value.most;
        eprintln!("Checking, at most {builds} builds in {} …", time(seconds));
    }
    validate(state, check)
}

/// A correct example that came close to a time limit.
fn tight(row: &Tight) -> Value {
    json!({"candidate_id":row.candidate_id,"kind":row.kind,"took_ms":row.took_ms,
        "limit_seconds":row.limit_seconds,"better_seconds":row.better_seconds})
}

/// Every selected case with its result. None of these fields is private.
fn list(result: &mut Value, shown: &Shown) {
    let row = |case: &Eligible| {
        json!({"candidate_id":case.candidate_id,"validation_id":case.validation_id,
            "regression":case.regression})
    };
    result["cases"] = shown.eligible.iter().map(row).collect();
    rows(result, &shown.rejected);
    let ids: Vec<_> = shown
        .eligible
        .iter()
        .map(|case| &case.validation_id)
        .collect();
    result["refs"] = json!({"environment_id":shown.environment_id,"validation_ids":ids});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_gets_no_names() {
        let id = format!("candidate1_{}", "a".repeat(32));
        let args = ["--candidate".to_owned(), id.clone()];
        let list = [Rejected {
            candidate_id: id,
            task: "price_cap".into(),
            reason: "unverified",
        }];
        for (ci, json) in [(true, false), (false, true)] {
            let request = parse("validate", &args, ci, json).unwrap();
            assert!(!request.private && !request.attended, "{ci} {json}");
            let text = left(&list, &request);
            assert_eq!(text.is_some(), !json);
            assert!(!text.is_some_and(|text| text.contains("price_cap")));
        }
        let own = Request {
            attended: true,
            ..parse("validate", &args, true, false).unwrap()
        };
        assert!(left(&list, &own).unwrap().contains("price_cap"));
    }
}
