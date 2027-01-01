//! What `bench plan` says when it locks nothing. A [`Point`] can quote the
//! private files and the project. Everything else here can go to a log.
use super::{
    Faults, Stop,
    screen::{left_out, profile},
};
use crate::{
    permission,
    stages::Error,
    workflow::{
        packages,
        prepare::shown,
        suite::{self, check::LISTED},
    },
};
use modernflowbench_core::suite::{Profile, Refusal};

const AGENT: &str = "agent";
const SETUP: &str = "setup";

/// One thing to change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    /// The option with the file that needs the change, without its dashes.
    pub file: &'static str,
    /// One word for the JSON result.
    pub reason: &'static str,
    /// For the person who wrote the files, and nobody else.
    pub text: String,
}

/// Exit code, reason and what to do. `listed` says whether the person sees
/// [`list`] above it.
#[must_use]
pub fn failed(stop: &Stop, listed: bool) -> (u8, &'static str, &'static str) {
    const CONFIG: &str = "config";
    const APPROVAL: &str = "approval_required";
    const INTERNAL: &str = "internal";
    match stop {
        Stop::Suite(suite::Stop::Stage(error)) => match error {
            Error::Busy => (
                2,
                "busy",
                "Another command is using private state. Try again when it finishes.",
            ),
            Error::Unknown => (
                2,
                "invalid_artifact",
                "No frozen suite has this ID, or something it was made from is gone. Run bench suite freeze again and use the new ID.",
            ),
            Error::Version | Error::SuiteVersion => (
                4,
                INTERNAL,
                "Another version of ModernFlowBench saved this suite. Use that version, or start again with bench prepare.",
            ),
            Error::Damaged | Error::SuiteStorage => (
                4,
                INTERNAL,
                "The saved suite is damaged or cannot be read. Run bench suite freeze again. If that does not help, start again with bench prepare.",
            ),
            _ => (
                4,
                INTERNAL,
                "Cannot read or write private state. Check its permissions and free space, then try again.",
            ),
        },
        Stop::Suite(suite::Stop::Stale) => (
            2,
            CONFIG,
            "The cases or the grading code of ModernFlowBench are not the ones of this suite. Run bench suite validate and bench suite freeze again.",
        ),
        Stop::Suite(suite::Stop::Lost(_)) | Stop::Lost(_) => (
            3,
            "incomplete",
            "The checks gave no usable answer in every arm. No plan was saved, because a busy computer must not decide which tasks are compared. Try again later. If that does not help, run bench suite validate without this task.",
        ),
        Stop::Suite(other) => suite::answer::failed(other).unwrap_or((
            2,
            "unsupported",
            "This version cannot plan a comparison for this suite.",
        )),
        Stop::Unchecked => (
            2,
            APPROVAL,
            "The permission to run the checks of this suite is gone. Run bench suite validate with the same cases again, then repeat this command.",
        ),
        Stop::Unreadable("--agent") => (
            2,
            CONFIG,
            "Cannot read the file given with --agent. It has to be a regular file that you can read.",
        ),
        Stop::Unreadable(_) => (
            2,
            CONFIG,
            "Cannot read the file given with --setup. It has to be a regular file that you can read.",
        ),
        Stop::Inside("--agent") => (
            2,
            CONFIG,
            "The file given with --agent lies inside the project, so the project could choose who does the work. Move it to another folder.",
        ),
        Stop::Inside(_) => (
            2,
            CONFIG,
            "The file given with --setup lies inside the project, so the project could choose what is compared. Move it to another folder.",
        ),
        Stop::Program(_) => (
            2,
            "missing_dependency",
            "The agent in the file given with --agent cannot run here. No plan was saved.",
        ),
        Stop::Faults(_) | Stop::Unfit(_) | Stop::Same(_) | Stop::Blocked(_) => (
            2,
            CONFIG,
            if listed {
                "Change the points above and run the command again. No plan was saved."
            } else {
                "The files or options need changes. Run the command in a terminal to see them. No plan was saved."
            },
        ),
        Stop::Nothing(_) => (
            2,
            CONFIG,
            "No task works in every arm, so there is nothing to compare. No plan was saved. If the project needs a file in order to build, declare it as essential in the setup. Otherwise choose fewer arms with --profiles or a suite with other tasks.",
        ),
        Stop::Large => (
            2,
            CONFIG,
            "This plan is larger than one can be. Use fewer tasks, arms or repetitions. No plan was saved.",
        ),
        Stop::Unattended => (
            2,
            APPROVAL,
            "Only a person can lock a plan. Run the same command in a terminal without --ci and --format json. Nothing ran.",
        ),
        Stop::Declined => (
            2,
            APPROVAL,
            "No plan was saved, no agent has started and nothing was sent.",
        ),
        Stop::Changed => (
            2,
            CONFIG,
            "The suite, a file or the agent changed while the question was open. No plan was saved. Run the command again.",
        ),
        Stop::Unsupported => (
            2,
            "unsupported",
            "This version cannot lock a plan with these settings.",
        ),
    }
}

/// Everything that a person has to know in order to change it.
#[must_use]
pub fn points(stop: &Stop, profiles: &[Profile]) -> Vec<Point> {
    let point = |file, reason, text| vec![Point { file, reason, text }];
    match stop {
        Stop::Faults(Faults { agent, setup, open }) => {
            let agent = agent.iter().map(|fault| Point {
                file: AGENT,
                reason: fault.reason,
                text: if fault.detail.is_empty() {
                    field(fault.reason).into()
                } else {
                    permission::line(&fault.detail, 300)
                },
            });
            let open = open.iter().map(|path| Point {
                file: SETUP,
                reason: "unreviewed",
                text: format!(
                    "An agent may read {}. Add it to the paths of one part.",
                    shown(path)
                ),
            });
            agent.chain(setup.iter().map(part)).chain(open).collect()
        }
        Stop::Program(what) => {
            let text = match what.starts_with("needs ") {
                true => format!("This program cannot be used, because plan {what}."),
                false => "Cannot read this program or /usr/bin/python3, which starts it.".into(),
            };
            point(AGENT, "program", text)
        }
        Stop::Unfit("limits") => point(
            AGENT,
            "limits",
            "memory_mib is too small for the files of the project and the agent.".into(),
        ),
        Stop::Unfit(_) => point(
            SETUP,
            "agent_settings",
            "An arm would start with settings or skills that OpenCode loads by itself. Declare those files as blocked_host.".into(),
        ),
        Stop::Same(arm) => {
            let left = profiles.iter().filter(|other| profile(**other) != *arm);
            let left: Vec<_> = left.map(|arm| profile(*arm)).collect();
            let then = match left.len() {
                0 | 1 => "Nothing is left to compare with this setup.".into(),
                _ => format!("Leave it out with --profiles {}", left.join(",")),
            };
            point(
                SETUP,
                "no_difference",
                format!("The arm {arm} would start with the same files as ordinary. {then}"),
            )
        }
        Stop::Blocked(parts) => {
            let names: Vec<_> = parts.iter().take(LISTED).map(|part| shown(part)).collect();
            let more = parts.len() - names.len();
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            point(
                SETUP,
                "blocked",
                format!(
                    "The arm current would lack parts that you marked as material: {}{more}. Compare without it, using --profiles bare,ordinary",
                    names.join(", ")
                ),
            )
        }
        _ => vec![],
    }
}

/// What the person sees above the message. `None` if it says everything.
#[must_use]
pub fn list(stop: &Stop, profiles: &[Profile]) -> Option<String> {
    let mut rows: Vec<_> = match stop {
        Stop::Nothing(excluded) => excluded
            .iter()
            .map(|row| {
                let arm = row.arm_id.as_ref().map(|arm| format!(" ({arm})"));
                let arm = arm.unwrap_or_default();
                format!("{}{arm}: {}", shown(&row.task_id), left_out(row.reason))
            })
            .collect(),
        Stop::Lost(task) => vec![format!("No answer for {}", shown(task))],
        Stop::Suite(suite::Stop::Tool(Some(name))) => {
            // The sandbox shows the toolchain in a folder of its own.
            let part = name.strip_prefix("/tools/").unwrap_or(name);
            vec![format!("Changed: {}", shown(part))]
        }
        Stop::Suite(suite::Stop::Archives(problem)) => packages::listed(problem, true),
        _ => points(stop, profiles)
            .into_iter()
            .map(|point| match (point.file, point.reason) {
                (AGENT, field) if field != "format" => format!("--agent, {field}: {}", point.text),
                (file, _) => format!("--{file}: {}", point.text),
            })
            .collect(),
    };
    let more = rows.len().saturating_sub(LISTED);
    rows.truncate(LISTED);
    if more > 0 {
        rows.push(format!("and {more} more"));
    }
    (!rows.is_empty()).then(|| rows.join("\n"))
}

/// What a field of the agent file can hold.
fn field(name: &str) -> &'static str {
    match name {
        "program" => "The absolute path of the installed OpenCode program.",
        "model" => {
            "The name that the provider uses for the model. It starts with a letter and has at most 64 letters, digits or . _ - / : characters. It cannot contain the marker of a case."
        }
        "output_tokens" => "At least 1. Use what the provider allows for this model.",
        "context_tokens" => {
            "The size of the model's context window in tokens, larger than output_tokens. The provider's page about the model has the number. If it is above 1200000, use that."
        }
        "provider" | "account" => {
            "1 to 64 characters in one line. Use exactly the same names in every file for this account."
        }
        "destination" => {
            "The address for requests. It starts with https:// and has no user name, password, question mark or number sign."
        }
        "calls_per_attempt" => "1 to 10000.",
        "max_retries" => "0 or 1.",
        "limits" => "Each size is 1 to 65536 MiB, cpu_percent 1 to 6400 and processes 1 to 65536.",
        _ => "Compare the file with the example in docs/commands.md.",
    }
}

/// Why the core cannot use the described setup.
fn part(why: &Refusal) -> Point {
    let (reason, text) = match why {
        Refusal::Path(path) => (
            "path",
            format!("{} is no path for a file of the agent.", shown(path)),
        ),
        Refusal::Link(path, advice) => ("link", format!("{}: {advice}", shown(path))),
        Refusal::Leak(place) => (
            "leak",
            format!(
                "{} contains the marker of a case, so an agent could learn the answers.",
                shown(place)
            ),
        ),
        Refusal::Limit(_) => ("limit", "The file is too large.".into()),
        Refusal::Component(name, reason) => (*reason, format!("{}: {}", shown(name), rule(reason))),
        _ => (
            "format",
            "Compare the file with the example in docs/commands.md.".into(),
        ),
    };
    Point {
        file: SETUP,
        reason,
        text,
    }
}

fn rule(reason: &str) -> &'static str {
    match reason {
        "state" => {
            "This kind cannot have this state, or a part in this state cannot own files of the project. docs/suite.md has a table."
        }
        "empty" => "An available part needs at least one entry in paths or files.",
        "duplicate" => "Another part has the same component_id.",
        "claimed_twice" => "Another part already owns one of its files.",
        "path" => "One of its paths does not match a file of the project.",
        "credential" => {
            "It contains a key or a sign-in. Declare it as blocked_credential and leave its files out."
        }
        "home_file" => {
            "files takes only Markdown in the folder of a known agent, such as .claude or .codex, in the place for this kind."
        }
        "settings" => {
            "Its text also has settings or commands for an agent. Declare it as blocked_host."
        }
        "agent_file" => {
            "An agent loads one of its files by itself, so it is no documentation. Use instructions, skill or memory."
        }
        _ => {
            "One of its files can start programs. Give that file a part of its own and declare it as blocked_host."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::{Preset, tests::example};
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn every_fault_has_its_own_advice() {
        let mut wrong = example();
        for (path, value) in [
            ("/format", json!("agent-preset-2")),
            ("/program", json!("opencode")),
            ("/model", json!("two words")),
            ("/output_tokens", json!(0)),
            ("/context_tokens", json!(0)),
            ("/subscription/provider", json!("")),
            ("/subscription/account", json!("")),
            ("/subscription/destination", json!("models.example.com")),
            ("/calls_per_attempt", json!(0)),
            ("/max_retries", json!(2)),
            ("/limits/processes", json!(0)),
        ] {
            *wrong.pointer_mut(path).unwrap() = value;
        }
        let agent = Preset::read(wrong.to_string().as_bytes()).unwrap_err();
        assert_eq!(agent.len(), 11);
        let texts: BTreeSet<_> = agent.iter().map(|fault| field(fault.reason)).collect();
        // Provider and account are the same kind of name.
        assert_eq!(texts.len(), 10);

        let reasons = [
            "state",
            "empty",
            "duplicate",
            "claimed_twice",
            "path",
            "credential",
            "home_file",
            "settings",
            "agent_file",
            "runtime_file",
        ];
        let texts: BTreeSet<_> = reasons.map(rule).into();
        assert_eq!(texts.len(), reasons.len());
        let named = |why: &Refusal| part(why).text;
        for why in [
            Refusal::Component("notes".into(), "state"),
            Refusal::Path("notes".into()),
            Refusal::Link("notes".into(), "Advice."),
            Refusal::Leak("notes".into()),
        ] {
            assert!(named(&why).starts_with("notes"), "{why:?}");
        }
        let program = |needs| points(&Stop::Program(needs), &[])[0].text.clone();
        let version = program("needs OpenCode 2.6.7 for Linux x86-64");
        assert!(version.ends_with("plan needs OpenCode 2.6.7 for Linux x86-64."));
        assert!(program("check the installed worker and Python").starts_with("Cannot read this"));
        let blocked = Stop::Blocked((0..15).map(|n| format!("part-{n}")).collect());
        let text = &points(&blocked, &[])[0].text;
        assert!(text.contains("part-11 and 3 more. Compare"), "{text}");
        let same = |profiles: &[Profile]| points(&Stop::Same("current"), profiles)[0].text.clone();
        assert!(
            same(&[Profile::Ordinary, Profile::Current])
                .ends_with("Nothing is left to compare with this setup.")
        );
    }

    #[test]
    fn a_stop_that_a_repeat_can_solve_is_not_a_fault_of_the_files() {
        let answer = |stop: Stop| {
            let (code, reason, _) = failed(&stop, false);
            (code, reason)
        };
        for stop in [
            Stop::Lost("task".into()),
            Stop::Suite(suite::Stop::Lost(vec![])),
            Stop::Suite(suite::Stop::Room(None)),
        ] {
            assert_eq!(answer(stop), (3, "incomplete"));
        }
        for stop in [Stop::Unattended, Stop::Declined, Stop::Unchecked] {
            assert_eq!(answer(stop), (2, "approval_required"));
        }
        for stop in [
            Stop::Faults(Faults::default()),
            Stop::Changed,
            Stop::Nothing(vec![]),
            Stop::Suite(suite::Stop::Stale),
        ] {
            assert_eq!(answer(stop), (2, "config"));
        }
        for (error, expected) in [
            (Error::Busy, (2, "busy")),
            (Error::Unknown, (2, "invalid_artifact")),
            (Error::Damaged, (4, "internal")),
            (Error::Storage, (4, "internal")),
        ] {
            assert_eq!(answer(error.into()), expected);
        }
        let missing = suite::Stop::Tool(Some("/tools/bin/cargo".into()));
        assert_eq!(answer(missing.into()), (2, "missing_dependency"));
        let (file, why) = ("rate-1.0.0.crate".into(), "is cut off");
        let refused = packages::Problem::Refused(crate::prepare::Unusable { file, why });
        let refused = suite::Stop::Archives(refused).into();
        let named = list(&refused, &[]);
        assert_eq!(named.as_deref(), Some("rate-1.0.0.crate   is cut off"));
        assert_eq!(answer(refused), (2, "unsupported"));
        let missing = suite::Stop::Tool(Some("/tools/bin/cargo".into()));
        let list = list(&missing.into(), &[]);
        assert_eq!(list.as_deref(), Some("Changed: bin/cargo"));
        assert_eq!(answer(suite::Stop::Ungradable.into()), (2, "unsupported"));
    }
}
