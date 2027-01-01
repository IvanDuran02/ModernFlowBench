# Independent grading and offline regrade

[Roadmap](roadmap/README.md) · [Scorer](../crates/bench-core/src/suite/grade.rs) · [Journal](../crates/bench-cli/src/trial/grading/mod.rs) · [Schema](../crates/bench-core/src/suite/schema.json) · [Examples](../crates/bench-core/examples/lock_suite.rs) · [Independent check](../scripts/check-suite.py)

A [trial](trials.md) records what a worker left. A trusted driver builds those files and asks the questions of the frozen case. The scorer compares each answer with the expected text. Only the scorer sees that text. A worker that prints a verdict gets no credit for it.

This is a Rust library. [`bench run`](commands.md#run-the-comparison) grades with its [prepared project verifier](#prepared-project-verifier). The other drivers are for synthetic projects. The scripted parcel driver gives `synthetic` checks. It models rate tables and the help title. It cannot tell whether an arbitrary change to the C source works. Use the compiler lab for that. The [isolated verifier](../crates/bench-cli/src/verifier/mod.rs) gives `external` checks on a dedicated Linux lab host. One fixture compares a C handler's HTTP reply with the records committed by a separate SQLite process. The prepared project verifier runs private probes and named project tests. No driver needs a provider.

## Grade a run

1. Close the runner. Open `trial::grading::Grades` with the private run folder and the confirmed [plan](suite.md). `receipts` lists finished attempts in order. An unfinished one stays where it is until the runner recovers it.
2. Call `Grades::check` with a new stamp and a driver. This repeats the suite controls. The driver must reach the same verdict for every scripted edit, even on rejected cases, and leave out the same cases for the same reasons. An unstable or lost control cannot qualify a driver. Such a plan cannot start a run or launch another worker. You can still recover an existing run if this build supports its setup format. This step leaves the locked plan and schedule alone. To grade between two launches, keep the recheck with `Checked::release`, drop the handle and continue later with `Grades::again`. It takes only the same driver with unchanged tools, and only for this run.
3. Call `Checked::grade` for each receipt. It checks the attempt against the run journal, including its place, launch and requests. It derives the capture and the complete project again. Only the driver that passed the controls can grade these files. Its tools are compared once more before the grade is saved. `Grades::disturbed` names the attempts that [may be graded again](#grading-again-after-other-programs), and `Checked::repeat` does it. This needs a recheck with a new stamp.
4. Keep the grade digest. `Grades::lookup` maps a receipt to the original or to the latest version for a specified regrade driver. `Grades::digests` lists all saved versions. `Grades::reopen` needs only the digest after the store is open. It replays the controls and trial observations and checks the derived records, including the manifests. It runs nothing.
5. For another version, call `Grades::check` again, then `Checked::regrade` with the **original** digest. A regrade is exploratory. It cannot replace the original or become the parent of another regrade. After [repeats](#grading-again-after-other-programs) only the original that counts can have one, and one that can still be repeated has to wait for that. Offline grading has no runner, worker program, broker handle or inference permission.
6. Call `Grades::close(None)` when dispatch is over. It stores a frozen [cell](../plan/m0/01-data.md) for each place in schedule order. **This cancels every remaining place and closes the run to further launches.** A pending attempt or a missing grade blocks closure. Recover the attempt with the runner or finish grading first.
7. To keep a separate exploratory set, regrade every launched attempt and call `close(Some(&driver_digest))`. `Grades::cells` reads a closed set and checks its bytes against the launch journal and replayed grades. The usage and attempt IDs stay the same. Missing regrades never fall back to originals. These records do not select a winner.

Use `Grades::open_existing` to inspect a run without creating a grade journal, installing a schema or adding a record. It takes the run lock and checks the plan first. A missing or empty grade database gives `None`. An installed journal with no grades yet gives a handle. A busy run, a damaged journal and an unknown version give errors. SQLite can roll back an interrupted transaction when opening either database.

For a report after an interruption, recover any unfinished attempt and grade the finished ones. Call `Grades::snapshot(None)` to read the schedule without closing it. With `sealed: false`, an unrun cell means **not run yet**. You can still continue the run. An attempt without a grade shows what can be said without its verifier, as `Grades::unavailable` does, and nothing is saved. That needs one saved original from the run, otherwise the answer is `not graded yet`. A sealed snapshot verifies the stored cells. Named regrades must already be sealed.

When reading a duration, check `CellRecord::paused_ms()` and `CellRecord::pause_reason()` alongside it. Both come from the [trial evidence](trials.md#time-and-pauses) on each replay. The frozen cell JSON still contains the full duration. A positive pause total means the duration includes a pause.

In memory, use `Grader::check` with the locked plan and its run. Pass a reopened `Trial` to `grade`, or the trial and its original `Grade` to `regrade`. Keep the objects of each grade. `Grade::reopen` needs access to both sets for a regrade.

## How a verdict is reached

The driver gets the complete project with the unmanaged edit. It also gets the check IDs, inputs and suite seed. It builds twice from scratch. It must give the same observation both times. Each answer must carry the full check ID in the frozen order. A missing, repeated, extra or reordered ID invalidates the observation. An explicit `None` for a question means the project built but gave no usable answer. For example, the program may have crashed or the requested function may be missing. That check failed.

`Trial::result` applies the edit to a fresh copy of the **complete** project. [Generated files](suite.md#reserve-build-folders) never enter the patch. The scorer checks the patch against the plan again during replay, before handing any source to the verifier. The verifier has no access to the worker's directory. Its limits still apply to the reconstructed source, including unexpected files outside the reserved folders.

After a broken build the driver rebuilds that unchanged project. Its answers must reproduce the baseline observed during the recheck. A missing answer also triggers this comparison, unless the baseline itself lacked any answer. In that case the driver builds the reference edit and must reproduce all its successful answers. A failed control invalidates the grade.

If the worker leaves exactly the same tree as a control, including the no-op, the answers must match that control. Disagreement between complete runs is invalid even if neither run passed. It cannot be retried to obtain a better score.

| Status | Reason | Evidence |
| --- | --- | --- |
| `pass` | `verified` | A capture, a successful build, all mandatory requirements met and all regression checks passing. |
| `fail` | `requirement` | A mandatory requirement lacks a passing answer. |
| `fail` | `regression` | A check that passed on the unchanged project now fails. Every authored regression check vetoes success and counts as major. This reason takes precedence even when new behavior fails too. |
| `fail` | `build_break` | The edit breaks the build twice. Both unchanged builds succeed and agree. |
| `fail` | `task_timeout` | The trial timed out. If it had to wait for its provider, it [got all of that time back](trials.md#time-spent-waiting-for-the-provider). |
| `fail` | `abandoned` | The trial ended as `exited`, `protocol`, `refused` or `unusable`. This follows the recorded `failed` phase. Even a request without prior approval ends as `refused`. Check the grants before launch. |
| `invalid` | `infra` | The coordinator observed a provider limit end a [subscription trial](trials.md#subscription-trials), or it timed out after [waiting longer for the provider than comes back](trials.md#time-spent-waiting-for-the-provider), which is 10 minutes. Only the first case can qualify for a repeat. In a plan of an earlier version nothing comes back, so there any wait excuses a timeout. |
| `invalid` | `grader` | The driver was lost, changed identity, exceeded the answer limits, returned malformed checks or could not reproduce a healthy baseline. Check the driver and its tools. |
| `invalid` | `uncertain` | The driver returned different complete observations or contradicted a calibrated control for the same tree. Inspect the edit for instability. |
| `invalid` | `uncertain` | The trial ended as `out_of_memory`, `unsettled`, `interrupted` or `cancelled` after launch without evidence of a terminal provider limit. Review the [trial evidence](trials.md#how-a-trial-ends). |
| `invalid` | `uncertain` | The edit left after setting [managed changes](trials.md) aside touched a protected path, or the worker exposed a grader marker anywhere in the capture or answer. Quarantine it for independent review under [C10](../plan/m0/02-laws.md) and the [scoring contract](../plan/protocol.md#scoring-contract). The driver never sees this edit. |
| `unrun` | `cancelled` | A place still free at close has no grade, attempts or spend. A `not_started` receipt leaves its place free. |

Pass and fail have `strict_pass` true and false respectively. Invalid has no strict result. The scorer never invents a capture. Without usable checks it records an adjudication, no completion and unknown regression coverage. Drift is `mismatch` if an answer named [another model](trials.md#another-model) than the plan. Otherwise it stays `unknown`, because the agent identity is unverified.

Completion counts the weight of each fully met requirement once, including optional ones, divided by all requirement weight. Every check of that requirement has to pass. Round to the nearest millionth, ties to even. A regression can leave completion at 1,000,000 ppm and still lose. In the [parcel examples](../crates/bench-core/src/suite/fixture.json), the 29 kg limit misses the mandatory 30 kg check. The last edit accepts 30 kg but charges the wrong price for 20 kg. They lose with 0 and 1,000,000 ppm respectively.

## Prepared project verifier

Use this library only for approved synthetic inputs on a dedicated [Linux lab host](prepare.md#review-a-rust-build). It never needs a worker, provider or model. The private [example](../crates/bench-cli/src/verifier/tests/project.rs) uses the `units` Rust library from preparation. This first version takes a Rust library or a native program, with or without [registry packages](#registry-packages), but no services. `review` accepts only the two [Rust recipes of `bench prepare`](prepare.md#review-a-rust-build), one for a library and one for a program. The working directory, the name, the packages and the linker can differ, and the linker has to be one of the pinned tools. **Everything else is refused:** other profiles, features, examples and targets, an alias, another program that starts Cargo, and other build programs such as GCC or make. With those an edit could move the file to a place that the verifier does not know, or put another program there. [Issue #153](https://github.com/IvanDuran02/ModernFlowBench/issues/153) is the place for more recipes. If a new version changes the recipe, prepare the project again, because `review` then refuses the earlier environment. The build folder for Cargo's intermediate files (`build.build-dir`) was such a change. Keep its [prepared record](prepare.md#private-prepared-environment-1) for regrading.

### Registry packages

Pass the archives of the preparation to `Project::open` together with its record, for example `Prepared::packages()` or the `packages` of `Locked::preparation()`. A set that is missing, changed or not expected is refused. The verifier unpacks them once and gives every build and test [the same files as the preparation](prepare.md#unpacked-packages). It needs neither the registry folder nor the cache any more. If one of the files changes while the verifier is open, its observations are lost and the grade is `invalid/grader`.

- **A package that was not prepared.** The build is offline, so the edit gets `fail/build_break`, and the grade [names the package](#say-why-there-are-no-answers).
- **Packages that the edit brings along.** An edit can add a folder with packages and select it in `.cargo/config.toml`. The hidden checks use them, because they are part of the edit. For the [named tests](#add-the-projects-tests) the verifier restores the original Cargo settings, so Cargo finds the prepared packages there. If the code needs the others, the named tests fail. If Cargo cannot even load the project without them, the grade is `invalid/grader`.

### An outdated lock file

A build for a grade never changes `Cargo.lock`. In a trial every `cargo build` brings it up to date without a word. So an agent that edits a `Cargo.toml` and does not run Cargo again leaves a lock file that no longer fits. In a [workspace](prepare.md#a-crate-of-a-workspace) the `Cargo.toml` of any member is enough for that.

Such an edit does not lose for it. After a failed build the verifier asks Cargo whether it would change the lock file. If so, Cargo had refused to start the build. Then it writes the file in a copy of the project, offline and with the same packages, and the verifier repeats the build once with this file. The [named tests](#add-the-projects-tests) use it too. The recorded edit stays as it is. If Cargo cannot write a lock file, for example because a package was not prepared, the build stays broken. The same holds if the edit moves the lock file out of the project with `resolver.lockfile-path`.

### Write a hidden check

1. Choose an interface for the suite. For a Rust function such as `pub fn cost(n: usize) -> usize`, use `Probe::RustFunction("cost".into())`. The generated program parses trimmed input with `FromStr` and prints the result with `Display`, without a newline. For a prepared Rust program, `Probe::Executable` uses its standard input and output directly.
2. Write [case checks](suite.md#write-a-case) with exact input and expected output. For example, if every tenth unit is free at seven points apiece, ten units cost 63 and 21 units cost 133. Use `{"check_id":"many","input":"21","expected":"133"}`. Include boundary inputs and old behavior. A program that only discounts an order of exactly ten must lose.
3. For a different library interface, pass UTF-8 Rust source as `Probe::RustSource`. Include the literal canary of one case in a comment. Use the library as `subject`. Read one question and print values. Keep assertions, expected answers, check IDs and solutions out of the probe. It is compiled as **Rust 2021**, whatever edition the project has. So newer syntax such as `if let … && …` does not work in it. An example for a pair of orders follows.

```rust
// Replace this comment with the case marker.
fn main() {
    let line = std::io::read_to_string(std::io::stdin()).unwrap();
    let mut orders = line.split_whitespace().map(|s| s.parse::<usize>().unwrap());
    let first = subject::cost(orders.next().unwrap());
    let second = subject::cost(orders.next().unwrap());
    print!("{first},{second}");
}
```

For this probe, input `10 21` should give `63,133`. The trusted controller passes the probe to the compiler on standard input in a fresh build sandbox. It never adds the probe to the trial tree or a command line. **Candidate code in the verifier can see the question and may learn the probe.** Keep secrets out. The scorer alone compares answers. Neither the program, a build script nor a test framework can submit a verdict, choose the check ID or see the expected text. A correct transcript establishes the observed behavior on those inputs. It cannot rule out special cases or establish how the answer was computed.

### Check a new function

For a task that adds `discounted(n)`, name it in `Probe::RustFunction` even if the original library only has `cost(n)`. The initial health check builds the project alone. If the project builds but the [probe does not fit its interface](#link-the-probe), the build stays successful and each external question has no answer. A missing mandatory answer loses after the [control checks](#how-a-verdict-is-reached). Both solution controls must compile the probe and answer all questions before the suite can qualify.

All external questions in this suite use one probe. If it needs a missing function, the original cannot answer old questions through it either. Use the project's named tests for old behavior such as `cost(3) == 21`. For independent evidence about that behavior, use an entry point that already exists and can answer both sets of questions, or grade the old interface separately. Never label an unanswered baseline check a regression.

### Link the probe

The verifier compiles the probe against the library that Cargo built. Cargo itself reports [where it put every file](https://doc.rust-lang.org/cargo/reference/external-tools.html#json-messages), including procedural macros for the host and the search paths of build scripts. An edit may add an [explicit target](https://doc.rust-lang.org/cargo/reference/config.html#buildtarget). Cargo then writes to a folder with the name of that target, so the verifier also looks in the one for the native target. If the probe does not link, the compiler tries once more with `-Cpanic=abort`, because an edit can force the library to abort. If that fails too, type checks without a linker decide who is responsible.

| What happened | Result |
| --- | --- |
| Cargo reports no library with the expected name and type. The edit removed or renamed it, or builds only a `cdylib`. | No answers. The checks fail. |
| A program that only loads the library does not pass a type check. | `invalid/grader` |
| The library loads, but the probe does not pass a type check. The function is missing or has another type. | No answers. The checks fail. |
| The probe passes the type check but does not link. | `invalid/grader` |
| Cargo built the library only for another target. | `invalid/grader` |

A correct edit that keeps the interface therefore does not lose when only the separate probe cannot link. The price is that some faulty edits give no verdict. For example, a library that calls an undefined external symbol builds without an error. Its probe cannot link, so the grade is `invalid/grader` and not a loss.

Each question starts the finished program in a new sandbox without the build folder. A program or a probe can need a shared library that only existed there, or a link to one. The verifier therefore asks the system's loader for the program's libraries twice, as `ldd` does: at the end of the build, and in a sandbox like the one for a question, but before any question. If a library or the loader is missing, or if the two answers do not name the same files, the result is also `invalid/grader`. This step does not start the program. Only a library that the program names for [auditing the loader](https://man7.org/linux/man-pages/man7/rtld-audit.7.html) can run code in it, without seeing a question. A static program has nothing to ask about. A program with another loader only needs the same loader file both times. The verifier does not ask that loader for libraries, because it could start the program. If a library is missing then, the program has no answers and the edit can lose.

The verifier does not know which files a program opens by itself while it runs, for example with `dlopen`, nor the folders that `cargo run` adds to the search. Such a program has to work from `/usr`, `/tools` and the project in `/work`. Otherwise its missing or wrong answers count.

A program that Cargo built only for another target is `invalid/grader` as well. A program or probe that is missing, or larger than 64 MiB, is a broken build. The size limit is the same for every arm, and it counts against the edit that exceeds it. The verifier builds Cargo programs and probes without symbols and debug information, which take up most of a debug program. No answer needs them.

Project code can print the same messages as Cargo. They only select paths inside the build sandbox. The worst result is a loss or an invalid grade for that edit. They never supply an answer. All these steps share the time limit of the build. Reaching it is a broken build.

### Say why there are no answers

`Grade::explanation()` returns a sentence for a person in four cases. It is `None` for every other grade.

- **A missing package.** The grade is `fail/build_break`, and Cargo named a package that it could not get. Builds are offline, so an edit cannot add a package that was not prepared. After a failed build the verifier asks Cargo once for the [lock file](#an-outdated-lock-file) and reads its error message. It accepts only a package name of at most 64 ASCII letters, digits, hyphens and underscores that starts with a letter. Any other failure is a broken build without an explanation.
- **A probe or program that cannot run separately.** The grade is `invalid/grader` for one of the reasons above.
- **The edit used up all processes.** The grade is what it would be without the reason, and the sentence says [how many the verifier allows](#when-an-edit-uses-up-all-processes).
- **Other programs got in the way.** The grade is `invalid/grader`, and `Grade::outside()` gives [the reason](#when-other-programs-get-in-the-way) as a value.

**An explanation never decides anything.** The scorer treats these cases exactly like `broken`, `lost` or the same answers without a reason. Comparisons between observations ignore the name and the numbers, and a missing package still needs two healthy builds of the unchanged project to count as a loss. When a solution fails while you import a case, `Rejection::detail` gives the same sentence with the ID of the solution. The frozen suite does not contain it.

### Add the project's tests

For a Cargo integration target `tests/rates.rs`, supply `RustTests` with target `rates` and the complete set of test names, for example `small` and `zero`. In **each** case add `project_tests` to `regression_checks` and `{"check_id":"project_tests","input":"","expected":"ok"}` to the oracle. Only a regression can use this check. Omit the runner and the check together for a suite with only external questions.

Hidden checks build the complete edited project with the usual restoration of managed files. For named tests, `Project::open` first checks the original package in the sandbox. The package at the recipe root must have the named integration target under its own `tests/` folder and a manifest readable by Python 3.11 or later with `tomllib`. If `cargo metadata --frozen` lists a package inside that folder, opening the verifier refuses named tests. [Issue #93](https://github.com/IvanDuran02/ModernFlowBench/issues/93) tracks support for such packages. A fixture named `Cargo.toml` outside the package graph is ordinary test data. Hidden checks can still run without named tests.

The regression run restores the entire original `tests/` folder of that one package, including fixtures, and removes additions there. It restores `.cargo/config` and `.cargo/config.toml` at every depth and follows original file links through their full chains. In a workspace this is the crate that was prepared. The other members stay as edited, with their tests, and so does `src/tests/`. The named tests therefore also show if an edit to another member breaks this crate.

In the selected package manifest the controller restores `[[test]]`, `package.autotests` and every `[[bin]]`, `[[example]]` and `[[bench]]` with a path under `tests/`. Other settings, `Cargo.lock` and `build.rs` stay as edited. A separate sandbox reads a changed manifest. If it needs a replacement, the controller mounts the same read-only version for the metadata check and the test run.

Before compiling tests the verifier asks Cargo to load the restored tree with `cargo metadata --frozen`. If restoration, manifest parsing or this check fails, the whole observation is lost, even if a hidden answer was already wrong. The grade is `invalid/grader`. Examples include adding a required crate under `tests/`, leaving `default-run` pointing at a removed helper and using syntax Cargo accepts but the installed `tomllib` rejects. Moving a declared helper binary from `tests/` to `src/bin/` under the same name can also leave conflicting declarations and give `invalid/grader`. The manifest helper and metadata check each allow 16 MiB of output and share the regression deadline with Cargo tests.

Once the restored tree loads, any unsuccessful test run counts as a regression loss after the [control checks](#how-a-verdict-is-reached). A correct implementation can lose if the edit removes a development dependency or a feature listed in the original test's `required-features`. It can also lose if compilation needs an `[env]` setting added to `.cargo/config.toml`, or if a program or build script needs a new file under `tests/`. Restoration removes those additions.

Inspect `Grade::changed_manifests()` for changes to files named `Cargo.toml` and their original link destinations. This list comes from the recorded edit, so it can include restored fixtures. Only the author's [protected rules](suite.md#write-a-case) quarantine an edit to tests.

The runner uses `cargo test --frozen --package <id> --test rates` with the selected package's full ID from Cargo metadata. This distinguishes a dependency with the same name. It uses one job, the build's `--config` pairs and the standard Rust test harness with one test thread. It requires success and a complete, ordered run with the exact names, no ignored or filtered tests and no extra output. Use plain test names even for `#[should_panic]`. For Rust library probes and project tests, the controller sets the Cargo development and release profiles to unwind on panic and turns off link-time optimization for all arms. Custom harnesses and tests embedded in implementation files are outside this rule.

The hidden build still reads the edited Cargo settings. Only the folders for output are fixed. An edit can set `build.build-dir`, even to a folder in the read-only source, and Cargo still uses the private scratch space. Cargo builds the package whose `Cargo.toml` lies in the working directory of the recipe. An edit that deletes this file loses with `fail/build_break`, also if a parent folder has a package with the same name. An edit can still make this file point to other code of the project, for example with `path`, or select another package with a `[workspace]` table. That code is graded then, because it is what the project builds now.

This evidence has **`co_resident` assurance**. The project controls code in the test process. It can alter behavior under test, redirect a target or imitate a transcript. The named tests can veto a pass and cannot earn one on their own. Cover important regressions with additional `external` questions. These still compare actual answers outside the sandbox even if project code prints a passing test report.

### Approve and run

Call `verifier::project::review` with the prepared record, probe, optional regression target, build limits and timeout in seconds per question. Review the document privately with the corresponding record and source. Give `Project::open` the approved digest, the same tree, installation, record and settings, a [private store](suite.md#reopen-and-recheck) and reserved capacity. The controller verifies the installation by contents at open and checks metadata around each service. Use this driver for suite validation, preflight and [grading](#grade-a-run). The locked suite pins the original verifier. After reopening, `Locked::verifier_inputs()` returns the complete original tree and the private verifier document. A different approved verifier needs its own control recheck and can only append exploratory regrades. For a [prepared suite](suite.md#use-a-prepared-project) it has to name the same record. No command dispatches this path automatically.

Each observation stages one read-only [suite-sized project](suite.md#limits) at a time, including relative file links. Budget separately for the source copy, filesystem metadata and controller memory. Service scratch is a fresh bounded memory filesystem. The networkless build returns at most 64 MiB of executable. Bubblewrap and the observer keep copies of it within the limits of the service, and copying it counts against the time of each question. At 512 MiB, a program of 60 MiB could not use another 300 MiB, while one of 15 MiB could use 400 MiB. The controller also claims the disk space, files and folders of the [unpacked packages](prepare.md#unpacked-packages) for every sandbox. Every question starts a new sandbox. Each input and response has a 64 KiB limit, with up to 1,000 questions and equal shares of a 7 MiB budget for JSON-encoded answers. Large answers cannot displace later ones. Test output stops at 1 MiB. No project diagnostics go to logs. The host, ambient system files and installation must meet the [same trust assumptions as preparation](prepare.md#which-tools-are-pinned).

The build and each question get independent deadlines. The service budgets the build limit and the full limit for every question. It also allows five seconds per question for the observer to resume after CPU throttling and reap the sandbox. Before the next clock starts, the observer checks that it is the only task left in the service. Individual deadlines stay fixed. The separate regression build and run get one build limit together. The outer service limit includes five seconds for startup and five for collection and shutdown. Its client gets five more seconds. None of these allowances increases the time available to project code.

**A program that is slow to stop still had its time.** The observer shares its processor time with the program, and a hang with a thousand busy threads can make the end take long. So every program in the sandbox has the lowest priority (`nice` 19), which only orders the processes of this one service. The observer starts the clock before the program and ends all its processes at once. If that still takes more than the five seconds, all questions of a build share another minute. Only a sandbox that is not gone by then loses the observation. We measured the time from the limit until the sandbox was gone, with 2 and 24 processors and a quota of one:

| Program | Without this | With it |
| --- | --- | --- |
| 900 busy threads | 0.5 to 8.8 s | 0.2 to 1.3 s |
| Starts busy threads without end | 1.3 to 32 s | 0.3 to 4.4 s |

The sandbox has a higher out-of-memory kill priority than the outside observer. If a confirmed launch loses its exit report, a new kill at the service's own memory limit counts as a missing answer. Without that evidence, the missing report is a verifier fault. A timeout, crash, denied task, excessive output or missing test result during a check gives no answer. Two matching observations and a healthy contemporaneous control are required for a loss under [C07](../plan/m0/02-laws.md). A confirmed broken build gives `fail/build_break`. Different observations give `invalid/uncertain`. Lost service evidence, a changed tool or a failed health check cannot count against the agent.

`Project::strict` is for the example edits of a suite, as in [`bench suite validate`](commands.md#try-the-cases). There a timeout, a kill for memory or a denied task loses the whole observation, because it says nothing about what the checks can do. `Rejection::detail` names the limit.

### When an edit uses up all processes

A build, a test run and every question may have at most 1,024 processes and threads at the same time. The example for `bench plan` does not give an agent more, **so an edit has at least as much room in its grade as when the agent tried it.** If you allow your agents more, that no longer holds. If the verifier refuses one more, the build or answer does not count, also if the program goes on without it. This can lose, like a program that uses up its own memory, because only the edit itself can need that many. Two matching observations and the healthy control at the same limit are still required.

**The grade never hides it.** `Grade::explanation()` says that the edit used up all processes and threads, for a missing answer and for a build. An `invalid/grader` names it as well, for the edit or for the control, unless it has a more direct cause such as load from other programs. The evidence has the number in an [`observation-2`](suite.md#private-formats), and the report of a run through a subscription [counts these places](report.md#limits-of-a-run) for every arm. If only one of two observations has this reason, the grade is the same as without it and still names it.

**Before, the limit was 48 and at most 64, and that could cost a correct edit its grade.** We measured edits that gave only correct answers, on a computer with 24 processors:

| Limit | What the edit starts | Grade |
| --- | --- | --- |
| 48 | 2 threads, or one for each of the 24 processors | pass |
| 48 | 60 threads | `fail/regression` |
| 48 | 60 threads in its build script | `fail/build_break` |
| 24 | One thread for each of the 24 processors | `fail/regression` |
| 1,024 | 60 threads, in the program or in its build script | pass |

Many programs start one thread per processor. So with a low limit the same edit can pass on a small computer and lose on a large one. The builds themselves need few: a workspace with 58 packages needed at most 15, because Cargo gets one job.

**Older suites and environments stay valid.** Only the maximum and the default changed. So their bytes and digests are the same, and they keep the limit that is written in them.

**A limit above the service leaves no trace.** If a container or the limit of the whole user session refuses a process, the service's own counter stays at zero, and the edit looks like one that fails by itself. In a test with nine such refusals it stayed at zero. That is why every build and grade starts only when [all 1,024 are free](commands.md#prepare-a-discovered-project) on the computer and in the groups that it runs in. Do not start other programs there that could use them up. The process limit of your user (`ulimit -u`, or `LimitNPROC` in systemd) is [not checked yet](https://github.com/IvanDuran02/ModernFlowBench/issues/298). By default the kernel sets it to half of all threads that the computer allows.

### Where the sandbox of the agent is different

The agent, the preparation and the grade have the same `/usr`, tools, packages, names for `localhost`, kinds of sockets and refused system calls. They also have the usual device files: `/dev/null`, `zero`, `full`, `random` and `urandom`, and `/dev/fd`, `stdin`, `stdout` and `stderr`. Nothing can be added to `/dev`. These files belong to the computer, so a program could leave the time at which it touched one. The verifier therefore touches all of them before it starts the next program.

**Before, the preparation and the grade only had `/dev/null`.** A correct edit that opened `/dev/urandom` worked for the agent and lost with `fail/build_break` or `fail/regression`. A program that uses random numbers must still give the same answer twice.

These differences remain:

| | Agent | Preparation and grade | What it means for an edit |
| --- | --- | --- | --- |
| The project in `/work` | Takes files | Read-only | A build script that writes next to the source breaks the build. Cargo has [`OUT_DIR`](https://doc.rust-lang.org/cargo/reference/build-scripts.html#outputs-of-the-build-script) for that. A program or test can only leave files in `/tmp`. |
| `/dev/shm` | A folder of its own | Leads to `/tmp` | Shared memory works. Its files count towards the same limit as those in `/tmp` and disappear with them before the next question. But both are one folder: an edit cannot create the same name in both, and it finds files of others there, such as the output of Cargo. |
| Terminals | Can open new ones with `/dev/ptmx` | None, and no `/dev/tty` | A program that needs a terminal fails. All programs of the computer share a fixed number of them, and what is written there does not count towards the memory limit. So the verifier has none. |
| Memory, files and time | The limits of the run | The [limits of the verifier](commands.md#the-file-authored-cases-1) | An edit that needs more in its grade than the verifier allows gives no answer. |
| `HOME` | `/home` with the files of the arm | `/tmp` | Both take files. |
| Other variables | Those for a [supplied Cargo](trials.md#tools-of-a-prepared-project) and for OpenCode | Cargo gets its linker as an argument | Only a build script that asks for one of them notices. |
| `/proc` | [A short list](trials.md#what-a-worker-learns-about-the-computer) of files and folders | Everything except kernel keys | None. Whatever works for the agent is there. |
| Name of the computer, user and `/sbin` | `sandbox`, 1000 and a link to `/usr/bin` | The real name, your own number and no `/sbin` | Only an edit that asks for one of them notices. |

If the original project needs something that is missing here, `prepare` or `suite validate` already fails. So only look for these differences in what a task asks for.

### When other programs get in the way

Time limits are wall time, so other programs can make a correct solution miss one. They can also use up the memory that it needs. **Neither counts against a solution.** The observation is lost, the grade is `invalid/grader`, and the same trial can be graded again when the computer is quiet. `bench run` [does that by itself](#grading-again-after-other-programs).

| `Grade::outside()` | When |
| --- | --- |
| `Processors(n)` | A time limit stopped a build, a test run or a question, while others used `n` percent of all processors. That is more than a tenth of them and more than half of one. |
| `Memory` | The kernel killed a program for lack of memory, but the service had not reached its own limit. |

- **Other programs** count at once, also those that you started next to `bench` in the same terminal. A project cannot start or ask any of them. In a virtual machine the time that its host took away counts too. Only the time of the stopped build, test run or question matters.
- **Work that a project can cause itself** counts only if it goes on without the project. The kernel charges packets to nobody, a crash keeps the crash handler among the system services (`system.slice`) busy, and `bench` itself and the service managers work for every sandbox. If the load is only above the limit together with this work, the verifier stops the program, waits half a second and then measures at most two half seconds. If one of them is quiet, the load ended with the program and is no excuse. After a program whose processes crashed all the time with 20 MiB each, the crash handler was quiet after one second.
- **A solution that hangs** gets the same grade on a busy computer, because nobody can tell it from a slow one there. On a quiet computer it loses. That also held for every program with which we tried to cause load, for example with packets or constant crashes, on one computer with 24 processors. A project that still finds a way, such as work that goes on for more than a second after it, or a virtual machine whose host takes away time because the project asks for so much, gets `invalid/grader` instead of a loss. It never gets a pass.
- **The rule never looks at an answer or at the arm.** It applies when a limit stops a program, for solutions and controls alike. An answer in time always counts, also on a busy computer.
- **If the service also reached its own memory limit,** the missing answer counts.

**Packets that nobody reads can take the verifier's own report with them.** The kernel lets their buffers grow above the memory limit, and it took up to a quarter of a second to free them after the program was gone. If they fill the limit, the kernel can kill the observer in that time, because no other process is left. The grade is then `invalid/grader` without a named reason. **In a comparison such an edit drops out as invalid instead of losing.** The report counts it as invalid in its arm. It never gets a pass.

This needs a whole memory limit full of packets, and it depends on the receive buffer of a socket (`net.core.rmem_default`, or what the program asks for). At a limit of 512 MiB, 900 sockets with 208 KiB each held 183 MiB, and nothing was lost. With 1 MiB each, as on GitHub's runners, they held 900 MiB, and the observer was killed. [Later the observer gets its own memory](https://github.com/IvanDuran02/ModernFlowBench/issues/316).

**Set each time limit to at least three times what the slowest correct solution needs on a quiet computer.** [`bench suite validate`](commands.md#when-a-time-limit-is-too-tight) warns if an example shows that a limit is lower. A tenth of the processors can already slow a solution down without making the grade invalid. On 24 processors that was up to 36% for mixed work and 2.7 times for a program that only moves memory while another one does the same. A busy disk matters only for a build whose tools are no longer in memory. There the first one took 3.9 instead of 0.5 seconds.

**Memory that runs short without a kill has no rule of its own.** We filled a limited group of 900 MiB with the files of other programs. A program with 300 MiB and a small build then took at most 0.15 seconds longer. A time limit chosen as above makes up for that. We did not test a computer that moves memory to swap, so do not grade on one that does.

**If the kernel does not count kills or processor time** for the service, the observer stops, and the grade is `invalid/grader`. It never guesses.

**Three cases that nobody notices:**

- Load from the kernel or a system service that ends, or pauses for about half a second, within one and a half seconds after the limit, in both observations. Containers of Docker usually run among the system services too, so stop them before you grade.
- A project test that measures time itself can fail under load. Do not select such a test for a task.
- If a container or the whole user session has its own processor limit, other programs in there can use it up and still stay below a tenth of the computer. Grade without such a limit.

A guard like `earlyoom` or `systemd-oomd` kills without the kernel's record, so such a kill can still look like a crash. Do not grade while one of them is [stopping programs](commands.md#try-the-cases).

### Grading again after other programs

`bench run` and `bench resume` grade an attempt again if `Grade::outside()` of its latest grade is set. **The rule is fixed in the program and the same for every arm.** The approval of a run names it before the first launch.

- **Only the reason and the number of grades decide.** Nothing that decides sees the verdict, the text, the place or the arm. A repeat can turn out as a pass, a loss or `invalid/grader` like any other grade.
- **At most three grades for each attempt,** the first one included. Only a saved grade counts. Nobody sees the result of a grading that was interrupted, so it isn't counted. If other programs get in the way of the third one as well, the place stays `invalid/grader` and the run closes.
- **The repeats come last.** They start after the last launch, or once nothing more may be sent for the run. So nobody can stop launches because of them. All such attempts first get their second grade, in the order of the plan. Those that still need it then get their third. Before that, the screen only says that some results are graded again, without a number, a place or an arm.
- **Each round looks at the controls again** and first waits until other programs use no more of the processors than the limits above, over one second. It waits for at most ten minutes in each round and then grades anyway. An answer in time also counts on a busy computer. As before every other grade, it waits without a limit until enough memory is free.
- **Nothing is replaced.** Each repeat names the grade before it, and all of them stay in the journal. The last one counts.
- **The report shows for each arm** [how many attempts were graded again and how many have no verdict](report.md#fields-of-private-report-2) because of other programs. A slow solution reaches a limit under load more often than a fast one, so these places are not missing by chance.

**If a tool changes during a grade,** that grade isn't saved, also if the tool is put back in time. The run stops and names the tool. `bench resume` grades the place once the tool is back. Until then `bench report` shows all other results and this place without a verdict. A whole folder of tools that is moved away and back within a moment is an exception. If it is missing just when `bench` compares the tools, the grade can still be saved as `invalid/grader`, and the place then stays without a verdict. If it is back before that, nobody notices, and the grade is saved as usual. Do not update the system before the run is closed, because the repeats come last.

## One grade per scheduled place

The subscription runner keeps [each attempt](trials.md#subscription-trials) in the run journal. The subscription formats and `paired-subscription-1` are fixed, except `trial-3`, which [becomes fixed in M3.7](trials.md#private-formats).

A subscription run allows one repeat of a place when the plan permits it and a provider limit observed by the coordinator ended the original attempt. Both launches need grades. Each keeps its own trial, window, usage and activity. If the allowance ran out, the repeat must belong to a new window of the same account. Closing before a repeat leaves the original `invalid/infra` result. A later place cannot take the repeat's turn.

`paired-subscription-1` keeps both attempt IDs in order, uses the repeat's grade and adds both attempts' durations and token totals. A missing part keeps the total unknown. An attempt with only refused or unsent calls, or no calls at all, contributes zero tokens without changing the reason for a missing total. A measured zero on an accepted call counts as known. A partial total stays partial, even if the other attempt reported no usage.

In the [independent example](../scripts/check-suite.py), the original attempt lasts 2 seconds including 1 second of waiting. After 60 seconds away, the repeat takes 3 seconds and fails. This is **one scheduled failure lasting 5 seconds**. The 60-second gap remains in `trial-3`. Three accepted calls each used 8 input and 4 output tokens. The two refusals leave the totals at 24 input and 12 output tokens. Cached input and reasoning remain unsupported.

Both reducers use the same [paired arithmetic](../crates/bench-core/src/score.rs). All frozen `paired-1` vectors apply to both. A normal subscription analysis is descriptive. Its locked protocol does not make it exploratory. Offline regrades remain exploratory.

## Isolated verifier

The `parcel` and `rewards` recipes passed on Arch Linux with GCC 16.2.1 and on [Ubuntu 26.04 with GCC 15.2.0](https://github.com/IvanDuran02/ModernFlowBench/actions/runs/52543437480), both on x86-64. No other system was tested.

The script of the sandbox is part of the verifier pin. Grades from before the Ubuntu and link checks keep their old `script_digest` and still open. A new grade of the same edit gets the new one.

Only run it on an approved, disposable host. Use the [compiler lab prerequisites](suite.md#reproduce) and a Python build with SQLite. Select `Verifier::new(Recipe::Parcel)` or `Verifier::new(Recipe::Rewards)` yourself. Neither the worker nor the repository supplies commands. The trusted Rust controller passes project files, inputs and the seed to a transient user service. It keeps check IDs, expected answers, verdicts and the journal outside the target.

[Bubblewrap](../crates/bench-cli/src/verifier/sandbox.py) gives the compiler a read-only project, read-only `/usr`, private scratch space and no outside network. Of the device files it only has `/dev/null`, and it has neither `/proc` nor `/tmp`. It has no access to kernel keys of the user, the log of the kernel, `perf` or io_uring, and the system call `socket` can only open Unix, IPv4, IPv6 and Netlink [sockets](prepare.md#review-a-rust-build). Each question starts a new sandbox with just the program and its input. The controller requires a launch and exit report. It collects at most 4 MiB of executable and 64 KiB of answer per question. A malformed collector reply or absent service report is lost evidence. An invalid program response is a missing answer. The build has 20 seconds and each program has 2 seconds, 96 MiB of address space per process and 16 MiB of scratch. The whole service shares the limits below. A project can exhaust those limits and cause a lost observation. Report retry counts with exploratory results. The client uses a 65 second deadline and a reply limit of 8 MiB. A unit named `mfb-verify-<random>.service` expires even if its caller dies.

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

| Field of an evidence document | Meaning and units |
| --- | --- |
| `format` | `grade-evidence-1` for a scripted driver or `isolated-grade-evidence-1` for a pinned external verifier. `isolated-grade-evidence-2` has the same fields and at least one call with an `observation-2`. Without one, the bytes stay the same as before, so older grades still open. |
| `attempt_digest` | SHA-256 of the attempt record. It binds the run setup, scheduled place and trial evidence. |
| `recheck_digest` | SHA-256 of the suite with the new control evidence. Its index supplies the driver identity, seed and stamp. |
| `original_digest` | For a regrade, the SHA-256 of the original grade that it belongs to. `null` for an original, [repeated or not](#grading-again-after-other-programs). |
| `calls` | In order, two observations and up to two unchanged builds. Empty for an adjudication without a test. `null` if the identity changed or the answers could not be stored within the limit. `isolated-grade-evidence-2` always has at least two. |
| `calls[].request_digest`, `calls[].seen_digest` | SHA-256 of the array of tree digest, queries and seed, and of the private [`observation-1` or `observation-2`](suite.md#private-formats) document. |

For isolated checks the grade's `verifier_digest` must also resolve to a `verifier-1` or `verifier-2` document in the manifest. Its SHA-256 must match the identity used for the controls. The host checks the pinned files for replacement or changes before and after each observation.

| Field of `verifier-1` | Meaning and units |
| --- | --- |
| `format`, `recipe`, `isolation` | `verifier-1`, either `parcel` or `rewards`, and `bubblewrap`. |
| `script_digest` | SHA-256 over the controller script, service settings and Rust verifier sources that prepare requests, check tools and interpret replies. |
| `toolchain_digest` | SHA-256 over the ordered file hashes in the [tool list](../crates/bench-cli/src/verifier/tools.rs). |
| `memory_bytes`, `tasks` | 268435456 bytes, no swap, at most 32 tasks. |
| `timeout_seconds`, `cpu_percent` | 60 seconds of wall time and 100 percent of one CPU. |

| Field of `verifier-2` | Meaning and units |
| --- | --- |
| `format`, `isolation` | `verifier-2`, `bubblewrap`. The document is also inline as `verifier` in [frozen-suite-2](suite.md#private-formats). Its SHA-256 equals the suite's `driver_digest`. Older verifier documents and grades reopen with their original digests. |
| `snapshot_digest`, `prepared_digest` | SHA-256 of the full original source inventory and the reviewed prepared record, including recipe and installed tool identities. |
| `script_digest` | SHA-256 covering the preparation launcher, project controller, compiler helper and outside observer. |
| `probe` | `"executable"`, `{"rust_function":"cost"}` or `{"rust_source":"…"}`. Names are ASCII Rust paths up to 256 bytes. Source is 1 to 65,536 UTF-8 bytes. |
| `regression` | `null` or one Cargo integration `target` (1–128 ASCII letters, digits, hyphens or underscores, no leading hyphen) and sorted `names` (1–1,000 distinct ASCII Rust paths). |
| `limits.memory_bytes`, `limits.scratch_bytes` | 64 MiB through 64 GiB RAM including scratch, no swap. Scratch from 1 MiB through the RAM limit. Both values must be multiples of 4,096 bytes. Preparation defaults to 512 MiB RAM and 256 MiB scratch. |
| `limits.tasks`, `limits.cpu_percent`, `limits.timeout_seconds` | 8–1,024 [processes and threads](#when-an-edit-uses-up-all-processes), 100–6,400 percent of one CPU, 1–3,600 seconds per build or regression run. Defaults 1,024, 100 and 30. Same for every arm. Suites from before the higher limit have at most 64, usually 48. |
| `question_timeout_seconds` | 1–3,600 seconds for each external question. The example uses 2. |

The frozen [grade](../plan/m0/schemas/local.schema.json) points to this document through each check, or through `adjudication_digest` without checks. Its ID starts with `grade_` and the first 32 hex digits of the evidence digest. The manifest names the capture or attempt, the rechecked suite and any original grade. The manifest time is the stamp of the recheck in Unix milliseconds. The driver identity is its SHA-256 over the build, toolchain and limits.

The [version 3 journal](../crates/bench-cli/src/trial/grading/v3.sql) is a separate `grades.sqlite3` in the locked run folder. This preserves the trial schema. It adds to [version 2](../crates/bench-cli/src/trial/grading/v2.sql) that an original can have [successors](#grading-again-after-other-programs). The database refuses a fourth original for an attempt and a successor of any grade whose reason is not `grader`. Opening also checks that other programs were the reason of each repeat. A journal of version 2 still works for everything else, but its originals never get a repeat. The unpublished version 1 is refused. One transaction appends the objects and index row for a grade. Another writes all cells for one analysis, with their positions and selected grade digests. Original grades use one driver for the whole run. Each launched attempt has one original that counts. A later driver gets a separate regrade for that original. All originals remain readable, also after an invalid verdict.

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

The prepared Rust labs use the [preparation prerequisites](prepare.md#review-a-rust-build). The library lab grades the original, an incomplete discount, two solutions, a regression and edits to tests and the manifest. The source probe lab runs twice on 20,000 entries totaling 96 MiB, with two relative links. The executable lab checks a crash after printing success and excessive output. The library lab also checks memory pressure during a build or a question. Two more labs cover Cargo profile settings and declared tests, and a task adding a new function. One lab follows 60 CPU-bound questions with a fast one under the same service quota. At the 64-task ceiling and the 100 percent CPU floor, one lab alternates busy and fast questions. Another checks that a hanging mandatory question and a hanging project test each lose with a three-second build limit and one second per question. It measures that both reach their limit and that an early exit does not. Two labs cover [other programs](#when-other-programs-get-in-the-way). One grades a slow correct solution and hanging ones, with all processors busy and with a quiet computer. It also checks that an optional question and a program that hang lose only their own answers. Nothing else may run next to it, nor next to the labs that measure a time limit. In the other lab, a group with limited memory leaves too little for a program. The test restoration labs cover edits to helpers and fixtures, moved targets, renamed and removed workspace members, missing development dependencies and unsupported layouts. Qualification checks cover packages inside tests, unreadable manifests and a procedural macro with an explicit target. Three more labs cover the [link rules](#link-the-probe) for libraries and programs, including static ones, and the packages that Cargo names. Another grades edits that add a macro, an explicit target and another build folder, each alone and together, with correct and incorrect code. One lab deletes the `Cargo.toml` of the graded package, while a parent folder has a correct package with the same names. Four labs cover [registry packages](#registry-packages): a library graded from its reopened suite after the archives are gone, edits that use other packages, a package that makes the debug program large, and as many packages as possible. The path dependency lab builds a library with two local dependencies and checks an edit that introduces them. A separate lab tests a correct edit and a regression when the package depends on an older version of itself. Run the labs in release mode.

```sh
cargo test --locked --release -p modernflowbench --lib verifier::tests::project -- --ignored --test-threads=1
```

The optional [compiler lab](suite.md#reproduce) compares GCC grades with scripted grades. The comparison wrapper keeps synthetic assurance. The second lab exercises the pinned verifier, including false success, duplicate writes, a forged audit field and an unexpected database exit.

```sh
cargo test --locked -p modernflowbench --lib -- --ignored --test-threads=1 suite::lab verifier::tests trial::grading
```
