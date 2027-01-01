//! What a person reads before an agent starts and anything is sent. The stored
//! permission belongs to this text, so another name of this computer asks
//! again.
use super::Job;
use crate::{
    permission::line,
    trial::grading::MOST,
    workflow::{
        packages::lent,
        prepare::shown,
        suite::check::{exact, time},
    },
};
use modernflowbench_core::suite::{MAX_BROKEN_REPLIES, MAX_RESENDS, Namespace};

fn often(count: u64) -> String {
    match count {
        1 => "once".into(),
        2 => "twice".into(),
        _ => format!("{count} times"),
    }
}

/// A plan of an earlier version gives nothing back, and its text stays the same.
fn waits(seconds: u64, longest: u64) -> Option<String> {
    let (more, longest_time) = (exact(longest - seconds), exact(longest));
    let text = format!("Each can take {more} more if it waits for the provider, so {longest_time}");
    (longest > seconds).then_some(text)
}

/// With `last`, a yes covers only the places up to this one.
pub(super) fn screen(id: &Namespace, job: &Job, notes: &[String], last: Option<usize>) -> String {
    let (agent, route) = (&job.agent, &job.agent.subscription);
    let places = job.plan.schedule().len() as u64;
    let count = last.map_or(places, |last| last as u64);
    let attempts = count * (1 + agent.max_retries);
    let (seconds, calls) = (job.plan.timeout_seconds(), agent.calls_per_attempt);
    let longest = job.plan.longest_seconds();
    let mut lines = Vec::new();
    let mut entry = |head: &str, text: &[&str]| {
        for (n, text) in text.iter().enumerate() {
            let head = if n == 0 { head } else { "" };
            lines.push(format!("{head:<11}{text}"));
        }
    };
    entry("Plan", &[&format!("plan_{}", &**id)]);
    let project = shown(&job.project.to_string_lossy());
    entry("Project", &[&format!("{project}, as the suite has it")]);
    let program = shown(&agent.program);
    let program = format!("OpenCode at {program}, fixed by checksum");
    entry("Agent", &[&program]);
    let packages = lent(&job.grading.parts.packages);
    let packages: Vec<_> = packages.iter().map(String::as_str).collect();
    entry("Packages", &packages);
    let effort = match &agent.effort {
        Some(effort) => format!("effort {}", &**effort),
        None => "effort not set, the provider decides".into(),
    };
    entry("Model", &[&format!("{}, {effort}", shown(&agent.model))]);
    entry("Provider", &[&shown(&route.provider)]);
    entry("Account", &[&shown(&route.account)]);
    entry("Address", &[&shown(&route.destination)]);
    entry(
        "Sends",
        &[
            "The text of each task, and whatever the agent reads or a command shows it.",
            "This can be any part of the project that its arm has. The provider",
            "handles it under its own rules.",
        ],
    );
    // Each of them counts, so none is left out.
    let seen = &job.visible;
    let disks = seen.disks.iter().map(|name| ("disk or folder", name));
    let names = disks
        .chain(seen.labels.iter().map(|name| ("disk label", name)))
        .chain([("kernel", &seen.kernel)])
        .chain(seen.domain.iter().map(|name| ("NIS domain", name)));
    let names: Vec<_> = names
        .map(|(kind, name)| format!("  {kind:<15} {name}"))
        .collect();
    let mut text = vec!["Names of this computer. An agent can read and send them:"];
    text.extend(names.iter().map(String::as_str));
    text.push("It can also read the UUIDs of these file systems. They have no name in them,");
    text.push("but they identify this computer across runs.");
    entry("Also seen", &text);
    let which = match (last, count) {
        (None, _) => format!("{places}, each"),
        (_, 1) => format!("only the first of {places},"),
        _ => format!("only the first {count} of {places}, each"),
    };
    let runs = exact(seconds);
    let runs = format!("{which} for up to {runs} and {calls} calls to the model");
    let more = attempts - count;
    let more = format!("and up to {more} more if a limit of the provider ends one");
    let mut runs = vec![runs.as_str()];
    if attempts > count {
        runs.push(&more);
    }
    let waits = waits(seconds, longest);
    runs.extend(waits.as_deref());
    runs.extend(last.map(|_| "Then this command stops. Your yes covers no other run."));
    entry("Runs", &runs);
    let row = format!(
        "If a reply breaks off, the same request is sent again, at most {} in",
        often(MAX_RESENDS)
    );
    // The last one of the broken replies ends the run of the agent.
    let all = format!(
        "a row and {} in each run. Both the broken call and the new one can",
        often(MAX_BROKEN_REPLIES - 1)
    );
    entry("Repeats", &[&row, &all, "use up allowance or cost extra."]);
    let then = match count {
        1 => "no other try.",
        _ => "no other try and the next agent starts, but two in a row stop the command.",
    };
    entry(
        "Lost",
        &[
            "If the last answer of the provider to an agent never arrives, its place gets",
            then,
        ],
    );
    let end = last.map_or("", |_| " of the plan");
    let most = format!(
        "after the last run{end}. No result is graded more than {MOST} times, for any arm."
    );
    entry(
        "Grades",
        &[
            "If other programs on this computer get in the way, a result is graded again",
            &most,
        ],
    );
    let all = attempts * (calls + MAX_BROKEN_REPLIES);
    let most = time(attempts * longest);
    let most = format!("{all} calls in {most}, plus the checks");
    let waits = "Waits that the provider asks for before a run come on top.";
    entry("At most", &[&most, waits]);
    entry(
        "Costs",
        &[
            "You declare this as a subscription. It can still cost extra, for example",
            "when the included usage is used up. This program cannot prevent that.",
        ],
    );
    let notes: Vec<_> = notes.iter().map(|note| line(note, 300)).collect();
    let notes: Vec<_> = notes.iter().map(String::as_str).collect();
    entry("Connection", &notes);
    entry(
        "Sandbox",
        &[
            "The agent has no network of its own and no access to your home folder.",
            "Its edits are built and tested without network as well.",
        ],
    );
    entry(
        "Meanwhile",
        &[
            "Do not update the system or its tools before the run is closed.",
            "Keep this computer awake, for example with systemd-inhibit, because a sleep",
            "can cost an agent its run.",
            "Ctrl+C stops it. What an agent at work did is then lost, but its run counts.",
        ],
    );
    entry(
        "Keeps",
        &["Edits, answers and grades in private state, and this permission."],
    );
    lines.join("\n")
}
