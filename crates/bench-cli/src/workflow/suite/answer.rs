//! What `bench suite validate` and `bench suite freeze` say. Only the names of
//! tasks are private. Everything else here can go to a log.
use super::{
    Stop,
    check::{Rejected, Shown, Tight},
};
use modernflowbench_core::suite::authored::Regression;

/// Exit code, reason and what to do. `None` if `bench suite build` can stop
/// in the same way.
#[must_use]
pub fn failed(stop: &Stop) -> Option<(u8, &'static str, &'static str)> {
    const CONFIG: &str = "config";
    const INCOMPLETE: &str = "incomplete";
    Some(match stop {
        Stop::Faults(_) => (
            2,
            CONFIG,
            "The saved cases no longer pass the checks of bench suite build. Run it again with their file to see why.",
        ),
        Stop::Together => (
            2,
            CONFIG,
            "The code in rust_source repeats the marker of a case that was left out. Select that case as well.",
        ),
        Stop::Unsupported(text) => (2, "unsupported", text),
        Stop::Unattended => (
            2,
            "approval_required",
            "Nobody can answer here. Run the same command once in a terminal without --ci and --format json, then repeat it.",
        ),
        Stop::Declined => (
            2,
            "approval_required",
            "Nothing ran and nothing was stored.",
        ),
        Stop::Changed => (
            2,
            CONFIG,
            "The saved cases or a setting changed while the question was open. Nothing ran. Run the command again.",
        ),
        Stop::Busy => (
            2,
            "busy",
            "Another command is building or using private state. Try again when it finishes.",
        ),
        Stop::Work => (
            4,
            "internal",
            "Cannot use the folder named work in private state. It holds build copies only. Check the free space, or delete it and try again.",
        ),
        Stop::Unmeasured => (
            2,
            "unsupported",
            "Cannot measure free memory or disk space. This needs cgroup v2, a systemd user session and private state on a local disk.",
        ),
        Stop::Room => (
            3,
            INCOMPLETE,
            "Not enough free memory, processes or disk space for a build right now. Nothing ran. Close something or try again later.",
        ),
        Stop::Tool(_) => (
            2,
            "missing_dependency",
            "An installed tool is missing or no longer the one that bench prepare used. Restore it, or start again with bench prepare. Nothing was saved.",
        ),
        Stop::Unhealthy => (
            3,
            INCOMPLETE,
            "The unchanged project did not build twice within the limits of the cases. Nothing was saved. Try again when the computer is less busy. If that does not help, raise memory_mib or timeout_seconds in the cases file and run bench suite build again.",
        ),
        Stop::Lost(_) => (
            3,
            INCOMPLETE,
            "Not every case has a usable result. Nothing was saved, because a limit that stops a build or an answer must not decide which cases a suite has. Try again when the computer is less busy. If the same case has no result again, change its edits, raise question_timeout_seconds, timeout_seconds or memory_mib in the cases file and run bench suite build again, or leave the case out. A project that hangs or runs out of memory on a check before anyone changed it cannot be a case for that check.",
        ),
        Stop::NoneEligible(_) => (
            2,
            CONFIG,
            "No case can be used. Nothing was saved. Correct the cases file and run bench suite build again.",
        ),
        Stop::Large => (
            2,
            CONFIG,
            "The project, the cases and all answers take more space than a suite can hold. Nothing was saved. Let the checks ask for shorter answers and run bench suite build again.",
        ),
        Stop::Part(_) => (
            2,
            CONFIG,
            "A suite takes all eligible cases of one validation. To leave one out, run bench suite validate without it.",
        ),
        Stop::Stale => (
            2,
            CONFIG,
            "The cases, the tools or the grading code of ModernFlowBench are not the ones of the validation. Run bench suite validate again.",
        ),
        Stop::Stage(_)
        | Stop::Source(_)
        | Stop::Unreadable
        | Stop::Inside
        | Stop::Ungradable
        | Stop::Packages(..)
        | Stop::Environment(_) => return None,
    })
}

/// What the author can do about a case that stays out.
fn advice(reason: &str) -> &'static str {
    match reason {
        "unstable" => {
            "The same edit gave different answers. Keep times, random values and the order of threads out of what the checks read."
        }
        "base_regression" => {
            "A regression check already fails without any edit. It has to describe what the project does today."
        }
        "already_met" => {
            "A requirement already holds without any edit, so doing nothing would earn it."
        }
        "reference_rejected" => {
            "The reference edit does not build or fails a check. Correct the edit or what the check expects."
        }
        "alternative_rejected" => {
            "The alternative edit does not build or fails a check. The checks may refuse other correct solutions too."
        }
        "partial_accepted" => {
            "The partial edit passes everything mandatory. Add a check for what it leaves out."
        }
        "partial_unchanged" => {
            "The partial edit does not build or changes no answer. It has to do a part of the task."
        }
        "regression_missed" => {
            "The regression edit has to meet every requirement and fail nothing but regression checks."
        }
        _ => {
            "A limit on time, memory or processes stopped a build or an answer, or the verifier failed. That says nothing about the edits. With project_tests, no example edit can add a Cargo package below tests/."
        }
    }
}

/// The name of a task can tell what an agent has to do.
fn row(head: &str, task: &str, private: bool) -> String {
    let task = if private { task } else { "" };
    format!("{head}   {task}").trim_end().into()
}

#[must_use]
pub fn rejected(rows: &[Rejected], private: bool) -> String {
    let line = |row: &Rejected| {
        let head = format!("Rejected    {}   {}", row.candidate_id, row.reason);
        let head = self::row(&head, &row.task, private);
        format!("{head}\n            {}", advice(row.reason))
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// Correct examples that came close to a time limit, and what to do about it.
fn tight(rows: &[Tight], private: bool) -> Vec<String> {
    let setting = |row: &Tight| match row.kind {
        "question" => "question_timeout_seconds",
        _ => "timeout_seconds",
    };
    let line = |row: &Tight| {
        let took = row.took_ms.div_ceil(100);
        let head = format!("Slow        {}", row.candidate_id);
        let head = self::row(&head, &row.task, private);
        format!(
            "{head}\n            A correct edit took {}.{} s for the {}. The limit is {} s.",
            took / 10,
            took % 10,
            row.kind,
            row.limit_seconds
        )
    };
    let mut lines: Vec<_> = rows.iter().map(line).collect();
    let better = ["timeout_seconds", "question_timeout_seconds"].map(|name| {
        let rows = rows.iter().filter(|row| setting(row) == name);
        let higher = rows.filter(|row| row.better_seconds > row.limit_seconds);
        let most = higher.map(|row| row.better_seconds).max();
        most.map(|seconds| format!("{name} to {seconds}"))
    });
    let better: Vec<_> = better.into_iter().flatten().collect();
    if !lines.is_empty() {
        lines.push("            That is more than a third. With other programs on the computer, a correct solution can miss such a limit.".into());
        lines.push(match better.is_empty() {
            true => "            No limit can be higher. Make the builds or the questions faster.".into(),
            false => format!(
                "            Set {} in the cases file and run bench suite build again. If the computer was busy just now, run this command again first.",
                better.join(" and ")
            ),
        });
    }
    lines
}

/// Every case with what its result does not show.
#[must_use]
pub fn result(shown: &Shown, private: bool) -> String {
    let (kept, left) = (shown.eligible.len(), shown.rejected.len());
    let mut lines = vec![format!("Cases       {kept} of {} can be used", kept + left)];
    for case in &shown.eligible {
        let head = format!("Eligible    {}", case.validation_id);
        lines.push(row(&head, &case.task, private));
        let limit = match case.regression {
            Regression::External => continue,
            Regression::CoResident => {
                "Only the project's own tests look for broken old behavior. They run together with the edited code, which can influence them."
            }
            Regression::None => "No regression checks. Nothing would notice broken old behavior.",
        };
        lines.push(format!("            {limit}"));
    }
    if left > 0 {
        lines.push(rejected(&shown.rejected, private));
    }
    lines.extend(tight(&shown.tight, private));
    lines.push(
        "Not shown   That the checks notice every mistake. They only had to tell the example edits apart."
            .into(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::suite::check::Eligible;

    fn left(reason: &'static str) -> Rejected {
        Rejected {
            candidate_id: "candidate2_0".into(),
            task: "price_cap".into(),
            reason,
        }
    }

    #[test]
    fn a_result_says_what_it_does_not_show_and_names_tasks_only_to_their_author() {
        let case = |regression| Eligible {
            candidate_id: "candidate1_0".into(),
            validation_id: "validation1_0".into(),
            task: "free_tenth".into(),
            regression,
        };
        let shown = |regression| Shown {
            environment_id: "environment_0".into(),
            eligible: vec![case(regression)],
            rejected: vec![left("regression_missed")],
            tight: vec![],
        };
        let text = result(&shown(Regression::External), true);
        for part in [
            "Cases       1 of 2 can be used\nEligible    validation1_0   free_tenth\nRejected    candidate2_0   regression_missed   price_cap\n            The regression edit",
            "\nNot shown   That the checks notice every mistake.",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        let own = result(&shown(Regression::CoResident), true);
        let expected =
            "Only the project's own tests look for broken old behavior. They run together";
        assert!(own.contains(expected), "{own}");
        let none = result(&shown(Regression::None), true);
        assert!(
            none.contains("No regression checks. Nothing would notice"),
            "{none}"
        );
        let log = result(&shown(Regression::External), false);
        assert!(
            !log.contains("free_tenth") && !log.contains("price_cap"),
            "{log}"
        );
        assert!(
            log.contains(
                "\nEligible    validation1_0\nRejected    candidate2_0   regression_missed\n"
            ),
            "{log}"
        );
    }

    #[test]
    fn a_tight_limit_comes_with_a_better_one() {
        let row = |kind, took_ms, limit_seconds, better_seconds| Tight {
            candidate_id: "candidate1_0".into(),
            task: "free_tenth".into(),
            kind,
            took_ms,
            limit_seconds,
            better_seconds,
        };
        assert!(tight(&[], true).is_empty());
        let rows = [
            row("build", 4001, 10, 13),
            row("tests", 5000, 10, 15),
            row("question", 700, 2, 3),
        ];
        let text = tight(&rows, true).join("\n");
        for part in [
            "Slow        candidate1_0   free_tenth\n            A correct edit took 4.1 s for the build. The limit is 10 s.\n",
            "A correct edit took 5.0 s for the tests. The limit is 10 s.\n",
            "A correct edit took 0.7 s for the question. The limit is 2 s.\n",
            "Set timeout_seconds to 15 and question_timeout_seconds to 3 in the cases file",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert!(!tight(&rows, false).concat().contains("free_tenth"));
        let text = tight(&rows[2..], true).join("\n");
        assert!(
            text.contains("Set question_timeout_seconds to 3 in"),
            "{text}"
        );
        // There is nothing to raise.
        let text = tight(&[row("build", 1_300_000, 3600, 3600)], true).join("\n");
        assert!(text.contains("No limit can be higher."), "{text}");
        assert!(!text.contains("Set "), "{text}");
    }

    #[test]
    fn a_reason_has_its_own_advice_and_a_lost_answer_is_no_verdict() {
        let reasons = [
            "unstable",
            "base_regression",
            "already_met",
            "reference_rejected",
            "alternative_rejected",
            "partial_accepted",
            "partial_unchanged",
            "regression_missed",
            "unverified",
        ];
        let different: std::collections::BTreeSet<_> = reasons.map(advice).into();
        assert_eq!(different.len(), reasons.len());

        let answer = |stop: Stop| failed(&stop).map(|(code, reason, _)| (code, reason));
        // Whoever repeats the command later can get a result.
        for stop in [Stop::Room, Stop::Unhealthy, Stop::Lost(vec![])] {
            assert_eq!(answer(stop), Some((3, "incomplete")));
        }
        for stop in [Stop::Unattended, Stop::Declined] {
            assert_eq!(answer(stop), Some((2, "approval_required")));
        }
        for stop in [
            Stop::NoneEligible(vec![]),
            Stop::Part(Default::default()),
            Stop::Stale,
            Stop::Changed,
            Stop::Together,
            Stop::Large,
        ] {
            assert_eq!(answer(stop), Some((2, "config")));
        }
        assert_eq!(answer(Stop::Tool(None)), Some((2, "missing_dependency")));
        assert_eq!(answer(Stop::Busy), Some((2, "busy")));
        assert_eq!(answer(Stop::Work), Some((4, "internal")));
        assert_eq!(answer(Stop::Inside), None);
    }
}
