//! `bench prepare`: read the arguments, ask in the terminal, print the answer.
use super::Problem;
use modernflowbench::{
    output,
    permission::{self, Ask},
    prepare::discovery::Decision,
    stages,
    workflow::{
        packages::{self, answer, listed},
        prepare::{Selection, Stop, build, failed, review, shown},
    },
};
use modernflowbench_core::suite::{Namespace, prepared::LIMITS};
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
};

pub struct Request {
    selection: Selection,
    attended: bool,
}

pub fn parse(args: &[String], unattended: bool) -> Result<Request, &'static str> {
    let (mut inventory, mut entry, mut target) = (None, None, None);
    let (mut toolchain, mut packages) = (None, None);
    let (mut memory, mut seconds) = (None, None);
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("usage");
        };
        let slot = match flag.as_str() {
            "--inventory" => &mut inventory,
            "--entry" => &mut entry,
            "--target" => &mut target,
            "--toolchain" => &mut toolchain,
            "--memory-mib" => &mut memory,
            "--timeout-seconds" => &mut seconds,
            "--packages" => &mut packages,
            _ => return Err("usage"),
        };
        if value.is_empty() || value.starts_with('-') || slot.replace(value.clone()).is_some() {
            return Err("usage");
        }
    }
    let inventory = inventory.ok_or("usage")?;
    let id = inventory.strip_prefix("inventory_").ok_or("usage")?;
    Namespace::try_from(id.to_owned()).map_err(|_| "usage")?;
    let mut limits = LIMITS;
    if let Some(value) = memory {
        let mib: u64 = value.parse().map_err(|_| "usage")?;
        limits.memory_bytes = mib.checked_mul(1 << 20).ok_or("usage")?;
        limits.scratch_bytes = limits.memory_bytes / 2;
    }
    if let Some(value) = seconds {
        limits.timeout_seconds = value.parse().map_err(|_| "usage")?;
    }
    if !limits.valid() {
        return Err("usage");
    }
    let toolchain = toolchain.map(|path| absolute(Path::new(&path)));
    let packages = packages.map(|path| {
        let path = env::current_dir().unwrap_or_default().join(path);
        // The screen shows the real folder. One that is not there is refused.
        path.canonicalize().unwrap_or(path)
    });
    Ok(Request {
        selection: Selection {
            inventory,
            entry,
            target,
            toolchain,
            packages,
            limits,
        },
        attended: !unattended && permission::attended(),
    })
}

/// Resolve the folders above, but keep the last name. It can be a channel.
fn absolute(path: &Path) -> PathBuf {
    let path = env::current_dir().unwrap_or_default().join(path);
    let resolved = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize().map(|dir| dir.join(name)),
        _ => path.canonicalize(),
    };
    resolved.unwrap_or(path)
}

const BUSY: Problem = (
    2,
    "busy",
    "Another command is building or using private state. Try again when it finishes.",
);
const INTERNAL: &str = "internal";
const SETTINGS: &str = "config";
const TOOL: &str = "missing_dependency";

/// The most found values per choice. A project cannot fill the screen.
const LISTED: usize = 20;

/// The part of a Rust toolchain that is missing. The sandbox shows toolchains
/// under `/tools`, which means nothing to the user.
fn toolchain_part(item: &Decision) -> Option<&str> {
    let found = item.found.as_str()?;
    found
        .strip_prefix("/tools/")
        .filter(|_| item.reason == TOOL)
}

/// The open choices with what was found, for the user's own terminal only.
fn choices(list: &[Decision]) -> String {
    let mut lines = vec!["Before this project can be built:".to_owned()];
    for item in list {
        if let Some(part) = toolchain_part(item) {
            lines.push(
                "  Repair the Rust toolchain or choose another one with --toolchain DIR".into(),
            );
            lines.push(format!("    missing {}", shown(part)));
            continue;
        }
        let option = match item.reason.as_str() {
            "project_root" => ". Add --entry PATH",
            // Only these can be built. Without any there is nothing to choose.
            "rust_target" if item.found.is_array() => ". Add one of these with --target",
            "toolchain" => ". Add --toolchain DIR",
            _ => "",
        };
        let found: Vec<_> = match &item.found {
            Value::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        // The command has no option for the SQL inputs of a service.
        let fix = match item.reason.as_str() {
            "migration" | "seed" if !found.is_empty() => {
                "Keep only one of these in the project and run bench discover again"
            }
            "migration" => {
                "Add db/migrate.sql or a folder db/migrations and run bench discover again"
            }
            "seed" => "Add db/seed.sql and run bench discover again",
            _ => item.fix.trim_end_matches('.'),
        };
        lines.push(format!("  {fix}{option}"));
        for value in found.iter().take(LISTED) {
            let text = value.as_str().map_or_else(|| value.to_string(), shown);
            lines.push(format!("    found   {text}"));
        }
        if found.len() > LISTED {
            lines.push(format!("            and {} more", found.len() - LISTED));
        }
        if found.is_empty() {
            lines.push("    found   nothing".into());
        }
        lines.push(format!("    needed  {}", item.missing));
    }
    lines.join("\n")
}

fn stage(error: &stages::Error) -> Problem {
    match error {
        stages::Error::Busy => BUSY,
        stages::Error::Unknown => (
            2,
            "invalid_artifact",
            "No private record for this inventory. Run bench discover for the project again and use the new ID.",
        ),
        stages::Error::Version => (
            4,
            INTERNAL,
            "Another version of ModernFlowBench saved this inventory. Use that version or run bench discover again.",
        ),
        stages::Error::Damaged => (
            4,
            INTERNAL,
            "The saved inventory is damaged. Run bench discover for the project again and use the new ID.",
        ),
        _ => (
            4,
            INTERNAL,
            "Cannot read or write private state. Check its permissions and free space, then try again.",
        ),
    }
}

fn problem(stop: &Stop, attended: bool, result: &mut Value) -> Problem {
    match stop {
        Stop::Stage(error) => stage(error),
        Stop::Open(list) => {
            let reasons: Vec<_> = list.iter().map(|item| &item.reason).collect();
            result["open"] = json!(reasons);
            match list.as_slice() {
                [only] if only.reason == INTERNAL => stage(&stages::Error::Storage),
                [only] if toolchain_part(only).is_some() => (
                    2,
                    TOOL,
                    "The Rust toolchain is incomplete. Repair it or choose another one with --toolchain. In a terminal this command also names the missing part.",
                ),
                [only] if only.reason == TOOL => (
                    2,
                    TOOL,
                    "A tool that reads or builds the project is missing, such as Bubblewrap (bwrap). bench doctor lists what this computer has.",
                ),
                [only] if only.reason == "inventory_changed" => (
                    2,
                    SETTINGS,
                    "The project changed after discovery. Restore it or run bench discover again. Nothing was built.",
                ),
                [only] if only.reason == "scope_denied" => (
                    2,
                    SETTINGS,
                    "Cannot read the whole project in the folder where bench discover found it. If it moved, move it back or run bench discover for the new folder. Otherwise check the permissions of its files. Nothing was built.",
                ),
                _ if attended => (
                    2,
                    SETTINGS,
                    "The points above are open. Change the command or the project as described.",
                ),
                _ => (
                    2,
                    SETTINGS,
                    "Some choices are open. Run the command in a terminal to see what was found.",
                ),
            }
        }
        Stop::Packages(problem) => {
            if let packages::Problem::Unknown(_) = problem {
                result["open"] = json!(["packages"]);
            }
            answer(problem)
        }
        Stop::Unattended => (
            2,
            "approval_required",
            "Nobody can answer here. Run the same command once in a terminal without --ci and --format json, then repeat it.",
        ),
        Stop::Declined => (2, "approval_required", "Nothing was built or stored."),
        Stop::Changed => (
            2,
            SETTINGS,
            "The source, a tool or a setting changed while the question was open. Nothing was built. Run the command again.",
        ),
        Stop::Busy => BUSY,
        Stop::Work => (
            4,
            INTERNAL,
            "Cannot use the folder named work in private state. It holds build copies only. Delete it and try again.",
        ),
        Stop::Unmeasured => (
            2,
            "unsupported",
            "Cannot measure free memory or disk space. This needs cgroup v2, a systemd user session and private state on a local disk.",
        ),
        Stop::Build(error) => failed(error),
    }
}

/// Returns the message for JSON and the text for people.
pub fn execute(request: &Request, result: &mut Value) -> Result<(&'static str, String), Problem> {
    let Request {
        selection,
        attended,
    } = request;
    let stop = |stop: Stop, result: &mut Value| {
        // What was found contains private paths. A log gets the reasons only.
        match &stop {
            Stop::Open(list) if *attended => eprintln!("{}\n", choices(list)),
            Stop::Build(error) if *attended => eprintln!("Details   {error:?}"),
            Stop::Packages(problem) if *attended => {
                let lines = listed(problem);
                for (n, line) in lines.iter().enumerate() {
                    let head = if n == 0 { "Packages" } else { "" };
                    eprintln!("{head:<10}{line}");
                }
            }
            _ => {}
        }
        if !matches!(stop, Stop::Stage(_)) {
            result["refs"]["inventory_id"] = json!(selection.inventory);
        }
        let problem = problem(&stop, *attended, result);
        result["next"] = match problem.1 {
            "approval_required" => json!(["authorize"]),
            TOOL => json!(["review_dependencies"]),
            "config" => json!(["check_config"]),
            _ => json!([]),
        };
        problem
    };
    let state = output::state_root().map_err(|_| stage(&stages::Error::Storage))?;
    let mut ask =
        |screen: &str| permission::terminal(screen, "Build this source with these tools?");
    let ask: Option<Ask> = if *attended { Some(&mut ask) } else { None };
    let plan = review(&state, selection, ask).map_err(|error| stop(error, result))?;
    result["refs"]["inventory_id"] = json!(selection.inventory);
    if *attended {
        if let Some(packages) = plan.value.packages() {
            eprintln!("{packages}");
        }
        eprintln!(
            "Building twice, at most {} seconds each …",
            selection.limits.timeout_seconds
        );
    }
    let api = plan.value.is_api();
    let id = build(&state, plan).map_err(|error| stop(error, result))?;
    result["refs"]["environment_id"] = json!(id);
    let mut text =
        format!("Both offline builds gave the same result.\nEnvironment {id}   Local only");
    if api {
        result["next"] = json!([]);
        text.push_str(
            "\nNext        nothing yet. This version cannot freeze tasks for a Python API",
        );
        return Ok((
            "Environment saved. This version cannot freeze tasks for a Python API yet. No worker has run.",
            text,
        ));
    }
    result["next"] = json!(["build_suite"]);
    text.push_str(&format!(
        "\nNext        bench suite build --environment {id} --cases FILE"
    ));
    Ok(("Environment saved. No worker has run.", text))
}
