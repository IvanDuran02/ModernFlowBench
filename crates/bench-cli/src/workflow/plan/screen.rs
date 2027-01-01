//! What a person reads before locking a plan. It shows the provider's own name
//! of the model, because the plan only has a short one.
use super::{Inputs, Selection};
use crate::workflow::{
    packages::lent,
    prepare::shown,
    suite::check::{LISTED, exact, time},
};
use modernflowbench_core::suite::{Draft, MAX_BROKEN_REPLIES, PROVIDER_WAIT_SECONDS, Profile};
use serde_json::Value;

const INDENT: &str = "           ";

/// One entry per line below a common head, without pushing the rest away.
fn list(lines: &mut Vec<String>, head: &str, entries: &[String]) {
    for (n, entry) in entries.iter().take(LISTED).enumerate() {
        let head = if n == 0 { head } else { "" };
        lines.push(format!("{head:<11}{entry}"));
    }
    if entries.len() > LISTED {
        lines.push(format!("{INDENT}and {} more", entries.len() - LISTED));
    }
}

fn named(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

pub(super) fn profile(profile: Profile) -> &'static str {
    match profile {
        Profile::Bare => "bare",
        Profile::Ordinary => "ordinary",
        Profile::Current => "current",
    }
}

fn starts(arm: &str) -> &'static str {
    match arm {
        "bare" => "the source, without documentation, instructions, skills and memory",
        "ordinary" => "the source with its documentation",
        _ => "everything that the setup keeps",
    }
}

/// Why no arm can have a part of the setup, or what is special about it.
fn note(reason: &str) -> &'static str {
    match reason {
        "needed_to_build" => ", needed to build",
        "same_in_every_arm" => ", the same substitute",
        "needs_credential" => ", needs a key or a sign-in",
        "needs_host_access" => ", needs access to this computer",
        "not_determined" => ", nobody knows what it changes",
        _ => "",
    }
}

/// Each part of the setup with the arms that keep it.
fn setup(profiles: &[Value]) -> Vec<String> {
    let parts = profiles[0]["components"].as_object().into_iter().flatten();
    parts
        .map(|(name, first)| {
            let rows = profiles.iter().map(|arm| (arm, &arm["components"][name]));
            let kept = rows
                .filter(|(_, row)| matches!(named(&row["disposition"]), "retained" | "replaced"));
            let kept: Vec<_> = kept.map(|(arm, _)| named(&arm["arm_id"])).collect();
            let arms = match kept.len() {
                0 => "in no arm".into(),
                n if n == profiles.len() => "in every arm".into(),
                _ => format!("only in {}", kept.join(" and ")),
            };
            let kind = named(&first["kind"]);
            format!("{name} ({kind}) {arms}{}", note(named(&first["reason"])))
        })
        .collect()
}

/// What keeps a report from calling two arms the same except for the setup.
fn unknown(blockers: &Value) -> Vec<String> {
    let blockers = blockers.as_array().into_iter().flatten().map(named);
    blockers
        .filter_map(|name| match name {
            // The program is fixed by its content instead.
            "expected.harness_version" => None,
            "expected.model_release" => Some("the exact release of the model".into()),
            "expected.effort" => Some("the effort of the model".into()),
            part => Some(format!("the effect of {part}")),
        })
        .collect()
}

pub(super) fn left_out(reason: &str) -> &'static str {
    match reason {
        "managed_path" => "its edits belong to a part of the setup that an arm lacks",
        "build_break" => "the project does not build in this arm",
        "baseline_changed" => "the checks already answer differently in this arm",
        "reference_rejected" => "the reference edit does not pass in this arm",
        _ => "it cannot be compared",
    }
}

pub(super) fn screen(selection: &Selection, inputs: &Inputs, draft: &Draft) -> String {
    let review = draft.review();
    let (agent, limits) = (&inputs.agent, &inputs.agent.limits);
    let count = |value: &Value| value.as_u64().unwrap_or_default();
    let mut lines = vec![format!("Suite      suite_{}", &*selection.suite)];
    let tasks = review["tasks"].as_array().into_iter().flatten();
    let tasks: Vec<_> = tasks.map(|task| shown(named(&task["task_id"]))).collect();
    list(&mut lines, "Tasks", &tasks);
    let excluded = draft.excluded().iter().map(|row| {
        let arm = row.arm_id.as_ref().map(|arm| format!(" ({arm})"));
        let arm = arm.unwrap_or_default();
        format!("{}{arm}: {}", shown(&row.task_id), left_out(row.reason))
    });
    list(&mut lines, "Left out", &excluded.collect::<Vec<_>>());

    let profiles = review["profiles"].as_array().map_or(&[][..], Vec::as_slice);
    let arms: Vec<_> = profiles.iter().map(|arm| named(&arm["arm_id"])).collect();
    lines.push(format!(
        "Question   Is {} better than ordinary?",
        named(&review["primary"]["treatment"])
    ));
    let described = arms.iter().map(|arm| format!("{arm:<9} {}", starts(arm)));
    list(&mut lines, "Arms", &described.collect::<Vec<_>>());
    list(&mut lines, "Setup", &setup(profiles));
    let unknown = unknown(&review["policy"]["matched_blockers"]);
    list(&mut lines, "Not known", &unknown);

    lines.push(format!(
        "Agent      OpenCode at {}, fixed by checksum",
        shown(&agent.program)
    ));
    let effort = match &agent.effort {
        Some(effort) => format!("effort {}", &**effort),
        None => "effort not set, the provider decides".into(),
    };
    lines.push(format!(
        "Model      {}, {effort}, up to {} tokens per answer",
        shown(&agent.model),
        agent.output_tokens
    ));
    if let Some(tokens) = agent.context_tokens {
        lines.push(format!(
            "{INDENT}It can hold {tokens} tokens. Close to that OpenCode asks for a summary of"
        ));
        lines.push(format!(
            "{INDENT}the conversation and goes on with it. That counts as a call."
        ));
    }
    let route = &agent.subscription;
    lines.push(format!(
        "Provider   {}, account {}",
        shown(&route.provider),
        shown(&route.account)
    ));
    lines.push(format!("{INDENT}{}", shown(&route.destination)));
    lines.push(format!(
        "{INDENT}You declare this as a subscription. It can still cost extra, for example"
    ));
    lines.push(format!("{INDENT}when the included usage is used up."));

    let cells = count(&review["cells"]);
    let policy = &review["policy"];
    let (attempts, calls) = (count(&policy["max_attempts"]), count(&policy["max_calls"]));
    lines.push(format!(
        "Runs       {cells}, which is {} in {} arms, {} each",
        match tasks.len() {
            1 => "1 task".into(),
            many => format!("{many} tasks"),
        },
        arms.len(),
        times(selection.repetitions)
    ));
    if let Some(first) = draft.schedule().first() {
        let (task, arm) = (shown(&first.task_id), &first.arm_id);
        lines.push(format!("{INDENT}The first one is {task} in the arm {arm}."));
    }
    if attempts > cells {
        let more = attempts - cells;
        lines.push(format!(
            "{INDENT}and up to {more} more if a limit of the provider ends one"
        ));
    }
    lines.push(format!(
        "Each run   {}, {} calls, {} MiB memory, {} processes, {}% of a core",
        exact(selection.timeout_seconds),
        agent.calls_per_attempt,
        limits.memory_mib,
        limits.processes,
        limits.cpu_percent
    ));
    let longest = selection.timeout_seconds + PROVIDER_WAIT_SECONDS;
    lines.push(format!(
        "{INDENT}plus up to {} if it waits for the provider, so {} at most",
        exact(PROVIDER_WAIT_SECONDS),
        exact(longest)
    ));
    lines.push(format!(
        "{INDENT}{} MiB new files in the project, {} at home, {} in each temporary folder",
        limits.project_mib, limits.home_mib, limits.scratch_mib
    ));
    let prepared = inputs.suite.preparation();
    let packages = prepared.map_or_else(Vec::new, |parts| lent(&parts.packages));
    list(&mut lines, "Packages", &packages);
    lines.push(format!(
        "At most    {calls} calls to the model in {}, plus the checks of each result",
        time(attempts * longest)
    ));
    lines.push(format!(
        "{INDENT}and up to {} more if replies break off",
        attempts * MAX_BROKEN_REPLIES
    ));
    if arms.len() > 2 {
        let share = arms.len() as u64;
        lines.push(format!(
            "{INDENT}Each arm adds {} runs and up to {} calls. For fewer of them:",
            cells / share,
            calls / share
        ));
        lines.push(format!(
            "{INDENT}--profiles {}",
            smaller(&selection.profiles)
        ));
    }
    lines.push("Keeps      This plan in private state.".into());
    lines.push(
        "Now        Nothing was sent, and no agent has started. bench run asks again before that."
            .into(),
    );
    lines.join("\n")
}

fn times(count: u64) -> String {
    match count {
        1 => "once".into(),
        count => format!("{count} times"),
    }
}

/// The two arms that answer the first question.
fn smaller(profiles: &[Profile]) -> String {
    let other = profiles.iter().filter(|arm| **arm != Profile::Ordinary);
    let other = other.max().copied().unwrap_or(Profile::Current);
    format!("ordinary,{}", profile(other))
}
