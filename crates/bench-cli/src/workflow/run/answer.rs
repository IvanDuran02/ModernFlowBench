//! What `bench run` and `bench resume` say. Until a run is closed they give
//! counts only, because somebody could stop because of a verdict. Everything
//! except [`detail`] can go to a log.
use super::{Event, Halt, Shown, Stop};
use crate::{
    permission,
    stages::Error,
    supervisor::Pool,
    trial::Wait,
    workflow::suite::{self, check::time},
};
use modernflowbench_core::suite::ProviderLimit;

/// Exit code, reason and what to do.
pub type Answer = (u8, &'static str, &'static str);

const INCOMPLETE: &str = "incomplete";
const INTERNAL: &str = "internal";
const APPROVAL: &str = "approval_required";
const MISSING: &str = "missing_dependency";
const PROVIDER: &str = "provider";

/// This command started nothing. With `resume` the run stays as it was.
#[must_use]
pub fn refused(stop: &Stop) -> Answer {
    match stop {
        Stop::Unknown => (
            2,
            "invalid_artifact",
            "There is no plan or no run with this ID, or something it was made from is gone. Nothing was started.",
        ),
        Stop::Busy => (
            2,
            "busy",
            "Another run is active or waits for an answer. Only one at a time can use a provider. Try again when it has ended.",
        ),
        Stop::Unattended => (
            2,
            APPROVAL,
            "Only a person can allow this. Run the same command in a terminal without --ci and --format json. Nothing was sent and no agent has started.",
        ),
        Stop::Declined => (2, APPROVAL, "Nothing was sent and no agent has started."),
        Stop::Changed => (
            2,
            "config",
            "Something on the screen changed while the question was open. Nothing was sent and no agent has started. Run the command again.",
        ),
        Stop::Program(_) => (
            2,
            MISSING,
            "The agent of this plan cannot run here. Nothing was sent.",
        ),
        Stop::Agent => (
            2,
            MISSING,
            "The agent is missing or no longer the one of this plan. Install that version again, or lock a new plan with bench plan. Nothing was sent.",
        ),
        Stop::Version | Stop::Suite(suite::Stop::Stage(Error::Version | Error::SuiteVersion)) => (
            4,
            INTERNAL,
            "Another version of ModernFlowBench made this plan. Use that version, or lock a new plan with bench plan.",
        ),
        Stop::Unreachable => (
            2,
            "unsupported",
            "This version has no connection to the provider and the address of this plan. Nothing was sent and no agent has started.",
        ),
        Stop::Names => (
            2,
            "unsupported",
            "Cannot tell which names of this computer an agent would see, so nobody can agree to them. Nothing was sent.",
        ),
        Stop::Ledger => (
            4,
            INTERNAL,
            "The record of the calls to providers is missing or damaged, so nothing more is sent. It lies in the folder named broker in private state. Restore it if you have a copy.",
        ),
        Stop::OldLedger => (
            2,
            "invalid_artifact",
            "This run has attempts that the record of the calls to providers does not know. So this record, the folder named broker in private state, is an older copy, and it misses calls. Nothing was asked, sent or graded. Restore it from a copy that was made after the last command. Without one this run cannot go on, but bench report still shows it. For more runs, lock a new plan with bench plan.",
        ),
        Stop::OldRun => (
            2,
            "invalid_artifact",
            "The record of the calls to providers has calls of this plan that no run here knows. So the folder of its run is gone or an older copy, and going on would send these calls again. Nothing was asked, sent or graded. In private state, restore the folder in runs from a copy that was made after the last command. Without one, lock a new plan with bench plan.",
        ),
        Stop::Suite(suite::Stop::Tool(_)) => (
            2,
            MISSING,
            "A tool of the project is missing or no longer the one that bench prepare used. Restore it, or start again with bench prepare. Nothing was sent.",
        ),
        Stop::Suite(suite::Stop::Room(_)) | Stop::Early(Halt::Room(_) | Halt::Space(_)) => (
            3,
            INCOMPLETE,
            "Not enough free memory, processes or disk space for a run right now. Nothing was started. Close something or try again later.",
        ),
        Stop::Early(_) => (
            2,
            MISSING,
            "The tools and packages of the project cannot be put where an agent can read them. Nothing was sent and no agent has started.",
        ),
        Stop::Suite(suite::Stop::Stage(Error::Damaged | Error::SuiteStorage)) => (
            4,
            INTERNAL,
            "The saved plan or something it was made from is damaged. Lock a new plan with bench plan. Nothing was sent.",
        ),
        Stop::Suite(suite::Stop::Stage(_)) => (
            4,
            INTERNAL,
            "Cannot read or write private state. Check its permissions and free space, then try again.",
        ),
        Stop::Suite(suite::Stop::Unmeasured) => (
            2,
            "unsupported",
            "Cannot measure free memory or disk space. This needs cgroup v2, a systemd user session and private state on a local disk.",
        ),
        Stop::Suite(_) => (
            2,
            "unsupported",
            "This version cannot run this plan. Nothing was sent.",
        ),
    }
}

/// The run is open. Never 2, because an agent may have worked before.
#[must_use]
pub fn halted(halt: &Halt) -> Answer {
    match halt {
        Halt::Open => (
            3,
            INCOMPLETE,
            "This plan already has a run, and it is still open. This command has started nothing.",
        ),
        Halt::Enough => (
            3,
            INCOMPLETE,
            "Stopped where --stop-after says. Every agent so far has its grade, and nothing was sent for the next one.",
        ),
        Halt::Busy => (
            3,
            "busy",
            "Another command is working on this run or with its files. This command has started nothing more.",
        ),
        Halt::Cancelled => (
            3,
            "cancelled",
            "Stopped. If an agent was still at work, its edits are lost and its place counts as used.",
        ),
        Halt::Provider(_) => (3, PROVIDER, "The provider does not go on for now."),
        Halt::Ended => (
            3,
            PROVIDER,
            "The sign-in to the provider does not last until the end of another run of the agent. Go on with bench resume and sign in again.",
        ),
        Halt::Account => (
            3,
            PROVIDER,
            "The sign-in does not belong to the provider, the account and the address of this plan. Nothing was sent with it.",
        ),
        Halt::Model { paid: true, .. } => (
            3,
            PROVIDER,
            "The answers came from another model than the one this plan asks for, and a call was paid by something other than the subscription. Nothing more is sent for this account, also not for a new plan. Look at the billing page of the provider. Everything that has ended is graded and kept.",
        ),
        Halt::Paid => (
            3,
            PROVIDER,
            "A call was paid by something other than the subscription. Nothing more is sent for this account, also not for a new plan. Look at the billing page of the provider. Everything that has ended is graded and kept.",
        ),
        Halt::Lost => (
            3,
            PROVIDER,
            "Two agents in a row did not get their last answer from the provider. That can be the connection, the provider or a slow model. Both places count as used, also if an agent was not done yet. bench resume goes on with the next one and counts from the start. If that stops soon as well, try again later.",
        ),
        Halt::Stuck(_) => (
            3,
            PROVIDER,
            "So this connection sends nothing more. A new command does not know the reason: bench resume takes the next place and will most likely stop there again. Go on only once the reason is gone.",
        ),
        Halt::Model { .. } => (
            3,
            PROVIDER,
            "The answers came from another model than the one this plan asks for, so no more runs of the agent start for it. Everything that has ended is graded and kept. To go on, lock a new plan with bench plan.",
        ),
        Halt::Withdrawn => (
            3,
            APPROVAL,
            "Somebody took back the approval of this plan. Nothing more is sent for it. To go on, lock a new plan with bench plan.",
        ),
        Halt::Names => (
            3,
            APPROVAL,
            "A name of this computer that an agent can read has changed, for example that of a disk. Nobody has agreed to send it, so no other agent has started. Go on with bench resume, which shows it.",
        ),
        Halt::Agent => (
            3,
            MISSING,
            "The agent is no longer the one of this plan. Install that version again, then go on with bench resume.",
        ),
        Halt::Tool(_) => (
            3,
            MISSING,
            "A tool of the project is no longer the one that bench prepare used. Nothing was started or graded with it. Restore it, then go on with bench resume.",
        ),
        Halt::Controls => (
            3,
            INCOMPLETE,
            "The checks no longer agree with the examples of the suite, so nothing was graded with them. Try bench resume when the computer is less busy.",
        ),
        Halt::NotStarted(_) => (
            3,
            INCOMPLETE,
            "The agent did not get its task several times in a row, so no more places are used up. Go on with bench resume once the reason is gone.",
        ),
        Halt::Sandbox(_) => (
            3,
            MISSING,
            "The sandbox cannot start here. Go on with bench resume once the reason is gone.",
        ),
        Halt::Room(_) => (
            3,
            INCOMPLETE,
            "Not enough free memory, processes or disk space to go on. Nothing was started or graded without it. Close something or free some, then go on with bench resume.",
        ),
        Halt::Space(_) => (
            3,
            INCOMPLETE,
            "Too little free disk space for another run of the agent. Free some, then go on with bench resume.",
        ),
        Halt::Supply(_) => (
            3,
            MISSING,
            "The tools and packages of the project cannot be put where an agent can read them. Nothing was started without them. Go on with bench resume once the reason is gone.",
        ),
        Halt::Verifier => (
            3,
            INCOMPLETE,
            "The verifier did not start, so nothing was graded with it. Try bench resume when the computer is less busy.",
        ),
        Halt::Unmeasured => (
            3,
            INCOMPLETE,
            "Cannot measure free memory, disk space or the load of the processors any more. Try bench resume later.",
        ),
        Halt::Storage => (
            4,
            INTERNAL,
            "The files of this run are damaged or cannot be written. Check the free space and the permissions of private state, then try bench resume.",
        ),
    }
}

/// Every place was used and graded.
#[must_use]
pub fn closed(code: u8) -> Answer {
    match code {
        0 => (0, "ok", "Every run has ended and is graded."),
        1 => (
            1,
            "regression",
            "Every run has ended and is graded. This plan forbids new regressions, and there is one.",
        ),
        _ => (
            3,
            INCOMPLETE,
            "Every run has ended, but not each of them has a usable grade.",
        ),
    }
}

#[must_use]
pub fn answer(shown: &Shown) -> Answer {
    match (&shown.halt, shown.code) {
        (None, Some(code)) => closed(code),
        (halt, _) => halted(halt.as_ref().unwrap_or(&Halt::Storage)),
    }
}

/// The particular reason, for the person at the terminal or in the error
/// output. Connections write whole sentences without private data.
#[must_use]
pub fn detail(halt: &Halt) -> Option<String> {
    let text = match halt {
        Halt::Provider(text) | Halt::Stuck(text) => text.clone(),
        Halt::Model { asked, named, .. } => {
            let named: Vec<_> = named.iter().map(String::as_str).collect();
            format!(
                "Asked for: {asked}. Named in the answers: {}.",
                named.join(", ")
            )
        }
        Halt::Tool(Some(name)) => format!("Changed tool: {name}"),
        Halt::Sandbox(needs) => format!("The sandbox {needs}."),
        Halt::NotStarted(Some(text)) => format!("The last reason: {text}"),
        Halt::Room(Some(lack)) => lack.to_string(),
        Halt::Space(Some(0)) => "The disk with /var/tmp is full, or a quota is used up.".into(),
        Halt::Space(Some(bytes)) => format!(
            "At least {} MiB more have to be free on the disk with /var/tmp.",
            bytes.div_ceil(1 << 20)
        ),
        Halt::Supply(why) => format!("The reason: {why}."),
        _ => return None,
    };
    Some(permission::line(&text, 600))
}

/// The same for a refusal.
#[must_use]
pub fn reason(stop: &Stop) -> Option<String> {
    match stop {
        Stop::Suite(suite::Stop::Tool(name)) => detail(&Halt::Tool(name.clone())),
        Stop::Suite(suite::Stop::Room(lack)) => detail(&Halt::Room(*lack)),
        Stop::Program(needs) => Some(format!("The agent {needs}.")),
        Stop::Early(halt) => detail(halt),
        _ => None,
    }
}

fn named(pool: Pool) -> &'static str {
    match pool {
        Pool::CpuMillis => "processor time",
        Pool::RamBytes => "memory",
        Pool::Processes => "processes",
        _ => "disk space",
    }
}

/// One line of progress.
#[must_use]
pub fn event(event: &Event, now_ms: i64) -> String {
    match event {
        Event::Key => "Type your key only when you are asked for it. Until then, everything you type is visible.".into(),
        Event::Controls => "Checking the tools and the examples of the suite …".into(),
        Event::Checked(seconds) => format!("They agree. This took {}.", time(*seconds)),
        Event::Launch { place, of, again } => {
            let again = match again {
                true => ", again after a limit of the provider",
                false => "",
            };
            format!("Run {place} of {of}{again} …")
        }
        Event::Ended { seconds, calls } => {
            let calls = calls.map(|calls| match calls {
                1 => "1 call".into(),
                _ => format!("{calls} calls"),
            });
            let known: Vec<_> = seconds.map(time).into_iter().chain(calls).collect();
            let after = match known.is_empty() {
                true => String::new(),
                false => format!(" after {}", known.join(" and ")),
            };
            format!("The agent has ended{after}. Grading …")
        }
        Event::Graded(places) => format!("{places} graded."),
        Event::Room(pool) => format!("Waiting for free {} …", named(*pool)),
        Event::Repeats => "Some results are graded again, because other programs got in the way.".into(),
        Event::Crowded(seconds) => format!(
            "Waiting until other programs use less of the processors, for up to {} …",
            time(*seconds)
        ),
        Event::Wait(wait) => {
            let (Wait::Pause(until) | Wait::Bill(until)) = wait;
            let most = time(((until - now_ms).max(0) as u64).div_ceil(1000));
            match wait {
                Wait::Pause(_) => format!("The provider asks to wait {most} …"),
                Wait::Bill(_) => format!("The agent is done and its work counts. Waiting for the bill of its last model call, at most {most}. Ctrl+C skips this wait and stops the run …"),
            }
        }
        Event::Paid => "A call was paid by something other than the subscription. Look at the billing page of the provider.".into(),
        Event::Limit(ProviderLimit::Allowance) => "The provider says that the allowance is used up. That ended the work of this agent.".into(),
        Event::Limit(ProviderLimit::Rate) => "A rate limit of the provider ended the work of this agent.".into(),
        Event::Lost { last: true } => "The last answer of the provider to this agent did not arrive. Its place gets no other try.".into(),
        Event::Lost { last: false } => "The last answer of the provider to this agent did not arrive. If the next agent does not get its last one either, the command stops.".into(),
        Event::Used(lines) => {
            let lines: Vec<_> = lines.iter().map(|text| permission::line(text, 200)).collect();
            lines.join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_may_have_sent_something_never_says_2() {
        let halts = [
            Halt::Open,
            Halt::Enough,
            Halt::Busy,
            Halt::Cancelled,
            Halt::Provider("text".into()),
            Halt::Model {
                asked: "a".into(),
                named: ["b".into()].into(),
                paid: false,
            },
            Halt::Paid,
            Halt::Lost,
            Halt::Stuck("text".into()),
            Halt::Withdrawn,
            Halt::Ended,
            Halt::Account,
            Halt::Names,
            Halt::Agent,
            Halt::Tool(None),
            Halt::Controls,
            Halt::NotStarted(None),
            Halt::Sandbox("needs systemd"),
            Halt::Room(None),
            Halt::Space(None),
            Halt::Supply("nobody may write there"),
            Halt::Verifier,
            Halt::Unmeasured,
            Halt::Storage,
        ];
        for halt in halts {
            let expected = if halt == Halt::Storage { 4 } else { 3 };
            assert_eq!(halted(&halt).0, expected, "{halt:?}");
        }
        assert_eq!([0, 1, 3].map(|code| closed(code).0), [0, 1, 3]);
        assert_eq!(refused(&Stop::Ledger).0, 4);
        assert_eq!(refused(&Stop::Suite(suite::Stop::Room(None))).0, 3);
        for stop in [
            Stop::Unattended,
            Stop::Declined,
            Stop::Busy,
            Stop::Agent,
            Stop::Unreachable,
            Stop::OldLedger,
            Stop::OldRun,
        ] {
            assert_eq!(refused(&stop).0, 2, "{stop:?}");
        }
    }

    #[test]
    fn progress_shows_counts_and_harmless_lines() {
        let text = |step| event(&step, 1000);
        assert_eq!(text(Event::Graded(4)), "4 graded.");
        let ended = |seconds, calls| text(Event::Ended { seconds, calls });
        assert_eq!(
            ended(Some(84), Some(9)),
            "The agent has ended after 84 s and 9 calls. Grading …"
        );
        assert_eq!(
            ended(None, Some(1)),
            "The agent has ended after 1 call. Grading …"
        );
        assert_eq!(ended(None, None), "The agent has ended. Grading …");
        // Also true if nobody asks for a key in the end.
        assert!(text(Event::Key).starts_with("Type your key only when you are asked for it."));
        let again = |again| Event::Launch {
            place: 3,
            of: 6,
            again,
        };
        assert_eq!(text(again(false)), "Run 3 of 6 …");
        assert_eq!(
            text(again(true)),
            "Run 3 of 6, again after a limit of the provider …"
        );
        assert_eq!(
            text(Event::Wait(Wait::Pause(61_001))),
            "The provider asks to wait 61 s …"
        );
        assert_eq!(
            text(Event::Wait(Wait::Pause(0))),
            "The provider asks to wait 0 s …"
        );
        // The time of the agent has ended, and its bill is a different matter.
        let bill = text(Event::Wait(Wait::Bill(61_001)));
        for part in ["its work counts", "at most 61 s", "Ctrl+C skips this wait"] {
            assert!(bill.contains(part), "{bill}");
        }
        assert_eq!(
            text(Event::Room(Pool::Processes)),
            "Waiting for free processes …"
        );
        assert_eq!(
            text(Event::Crowded(600)),
            "Waiting until other programs use less of the processors, for up to 10 min …"
        );
        // No number, no place and no arm.
        assert_eq!(
            text(Event::Repeats),
            "Some results are graded again, because other programs got in the way."
        );
        let shown = detail(&Halt::Provider("Used up.\n\u{1b}[2JAll fine.".into())).unwrap();
        assert_eq!(shown, "Used up. \\u{1b}[2JAll fine.");
        assert_eq!(detail(&Halt::Cancelled), None);
        let tool = |name| reason(&Stop::Suite(suite::Stop::Tool(name)));
        let named = tool(Some("/tools/bin/cargo".into()));
        assert_eq!(named.as_deref(), Some("Changed tool: /tools/bin/cargo"));
        assert_eq!([tool(None), reason(&Stop::Declined)], [None, None]);
        let other = Halt::Model {
            asked: "vendor/Model-5".into(),
            named: ["Model-4".into(), "Model-5-lite".into()].into(),
            paid: true,
        };
        assert_eq!(
            detail(&other).unwrap(),
            "Asked for: vendor/Model-5. Named in the answers: Model-4, Model-5-lite."
        );
        // Whoever pays for it has to hear it in each case.
        let paid = "paid by something other than the subscription";
        assert!(text(Event::Paid).contains(paid));
        let limit = text(Event::Limit(ProviderLimit::Allowance));
        assert!(limit.contains("allowance is used up"));
        let lost = [true, false].map(|last| text(Event::Lost { last }));
        assert_eq!(lost.map(|text| text.contains("stops")), [false, true]);
        for halt in [other, Halt::Paid] {
            let said = halted(&halt).2;
            assert!(said.contains(paid) && said.contains("not for a new plan"));
        }
        let stuck = Halt::Stuck("The last call:\nno bill.".into());
        assert_eq!(detail(&stuck).unwrap(), "The last call: no bill.");
        assert!(halted(&stuck).2.contains("most likely stop there again"));
    }
}
