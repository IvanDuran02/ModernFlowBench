# M2.7 independent grading and offline regrade

[Roadmap](roadmap/README.md) · [Scorer](../crates/bench-core/src/suite/grade.rs) · [Journal](../crates/bench-cli/src/trial/grading/mod.rs) · [Schema](../crates/bench-core/src/suite/schema.json) · [Examples](../crates/bench-core/examples/lock_suite.rs) · [Independent check](../scripts/check-suite.py)

A [trial](trials.md) records what a worker left. A trusted driver builds those files and asks the questions of the frozen case. The scorer compares each answer with the expected text. Only the scorer sees that text. A worker that prints a verdict gets no credit for it.

This is a Rust library for synthetic projects. It adds no command. All checks have `synthetic` assurance, including those in the optional compiler lab. The final verifier sandbox, checks across real services and the frozen `cell` record still have to come.

## Grade a run

1. Close the runner. Open `trial::grading::Grades` with the private run folder and the confirmed [plan](suite.md). `receipts` lists finished attempts in order. An unfinished one stays where it is until the runner recovers it.
2. Call `Grades::check` with a new stamp and a driver. This repeats the suite controls. The driver must reach the same verdict for every scripted edit, even on rejected cases, and leave out the same cases for the same reasons. An unstable or lost control cannot qualify a driver. This step leaves the locked plan and schedule alone.
3. Call `Checked::grade` for each receipt. It checks the attempt against the run journal, including its place, launch and requests. It derives the capture and the complete project again. Only the driver that passed the controls can grade these files.
4. Keep the grade digest. `Grades::digests` lists all saved versions. `Grades::reopen` needs only the digest after the store is open. It replays the controls and trial observations and checks the derived records, including the manifests. It runs nothing.
5. For another version, call `Grades::check` again, then `Checked::regrade` with the **original** digest. A regrade is exploratory. It cannot replace the original or become the parent of another regrade. Offline grading has no runner, worker program, broker handle or inference permission.

In memory, use `Grader::check` with the locked plan and its run. Pass a reopened `Trial` to `grade`, or the trial and its original `Grade` to `regrade`. Keep the objects of each grade. `Grade::reopen` needs access to both sets for a regrade.

## How a verdict is reached

The driver gets the complete project with the unmanaged edit. It also gets the check IDs, inputs and suite seed. It builds twice from scratch. It must give the same observation both times. Each answer must carry the full check ID in the frozen order. A missing, repeated, extra or reordered ID invalidates the observation. An explicit `None` for a question means the program **ran** and gave no usable answer. That check failed.

After a broken build the driver also builds the unchanged **complete** project each time. This is the tree to which `Trial::result` applied the edit. Using an arm that lacks files would change two things at once. An unchanged project that breaks proves nothing against the worker.

| Status | Reason | Evidence |
| --- | --- | --- |
| `pass` | `verified` | A capture, a successful build, all mandatory requirements met and all regression checks passing. |
| `fail` | `requirement` | A mandatory requirement lacks a passing answer. |
| `fail` | `regression` | A check that passed on the unchanged project now fails. Every authored regression check vetoes success and counts as major. This reason takes precedence even when new behavior fails too. |
| `fail` | `build_break` | The edit breaks the build twice. Both unchanged builds succeed and agree. |
| `fail` | `task_timeout` | The trial timed out. |
| `fail` | `abandoned` | The trial ended as `exited`, `protocol`, `refused` or `unusable`. The coordinator established a worker failure. |
| `invalid` | `grader` | The driver was lost, changed identity, exceeded the answer limits, returned malformed checks or disagreed with itself. Check the driver and its tools. |
| `invalid` | `uncertain` | The trial ended as `out_of_memory`, `unsettled`, `interrupted` or `cancelled` after launch. Review the [trial evidence](trials.md#how-a-trial-ends). |
| `invalid` | `uncertain` | The capture touched a protected path or exposed a grader marker. Quarantine it for independent review under [C10](../plan/m0/02-laws.md) and the [scoring contract](../plan/protocol.md#scoring-contract). The driver never sees this edit. |
| `unrun` | No grade | `not_started` leaves the place free. |

Pass and fail have `strict_pass` true and false respectively. Invalid has no strict result. The scorer never invents a capture. Without usable checks it records an adjudication, no completion and unknown regression coverage. Drift stays unknown because the agent identity is unverified.

Completion counts the weight of each fully met requirement once, including optional ones, divided by all requirement weight. Every check of that requirement has to pass. Round to the nearest millionth, ties to even. A regression can leave completion at 1,000,000 ppm and still lose. In the [parcel examples](../crates/bench-core/src/suite/fixture.json), the 29 kg limit misses the mandatory 30 kg check. The last edit accepts 30 kg but charges the wrong price for 20 kg. They lose with 0 and 1,000,000 ppm respectively.

## Private evidence

All fields and observations are private. Keep them out of reports, telemetry and publication. Use the [suite encoding and limits](suite.md#private-formats). A changed field needs a new format name.

| Field of `grade-evidence-1` | Meaning and units |
| --- | --- |
| `format` | Exactly `grade-evidence-1`. |
| `attempt_digest` | SHA-256 of the attempt record. It binds the run setup, scheduled place and trial evidence. |
| `recheck_digest` | SHA-256 of the suite with the new control evidence. Its index supplies the driver identity, seed and stamp. |
| `original_digest` | SHA-256 of the first grade for this attempt, or `null` for that grade itself. |
| `calls` | In order, two observations and up to two unchanged builds. Empty for an adjudication without a test. `null` if the identity changed or the answers could not be stored within the limit. |
| `calls[].request_digest`, `calls[].seen_digest` | SHA-256 of the array of tree digest, queries and seed, and of the private `observation-1` document. |

The frozen [grade](../plan/m0/schemas/local.schema.json) points to this document through each check, or through `adjudication_digest` without checks. Its ID starts with `grade_` and the first 32 hex digits of the evidence digest. The manifest names the capture or attempt, the rechecked suite and any original grade. The manifest time is the stamp of the recheck in Unix milliseconds. The driver identity is its SHA-256 over the build, toolchain and limits.

The [journal](../crates/bench-cli/src/trial/grading/v1.sql) is a separate `grades.sqlite3` in the locked run folder. This preserves the trial schema and lets a run without grades open unchanged. One transaction appends all new objects and one index row. The first grade is unique per attempt. A regrade is unique per original and driver identity. Repeating an identical write changes nothing. After a crash, reopen and repeat with the same stamp and inputs. A changed result for the same place in this journal is refused. Close the run and copy the whole folder for backup. Restore both journals together.

## When something is refused

| Refusal | Next step |
| --- | --- |
| `Busy` | Close the runner or the other grade journal first. |
| `Storage` | Check free space, owner, permissions and the location of the folder and both databases. Restore a complete trusted backup if damaged. |
| `Version` | Open the journal with the build that wrote it. |
| `Refused(Mismatch)` | Check the locked plan, run, receipt and grade digest. Use the original digest for a regrade. For a conflicting write, inspect the saved grade first. A changed verifier needs its own identity. |
| `Refused(Disagreement)`, `Refused(Unverified)`, `Refused(Unhealthy)`, `Refused(Driver)` | Compare the controls, restore a working driver and repeat the recheck. |
| `Refused(Format)`, `Refused(Blob)`, `Refused(Limit)`, other planner refusals | Check the [suite rules](suite.md#when-something-is-refused) and the schema. For missing or changed evidence, restore the whole folder from a trusted copy. |

Replay checks conclusions against observations. It cannot prove that a trusted driver told the truth or that the host kept every grade. Keep trusted digests separately. The caller supplies the driver and must trust its implementation and its identity. Nothing here confines an arbitrary Rust driver.

## Reproduce

```sh
cargo test --locked -p modernflowbench-core --lib suite::grade
cargo test --locked -p modernflowbench --lib trial::grading
.venv/bin/python -I scripts/check-suite.py
.venv/bin/python -I scripts/check-mutations.py --grading
```

The [compiler check](../scripts/check-types.py) verifies that a caller cannot create a grader with an unchecked driver. The [independent check](../scripts/check-suite.py) derives the example records byte for byte. It rejects unknown versions, missing fields, malformed digests and impossible call counts. The journal tests lose a process during creation and append, then reopen twice. The offline test uses a run with no worker file or broker.

The optional [compiler lab](suite.md#reproduce) builds the same synthetic trials with GCC and compares their grades with the in-process driver.

```sh
cargo test --locked -p modernflowbench --lib suite::lab::grading -- --ignored
```
