# Private reports from stored grades

[Grading](grading.md) · [Activity](roadmap/activity.md#reading-the-totals) · [Reader](../crates/bench-cli/src/report/mod.rs) · [Schema](../crates/bench-cli/src/report/schema.json) · [Schema for subscriptions](../crates/bench-cli/src/report/subscription.schema.json)

The report starts with how many changes each arm got right. Each repetition counts once. A loss, invalid evidence and a place that never ran have separate counts. On an open run the last count means **not run yet**. Closing the run makes those places **unrun** permanently.

A hand example from the synthetic Parcel tests, with invented times, gives the following results.

| Arm | Correct | Wrong | Invalid | Unrun | Paired elapsed | Reported check share |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| Ordinary | 1 | 1 | 0 | 0 | 300 ms including 15 ms paused | 11.2676% |
| Portable current | 2 | 0 | 0 | 0 | 300 ms including 15 ms paused | 19.7183% |

Both arms reported that their final checks passed twice. The independent grade still found one wrong change in ordinary. The worker settings are unverified, so the matched difference could be anywhere from −100 to +100 percentage points. These are missing-data bounds. This observation cannot show whether checking more helped.

The first task weighs two and the second weighs one. Both arms took 100 ms including 15 ms paused, then 200 ms without a pause. Their weighted mean is 133 ms including pauses. Each trial spent 5 ms waiting for provider permission. Ordinary spent 10 and 20 ms on checks, giving (2 × 10 + 20) / (2 × 80 + 195). Portable current spent 20 and 30 ms, giving 70 / 355. A third arm, bare, broke a regression check. The full run therefore failed its configured gate even though bare is outside the primary comparison.

With more than one round, first average each task over its usable pairs. A task keeps the same weight whether one round survives or three. For example, suppose one paired round on the first task takes 100 and 200 ms. Three on the second task take 1,000 and 850 ms each. Raw totals are 3,100 and 2,750 ms. The weighted means are (2 × 100 + 1,000) / 3 and (2 × 200 + 850) / 3, or 400 and 417 ms. Extra rounds on one task can change the order of the totals. Use the means for a comparison.

## Read or export

Use the [offline report command](commands.md#report-a-saved-run) for a registered run. In Rust, open the two journals together with [Grades::open_existing](grading.md#grade-a-run). Recover any pending launch and finish grading before reporting. The reader cannot recover a worker, run checks or ask a provider anything.

- Call `report::Report::read(&grades, None, None)` for the primary comparison. Use a sealed verifier digest in the first optional argument for an exploratory regrade. Use a different planned treatment name in the second for a secondary comparison against ordinary. For a run through a subscription call `Report::read_subscription` with the agent from `stages::launch`. Each of the two refuses the other kind of run.
- `Grades::snapshot` checks every stored cell on a sealed run. An open run gives a provisional schedule and remains open. An unfinished attempt gives `attempt still running or needs recovery`. A finished launch without a grade gives `not graded yet`, unless the run goes through a subscription and has at least one grade. Then its place is `provisional`. Restore a missing journal from a trusted complete backup. A refused launch uses no place.
- `text()` gives the summary and the whole schedule. `export(path)` expects a **new** directory under an existing trusted parent outside the project. It creates the directory with mode 0700 and writes each file privately (0600) by rename. If a write fails, keep any completed files and choose a fresh directory to try again.
- `report.json` describes the selected two arms. `report.html` and `junit.xml` include all arms. Expand a result in the local HTML file for the evidence. JUnit uses task number, round and arm for each test. Losses are failures. Invalid and missing results are errors. The elapsed property includes any pause warning.

Text and HTML show short durations in milliseconds and longer ones in seconds and minutes, preserving milliseconds. For example, a trial might take 1 min 30 s including 0.4 s paused. JSON and JUnit keep whole milliseconds. If all attempts lack the same measurement for the same reason, the summary says so once. Different reasons stay visible on each attempt. Pause warnings stay beside each affected time.

All fields stay private. The report uses task and check numbers in frozen order. No path, path hash, probe, input, expected answer, marker, worker text, command argument or activity timeline belongs in the export. Keep the journals for replay. This format cannot be published or used as authority to run anything.

## Fields of private-report-1

The [frozen demo](../plan/m0/examples/report.json) keeps its 1.0 reader and files. The new format is a derived export only. Regenerate it from the plan and journals. No conversion of an old report can recover missing measurements. Reject unknown formats. This revision covers the single-attempt synthetic plans with reducer `paired-1`. A run through a subscription gives [private-report-2](#fields-of-private-report-2).

| Fields | Meaning |
| --- | --- |
| `format`, `reducer`, `run_id`, `plan_digest` | Revision, scoring rule, local run ID and SHA-256 of the locked plan |
| `sealed`, `regrade`, `secondary` | Dispatch closed, exploratory verifier digest or null, and whether the comparison differs from the primary |
| `evaluation_exit_code` | Across all original places, 1 for a confirmed gated regression, otherwise 3 for an open run, missing verdict or unknown required regression, otherwise 0. Export does not change it |
| `arms`, `delta_ppm`, `lower_ppm`, `upper_ppm` | Baseline then treatment. [Weighted treatment minus baseline](../plan/m0/01-data.md) in millionths, with null point when matching or grades are incomplete |
| Arm `name`, `scheduled`, `passed`, `failed`, `invalid`, `unrun`, `not_run_yet` | Locked name and raw place counts. The five result counts add to scheduled |
| `valid_rate_ppm`, `scheduled_rate_ppm`, `weighted_rate_ppm` | Correct per valid grade, per scheduled place and matched rate with frozen weights. Empty denominator or incomplete matching leaves the affected value null |
| `basis`, `total_usd_micros`, `observed_per_delivery_usd_micros`, `weighted_per_delivery_usd_micros` | All costs are synthetic, in microdollars. A missing price leaves the total and ratios null. A ratio needs a delivery. The weighted ratio also needs a matched rate |
| `p50`, `p95` | Within each arm, all scheduled durations including losses. A missing duration leaves both unknown. Sort by duration then schedule position and round the rank up. Carry the selected place’s pause |
| `paired_tasks`, `paired_rounds`, `reported_rounds` | Number of distinct tasks and task-round pairs with two strict verdicts, then pairs also having two usable check shares |
| `paired.total_ms`, `weighted_mean_ms`, `reason`, `includes_pause`, `pause_reason` | Time comparison on those verdict pairs only. Sum all paired milliseconds. Weight each task’s mean once, rounding once to nearest even. Mark both times for any pause. Unknown pause coverage stays visible even alongside a known pause |
| `paired.reported_share_ppm`, `share_reason` | Average check milliseconds and active milliseconds within each task on the same reported pairs. Divide the weighted sum of check means by the weighted sum of active means. Round once to nearest even. Active excludes pause and provider-limit groups. No usable pair leaves this unknown |
| `final_checks` | For each reported final state or unknown, counts in order correct, wrong, invalid. Unlaunched places have no final state |
| `places` | Selected rows in schedule order. `position`, `task` and `round` start at 1. `weight` and `arm` come from the plan. `status`, `reason`, `regression` and `drift` come from grading, except pending places on open runs. `drift` is `mismatch` if an answer named [another model](trials.md#another-model), and the text then says at how many places |
| `elapsed`, `cost_usd_micros` | Milliseconds and microdollars. Read `ms` with `paused_ms` and the corresponding `reason` and `pause_reason`. A measured zero is different from an unknown value. Other readings use `value` and `reason`, with exactly one null |
| `attempts` | Empty or one entry. `end` is the trial end, `operations` counts recorded requests. `build` and `completion_ppm` are null without evidence. Each grader check has `result` and `assurance`. `synthetic` is a scripted double, `external` an outside comparison and `co_resident` a weaker check sharing the project process. This version cannot tell whether a Cargo manifest changed. `cargo_manifests` is null and `cargo_manifests_reason` is `not_recorded` |
| `activity`, `activity_reason` | No activity record on an older plan. Otherwise `source` is observed, reported or partial. [Activity totals](roadmap/activity.md#reading-the-totals) supply `between_calls_ms`, `split`, `checks`, `cpu_ms` and `peak_memory_bytes`. Counts and milliseconds in a split cover recognized activity only. No harness report leaves check measures unknown. Read `checks.value.first_check_ms` with `first_check_paused_ms`, the overlap with pauses up to that offset |

## Fields of private-report-2

A run of `bench run` goes through a subscription and can give a place a second attempt. Its report has the same fields with the same meaning, except for the ones below. `basis` is `subscription` and `reducer` is `paired-subscription-1`. All costs in dollars are unknown. Its schema refers to the first one by `urn:mfb:private-report:1`.

| Fields | Meaning |
| --- | --- |
| `agent` | What the plan asks for. `model` is the provider's own spelling, as in every request. `effort` is null if the plan sets none and the provider decides. `context_tokens` is the window of the model, close to which OpenCode [summarizes the conversation](opencode.md#long-tasks). It is null in a run of an earlier version, which never did that. `provider` and `account` are the names that you chose, and nobody has checked the account. `harness_version` is known if the checksum in the plan belongs to an approved build. Then `harness_version_source` is `approved_build`, because the run itself reports no version. Otherwise both are null. `quota_unit` says what one of the `quota_units` below is. With OpenCode Go it is `usd_micros`, a millionth of a dollar as this provider counts its allowance, not what you paid. For any other provider it is null |
| `tasks` | Number of tasks in this comparison. With only one, the report cannot show whether an arm is better, whatever the results are. Text and HTML say that first |
| Place `elapsed`, `tokens` | Sums over both attempts. The time between them is not included. `cached_input_tokens` is part of `input_tokens` and `reasoning_tokens` part of `output_tokens` |
| Place `status`, `reason` | From the last attempt. `infra` means that a limit of the provider ended it, or that the time ran out after some waiting for the provider, even a short one. The model may then just have been too slow. A minute without a connection, or replies that kept breaking off, give `uncertain` |
| Place `provisional` | True only in an open run. The attempt has no grade yet, or the run can still [repeat its grade](grading.md#grading-again-after-other-programs). Without a grade, `status` and `reason` are what can be said without the verifier, mostly `invalid` and `grader`. Text, HTML and JUnit add "not final" |
| Attempt `grading` | `grades` counts the first grade and its repeats, at most 3. `disturbed_by` is `processors` or `memory` if other programs got in the way of the last one as well, otherwise null. Missing in an open run and in a regrade |
| Arm `grading` | The same over all attempts of this arm: `graded_again` counts those with more than one grade, `without_verdict` those that have no verdict because of other programs. A slow solution reaches a limit under load more often, so compare these numbers between the arms before you compare results. Text and HTML do so if any of them isn't zero, and include the third arm |
| `attempts` | Up to two entries. The second exists only if a limit of the provider ended the first |
| Attempt `provider.elapsed`, `waiting_ms` | Time of this attempt, and the part of it spent [waiting until the provider could take a request](trials.md#subscription-trials). A call whose [reply broke off](trials.md#a-reply-that-breaks-off) counts as waiting, with the pause after it. Waiting for an ordinary answer does not. That is the time in the model, which `activity.split` has as `model_ms` |
| Attempt `provider.quota_units` | How much of the allowance the calls of this attempt used, as the provider says |
| `provider.summary_calls` | How many of the accepted calls asked for a [summary of the conversation](opencode.md#long-tasks). `unsupported` if the run does not say, as in an earlier version |
| `provider.gap_ms` | From the end of the first attempt to the start of the second. Not applicable for the first, missing if the computer was restarted |
| `provider.limit` | `rate` or `allowance` if the provider clearly refused a call because of that limit and this ended the attempt, otherwise null. With OpenCode Go, a status 429 counts as a [reply that broke off](trials.md#a-reply-that-breaks-off) unless it says that the allowance is used up |
| `calls` | Number of calls that the provider accepted or refused, that were never sent, whose [reply broke off](trials.md#a-reply-that-breaks-off), or whose end is unknown |
| `models`, `unnamed_calls` | The names that the provider gives in its answers, each with its number of calls. Accepted calls without a usable name are unnamed, and so are those whose reply broke off or whose end is unknown |
| Arm `provider` | `second_attempts`, `waiting_ms`, `quota_units`, `summary_calls`, tokens, calls and names over all attempts of this arm |

Each of these numbers has a `value` or a `reason`. As soon as one call lacks a number, the total is unknown, and `partial` if other calls have it. Refused and unsent calls use no tokens and none of the allowance. The [reasons of a trial](trials.md#reported-usage) explain the rest.

Text and HTML say so if the arms got answers under different names. Compare the name in the answers with the one in the requests yourself. A provider can leave out a prefix or add a release, and its name does not prove which release worked. That is why such a run has no matched difference yet.

## Independent check

Run `.venv/bin/python -I scripts/check-report.py` after setup. The [test](../crates/bench-cli/src/trial/grading/cells/tests.rs) creates private temporary journals from synthetic Parcel edits. The [Python calculation](../scripts/check-report.py) starts from the stored plan and selects grades by launch and verifier. It recomputes activity from the recorded intervals one millisecond at a time. It checks every JSON field, all JUnit verdicts, elapsed properties and suite totals, file permissions and schema refusals for twenty-two exports. An open run with a proven regression fails its gate before closure. Other examples cover a completed run, a secondary comparison, regrades of both successful and failed evaluations, open and closed views of interrupted and empty runs, uneven rounds, tied durations with different pauses and a partial harness report. With the regression gate off, both an invalid grade and an unrun place still make a closed evaluation incomplete. With the gate on, missing regression evidence does too. A separate Rust test reads a version 1 journal with `trial-1` evidence and checks that both sums and means warn about unrecorded pauses. Seven exports come from runs through a subscription with a scripted provider. In [one of them](../crates/bench-cli/src/workflow/run/tests/other.rs) another model answers. Three belong to [one run](../crates/bench-cli/src/workflow/run/tests/report.rs). A used-up allowance ends its third place, and a second attempt follows in a new window. The last three belong to [a run whose grades other programs disturbed](../crates/bench-cli/src/workflow/run/tests/again.rs). Python adds up tokens, names and waiting from the single calls in the journal. It counts the grades of each attempt and reads in the raw observations what other programs used up. The examples use unknown settings and unpriced attempts. The independent M0 vectors continue to test matched comparisons and priced arithmetic.
