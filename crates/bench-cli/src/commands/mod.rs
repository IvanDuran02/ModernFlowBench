//! Offline commands for private, registered runs.
pub mod plan;
pub mod prepare;
pub mod run;
pub mod suite;
use modernflowbench::{
    output,
    report::Report,
    stages,
    trial::{self, grading::Grades},
    workflow::packages,
};
use modernflowbench_core::suite::{Id, Namespace, Refusal};
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::Path};

/// The files that a problem with registry packages is about. Only the person
/// at the terminal gets their names. Each command has its own width of a label.
fn archives(problem: &packages::Problem, attended: bool, width: usize) {
    for (n, line) in packages::listed(problem, attended).iter().enumerate() {
        let head = if n == 0 { "Packages" } else { "" };
        eprintln!("{head:<width$}{line}");
    }
}

pub struct Selection {
    namespace: Namespace,
    treatment: Option<String>,
}

pub fn parse(args: &[String]) -> Result<Selection, &'static str> {
    let mut namespace = None;
    let mut treatment = None;
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("usage");
        };
        match flag.as_str() {
            "--run" if namespace.is_none() => {
                let raw = value.strip_prefix("run_").ok_or("usage")?;
                namespace = Some(Namespace::try_from(raw.to_owned()).map_err(|_| "usage")?);
            }
            "--treatment" if treatment.is_none() => {
                Id::try_from(value.clone()).map_err(|_| "usage")?;
                treatment = Some(value.to_owned());
            }
            "--out" | "--report" => return Err("unsupported"),
            _ => return Err("usage"),
        }
    }
    Ok(Selection {
        namespace: namespace.ok_or("usage")?,
        treatment,
    })
}

pub type Problem = (u8, &'static str, &'static str);
const BUSY: Problem = (
    2,
    "busy",
    "Another command is using this run or its store. Try again when it finishes.",
);
const UNKNOWN: Problem = (
    2,
    "invalid_artifact",
    "No saved run with this ID. Check the ID and your private state directory.",
);
const INCOMPLETE: Problem = (
    3,
    "incomplete",
    "Grades are not available yet. Use bench resume --run with this ID in a build that supports execution.",
);
const RECOVER: Problem = (
    3,
    "uncertain_dispatch",
    "An attempt needs recovery. Use bench resume --run with this ID in a build that supports execution.",
);
const DAMAGED: Problem = (
    4,
    "internal",
    "Cannot verify the run and its grades. Check permissions and restore the complete journals from backup.",
);
const VERSION: Problem = (
    4,
    "internal",
    "The journal format is unknown or damaged. Use the version that saved the run or restore the complete journals from backup.",
);
const OUTPUT: Problem = (
    4,
    "internal",
    "Could not finish writing the report. Check free space and private storage permissions, then try again.",
);

fn journal(error: trial::Error) -> Problem {
    match error {
        trial::Error::Busy => BUSY,
        trial::Error::Version => VERSION,
        trial::Error::Refused(Refusal::Config("not graded yet")) => INCOMPLETE,
        trial::Error::Refused(Refusal::Config("attempt still running or needs recovery")) => {
            RECOVER
        }
        trial::Error::Refused(Refusal::Config("treatment")) => (
            2,
            "invalid_artifact",
            "Choose a planned arm other than ordinary.",
        ),
        _ => DAMAGED,
    }
}

fn read(state: &Path, run: &str, selection: &Selection) -> Result<Report, Problem> {
    if let Err(e) = state.symlink_metadata()
        && e.kind() == std::io::ErrorKind::NotFound
    {
        return Err(UNKNOWN);
    }
    let plan_id = format!("plan_{}", &*selection.namespace);
    let refuse = |error| match error {
        stages::Error::Busy => BUSY,
        stages::Error::SuiteStorage | stages::Error::SuiteVersion => (
            4,
            "internal",
            "Cannot verify the saved suite database. Restore the complete store from backup.",
        ),
        _ => (
            4,
            "internal",
            "Cannot verify the plan. Check permissions and restore the complete store from backup.",
        ),
    };
    let plan = stages::plan(state, &plan_id).map_err(|error| match error {
        stages::Error::Unknown => UNKNOWN,
        other => refuse(other),
    })?;
    let dir = state.join("runs").join(run);
    if let Err(e) = dir.symlink_metadata()
        && e.kind() == std::io::ErrorKind::NotFound
    {
        return Err(UNKNOWN);
    }
    let agent = match plan.subscription() {
        Some(_) => Some(stages::launch(state, &plan_id).map_err(refuse)?.1.agent),
        None => None,
    };
    let grades = Grades::open_existing(&dir, &plan)
        .map_err(journal)?
        .ok_or(INCOMPLETE)?;
    let arm = selection.treatment.as_deref();
    let report = match &agent {
        Some(agent) => Report::read_subscription(&grades, agent, None, arm),
        None => Report::read(&grades, None, arm),
    };
    let report = report.map_err(journal)?;
    if report.run_id() != run {
        return Err(DAMAGED);
    }
    Ok(report)
}

pub fn report(selection: &Selection, result: &mut Value, machine: bool) -> Result<String, Problem> {
    let state = output::state_root().map_err(|_| UNKNOWN)?;
    let run = format!("run_{}", &*selection.namespace);
    let report = read(&state, &run, selection).inspect_err(|(code, _, _)| {
        if *code == 3 {
            result["refs"]["run_id"] = json!(run);
            result["next"] = json!(["resume"]);
        }
    })?;
    result["refs"]["run_id"] = json!(run);
    let mut random = [0; 16];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut random))
        .map_err(|_| OUTPUT)?;
    let id = format!("report_{:032x}", u128::from_be_bytes(random));
    let dir = state.join(&id);
    report
        .export_with(&dir, |file| {
            result["refs"]["report_id"] = json!(id);
            result["files"].as_array_mut().unwrap().push(json!(file));
        })
        .map_err(|_| OUTPUT)?;
    result["evaluation_exit_code"] = json!(report.evaluation_exit_code());
    result["next"] = json!(["inspect_report"]);
    if machine {
        Ok(String::new())
    } else {
        Ok(format!(
            "{}\nPrivate report   {id}\nRun   {run}",
            report.text()
        ))
    }
}
