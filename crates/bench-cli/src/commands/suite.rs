//! `bench suite build`: read the arguments, list what is wrong, print the IDs.
pub mod check;
use super::Problem;
use modernflowbench::{
    output, permission, stages,
    workflow::{
        packages::{self, Problem::Unknown},
        prepare::shown,
        suite::{Selection, Stop, build, marker},
    },
};
use modernflowbench_core::suite::{Namespace, Refusal, authored::Fault};
use serde_json::{Value, json};
use std::path::PathBuf;

pub struct Request {
    selection: Selection,
    /// The author reads the list of faults in a terminal of their own.
    attended: bool,
    /// The author reads the IDs there as well.
    private: bool,
    json: bool,
}

pub fn parse(args: &[String], ci: bool, json: bool) -> Result<Request, &'static str> {
    let (mut environment, mut cases) = (None, None);
    if args.iter().any(|arg| arg == "--history") {
        return Err("unsupported");
    }
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("usage");
        };
        let slot = match flag.as_str() {
            "--environment" => &mut environment,
            "--cases" => &mut cases,
            _ => return Err("usage"),
        };
        if value.is_empty() || value.starts_with('-') || slot.replace(value.clone()).is_some() {
            return Err("usage");
        }
    }
    let environment = environment.ok_or("usage")?;
    let id = environment.strip_prefix("environment_").ok_or("usage")?;
    Namespace::try_from(id.to_owned()).map_err(|_| "usage")?;
    Ok(Request {
        selection: Selection {
            environment,
            cases: PathBuf::from(cases.ok_or("usage")?),
        },
        attended: !ci && !json && permission::attended(),
        private: !ci && !json && permission::private(),
        json,
    })
}

/// The reason in the JSON result, and what the author can do about it.
fn advice(why: &Refusal) -> (&'static str, String) {
    let (reason, text) = match why {
        Refusal::Format("json") => ("format", "This is not the JSON that is expected here."),
        Refusal::Format(_) => ("format", "Compare it with the example in docs/commands.md."),
        Refusal::Limit(what) => (
            "limit",
            match *what {
                "json" => "The file is larger than 32 MiB.",
                "values" => "The file has more than 250,000 values.",
                "cases" => "A file holds 1 to 1,000 cases.",
                "blob" => "The checks or the edits of one case take more than 4 MiB.",
                "blobs" => "All prompts, checks and edits together take more than 64 MiB.",
                "weight" => "Use smaller weights.",
                _ => "An edit makes the project larger than a suite can hold.",
            },
        ),
        Refusal::Path(path) => {
            let text = format!(
                "{} is no path inside the project, or both a file and a folder.",
                shown(path)
            );
            return ("path", text);
        }
        Refusal::Link(path, reason) => return ("path", format!("{}: {reason}", shown(path))),
        Refusal::Leak(place) => {
            let text = format!(
                "{} in the project contains this marker, so a worker could read the answers. Remove that copy and start again with bench discover.",
                shown(place)
            );
            return ("leak", text);
        }
        Refusal::Case(_, "canary") => {
            let text = marker().map_or_else(
                || "Every case needs a marker of its own.".into(),
                |marker| {
                    format!(
                        "Every case needs a marker of its own. This one is new: \"canary\": \"{marker}\""
                    )
                },
            );
            return ("canary", text);
        }
        Refusal::Case(_, reason) => (
            *reason,
            match *reason {
                "leak" => {
                    "The prompt contains the marker of a case. Remove it, because the agent reads the prompt."
                }
                "prompt" => "The prompt is empty, longer than 64 KiB or contains NUL.",
                "duplicate" => "Another case has the same task_id or the same marker.",
                "requirements" => {
                    "Each requirement needs an ID of its own, a weight above 0 and at least one check. One of them has to be mandatory."
                }
                "checks" => {
                    "Each check belongs to exactly one requirement or to regression_checks, and has at most 64 KiB of input and of expected output. One case has up to 1,000."
                }
                "project_tests" => {
                    "The check project_tests belongs to every case if the verifier has project_tests, otherwise to none. Its input is empty, it expects ok and it is one of the regression_checks."
                }
                "protected" => "A protected path is not valid or lies below a file.",
                "protected_link" => "Protect the target of the protected link as well.",
                "protected_path" => "An edit changes a protected path or leaves no room for it.",
                "regression_control" => {
                    "With regression_checks the case needs the edit regression. Without them leave it out."
                }
                "redundant_edit" => {
                    "An edit is the same as another one, changes nothing or has an entry that changes nothing."
                }
                _ => "This case is not supported.",
            },
        ),
        Refusal::Config(what) => match *what {
            "verifier limits" => (
                "verifier",
                "memory_mib is 64 to 65536. timeout_seconds and question_timeout_seconds are 1 to 3600.",
            ),
            "probe" => (
                "probe",
                "rust_function is the path of a function, such as cost or prices::cost. rust_source is 1 byte to 64 KiB of Rust.",
            ),
            "library probe" => (
                "probe",
                "This environment builds a library. Use rust_function or rust_source.",
            ),
            "program probe" => (
                "probe",
                "This environment builds a program. Use \"probe\": \"executable\".",
            ),
            "probe marker" => (
                "probe",
                "Repeat the marker of one case in rust_source, for example in a comment.",
            ),
            "project tests" => (
                "project_tests",
                "target is the name of a file in tests/ without .rs. names lists 1 to 1,000 of its tests.",
            ),
            _ => ("verifier", "This environment cannot use this verifier."),
        },
        _ => ("unsupported", "This version cannot use this input."),
    };
    (reason, text.into())
}

/// What is wrong with each case. Only `private` text can quote the file and the
/// project. The other one can go to a log.
fn list(faults: &[Fault], private: bool) -> String {
    const LISTED: usize = 20;
    let mut lines = vec!["Before these cases can be used:".to_owned()];
    for fault in faults.iter().take(LISTED) {
        let place = match fault.case {
            None => "The file".into(),
            Some(n) => format!("Case {n}"),
        };
        let (reason, text) = advice(&fault.why);
        if !private {
            lines.push(format!("  {place}: {reason}"));
            continue;
        }
        lines.push(if fault.task.is_empty() {
            format!("  {place}")
        } else {
            format!("  {place}, {}", permission::line(&fault.task, 64))
        });
        if !fault.detail.is_empty() {
            lines.push(format!("    {}", permission::line(&fault.detail, 300)));
        }
        lines.push(format!("    {text}"));
    }
    if faults.len() > LISTED {
        lines.push(format!("  and {} more", faults.len() - LISTED));
    }
    lines.join("\n")
}

const CONFIG: &str = "config";
const INTERNAL: &str = "internal";

fn stage(error: &stages::Error) -> Problem {
    match error {
        stages::Error::Busy => (
            2,
            "busy",
            "Another command is using private state. Try again when it finishes.",
        ),
        stages::Error::Unknown => (
            2,
            "invalid_artifact",
            "No saved environment has this ID. Run bench prepare for the project again and use the new ID.",
        ),
        stages::Error::Version => (
            4,
            INTERNAL,
            "Another version of ModernFlowBench saved this environment. Use that version or run bench prepare again.",
        ),
        stages::Error::Damaged => (
            4,
            INTERNAL,
            "The saved environment is damaged. Start again with bench discover for the project.",
        ),
        _ => (
            4,
            INTERNAL,
            "Cannot read or write private state. Check its permissions and free space, then try again.",
        ),
    }
}

fn problem(stop: &Stop, attended: bool) -> Problem {
    match stop {
        Stop::Stage(error) => stage(error),
        Stop::Source("scope_denied") => (
            2,
            CONFIG,
            "Cannot read the whole project in the folder where bench discover found it. Move it back or check the permissions of its files. Nothing was saved.",
        ),
        Stop::Source("missing_dependency") => (
            2,
            "missing_dependency",
            "Cannot read the project's Git history again. bench doctor lists what this computer has.",
        ),
        Stop::Source("internal") => stage(&stages::Error::Storage),
        Stop::Source(_) => (
            2,
            CONFIG,
            "The project changed after discovery. Restore it, or repeat bench discover and bench prepare. Nothing was saved.",
        ),
        Stop::Unreadable => (
            2,
            CONFIG,
            "Cannot read the file given with --cases. It has to be a regular file that you can read.",
        ),
        Stop::Inside => (
            2,
            CONFIG,
            "The cases file lies inside the project, where a worker could find the answers. Move it to another folder.",
        ),
        Stop::Ungradable => (
            2,
            "unsupported",
            "This version can only grade Rust projects without a service.",
        ),
        Stop::Packages(Unknown(_), _) => (
            2,
            CONFIG,
            "The private copy of the project's registry packages is gone. Run bench prepare again with the same options and --packages DIR. Then repeat this command, or use the new environment if a tool has changed since.",
        ),
        Stop::Packages(problem, _) => packages::answer(problem),
        Stop::Environment(text) => (2, CONFIG, text),
        Stop::Faults(_) if attended => (
            2,
            CONFIG,
            "Change the points above and run the command again. Nothing was saved.",
        ),
        Stop::Faults(_) => (
            2,
            CONFIG,
            "The cases file needs changes. Run the command in a terminal to see them. Nothing was saved.",
        ),
        // Only the commands in `check` can stop in another way.
        _ => stage(&stages::Error::Storage),
    }
}

/// The command that brings lost packages back. An ID says nothing about them.
fn lost(stop: &Stop, json: bool) {
    if let (Stop::Packages(Unknown(_), inventory), false) = (stop, json) {
        eprintln!("Missing     bench prepare --inventory {inventory} --packages DIR\n");
    }
}

/// Returns the message for JSON and the text for people.
pub fn execute(request: &Request, result: &mut Value) -> Result<(&'static str, String), Problem> {
    let Request {
        selection,
        attended,
        private,
        json,
    } = request;
    let state = output::state_root().map_err(|_| stage(&stages::Error::Storage))?;
    let candidates = build(&state, selection).map_err(|stop| {
        if !matches!(stop, Stop::Stage(_)) {
            result["refs"]["environment_id"] = json!(selection.environment);
        }
        if let Stop::Faults(faults) = &stop {
            let row = |fault: &Fault| match fault.case {
                Some(case) => json!({"case":case,"reason":advice(&fault.why).0}),
                None => json!({"reason":advice(&fault.why).0}),
            };
            result["faults"] = faults.iter().map(row).collect();
            if !json {
                eprintln!("{}\n", list(faults, *attended));
            }
        }
        lost(&stop, *json);
        let problem = problem(&stop, *attended);
        result["next"] = match problem.1 {
            CONFIG => json!(["check_config"]),
            "missing_dependency" => json!(["review_dependencies"]),
            _ => json!([]),
        };
        problem
    })?;
    let ids: Vec<_> = candidates.iter().map(|saved| &saved.id).collect();
    result["refs"] = json!({"environment_id":selection.environment,"candidate_ids":ids});
    result["next"] = json!(["validate_suite"]);
    let mut lines = vec![format!(
        "Cases       {} saved. Nothing has run, so nothing shows yet that they work.",
        candidates.len()
    )];
    lines.extend(candidates.iter().map(|saved| {
        // The name of a task can tell what an agent has to do.
        let task = if *private { &*saved.task } else { "" };
        format!("Candidate   {}   {task}", saved.id)
            .trim_end()
            .into()
    }));
    let next = ids.iter().map(|id| format!(" --candidate {id}"));
    let next = next.collect::<String>();
    lines.push(format!("Next        bench suite validate{next}"));
    Ok((
        "Cases saved. Nothing has run, so nothing shows yet that they work.",
        lines.join("\n"),
    ))
}
