# Private reports from stored grades

[Grading](grading.md) · [Activity](roadmap/activity.md#reading-the-totals) · [Reader](../crates/bench-cli/src/report/mod.rs) · [Schema](../crates/bench-cli/src/report/schema.json)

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

- Call `report::Report::read(&grades, None, None)` for the primary comparison. Use a sealed verifier digest in the first optional argument for an exploratory regrade. Use a different planned treatment name in the second for a secondary comparison against ordinary.
- `Grades::snapshot` checks every stored cell on a sealed run. An open run gives a provisional schedule and remains open. An unfinished attempt gives `attempt still running or needs recovery`. A finished launch without a grade gives `not graded yet`. Restore a missing journal from a trusted complete backup. A refused launch uses no place.
- `text()` gives the summary and the whole schedule. `export(path)` expects a **new** directory under an existing trusted parent outside the project. It creates the directory with mode 0700 and writes each file privately (0600) by rename. If a write fails, keep any completed files and choose a fresh directory to try again.
- `report.json` describes the selected two arms. `report.html` and `junit.xml` include all arms. Expand a result in the local HTML file for the evidence. JUnit uses task number, round and arm for each test. Losses are failures. Invalid and missing results are errors. The elapsed property includes any pause warning.

Text and HTML show short durations in milliseconds and longer ones in seconds and minutes, preserving milliseconds. For example, a trial might take 1 min 30 s including 0.4 s paused. JSON and JUnit keep whole milliseconds. If all attempts lack the same measurement for the same reason, the summary says so once. Different reasons stay visible on each attempt. Pause warnings stay beside each affected time.

All fields stay private. The report uses task and check numbers in frozen order. No path, path hash, probe, input, expected answer, marker, worker text, command argument or activity timeline belongs in the export. Keep the journals for replay. This format cannot be published or used as authority to run anything.

## Fields of private-report-1

The [frozen demo](../plan/m0/examples/report.json) keeps its 1.0 reader and files. The new format is a derived export only. Regenerate it from the plan and journals. No conversion of an old report can recover missing measurements. Reject unknown formats. This revision covers the single-attempt synthetic plans with reducer `paired-1`. The subscription reducer and repeat records need a separate revision.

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
| `places` | Selected rows in schedule order. `position`, `task` and `round` start at 1. `weight` and `arm` come from the plan. `status`, `reason`, `regression` and `drift` come from grading, except pending places on open runs |
| `elapsed`, `cost_usd_micros` | Milliseconds and microdollars. Read `ms` with `paused_ms` and the corresponding `reason` and `pause_reason`. A measured zero is different from an unknown value. Other readings use `value` and `reason`, with exactly one null |
| `attempts` | Empty or one entry. `end` is the trial end, `operations` counts recorded requests. `build` and `completion_ppm` are null without evidence. Each grader check has `result` and `assurance`. `synthetic` is a scripted double, `external` an outside comparison and `co_resident` a weaker check sharing the project process. This version cannot tell whether a Cargo manifest changed. `cargo_manifests` is null and `cargo_manifests_reason` is `not_recorded` |
| `activity`, `activity_reason` | No activity record on an older plan. Otherwise `source` is observed, reported or partial. [Activity totals](roadmap/activity.md#reading-the-totals) supply `between_calls_ms`, `split`, `checks`, `cpu_ms` and `peak_memory_bytes`. Counts and milliseconds in a split cover recognized activity only. No harness report leaves check measures unknown. Read `checks.value.first_check_ms` with `first_check_paused_ms`, the overlap with pauses up to that offset |

## Independent check

Run `.venv/bin/python -I scripts/check-report.py` after setup. The [test](../crates/bench-cli/src/trial/grading/cells/tests.rs) creates private temporary journals from synthetic Parcel edits. The [Python calculation](../scripts/check-report.py) starts from the stored plan and selects grades by launch and verifier. It recomputes activity from the recorded intervals one millisecond at a time. It checks every JSON field, all JUnit verdicts, elapsed properties and suite totals, file permissions and schema refusals for fifteen exports. An open run with a proven regression fails its gate before closure. Other examples cover a completed run, a secondary comparison, regrades of both successful and failed evaluations, open and closed views of interrupted and empty runs, uneven rounds, tied durations with different pauses and a partial harness report. With the regression gate off, both an invalid grade and an unrun place still make a closed evaluation incomplete. With the gate on, missing regression evidence does too. A separate Rust test reads a version 1 journal with `trial-1` evidence and checks that both sums and means warn about unrecorded pauses. The examples use unknown settings and unpriced attempts. The independent M0 vectors continue to test matched comparisons and priced arithmetic.
