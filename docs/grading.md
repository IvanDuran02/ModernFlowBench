# M2.7 independent grading and offline regrade

[Roadmap](roadmap/README.md) · [Scorer](../crates/bench-core/src/suite/grade.rs) · [Journal](../crates/bench-cli/src/trial/grading/mod.rs) · [Schema](../crates/bench-core/src/suite/schema.json) · [Examples](../crates/bench-core/examples/lock_suite.rs) · [Independent check](../scripts/check-suite.py)

A [trial](trials.md) records what a worker left. A trusted driver builds those files and asks the questions of the frozen case. The scorer compares each answer with the expected text. Only the scorer sees that text. A worker that prints a verdict gets no credit for it.

This is a Rust library for synthetic projects. It adds no command. The scripted parcel driver gives `synthetic` checks. It models rate tables and the help title. It cannot tell whether an arbitrary change to the C source works. Use the compiler lab for that. The [isolated verifier](../crates/bench-cli/src/verifier/mod.rs) gives `external` checks on a dedicated Linux lab host. One fixture compares a C handler's HTTP reply with the records committed by a separate SQLite process. Neither driver needs a provider.

## Grade a run

1. Close the runner. Open `trial::grading::Grades` with the private run folder and the confirmed [plan](suite.md). `receipts` lists finished attempts in order. An unfinished one stays where it is until the runner recovers it.
2. Call `Grades::check` with a new stamp and a driver. This repeats the suite controls. The driver must reach the same verdict for every scripted edit, even on rejected cases, and leave out the same cases for the same reasons. An unstable or lost control cannot qualify a driver. Such a plan cannot start a run or launch another worker. You can still recover an existing run if this build supports its setup format. This step leaves the locked plan and schedule alone.
3. Call `Checked::grade` for each receipt. It checks the attempt against the run journal, including its place, launch and requests. It derives the capture and the complete project again. Only the driver that passed the controls can grade these files.
4. Keep the grade digest. `Grades::lookup` maps a receipt to the original or to the latest version for a specified regrade driver. `Grades::digests` lists all saved versions. `Grades::reopen` needs only the digest after the store is open. It replays the controls and trial observations and checks the derived records, including the manifests. It runs nothing.
5. For another version, call `Grades::check` again, then `Checked::regrade` with the **original** digest. A regrade is exploratory. It cannot replace the original or become the parent of another regrade. Offline grading has no runner, worker program, broker handle or inference permission.
6. Call `Grades::close(None)` when dispatch is over. It stores a frozen [cell](../plan/m0/01-data.md) for each place in schedule order. **This cancels every remaining place and closes the run to further launches.** A pending attempt or a missing grade blocks closure. Recover the attempt with the runner or finish grading first.
7. To keep a separate exploratory set, regrade every launched attempt and call `close(Some(&driver_digest))`. `Grades::cells` reads a closed set and checks its bytes against the launch journal and replayed grades. The usage and attempt IDs stay the same. Missing regrades never fall back to originals. These records do not select a winner.

Use `Grades::open_existing` to inspect a run without creating a grade journal, installing a schema or adding a record. It takes the run lock and checks the plan first. A missing or empty grade database gives `None`. An installed journal with no grades yet gives a handle. A busy run, a damaged journal and an unknown version give errors. SQLite can roll back an interrupted transaction when opening either database.

For a report after an interruption, recover any unfinished attempt and grade the finished ones. Call `Grades::snapshot(None)` to read the schedule without closing it. With `sealed: false`, an unrun cell means **not run yet**. You can still continue the run. A missing grade gives `not graded yet`. A sealed snapshot verifies the stored cells. Named regrades must already be sealed.

When reading a duration, check `CellRecord::paused_ms()` and `CellRecord::pause_reason()` alongside it. Both come from the [trial evidence](trials.md#time-and-pauses) on each replay. The frozen cell JSON still contains the full duration. A positive pause total means the duration includes a pause.

In memory, use `Grader::check` with the locked plan and its run. Pass a reopened `Trial` to `grade`, or the trial and its original `Grade` to `regrade`. Keep the objects of each grade. `Grade::reopen` needs access to both sets for a regrade.

## How a verdict is reached

The driver gets the complete project with the unmanaged edit. It also gets the check IDs, inputs and suite seed. It builds twice from scratch. It must give the same observation both times. Each answer must carry the full check ID in the frozen order. A missing, repeated, extra or reordered ID invalidates the observation. An explicit `None` for a question means the program **ran** and gave no usable answer. That check failed.

`Trial::result` applies the edit to a fresh copy of the **complete** project. [Generated files](suite.md#reserve-build-folders) never enter the patch. The scorer checks the patch against the plan again during replay, before handing any source to the verifier. The verifier has no access to the worker's directory. Its limits still apply to the reconstructed source, including unexpected files outside the reserved folders.

After a broken build the driver rebuilds that unchanged project. Its answers must reproduce the baseline observed during the recheck. A missing answer also triggers this comparison, unless the baseline itself lacked any answer. In that case the driver builds the reference edit and must reproduce all its successful answers. A failed control invalidates the grade.

If the worker leaves exactly the same tree as a control, including the no-op, the answers must match that control. Disagreement between complete runs is invalid even if neither run passed. It cannot be retried to obtain a better score.

| Status | Reason | Evidence |
| --- | --- | --- |
| `pass` | `verified` | A capture, a successful build, all mandatory requirements met and all regression checks passing. |
| `fail` | `requirement` | A mandatory requirement lacks a passing answer. |
| `fail` | `regression` | A check that passed on the unchanged project now fails. Every authored regression check vetoes success and counts as major. This reason takes precedence even when new behavior fails too. |
| `fail` | `build_break` | The edit breaks the build twice. Both unchanged builds succeed and agree. |
| `fail` | `task_timeout` | The trial timed out without a provider wait. |
| `fail` | `abandoned` | The trial ended as `exited`, `protocol`, `refused` or `unusable`. This follows the recorded `failed` phase. Even a request without prior approval ends as `refused`. Check the grants before launch. |
| `invalid` | `infra` | The coordinator observed a provider limit end a [subscription trial](trials.md#subscription-trials), or the deadline expired after a measured provider wait. Only the first case can qualify for a repeat. |
| `invalid` | `grader` | The driver was lost, changed identity, exceeded the answer limits, returned malformed checks or could not reproduce a healthy baseline. Check the driver and its tools. |
| `invalid` | `uncertain` | The driver returned different complete observations or contradicted a calibrated control for the same tree. Inspect the edit for instability. |
| `invalid` | `uncertain` | The trial ended as `out_of_memory`, `unsettled`, `interrupted` or `cancelled` after launch without evidence of a terminal provider limit. Review the [trial evidence](trials.md#how-a-trial-ends). |
| `invalid` | `uncertain` | The edit left after setting [managed changes](trials.md) aside touched a protected path, or the worker exposed a grader marker anywhere in the capture or answer. Quarantine it for independent review under [C10](../plan/m0/02-laws.md) and the [scoring contract](../plan/protocol.md#scoring-contract). The driver never sees this edit. |
| `unrun` | `cancelled` | A place still free at close has no grade, attempts or spend. A `not_started` receipt leaves its place free. |

Pass and fail have `strict_pass` true and false respectively. Invalid has no strict result. The scorer never invents a capture. Without usable checks it records an adjudication, no completion and unknown regression coverage. Drift stays unknown because the agent identity is unverified.

Completion counts the weight of each fully met requirement once, including optional ones, divided by all requirement weight. Every check of that requirement has to pass. Round to the nearest millionth, ties to even. A regression can leave completion at 1,000,000 ppm and still lose. In the [parcel examples](../crates/bench-core/src/suite/fixture.json), the 29 kg limit misses the mandatory 30 kg check. The last edit accepts 30 kg but charges the wrong price for 20 kg. They lose with 0 and 1,000,000 ppm respectively.

## One grade per scheduled place

The core checks [subscription trial records](trials.md#subscription-trials) in offline examples. The private formats and `paired-subscription-1` remain open to corrections until the subscription runner merges in M3.4b part 2b.

A subscription run allows one repeat of a place when the plan permits it and a provider limit observed by the coordinator ended the original attempt. Both launches need grades. Each keeps its own trial, window, usage and activity. If the allowance ran out, the repeat must belong to a new window of the same account. Closing before a repeat leaves the original `invalid/infra` result. A later place cannot take the repeat's turn.

`paired-subscription-1` keeps both attempt IDs in order, uses the repeat's grade and adds both attempts' durations and token totals. A missing part keeps the total unknown. An attempt with only refused or unsent calls, or no calls at all, contributes zero tokens.

In the [independent example](../scripts/check-suite.py), the original attempt lasts 2 seconds including 1 second of waiting. After 60 seconds away, the repeat takes 3 seconds and fails. This is **one scheduled failure lasting 5 seconds**. The 60-second gap remains in `trial-3`. Three accepted calls each used 8 input and 4 output tokens. The two refusals leave the totals at 24 input and 12 output tokens. Cached input and reasoning remain unsupported.

Both reducers use the same [paired arithmetic](../crates/bench-core/src/score.rs). All frozen `paired-1` vectors apply to both. A normal subscription analysis is descriptive. Its locked protocol does not make it exploratory. Offline regrades remain exploratory.

## Isolated verifier

The `parcel` and `rewards` recipes passed on Arch Linux with GCC 16.2.1 and on [Ubuntu 26.04 with GCC 15.2.0](https://github.com/IvanDuran02/ModernFlowBench/actions/runs/52543437480), both on x86-64. No other system was tested.

The script of the sandbox is part of the verifier pin. Grades from before the Ubuntu and link checks keep their old `script_digest` and still open. A new grade of the same edit gets the new one.

Only run it on an approved, disposable host. Use the [compiler lab prerequisites](suite.md#reproduce) and a Python build with SQLite. Select `Verifier::new(Recipe::Parcel)` or `Verifier::new(Recipe::Rewards)` yourself. Neither the worker nor the repository supplies commands. The trusted Rust controller passes project files, inputs and the seed to a transient user service. It keeps check IDs, expected answers, verdicts and the journal outside the target.

[Bubblewrap](../crates/bench-cli/src/verifier/sandbox.py) gives the compiler a read-only project, read-only `/usr`, private scratch space and no outside network. Each question starts a new sandbox with just the program and its input. The controller requires a launch and exit report. It collects at most 4 MiB of executable and 64 KiB of answer per question. A malformed collector reply or absent service report is lost evidence. An invalid program response is a missing answer. The build has 20 seconds and each program has 2 seconds, 96 MiB of address space per process and 16 MiB of scratch. The whole service shares the limits below. A project can exhaust those limits and cause a lost observation. Report retry counts with exploratory results. The client uses a 65 second deadline and a reply limit of 8 MiB. A unit named `mfb-verify-<random>.service` expires even if its caller dies.

The Parcel and Rewards recipes accept regular files only. Pinning a linked project or rechecking a linked suite or plan with either verifier stops before the first build. The refusal names a link. Use a regular-file fixture for these labs. The request builder also refuses links so it can never send target text as file contents.

The recipes accept at most 256 files, 8 MiB of source, 64 KiB per input and 14 program starts per call. A repeated request uses two starts. Larger inputs lose the observation. Keep the tools and system image fixed. The pin covers the named tools and selected headers, not every file under `/usr`, the kernel or the entire system image. The Python standard library, libpython, SQLite, the dynamic loader, GCC’s collect2 and the C startup objects are outside the pin. This lab does not authorize arbitrary projects or provide isolation for hosted workloads.

The [rewards fixture](../crates/bench-cli/src/verifier/fixture.rs) uses [a fresh database](../crates/bench-cli/src/verifier/services.py) per question. The handler reads one HTTP/1.0 request on standard input and writes the response on standard output. A connected socket on descriptor 2 accepts up to eight `read` or `award` messages. It accepts no SQL. The verifier reads each committed balance and write count through a separate pipe. Each answer is an array of rows with HTTP status, integer response body, balance in points and number of writes.

| Input | Required transcript | Behavior |
| --- | --- | --- |
| `balance` | `[[200,10,10,0]]` | Reading the initial balance leaves it unchanged. |
| `collect` | `[[200,11,11,1]]` | A successful claim must commit one write. |
| `repeat` | `[[200,11,11,1],[200,11,11,1]]` | A new handler reconnects to the same database. It must not pay twice. |
| `outage` | `[[503,0,10,0]]` | The database socket is deliberately closed. An unexpected loss of the database process invalidates the observation. |

## Private evidence

All fields and observations are private. Keep them out of reports, telemetry and publication. Use the [suite encoding and limits](suite.md#private-formats). A changed field needs a new format name.

| Field of either evidence document | Meaning and units |
| --- | --- |
| `format` | `grade-evidence-1` for a scripted driver or `isolated-grade-evidence-1` for a pinned external verifier. |
| `attempt_digest` | SHA-256 of the attempt record. It binds the run setup, scheduled place and trial evidence. |
| `recheck_digest` | SHA-256 of the suite with the new control evidence. Its index supplies the driver identity, seed and stamp. |
| `original_digest` | SHA-256 of the first grade for this attempt, or `null` for that grade itself. |
| `calls` | In order, two observations and up to two unchanged builds. Empty for an adjudication without a test. `null` if the identity changed or the answers could not be stored within the limit. |
| `calls[].request_digest`, `calls[].seen_digest` | SHA-256 of the array of tree digest, queries and seed, and of the private `observation-1` document. |

For external assurance the grade's `verifier_digest` must also resolve to a `verifier-1` document in the manifest. Its SHA-256 must match the identity used for the controls. The host checks the pinned files for replacement or changes before and after each observation.

| Field of `verifier-1` | Meaning and units |
| --- | --- |
| `format`, `recipe`, `isolation` | `verifier-1`, either `parcel` or `rewards`, and `bubblewrap`. |
| `script_digest` | SHA-256 over the controller script, service settings and Rust verifier sources that prepare requests, check tools and interpret replies. |
| `toolchain_digest` | SHA-256 over the ordered file hashes in the [tool list](../crates/bench-cli/src/verifier/tools.rs). |
| `memory_bytes`, `tasks` | 268435456 bytes, no swap, at most 32 tasks. |
| `timeout_seconds`, `cpu_percent` | 60 seconds of wall time and 100 percent of one CPU. |

The frozen [grade](../plan/m0/schemas/local.schema.json) points to this document through each check, or through `adjudication_digest` without checks. Its ID starts with `grade_` and the first 32 hex digits of the evidence digest. The manifest names the capture or attempt, the rechecked suite and any original grade. The manifest time is the stamp of the recheck in Unix milliseconds. The driver identity is its SHA-256 over the build, toolchain and limits.

The [version 2 journal](../crates/bench-cli/src/trial/grading/v2.sql) is a separate `grades.sqlite3` in the locked run folder. This preserves the trial schema. The unpublished version 1 is refused. One transaction appends the objects and index row for a grade. Another writes all cells for one analysis, with their positions and selected grade digests. Original grades use one driver for the whole run. Each launched attempt has a single original. A later driver gets a separate regrade for that original. The original remains readable even after an invalid verdict.

If the original toolchain disappears partway through a run, call `Grades::unavailable` for the remaining receipts. It needs one saved original from the run. It replays that verifier’s stored controls without executing code. An untested capture gets `invalid/grader` and `calls: null`. Worker faults still get their recorded adjudication. Close the originals and regrade the entire run with the replacement driver.

After a crash, reopen and repeat. A new control stamp is fine. A saved grade reopens without testing the capture again. To retry an exploratory `invalid/grader` verdict, call `Grades::check` with the same driver and a fresh stamp, then call `Checked::retry` with the lost grade’s digest before closing that set. Reopening checks every predecessor and refuses a retry after a conclusive grade. The new version points back to the original and the index keeps the previous digest. Conclusive results cannot be retried. Close the handles and copy the whole folder for backup. Restore both journals together. Deleting the grade database also removes the dispatch guard. Do not move or delete it separately.

## When something is refused

| Refusal | Next step |
| --- | --- |
| `Refused(Config("retry recheck"))` | Recheck with a new stamp before retrying. Use `lookup` to retrieve a saved result. |
| `Refused(Config("closed run"))` | Read the frozen cells or create a new run. Dispatch cannot resume here. |
| `Busy` | Close the runner or the other grade journal first. |
| `Storage` | Check free space, owner, permissions and the location of the folder and both databases. Restore a complete trusted backup if damaged. |
| `Version` | Open the journal with the build that wrote it. |
| `Refused(Mismatch)` | For closure, recover any unfinished attempt and grade every launch. Otherwise check the locked plan, run, receipt and grade digest. Use the original digest for a regrade. For a conflicting write, inspect the saved grade first. A changed verifier needs its own identity. |
| `Refused(Disagreement)`, `Refused(Unverified)`, `Refused(Unhealthy)`, `Refused(Driver)` | Compare the controls, restore a working driver and repeat the recheck. |
| `Refused(Format)`, `Refused(Blob)`, `Refused(Limit)`, other planner refusals | Check the [suite rules](suite.md#when-something-is-refused) and the schema. For missing or changed evidence, restore the whole folder from a trusted copy. |

Replay checks conclusions against observations. It cannot prove that a trusted driver told the truth or that the host kept every grade. Keep trusted digests separately. The caller supplies the driver and must trust its implementation and its identity. The caller also trusts the driver to claim external assurance only when it supplies the stated isolation. Nothing here confines an arbitrary Rust driver. Reading a set replays the control evidence for each grade, so its cost grows with the suite size and number of cells.

## Reproduce

```sh
cargo test --locked -p modernflowbench-core --lib suite::grade
cargo test --locked -p modernflowbench --lib trial::grading
.venv/bin/python -I scripts/check-suite.py
.venv/bin/python -I scripts/check-mutations.py --grading
```

The [compiler check](../scripts/check-types.py) verifies that a caller cannot create a grader with an unchecked driver. The [independent check](../scripts/check-suite.py) derives the example records byte for byte. It rejects unknown versions, missing fields, malformed digests and impossible call counts. The journal tests lose a process during creation and append, then reopen twice. The offline test uses a run with no worker file or broker.

The optional [compiler lab](suite.md#reproduce) compares GCC grades with scripted grades. The comparison wrapper keeps synthetic assurance. The second lab exercises the pinned verifier, including false success, duplicate writes, a forged audit field and an unexpected database exit.

```sh
cargo test --locked -p modernflowbench --lib -- --ignored --test-threads=1 suite::lab verifier::tests trial::grading
```
