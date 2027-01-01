//! Linux/WSL entry point. The private worker mode has no CLI, filesystem
//! inputs, inherited environment, provider adapter or command interpreter.
mod commands;
use modernflowbench::{output, preflight, render, workflow::run::How};

use modernflowbench::{Result, WorkerFailure, replay, run};
use modernflowbench_core::inventory::worker;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
};

const WORKER: &str = "modernflowbench-inventory-worker";
const HELP: &str = "ModernFlowBench — offline demo, project preparation and private reports

Usage: bench [--ci] [--format text|json] demo --fixture inventory-v1 [--out DIR]

       bench [--ci] [--format text|json] doctor --repo DIR
       bench [--ci] [--format text|json] discover --repo DIR [--revision REF | --working-tree]
       bench [--ci] [--format text|json] prepare --inventory ID [--entry FILE] [--target KIND:NAME]
             [--toolchain DIR] [--packages DIR] [--memory-mib N] [--timeout-seconds N]
       bench [--ci] [--format text|json] suite build --environment ID --cases FILE
       bench [--ci] [--format text|json] suite validate --candidate ID [--candidate ID ...]
       bench [--ci] [--format text|json] suite freeze --validation ID [--validation ID ...]
       bench [--ci] [--format text|json] plan --suite ID --agent FILE --setup FILE
             [--profiles LIST] [--repetitions N] [--timeout-seconds N]
       bench [--ci] [--format text|json] run --plan ID [--stop-after N]
       bench [--ci] [--format text|json] resume --run RUN_ID [--stop-after N]
       bench [--ci] [--format text|json] report --run RUN_ID [--treatment ARM]

  Git defaults to HEAD. Plain folders require --working-tree (includes ignored files).
  --revision     HEAD, full SHA-1, refs/heads/NAME or refs/tags/NAME
  --ci           Run without prompts (the demo is always noninteractive)
  --format       Print a human summary or one JSON result (default text)
  --out DIR      Create a private directory under an existing trusted parent
  --inventory    Build a discovered project twice in an offline sandbox, after asking once
  --entry        Cargo.toml or app.py inside the project, if there are several
  --target       lib:NAME or bin:NAME, if there are several
  --toolchain    Installed Rust toolchain, if there are several
  --packages     Folder with the .crate files of the project's registry packages
  --memory-mib, --timeout-seconds   Limits of each build (default 512 and 30)
                 For plan, the time of each run of the agent (default 900)
  --environment, --cases   Check a file of tasks against a prepared project and save it
  --candidate    Try the example edits of saved cases in an offline sandbox, after asking once
  --validation   Freeze all cases that one validation accepted. Runs nothing
  --suite        Try a frozen suite in every arm, show the comparison and lock it after a yes
  --agent, --setup   Files that name the agent, and what each arm keeps of your setup
  --profiles     ordinary with bare, current or both (default bare,ordinary,current)
  --repetitions  Runs of each task in each arm (default 1)
  --plan         Start the runs of a locked plan, after asking once. Not available yet
  --run RUN_ID   For resume, go on with an open run. Not available yet
                 For report, read the grades of a saved run and export a new private report
  --stop-after N For run and resume, end when the runs 1 to N of the plan are graded
  --treatment    Compare a planned arm with ordinary (defaults to the primary arm)
  --help         Show usage
  --version      Show the CLI version

No model or provider account is needed. Nothing is installed.
Only prepare, suite validate and plan run project code.";

fn launch(request: &[u8]) -> Result<Vec<u8>> {
    let mut child = Command::new(env::current_exe()?)
        .arg0(WORKER)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| WorkerFailure::Spawn)?;
    let write = child.stdin.take().ok_or("missing pipe")?.write_all(request);
    let stopped = child.wait_with_output()?;
    if !stopped.status.success() {
        return Err(WorkerFailure::Exit.into());
    }
    write?;
    Ok(stopped.stdout)
}

fn fake_worker() -> Result<()> {
    let mut bytes = Vec::new();
    io::stdin().take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err("oversize job".into());
    }
    let result = worker(&bytes).map_err(|_| "invalid job")?;
    io::stdout().write_all(&result)?;
    Ok(())
}

enum Action {
    Help,
    Version,
    Demo(Option<PathBuf>),
    Preflight(preflight::Request),
    Report(commands::Selection),
    Prepare(commands::prepare::Request),
    SuiteBuild(commands::suite::Request),
    SuiteCheck(commands::suite::check::Request),
    Plan(commands::plan::Request),
    Run(commands::run::Request),
}

fn parse(mut args: &[String], command: &mut String) -> std::result::Result<Action, &'static str> {
    let mut ci = false;
    let mut format = None;
    while let Some(flag) = args.first() {
        match flag.as_str() {
            "--ci" if !ci => {
                ci = true;
                args = &args[1..];
            }
            "--format"
                if format.is_none()
                    && matches!(args.get(1).map(String::as_str), Some("text" | "json")) =>
            {
                format = Some(args[1].as_str());
                args = &args[2..];
            }
            "--help" if args.len() == 1 => return Ok(Action::Help),
            "--version" if args.len() == 1 => return Ok(Action::Version),
            other if other.starts_with('-') => return Err("usage"),
            _ => break,
        }
    }
    let (first, rest) = args.split_first().ok_or("usage")?;
    let name = match first.as_str() {
        "suite" | "sharing" => format!("{} {}", first, rest.first().ok_or("usage")?),
        _ => first.clone(),
    };
    let schema: Value = serde_json::from_str(include_str!(
        "../../../plan/m0/schemas/cli-result.schema.json"
    ))
    .unwrap();
    if name == "unknown"
        || !schema["properties"]["command"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == &name)
    {
        return Err("usage");
    }
    *command = name;
    args = if matches!(first.as_str(), "suite" | "sharing") {
        &rest[1..]
    } else {
        rest
    };
    if args.len() == 1 && args[0] == "--help" {
        return Ok(Action::Help);
    }
    if matches!(first.as_str(), "doctor" | "discover") {
        return preflight::parse(first == "doctor", args, ci || format == Some("json"))
            .map(Action::Preflight);
    }
    if first == "report" {
        return commands::parse(args).map(Action::Report);
    }
    if first == "prepare" {
        return commands::prepare::parse(args, ci || format == Some("json")).map(Action::Prepare);
    }
    if command == "suite build" {
        return commands::suite::parse(args, ci, format == Some("json")).map(Action::SuiteBuild);
    }
    if let Some(step @ ("validate" | "freeze")) = command.strip_prefix("suite ") {
        return commands::suite::check::parse(step, args, ci, format == Some("json"))
            .map(Action::SuiteCheck);
    }
    if first == "plan" {
        return commands::plan::parse(args, ci, format == Some("json")).map(Action::Plan);
    }
    let how = match first.as_str() {
        "run" => Some(How::First),
        "resume" => Some(How::Again),
        _ => None,
    };
    if let Some(how) = how {
        return commands::run::parse(how, args, ci, format == Some("json")).map(Action::Run);
    }
    if first != "demo" {
        return Err("unsupported");
    }
    let mut fixture = false;
    let mut out = None;
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("usage");
        };
        match flag.as_str() {
            "--fixture" if !fixture && value == "inventory-v1" => fixture = true,
            "--out" if out.is_none() && !value.is_empty() && !value.starts_with('-') => {
                out = Some(PathBuf::from(value))
            }
            _ => return Err("usage"),
        }
    }
    if !fixture {
        return Err("usage");
    }
    Ok(Action::Demo(out))
}

fn complete(
    namespace: &str,
    directory: &std::path::Path,
    result: &mut Value,
) -> Result<(String, bool)> {
    let path = directory.join("state.sqlite3");
    output::new_file(&path)?;
    let mut db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let demo = run(&mut db, namespace, launch)?;
    result["refs"] = json!({"run_id":demo.report["run_id"]});
    drop(db);
    let mut db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let checked = replay(&mut db, namespace)?;
    if demo.report != checked.report || demo.cells != checked.cells {
        return Err("cold replay mismatch".into());
    }
    let report = &checked.report;
    result["refs"] = json!({"run_id":report["run_id"],"report_id":report["report_id"]});
    for (name, body) in [
        (
            "report.json",
            format!("{}\n", serde_json::to_string_pretty(report)?),
        ),
        ("report.html", render::html(&checked)),
        ("junit.xml", render::junit(&checked)),
    ] {
        output::export(directory, name, &body)?;
        result["files"].as_array_mut().unwrap().push(json!(name));
    }
    result["next"] = json!(["inspect_report"]);
    Ok((
        render::summary(&checked),
        report["evaluation_exit_code"] == 3,
    ))
}

fn write_line(mut stream: impl Write, text: &str, code: u8) -> ExitCode {
    if writeln!(stream, "{text}")
        .and_then(|_| stream.flush())
        .is_err()
    {
        return ExitCode::from(4);
    }
    ExitCode::from(code)
}

fn main() -> ExitCode {
    let mut args = env::args_os();
    if args.next().is_some_and(|name| name == WORKER) {
        return if fake_worker().is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let args: Vec<_> = args.map(|v| v.into_string().unwrap_or_default()).collect();
    let machine = args.windows(2).any(|pair| pair == ["--format", "json"]);
    let mut command = "unknown".to_owned();
    let mut result =
        json!({"kind":"cli_result","schema_version":"1.0","refs":{},"files":[],"next":[]});
    let mut summary = None;
    let (code, reason, message) = match parse(&args, &mut command) {
        Ok(Action::Help) => {
            return write_line(io::stdout(), HELP, 0);
        }
        Ok(Action::Version) => {
            return write_line(
                io::stdout(),
                concat!("bench ", env!("CARGO_PKG_VERSION")),
                0,
            );
        }
        Err("unsupported") => (
            2,
            "unsupported",
            "This operation is unavailable. Use bench --help.",
        ),
        Err(commands::plan::TIME) => (2, "usage", commands::plan::TIME),
        Err(_) => (2, "usage", "Invalid arguments. Use bench --help."),
        Ok(Action::Preflight(request)) => match preflight::execute(request, &mut result) {
            Ok(text) => {
                if machine {
                    let _ = writeln!(io::stderr(), "{text}");
                } else {
                    summary = Some(text);
                }
                (
                    0,
                    "ok",
                    if command == "doctor" {
                        "Offline checks complete. Execution unavailable."
                    } else {
                        "Private inventory saved. No execution authorized."
                    },
                )
            }
            Err(preflight::Problem(reason, message)) => {
                result["next"] = match reason {
                    "approval_required" => json!(["authorize"]),
                    "missing_dependency" => json!(["review_dependencies"]),
                    _ => json!(["check_config"]),
                };
                (
                    match reason {
                        "internal" => 4,
                        "cancelled" => 3,
                        _ => 2,
                    },
                    reason,
                    message,
                )
            }
        },
        Ok(Action::Report(request)) => match commands::report(&request, &mut result, machine) {
            Ok(text) => {
                summary = Some(text);
                (
                    0,
                    "ok",
                    "Private report saved. The original evaluation is unchanged.",
                )
            }
            Err(problem) => problem,
        },
        Ok(Action::Prepare(request)) => match commands::prepare::execute(&request, &mut result) {
            Ok((message, text)) => {
                summary = Some(text);
                (0, "ok", message)
            }
            Err(problem) => problem,
        },
        Ok(Action::SuiteBuild(request)) => match commands::suite::execute(&request, &mut result) {
            Ok((message, text)) => {
                summary = Some(text);
                (0, "ok", message)
            }
            Err(problem) => problem,
        },
        Ok(Action::SuiteCheck(request)) => {
            match commands::suite::check::execute(&request, &mut result) {
                Ok((message, text)) => {
                    summary = Some(text);
                    (0, "ok", message)
                }
                Err(problem) => problem,
            }
        }
        Ok(Action::Plan(request)) => match commands::plan::execute(&request, &mut result) {
            Ok((message, text)) => {
                summary = Some(text);
                (0, "ok", message)
            }
            Err(problem) => problem,
        },
        Ok(Action::Run(request)) => {
            let (text, answer) = commands::run::execute(&request, &mut result);
            summary = text;
            answer
        }
        Ok(Action::Demo(out)) => {
            let mut random = [0; 16];
            match File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut random)) {
                Err(_) => (4, "internal", "Could not allocate a private run ID."),
                Ok(()) => {
                    let namespace = format!("{:032x}", u128::from_be_bytes(random));
                    let custom = out.is_some();
                    match output::prepare(out, &namespace) {
                        Err(_) if !custom => (
                            2,
                            "scope_denied",
                            "Check HOME and XDG_STATE_HOME for symlinks and permissions, or use --out under a trusted parent.",
                        ),
                        Err(_) => (
                            2,
                            "scope_denied",
                            "Choose a new output directory under an existing trusted parent without symlinks.",
                        ),
                        Ok(dir) => match complete(&namespace, &dir, &mut result) {
                            Ok((text, incomplete)) => {
                                summary = Some(format!(
                                    "{text}\nOutput   {}",
                                    render::plain(&dir.to_string_lossy())
                                ));
                                if incomplete {
                                    (
                                        3,
                                        "uncertain_dispatch",
                                        "Worker evidence is missing. Inspect the partial report.",
                                    )
                                } else {
                                    (
                                        0,
                                        "ok",
                                        "Synthetic fixture complete. Descriptive results only.",
                                    )
                                }
                            }
                            Err(_) => (
                                4,
                                "internal",
                                "Demo verification or private storage failed.",
                            ),
                        },
                    }
                }
            }
        }
    };
    if machine {
        if matches!(
            command.as_str(),
            "report"
                | "prepare"
                | "suite build"
                | "suite validate"
                | "suite freeze"
                | "plan"
                | "run"
                | "resume"
        ) {
            result["schema_version"] = json!("2.0");
        }
        result["command"] = json!(command);
        result["exit_code"] = json!(code);
        result["reason"] = json!(reason);
        result["message"] = json!(message);
        write_line(io::stdout(), &result.to_string(), code)
    } else if let Some(text) = summary {
        write_line(io::stdout(), &text, code)
    } else {
        write_line(io::stderr(), &format!("{reason}: {message}"), code)
    }
}
