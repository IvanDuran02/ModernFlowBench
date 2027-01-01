//! `bench run` and `bench resume`: read the ID, ask once, show the progress
//! and say how far the run is.
use super::Problem;
use modernflowbench::{
    broker::boot_ms,
    output, permission,
    remote::Connection,
    stages,
    trial::grading::Progress,
    workflow::run::{
        Event, Halt, Hands, How, Shown, Stop,
        answer::{answer, detail, event, reason, refused},
        run,
    },
};
use modernflowbench_core::suite::Namespace;
use serde_json::{Value, json};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    flag,
};
use std::{
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct Request {
    how: How,
    name: Namespace,
    stop_after: Option<usize>,
    /// A person reads the error output and can answer.
    attended: bool,
}

/// Valid in the command contract, but nothing here can keep the promise yet.
const LATER: [&str; 5] = [
    "--config",
    "--out",
    "--close",
    "--max-workers",
    "--max-spend-usd-micros",
];

pub fn parse(how: How, args: &[String], ci: bool, json: bool) -> Result<Request, &'static str> {
    if args.iter().any(|arg| LATER.contains(&arg.as_str())) {
        return Err("unsupported");
    }
    let (option, kind) = match how {
        How::First => ("--plan", "plan_"),
        How::Again => ("--run", "run_"),
    };
    let (mut id, mut stop_after) = (None, None);
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("usage");
        };
        let twice = match flag.as_str() {
            "--stop-after" => {
                let last = value.parse().ok().filter(|last| *last > 0);
                stop_after.replace(last.ok_or("usage")?).is_some()
            }
            flag if flag == option => id.replace(value).is_some(),
            _ => true,
        };
        if twice {
            return Err("usage");
        }
    }
    let name = id.and_then(|id| id.strip_prefix(kind));
    Ok(Request {
        how,
        name: Namespace::try_from(name.ok_or("usage")?.to_owned()).map_err(|_| "usage")?,
        stop_after,
        attended: !ci && !json && permission::attended(),
    })
}

pub fn execute(request: &Request, result: &mut Value) -> (Option<String>, Problem) {
    let [cancel, asking] = [(); 2].map(|()| Arc::new(AtomicBool::new(false)));
    // Ctrl+C ends an open question and the command with it. After that it ends
    // the agent, keeps what is on record, and the command stops by itself.
    let watched = [SIGINT, SIGTERM].into_iter().all(|signal| {
        flag::register_conditional_shutdown(signal, 130, asking.clone()).is_ok()
            && flag::register(signal, cancel.clone()).is_ok()
    });
    if !watched {
        return say(request, Err(stages::Error::Storage.into()), result);
    }
    let mut provider = Connection::new(request.attended, cancel.clone());
    let mut ask = |screen: &str| {
        asking.store(true, Ordering::SeqCst);
        let question = "Start these runs and send this to the provider?";
        let yes = permission::terminal(screen, question);
        asking.store(false, Ordering::SeqCst);
        yes
    };
    let mut tell = |step: Event| {
        // Nobody has to read it. A closed error output does not end a run.
        let _ = writeln!(io::stderr(), "{}", event(&step, boot_ms()));
    };
    let ran = output::state_root()
        .map_err(|_| stages::Error::Storage.into())
        .and_then(|state| {
            let hands = Hands {
                ask: request.attended.then_some(&mut ask),
                provider: &mut provider,
                cancel: &cancel,
                tell: &mut tell,
                stop_after: request.stop_after,
            };
            run(&state, &request.name, request.how, hands)
        });
    say(request, ran, result)
}

/// The IDs are known in any case, so that a script can go on.
fn say(
    request: &Request,
    ran: Result<Shown, Stop>,
    result: &mut Value,
) -> (Option<String>, Problem) {
    let shown = match ran {
        Ok(shown) => shown,
        Err(stop) => {
            let problem = refused(&stop);
            if let Some(text) = reason(&stop) {
                let _ = writeln!(io::stderr(), "{text}");
            }
            result["next"] = match problem.1 {
                "approval_required" => json!(["authorize"]),
                "missing_dependency" => json!(["review_dependencies"]),
                "config" => json!(["check_config"]),
                _ => json!([]),
            };
            if request.how == How::Again && !matches!(stop, Stop::Unknown) {
                result["refs"] = json!({"run_id":format!("run_{}", &*request.name)});
            }
            return (None, problem);
        }
    };
    let problem = answer(&shown);
    let Shown {
        run_id,
        places,
        progress,
        code,
        halt,
    } = &shown;
    result["refs"] = json!({"plan_id":format!("plan_{}", &*request.name),"run_id":run_id});
    result["progress"] = json!({ "places": places });
    if let Some(Progress { launched, graded }) = progress {
        result["progress"]["launched"] = json!(launched);
        result["progress"]["graded"] = json!(graded);
    }
    let next = match (code, halt) {
        (Some(_), _) | (_, Some(Halt::Model { .. } | Halt::Paid)) => {
            Some(("inspect_report", "report"))
        }
        // Going on needs another plan or other files.
        (_, Some(Halt::Withdrawn | Halt::Storage)) => None,
        _ => Some(("resume", "resume")),
    };
    result["next"] = next.iter().map(|(word, _)| *word).collect();
    let mut lines = vec![problem.2.to_owned()];
    if let Some(text) = halt.as_ref().and_then(detail) {
        let _ = writeln!(io::stderr(), "{text}");
        lines.insert(0, text);
    }
    lines.push(String::new());
    lines.push(format!("Run         {run_id}   Local only"));
    lines.push(match (progress, code) {
        (None, _) => format!("Places      {places}, not known how many are used and graded"),
        (Some(Progress { launched, graded }), Some(_)) => {
            format!("Places      {places}, {launched} used, {graded} graded")
        }
        (Some(Progress { launched, graded }), None) => format!(
            "Places      {places}, {launched} used, {graded} graded, {} left",
            places - launched
        ),
    });
    if let Some((word, command)) = next {
        // Who goes on as shown here still stops at the same place.
        let last = request
            .stop_after
            .filter(|_| word == "resume" && *halt != Some(Halt::Enough));
        let last = last.map(|last| format!(" --stop-after {last}"));
        let last = last.unwrap_or_default();
        lines.push(format!("Next        bench {command} --run {run_id}{last}"));
    }
    (Some(lines.join("\n")), problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(how: How) -> Request {
        let kind = if how == How::First { "plan" } else { "run" };
        let id = format!("{kind}_{}", "a".repeat(32));
        let limit = ["--stop-after".into(), "4".into()];
        let args = [limit, [format!("--{kind}"), id]].concat();
        parse(how, &args, true, false).unwrap()
    }

    #[test]
    fn a_result_always_leads_to_the_next_command() {
        let shown = |code, halt| Shown {
            run_id: format!("run_{}", "a".repeat(32)),
            places: 6,
            progress: Some(Progress {
                launched: 3,
                graded: 2,
            }),
            code,
            halt,
        };
        let limit = Halt::Provider("The weekly limit\nis used up.".into());
        let other = Halt::Model {
            asked: "Model-5".into(),
            named: ["Model-4".into()].into(),
            paid: false,
        };
        let stuck = Halt::Stuck("The last call: no bill.".into());
        for (ran, code, next, line) in [
            (shown(Some(0), None), 0, json!(["inspect_report"]), "Every"),
            (shown(Some(1), None), 1, json!(["inspect_report"]), "Every"),
            (shown(Some(3), None), 3, json!(["inspect_report"]), "Every"),
            (
                shown(None, Some(limit)),
                3,
                json!(["resume"]),
                "The weekly limit is used up.",
            ),
            (
                shown(None, Some(other)),
                3,
                json!(["inspect_report"]),
                "Asked for: Model-5. Named in the answers: Model-4.",
            ),
            (
                shown(None, Some(Halt::Paid)),
                3,
                json!(["inspect_report"]),
                "A call was paid",
            ),
            (
                shown(None, Some(Halt::Lost)),
                3,
                json!(["resume"]),
                "Two agents in a row",
            ),
            (
                shown(None, Some(Halt::Enough)),
                3,
                json!(["resume"]),
                "Stopped where --stop-after says.",
            ),
            (
                shown(None, Some(stuck)),
                3,
                json!(["resume"]),
                "The last call: no bill.",
            ),
            (shown(None, Some(Halt::Withdrawn)), 3, json!([]), "Somebody"),
            (shown(None, Some(Halt::Storage)), 4, json!([]), "The files"),
        ] {
            let mut result = json!({});
            let open = ran.code.is_none();
            let keeps = next == json!(["resume"]) && ran.halt != Some(Halt::Enough);
            let (text, problem) = say(&request(How::First), Ok(ran), &mut result);
            let text = text.unwrap();
            assert_eq!((problem.0, &result["next"]), (code, &next));
            assert_eq!(result["refs"]["run_id"], format!("run_{}", "a".repeat(32)));
            assert_eq!(
                result["progress"],
                json!({"places":6,"launched":3,"graded":2})
            );
            assert!(text.starts_with(line), "{text}");
            assert_eq!(text.contains("3 used, 2 graded, 3 left"), open, "{text}");
            let command = match next[0].as_str() {
                Some("resume") => "bench resume --run run_a",
                Some(_) => "bench report --run run_a",
                None => "graded",
            };
            assert!(text.lines().last().unwrap().contains(command), "{text}");
            assert_eq!(text.ends_with(" --stop-after 4"), keeps, "{text}");
        }
    }

    #[test]
    fn unknown_counts_are_not_zero() {
        for halt in [Halt::Busy, Halt::Storage] {
            let shown = Shown {
                run_id: format!("run_{}", "a".repeat(32)),
                places: 6,
                progress: None,
                code: None,
                halt: Some(halt),
            };
            let mut result = json!({});
            let (text, _) = say(&request(How::Again), Ok(shown), &mut result);
            assert_eq!(result["progress"], json!({"places":6}));
            let line = "Places      6, not known how many are used and graded";
            assert!(text.unwrap().lines().any(|shown| shown == line));
        }
    }

    #[test]
    fn a_refusal_names_only_a_run_that_exists() {
        for (how, stop, refs) in [
            (How::First, Stop::Declined, Value::Null),
            (How::Again, Stop::Unknown, Value::Null),
            (
                How::Again,
                Stop::Unattended,
                json!({"run_id":format!("run_{}", "a".repeat(32))}),
            ),
        ] {
            let mut result = json!({});
            let (text, problem) = say(&request(how), Err(stop), &mut result);
            assert_eq!((text, problem.0), (None, 2));
            assert_eq!(result["refs"], refs);
        }
    }
}
