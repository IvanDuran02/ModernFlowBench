# Where the time goes

[Roadmap](README.md) · [Private format](#private-activity-1) · [Frozen time rules](../../plan/m0/01-data.md#outcomes-and-units)

How much of a run does an agent spend on tests and builds, and how much on the change itself? Does more checking lead to more correct changes, and when does it stop paying off?

M2 recorded one duration per attempt and the order of the model calls, without their times. [M3.0](../trials.md#time-and-pauses) adds the pause total. Newly locked plans also record the waits and any commands the harness reports. Nobody can reconstruct that evidence for an older run.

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

The watch supplies pause intervals that add up to the private `trial-2` value `paused_ms`. Pauses take precedence over concurrent work. An older trial has no pause measurement.

## What to record

Every millisecond of an attempt belongs to exactly one group.

| Group | What counts |
| --- | --- |
| Paused | The computer slept, or the coordinator could not watch for a second or more |
| Checks | Tests, builds, type checks and linters |
| Mixed | One command that combines a check with other work, such as an edit, a test run and a commit |
| Other tools | Reading, searching, editing and other recognized commands |
| Provider limit | Waiting because the provider allows no call at the moment, for example during a rate limit, or because there is no connection to it. Also a call whose [reply broke off](../trials.md#a-reply-that-breaks-off), with the pause after it |
| Model | Waiting for the model while no recognized command runs |
| Idle | A complete report shows no activity |
| Unknown | The evidence is missing or no rule recognized the command |

If several things run at once, the time goes to the group that comes first in this table. Together the groups add up to the `duration_ms` of the attempt. Shares leave out paused time and provider limits, so a sleeping laptop or a rate limit never looks like work.

The closest thing to actual work is the time for other tools and the model. It includes thinking about a failed test, because nothing tells that apart from thinking about the change.

These measures follow from the same record.

| Measure | What it tells |
| --- | --- |
| Share of time spent on checks | The main answer |
| Check runs that passed, failed, never finished or have an unknown outcome | Whether the checks found anything |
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

1. **The coordinator sees the waits.** It relays every model call. The time between a reply and the next request was spent on this computer. That gap alone cannot prove a command ran or ended. The coordinator also notices pauses and can sample files. Call these values `observed`. Final worker CPU and peak memory remain [unavailable](#worker-counters).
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

## Private activity-1

The [recorder](../../crates/bench-cli/src/trial/recording.rs) writes one private document per attempt under a newly locked plan. The coordinator commits the activity object and its association with the attempt in the same transaction as the [trial](../trials.md#time-and-pauses). Use `Runner::activity` or `Grades::activity` with a receipt to read it. Neither trial replay nor grading reads the activity. An older plan has no rules digest and no activity. Both methods return `None` for it.

The [Rust library](../../crates/bench-core/src/suite/activity/mod.rs) verifies the document and computes the measures on demand. The private format stays open until the first comparison in M3.7. The [schema](../../crates/bench-core/src/suite/activity/schema.json) covers the stored document, its rules and the temporary harness input. Use compact UTF-8 JSON, sorted keys, unique fields and nonnegative whole numbers through 2^53 − 1. Each digest is lowercase SHA-256 of those bytes. All fields stay local. Even a timeline stripped of arguments can reveal private work. Keep it out of publication, the grading inputs and the reducer.

| Field | Meaning |
| --- | --- |
| `format`, `attempt_digest` | `activity-1` and the digest of the frozen attempt, from `Trial::attempt()`. Use that digest to look up the grade independently. |
| `activity_rules_digest` | Digest of the rules that the plan pins, [activity-rules-2](../../crates/bench-core/src/suite/activity/rules-2.json) for new plans. Reopening checks the stored document digest, expected attempt and pinned rules separately. Reject an unknown revision or a mismatch. |
| `observed`, `reported` | Each has a `value` and a `reason`. Exactly one is null. A lost coordinator gives both `coordinator_lost`. Before launch both are `not_applicable`. Neither has a duration to divide. |
| Observed `duration_ms` | Time from the start of the first write to worker shutdown. Intervals use millisecond offsets from that same start, including the start of each interval and excluding its end. |
| `pauses`, `provider_limit`, `model`, `between_calls` | Sleep or coordinator gaps, waits until a provider allows a call, waits for replies, and intervals from a reply to the next request. Ordered without overlap within each list. A pause can cross any of these intervals. Model and between-call time cannot overlap. |
| `cutoff_ms` | Coordinator stop outside a model request, or null without that evidence. No command can end later. |
| `file_states` | Ordered pairs of a unique offset and a file state reading. Supply a sample only when it applies at that boundary. Each observed list has at most 10,000 entries. |
| `cpu_ms`, `peak_memory_bytes` | Worker group CPU time across all processors and peak memory. Both use the same value and reason convention as a file state reading. `unavailable` or `limit` explains a missing measurement. |
| Reported `commands`, `final_state` | The validated commands with known spans in start order and the claimed file state number at shutdown. A null state here or on a command means the harness did not supply it. |
| Reported `missing_end_from_ms` | Only on a partial report. Offset of the earliest start whose end is unknown. |
| Command `start_ms`, `end_ms`, `status` | Offsets within the attempt and the claimed outcome `passed`, `failed` or `unfinished`. The reader assigns `unknown` when the command hides a check result. Distinct commands may overlap. |
| `programs`, `group` | Approved program labels in order, with a null for an unrecognized step, and the classification of the command. |
| `invocation` | Number from 1 in order of first appearance, assigned locally to each distinct combination of original steps and working directory. A line and an argument vector are distinct even if they have the same labels. Valid within this attempt only. |
| `start_state`, `end_state` | File state numbers at the two boundaries. These claims stay separate from the coordinator's readings. |

### What the coordinator can observe

- The [trial clock](../trials.md#time-and-pauses), watch, harness offsets and file sampler start together just before the first line goes to the worker. The journal records the launch earlier. Waiting for the pool after that record takes no time on this clock, even if the wait exceeds the worker's whole allowance. If the coordinator stops the sandbox before handoff, it knows the worker did no work. The timeline has zero duration and no intervals, and the report is missing with `not_reported`.
- The boot clock runs through sleep. The coordinator measures a model wait from the provider taking the call until it replies, outside the broker lock. Writing the records before and after it is outside that wait. Between calls runs from sending a reply to receiving the next valid request. A last reply without another request creates no gap. The synthetic broker currently refuses immediately when it has no allowance, so there are no provider waits. M3.4b can pass the two boot times around an actual wait to `Recorder::allowance_wait`.
- Each [pause](../trials.md#time-and-pauses) takes the increase in the rounded cumulative total. Place a short sleep at the end of the observation gap. The clocks cannot locate it more precisely. Clip to the measured duration and keep the intervals disjoint.
- Recovery before the trial transaction commits gives `coordinator_lost` after launch or `not_applicable` before launch. After commit the original evidence survives. If an observation list would exceed its bound, the timeline is missing with `limit`. Inconsistent measurements give `unavailable`. A failed counter or file sample leaves just that reading empty.

### Worker counters

The recorder leaves `cpu_ms` and `peak_memory_bytes` empty with `unavailable` in every arm. A reading taken while the worker is running can miss later work. Once the group is empty, systemd may already have removed it.

Both launches use `systemd-run --pipe --wait --quiet --collect`. Quiet mode suppresses the wait summary in [systemd 254](https://github.com/systemd/systemd/blob/v254/src/run/run.c#L1283-L1305) and [263](https://github.com/systemd/systemd/blob/v263/src/run/run.c#L2189-L2190). The [254 unit interface](https://github.com/systemd/systemd/blob/v254/src/core/dbus-unit.c#L1448-L1450) also lacks the memory peak. We checked 254 in source. In a [lab on 263](https://github.com/IvanDuran02/ModernFlowBench/issues/70), two coordinators ran concurrently in each launch mode. All 24 units had disappeared when queried after shutdown. An observer waiting for the empty group missed both counters 23 times out of 24. The recorder does not use that observer.

### Sampling files

The coordinator starts a read-only walk 50 ms into a model wait. It keeps a state only if the walk finishes at least 50 ms before the reply. This avoids replacing a harness reading at a check boundary with one from a different source. Shorter waits than 100 ms have no sample. A late or cancelled walk leaves a missing reading at the intended sampling point. A separate coordinator thread does the work. It never holds up a reply or the watch.

One more walk follows after the sandbox has stopped. Its offset is `duration_ms`, although it takes none of the measured time. It shows what the worker left behind. The coordinator waits for this one, for 500 ms at most.

The walk uses the same descriptors and mount restrictions as [final capture](../trials.md#what-counts-as-the-edit). It skips reserved generated folders and never changes permissions. Compare names, file contents, owner executable bits and exact link text. Never follow a link. Read every file again on each walk. Keep the tree digests in memory during this attempt and save only local state numbers. A [sandbox test](../../crates/bench-cli/src/trial/lab.rs) writes twice through the same shared memory mapping. The second write between samples must change the observed state even when the file timestamps stay the same.

Every arm uses the same budgets. Exceeding 500 ms, 20,000 files or 96 MiB gives `limit`. An entry outside the capture rules, such as a file over 16 MiB or more than 64 nested folders, gives `unavailable`. So does an inaccessible entry, a special file or a detected change in a file or folder's metadata during its read.

A walk takes time and cannot give an atomic snapshot. A write through a shared mapping can leave metadata unchanged and go unnoticed during a sample. A change and a restoration between samples can also escape detection. No sample establishes that a background command started or stopped.

If a worker holds a [Linux write lease](https://man7.org/linux/man-pages/man2/F_SETLEASE.2const.html), opening that file to read it can block the sampler and send the lease holder `SIGIO`, which [terminates the process by default](https://man7.org/linux/man-pages/man7/signal.7.html).

### How the library handles a report

For OpenCode the relay writes this report ([what it can and cannot know](../opencode.md#where-its-time-goes)). Any other harness can write [activity-report-1](../../crates/bench-core/src/suite/activity/harness.json) to `/tmp/mfb-activity-1.json` in the **worker's scratch folder**. The worker can write it too. That is why the contents are always `reported` and can never decide a grade. After stopping the group, the coordinator reads that file once, only if it is a regular file. No raw report, argument, working directory or absolute timestamp goes into the journal.

`Activity::from_harness` expects `format` equal to `activity-report-1`, `commands` and `final_state`. Use whole absolute milliseconds of Linux `CLOCK_BOOTTIME` for `start_ms` and `end_ms`. The coordinator subtracts the start of the trial clock and rejects a start or finish outside the trial. `Activity::record` accepts the same commands with relative times and no format field for in-memory calculations.

Both readers accept at most 1 MiB of JSON with up to 250,000 values, counting arrays and objects too. The [examples](../../crates/bench-core/src/suite/activity/examples.json) use invented inputs. A command arrives with `cwd` (absolute working directory) and `steps` (1 to 16 steps, each an argument vector or a shell line) in place of `invocation`, `programs` and `group`. There may be up to 4,096 commands. Only a command explicitly reported as `running` with a null end and end state can use the coordinator's cutoff. It then counts as unfinished. Never stretch a command to the next model call.

### How the reader recognizes a check

The coordinator reads the original steps in memory. The [rules](../../crates/bench-core/src/suite/activity/rules-2.json) bind the reader revision, the two ordered program lists and the pipeline filters in one digest. Each new [locked plan](../suite.md#reserve-build-folders) names this exact object in its private index, review and manifest. An older plan keeps [activity-rules-1](../../crates/bench-core/src/suite/activity/rules.json), so its attempts read as before. Every later change needs a new revision too.

The second revision adds three things.

- **Tools of a harness.** `["harness", "read"]` stands for its own file tool, also with `glob`, `grep`, `edit`, `write` and `patch`. Any other name stays unknown.
- **More commands**, such as `pwd`, `wc`, `git log` and `cargo fmt` for other tools, `cargo fmt --check` and `cargo nextest run` for checks, and `sort` and `wc` as filters. One unknown command before the first check or after the last one leaves these two measures empty.
- **Chains.** If `cargo clippy && cargo test` passes, both checks have passed. A failure still says nothing about either, and `||` or `;` after them hides the outcome.

Use exact leading words, taking the first match. In a rule such as `cargo fmt ... --check`, the last word may stand anywhere after the first ones. So `cargo fmt -p parcel -- --check` is a check, and `cargo fmt -p parcel` is not. These labels describe invocations. For example, `cargo test --help` matches `cargo test`, and a project script may run tests without matching any rule. Bare `make` depends on the project. Only the listed targets such as `make test` count as checks.

The [literal-shell reader](../../crates/bench-core/src/suite/activity/commands/shell.rs) never runs a command or reads a file. An argument vector keeps its literal arguments. In a line, the reader recognizes these forms.

- Plain words, single and double quotes, leading assignments, `&&`, `||`, `;` and pipes. The line may end in a semicolon and trailing newlines.
- Simple file redirections and `2>&1`, `1>&2` or `>&2`. The reader accepts `&>` and `&>>` only inside an explicit Bash invocation. Unquoted digits touching a redirect identify a file descriptor. For example, `pytest > 2>x` lacks a target for the first redirect and stays unknown.
- One level of `sh` or `bash` with `-c` or `-lc`, also under `/bin` or `/usr/bin`. A simple `timeout` prefix accepts a whole number with an optional `s`, `m`, `h` or `d`.
- At most 8,192 UTF-8 bytes and 16 commands in a line. Unknown programs, invalid syntax, expansions, loops, functions, heredocs, comments, unquoted wildcards and unsupported escapes leave the whole line unknown. More than 16 labels across the steps makes the command unknown. A `find` invocation with `-exec`, `-execdir`, `-ok` or `-okdir` also stays unknown because it could launch checks for some matches.

For example, `cd app && cargo test 2>&1 | tail -20` counts as one check. A leading directory change, a filter such as `tail`, `grep`, `tee` or `sort` in its pipeline, or a sequence of trailing `echo` and `true` commands adds no label to that check. A directory change or message that redirects to a file can also make an edit, so it keeps its own label. In `pytest; echo x | tee file`, the pipe carries the message. The write by `tee` makes that line mixed. A check combined with an edit or a commit is mixed. Other recognized tools go under other tools. If nothing matches, the group is unknown. The record keeps only approved labels, the group, status and the timing, state and invocation fields above. Discard the text, paths and arguments. A worker cannot supply a classification or invocation number.

The result of `tail` cannot tell us whether `cargo test` passed. A pipe or a later command after a check, including `|| true` and `; echo done`, hides the outcome. The only exception is a [chain](#how-the-reader-recognizes-a-check) of `&&` that passed. A failed timeout wrapper or an error opening a file can prevent a check from starting. A conditional can skip a whole pipeline. In those cases the reader cannot attribute the exit status to the check either. Preserve `unfinished` if the command never finished. Otherwise record `unknown` for a hidden outcome. This records one interval for the entire invocation. Its length cannot tell us how much of it each part used.

The reader assumes the worker has its standard streams and `/dev/null`. Joining streams or redirecting to exactly `/dev/null` keeps the reported outcome and adds no label. For example, `cargo test 2>&1` can pass or fail. In `cargo test || echo FAILED >&2`, the message hides the outcome. In `cargo test > logs/out.txt 2>&1`, a failure could mean the directory was missing, so the outcome is unknown.

### Missing or incomplete reports

An absent report gives `not_reported`. A read failure gives `unavailable`. Malformed or inconsistent claims give `invalid_report`. The report size, value, command and step limits give `limit`. Discard the report in these cases. A plausible lie can change any measure that uses a report. The observations survive unchanged.

A started command with no known end must have a null `end_ms` and `end_state`. Use `background` when the harness cannot tell whether it is still running. Only `running` can use a coordinator cutoff, and only for timeout or cancellation outside an unanswered request. With no usable end, keep the other commands and mark the earliest unresolved start. An unknown end is never evidence of a check lasting until shutdown.

In a partial report, assign uncovered time from that point to unknown. Count only known spans. Leave the share, repeats and final version empty with `missing_end`. Keep the first check time only if established by then. If there are no bounded commands, or the report claims a completed outcome without a finish time, leave the whole report empty with `missing_end`.

### Reading the totals

`Activity::summary` computes the following values from the evidence each time.

- `between_calls_ms` counts observed gaps excluding pauses. A gap begins right before the coordinator sends a reply, because the worker can go on while that still runs. It includes any wait for provider permission in those gaps, so it gives only an upper bound on foreground work. A background check can also run during a model call.
- `split` assigns every millisecond in [priority order](#what-to-record). With no report, uncovered time is unknown. With an explicit empty list it is idle. A zero in the split means no time was assigned to that group. The check measures themselves are empty with the report's reason when a report is missing. Label a split based on harness claims as reported. Checks, mixed commands and other recognized tools take precedence over a provider limit, which in turn takes precedence over a model wait. An overlap changes the allocation while the observed intervals stay intact.
- `checks` counts passed, failed and unfinished recognized checks, plus `unknown_outcome` for completed invocations whose result is hidden. `share` is the exact pair of check milliseconds and total milliseconds after subtracting `paused_ms` and `provider_limit_ms`, or `no_active_time` if the denominator is zero. `first_check_ms` is elapsed time on the trial clock, including pauses and provider limits, or empty with `never_checked`. `unrecognized_ms` counts the union of wholly unmatched command intervals outside pauses, even during another command. Do not add it to the split.
- `repeats` counts checks that repeat the same invocation on matching files. Find the most recent such invocation to finish by the new start, including one whose result is hidden. Compare the earlier **finish** with the new **start** to leave out the check's own output. A restoration between checks counts as a repeat if those states match. A known different start rules out a repeat even if an edit overlaps the new run. Before counting a repeat, check **both** runs for concurrent edits as described below. An interrupted run can itself be a repeat, but cannot make a later run a repeat. Count the union of repeat intervals outside pauses once in `ms`.
- `final_version` is `never_checked` only when the report rules out a check. Otherwise compare the last finish with shutdown. Different state numbers give `changed`. Matching numbers give the check's `passed` or `failed`, including when the files were restored after the check. An unfinished last check leaves this empty with `unfinished`. A hidden result gives `unknown_outcome`. No status here proves correctness.

A mixed command can include a check without telling us when it ran or how it ended. An unrecognized step could also run checks. If either could precede the first known check, leave its start time empty with `ambiguous_command`. If either could be the last check, leave the final state empty for the same reason. Counts and shares cover only commands classified as checks.

If another command overlapped a check, compare the check's start and end states and the samples in between before using its result or counting it as a repeat. Commands starting in the same millisecond may overlap even if one finishes in that millisecond. A file change during the check could be its own output or an edit. Leave the affected measure empty with `concurrent_change` if there is evidence of a change, even if someone undid it before the check ended. If the states cannot be compared, give the reason.

When the harness reports a check running alone, its own file claims may include output from the check. Only differing coordinator readings from the start through the finish give `concurrent_change` in this case. The coordinator cannot tell output from an unreported edit. For example, if it sees state 7 at the start and 8 at the finish, it cannot establish which version the check tested. This holds even without an intermediate reading. The reported pass or failure still counts. A single reading or several identical readings inside the check do not affect its result.

Equal observed state numbers mean the walks read the same names, contents, executable bits and link text, subject to the [limits of a live walk](#sampling-files). Equal reported numbers are a claim by the harness. A source that can only establish that files were touched must use different numbers, so `changed` can mean possibly changed. Prefer the observation [at each boundary](#readings-near-a-boundary). Either source can show a change between its own samples. Never compare a reported number with an observed one. Changes between samples can go unseen. Missing evidence leaves the affected measure empty with `missing_state`, `different_sources` or the measurement's reason. A tie that prevents choosing the preceding or last check gives `ambiguous_order`.

#### Readings near a boundary

A walk happens during a model call or after the stop, hardly ever in the millisecond in which a check starts or ends. If the harness claims no state for a boundary, or if the other boundary has only a reading, a walk from another moment counts there too, as long as nothing was reported in between.

- **For the end of a check** this is the next reading. Its model call must have begun after the check ended, because the walk can begin with the call. No other command may still run at the end of the check, and none may start before the reading.
- **For the start of a check** it is the last reading before it. Every earlier command must have ended before the model call of this reading began. The same holds for the state at the stop if the record has no reading after it. If that reading failed, the measure is empty with its reason.

A failed walk is skipped if a further one still counts. Otherwise the measure is empty with the reason of the nearest failed walk, or with `missing_state` if there was none. A claim that no reading can replace gives `different_sources`. For example, an agent edits, waits for the model, runs the tests and answers. The walk during the last call and the one after the stop see the same files, so the final version has `passed`. If the edit and the tests were in the same reply, they ran at the same time. Then nobody knows which files the tests saw, and the final version is empty with `concurrent_change` or `missing_state`.

This relies on a complete report. What a command leaves running is not in it, so such a process can change a file between a check and the next walk without a trace.

The summary is calculated again from the stored record each time. So a record from before this rule can now show a value where it had `missing_state` or `different_sources`. From the first comparison in M3.7 on, the rule is fixed.

Run `cargo test --locked -p modernflowbench-core --lib suite::activity` and `.venv/bin/python -I scripts/check-activity.py`. The [Python calculation](../../scripts/check-activity.py) counts individual milliseconds. The Rust calculation visits only interval boundaries. Both check the same private document digests, hand answers and [shell examples](../../crates/bench-core/src/suite/activity/shell-examples.json) ([second revision](../../crates/bench-core/src/suite/activity/shell-examples-2.json)). Each shell example gives the input step, reported status, expected group, stored status and retained labels in that order. The [examples of readings](../../crates/bench-core/src/suite/activity/reading-examples.json) give the commands, the readings, the final version and the number of repeats.

### Recording cost

Run the [trial lab](../trials.md#reproduce) on a dedicated Linux machine. This test compares recording off and on in five pairs per arm, alternating which runs first. Each run uses the same plan, memory limit and scripted worker. The worker fills its live tree to exactly 20,000 files and 96 MiB, makes two 800 ms model requests with one same-size edit between them and leaves a report in scratch. The lab prints the cost of each walk and any missing state. The three walks that finish within budget, two during the requests and one after the stop, must see different states.

For each pair, divide the difference in attempt time by the time with recording off. The median of the five changes must be below +1% in every arm. Compare within pairs because the host can speed up or slow down during the lab. In one run both modes got faster halfway through. Comparing the two separate medians suggested a 5.04% speedup in portable current. Within pairs the median change was −0.38%. These runs cannot establish a speedup.

```sh
cargo test --release --locked -p modernflowbench --lib trial::lab::activity_cost_at_the_suite_limits -- --ignored --exact --nocapture
```

In a fresh run on 31 December 2026, the median paired change was below 1% in each arm. These small differences on one machine can come from timing noise. Each arm had five attempts with recording off and five with it on. All 45 walks finished within budget and detected the expected state. The slowest took 194 ms. A slower machine may reach the 500 ms limit and leave a state missing.

| Arm | Median off | Median on | Median paired change | Median elapsed per sample | Median coordinator CPU per sample |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bare | 1,828 ms | 1,828 ms | −0.06% | 174.6 ms | 173.9 ms |
| Ordinary | 1,826 ms | 1,824 ms | −0.11% | 178.1 ms | 177.5 ms |
| Portable current | 1,827 ms | 1,828 ms | −0.11% | 169.7 ms | 169.0 ms |

The lab also times `Runner::run` end to end, including sandbox setup, final capture and journal writes outside the attempt clock. There the walk after the stop does cost time, about 180 ms in every trial of this size. For these short trials of 2.5 seconds that was +7.74% for bare, +6.51% for ordinary and +7.03% for portable current. It is the same for all arms and not part of the attempt time. The two other walks run during model waits. The CPU and memory costs of all three fall on the coordinator and matter when several trials share a computer.

## Done when

1. A scripted worker with a known timeline gives the totals that were written down by hand. This includes overlapping commands, a pause during a check, a check cut off by the deadline, no events at all and a lost coordinator.
2. A second implementation outside Rust derives the same numbers.
3. The groups add up to the recorded duration of every attempt.
4. Invented or missing reports change no observed value and no grade.
5. Recording takes less than 1% of the time of an attempt. This limit is a proposal. Measure it with and without recording, in every arm.
6. Older plans, runs and reports open as before.
