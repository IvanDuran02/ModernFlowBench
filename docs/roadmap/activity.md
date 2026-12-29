# Where the time goes

[Roadmap](README.md) · Proposed for M3 · [Frozen time rules](../../plan/m0/01-data.md#outcomes-and-units)

How much of a run does an agent spend on tests and builds, and how much on the change itself? Does more checking lead to more correct changes, and when does it stop paying off?

M2 could not answer this. It recorded one duration per attempt and the order of the model calls, without their times. [M3.0](../trials.md#time-and-pauses) adds the pause total. The commands in between leave no trace. Nobody can add this to a finished run, so recording has to start with the first real comparison.

## Plan

| Milestone | What it adds |
| --- | --- |
| M3 | Record the activity of every attempt and show it next to the grade. No conclusions yet. |
| M4 | With permission, read how long CI waited and ran for past changes of a project. |
| M5 | Change only how much an agent checks its work, and compare correctness. |
| M6 | Decide what evidence a claim about checking needs. |
| M8 | Offer to share rounded totals, with a consent of their own. Never share commands or timelines. |

Activity never changes a grade. Strict success and the `paired-1` reducer stay as they are.

New plans [reserve build folders](../suite.md#reserve-build-folders) so ordinary output in them cannot lower a grade ([#17](https://github.com/IvanDuran02/ModernFlowBench/issues/17)). The [trial record](../trials.md#what-counts-as-the-edit) gives the omitted file and byte counts. Neither count tells us how much time a worker spent checking the change.

Use the private `trial-2` value `paused_ms` for the Paused group. The watch will also need to supply intervals so that pauses take precedence over concurrent activity. An older trial has no pause measurement.

## What to record

Every millisecond of an attempt belongs to exactly one group.

| Group | What counts |
| --- | --- |
| Paused | The computer slept, or the coordinator could not watch for a second or more |
| Checks | Tests, builds, type checks and linters |
| Mixed | One command that combines a check with other work, such as an edit, a test run and a commit |
| Other tools | Reading, searching, editing and all other commands |
| Provider limit | Waiting because the provider allows no call at the moment, for example during a rate limit |
| Model | Waiting for the model while no command runs |
| Idle | Nothing known was running |
| Unknown | The evidence is missing |

If several things run at once, the time goes to the group that comes first in this table. Together the groups add up to the `duration_ms` of the attempt. Shares leave out paused time and provider limits, so a sleeping laptop or a rate limit never looks like work.

The closest thing to actual work is the time for other tools and the model. It includes thinking about a failed test, because nothing tells that apart from thinking about the change.

These measures follow from the same record.

| Measure | What it tells |
| --- | --- |
| Share of time spent on checks | The main answer |
| Check runs that passed, failed or never finished | Whether the checks found anything |
| Checks repeated although no file had changed | Time that rarely finds anything new |
| Time until the first check | How early problems could be found |
| State of the final version, which is passed, failed, changed since its last check or never checked | Whether the agent could know that its change works |
| That state next to the independent grade | False confidence, or tests that miss the problem |
| CPU time and peak memory | Computing or waiting |

### Example

One attempt of 340 seconds, with invented numbers.

| From | To | What happens | Group |
| ---: | ---: | --- | --- |
| 0 s | 40 s | The model reads the task and asks for three files | Model |
| 40 s | 45 s | The files are read | Other tools |
| 45 s | 90 s | The model writes a change and asks for the tests | Model |
| 90 s | 95 s | The change is saved | Other tools |
| 95 s | 155 s | The tests fail | Checks |
| 155 s | 185 s | The model corrects the change and asks for the tests | Model |
| 185 s | 190 s | The correction is saved | Other tools |
| 190 s | 250 s | The tests pass | Checks |
| 250 s | 260 s | The model asks for the tests again | Model |
| 260 s | 320 s | The same tests pass again, with nothing changed | Checks |
| 320 s | 340 s | The model answers | Model |

Checks took 180 seconds, the model 145 and other tools 15. That is 53% of the time for checks. One of the three check runs repeated an earlier one with nothing changed, which cost 60 seconds. The final version passed its last check. Only the independent grade can say whether it is correct.

## Where the evidence comes from

1. **The coordinator sees most of it.** It relays every model call. A reply names the commands that the model wants to run, and the next request carries their results. The time in between was spent on this computer. The coordinator also notices pauses, and it can read CPU time and peak memory from the control group of the worker. Call these values `observed`.
2. **The harness fills in details.** Its events can say when each command started, when it ended and with which status. This matters if one reply asks for several commands, or if a command goes on in the background. A worker can claim anything, so call these values `reported`. They have to fit between the observed start and end of the attempt.
3. **Rules sort the commands.** They are data with a version. The plan locks them, and they are the same for every arm. The report shows how much time no rule recognized.

Missing evidence is never zero. It is an empty value with a reason, as in all other records.

## From time to correctness

Hard tasks need more checks, and they also fail more often. Compared across tasks, testing would seem to make an agent worse. So compare arms on the same task only, and average the tasks with their frozen weights.

**In M3 the numbers describe.** They can suggest why an arm did better, for example because its instructions ask for tests. They cannot prove it.

**In M5 an experiment can show a cause.** Change nothing but the instruction about checks.

| Variant | Instruction |
| --- | --- |
| None | Nothing about checks |
| Once | Run the related checks before the answer |
| Often | Run the related checks after every change |
| Everything | Run all checks after every change |

Model, harness, tasks and limits stay the same. Study an equal time limit and an equal spending limit separately, because more checking uses up both. The activity record shows whether the agent followed its instruction. The result is how many more changes are correct per extra minute of checking, and where that stops growing.

**In M6 the rules for claims follow.** They need a sample size, a smallest effect that matters and tasks that nobody has used before.

## CI

A worker has no network, so it never waits for a remote CI. Keep these three apart and never add them up.

| Kind | Where to measure it |
| --- | --- |
| Checks that the agent runs itself | In the trial, as described above |
| Waiting for a remote CI | In the history of a project from M4 on. Split it into queue and run time, and count the rounds per change. |
| Independent grading | By the benchmark. It is never part of the time of an agent. |

A later experiment could give the worker a local stand-in for CI. The worker hands in its change, waits and gets the result. That waiting time would be a group of its own.

## Format and privacy

- Use a separate private document per attempt, such as `activity-1`, that names the attempt by its digest. Existing records, reports and reducers do not change. The [rules for new formats](README.md#compatibility-and-change-control) apply.
- Use whole milliseconds, bytes and counts.
- Store the group and the recognized program, such as `cargo test`, without its arguments. They can contain paths and secrets. Full commands belong to raw traces, which are off by default and expire after 7 days.
- Keep it local. The [publication design](../../plan/publication.md#local-report-vs-public-payload) lists timestamps and tool traces as private.

## Done when

1. A scripted worker with a known timeline gives the totals that were written down by hand. This includes overlapping commands, a pause during a check, a check cut off by the deadline, no events at all and a lost coordinator.
2. A second implementation outside Rust derives the same numbers.
3. The groups add up to the recorded duration of every attempt.
4. Invented or missing reports change no observed value and no grade.
5. Recording takes less than 1% of the time of an attempt. This limit is a proposal. Measure it with and without recording, in every arm.
6. Older plans, runs and reports open as before.
