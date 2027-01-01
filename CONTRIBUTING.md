# Contributing to ModernFlowBench

M2 adds local preflight, a [synthetic provider broker](docs/broker.md), [offline adapters](docs/adapters.md), a [synthetic supervisor](docs/supervisor.md), a [suite planner](docs/suite.md), [confined trials](docs/trials.md), [independent grading](docs/grading.md) and [shared admission](docs/admission.md) to the trusted offline demo. See the [M0 freeze](plan/m0/README.md) for the four contracts and the [roadmap](docs/roadmap/README.md) for what works today and what comes next. See [preflight](docs/preflight.md) for current capabilities.

## Development setup

Use Linux or WSL2 with procfs, openat2, Git, Bash, GNU coreutils, util-linux, a C toolchain for bundled SQLite, Python 3.10+ with venv and pip, and [rustup](https://rustup.rs/) or a current stable Rust toolchain. We test with Python 3.14 in CI. For contributions, clone your fork instead and branch from the latest `main`.

```sh
git clone https://github.com/IvanDuran02/ModernFlowBench.git
cd ModernFlowBench
cat setup
./setup
```

The same script runs on a fresh checkout and on subsequent visits. It checks prerequisites, asks before adding a missing toolchain or components through rustup, creates or reuses the ignored `.venv`, installs the checker dependencies there and runs the Rust, frozen specification and end-to-end CLI checks. It does not use sudo or edit your shell profile. Declining a required tool stops setup. Install it yourself and rerun `./setup`. Without an interactive terminal, provision Rust, rustfmt and Clippy beforehand.

If `python3 -m venv` fails on Ubuntu, check that `python3-venv` is installed. Setup leaves incomplete environments in place for inspection. If the fresh-checkout command fails after cloning, switch to the new checkout and rerun `./setup`.

### Run checks separately

After setup, run the following checks from the checkout root. For a manual setup, provision Rust with rustfmt and Clippy, run `python3 -m venv .venv` and then `.venv/bin/python -m pip install -r requirements-dev.txt`.

```sh
./scripts/check-rust.sh
PATH="$PWD/.venv/bin:$PATH" ./scripts/check-spec.sh
.venv/bin/python -I scripts/check-workflows.py
.venv/bin/python -I scripts/check-types.py
.venv/bin/python -I scripts/check-mutations.py --check-catalog
.venv/bin/python -I scripts/check-mutation-shards.py
.venv/bin/python -I scripts/check-linux-labs.py
.venv/bin/python -I scripts/check-suite.py
.venv/bin/python -I scripts/check-prepared.py
.venv/bin/python -I scripts/check-activity.py
.venv/bin/python -I scripts/check-report.py
.venv/bin/python -I scripts/check-report-command.py
.venv/bin/python -I scripts/check-prepare-command.py
.venv/bin/python -I scripts/check-suite-command.py
.venv/bin/python -I scripts/check-demo.py
.venv/bin/python -I scripts/check-routes.py
.venv/bin/python -I scripts/check-ledger.py
.venv/bin/python -I scripts/check-scan-memory.py
.venv/bin/python -I scripts/check-preflight.py
.venv/bin/python -I scripts/check-stages.py
```

The preflight test uses synthetic repositories and a pseudo-terminal. Add `--large` for an optional 100,000-file test on disposable storage. It builds a Git index as well as a working tree. Each large scan must stay below 256 MiB. The check samples the scanner’s own high-water mark in Linux procfs every five milliseconds. Memory used by Git or the Python driver is separate. If your temporary directory has a small quota, select a larger trusted volume with `TMPDIR=/var/tmp .venv/bin/python -I scripts/check-preflight.py --large`. The Python ledger check uses the v1 design fixture with SQLite 3.37 or later. Workspace tests exercise new v3 broker ledgers and reopen v2 ledgers in private temporary directories. The [separate worker test](docs/broker.md#evidence-and-limits) needs an isolated Linux lab and is opt-in. The [M2.8 admission library](docs/admission.md) lets independent scripted runs share one Linux resource pool. The [supervisor tests](docs/supervisor.md#reproduce) require Linux procfs and a temporary filesystem supporting anonymous inodes, hard links, `RENAME_NOREPLACE` and a reported inode capacity. A filesystem reporting zero total inodes is unsupported. Set `TMPDIR` to a trusted compatible volume for these tests. The isolated GCC build, the [sandbox for trials](docs/trials.md#reproduce), [KVM probes](docs/vm-lab.md) and [two-stack lab](docs/environment-lab.md) are opt-in. Ordinary CI tests the environment graph and synthetic device slot without starting services. The optional [provider and VM lab](docs/roadmap/feasibility.md) is separate and never runs in setup or ordinary PR checks.

The Rust script checks formatting, runs Clippy with warnings denied, runs workspace tests and builds the release binary and libraries. Use `cargo fmt --all` to fix formatting and `cargo test --locked --workspace` for a quick test cycle. Commit Cargo.lock changes with dependency updates.

The specification script checks the frozen file digests, schemas, example records, answer keys and links. A checksum failure means the snapshot differs. Inspect `git diff -- plan` and check line endings first. Never rewrite expected results just to satisfy an implementation.

The demo check runs the release binary in a temporary home with an empty tool path. It validates the JSON, XML, permissions, refusal cases and stored manifests. CI also runs an instrumented browser test. To run that test locally, set `BENCH_TEST_BROWSER` to your installed Chromium-based browser.

```sh
BENCH_TEST_BROWSER=google-chrome cargo test --locked --lib -p modernflowbench render::instrumented_hostile_report -- --ignored --exact
```

The workflow check keeps pull requests away from keys, from write access and from our own computers. It allows only listed events, GitHub's Ubuntu runners and rights to read, and refuses every mention of a secret. One workflow can follow a run of a pull request with a right to write: [Alert](.github/workflows/alert.yml), which opens issues. The check requires that it skips pull requests, writes nothing but issues, uses no action or container and gets only the name and the link of the run. What its script does is for the review. A pull request can change a workflow and this check too, so the check only makes such a change visible in the review. **The protection itself is that this repository has no secret and no runner of its own. Keep it that way.** Real model calls need a person at a terminal and never run in CI.

The type check compiles the lifecycle examples with the public library and checks the exact Rust diagnostics. The suite check derives every record of the example suite and plans in Python and compares them. The [activity check](docs/roadmap/activity.md#private-activity-1) reconstructs the example documents and counts individual milliseconds in Python. Both implementations must match the same digests and hand calculations. The [report check](docs/report.md#independent-check) compares twenty-five private exports with a Python calculation from the trial and grade journals.

Run `.venv/bin/python -I scripts/check-mutations.py` to check all known mistakes locally. This offline check puts mistakes back into temporary copies of the sources, one at a time per copy. Each one must compile and fail its designated test or check. Before that, these tests and checks must pass on the unchanged copy, so a test that is missing or always fails cannot seem to catch a mistake. Only [setup](setup) runs the whole suite. GitHub runs it in two jobs, the tests and everything else, on every pull request and after every merge. When changing those expressions, update the corresponding mutation in the same PR. A mistake may take three minutes, and each run on the unchanged sources before it ten. It runs up to four builds at once. One share with four workers peaked at about 3.8 GiB in `/var/tmp` when sampled every three seconds. Allow at least 6 GiB of free space there and more for larger builds. Set `TMPDIR` to use another disk.

The [goal](https://github.com/IvanDuran02/ModernFlowBench/issues/67) is under ten minutes from push to the final check, including the wait for runners. Setup checks every target and test name. A pull request replays what belongs to its changes, and the full list runs on `main` twice a day.

**On a pull request** CI compares both sides of the tested merge, item by item: functions, methods, types and modules. What was deleted counts too. Comments, layout and the order of items do not. In Python the order of statements outside functions and classes counts. It replays:

- new and changed entries
- entries whose own place is in a changed item
- entries whose test is in a changed item, or is a script or an integration test that changed
- all entries of a file, as source or test, if anything in it can depend on the change: a `use` or `mod` line, a constant, static, type alias or macro, an attribute of the file, an item that is gone from the top level, or a file that the comparison cannot read
- 64 entries drawn at random from the rest, with at least one for each test file that changed, that uses a changed helper, or that tests something near a changed file without entries, such as a schema. `TEST_USERS` in [check-mutations.py](scripts/check-mutations.py) lists who uses the helpers of which file. Setup compares that list with every `tests::` path in the Rust sources and names what is missing.

Some changes can weaken tests anywhere: Cargo files, the toolchain, Python requirements, workflows, `plan/`, shared fixtures and helpers, `TEST_USERS`, and files under `crates/` with no entries in any folder above them. Then three evenly spaced entries of every test file run as well, about 330 in total.

The number of the run is the seed of the draw. The report names it, and a rerun repeats the same selection. To repeat it locally, check out the tested merge and run `GITHUB_EVENT_NAME=pull_request GITHUB_RUN_ID=<number> .venv/bin/python -I scripts/check-mutations.py --shard 1`. A drawn entry that escapes fails the check like any other. If it escapes on `main` too, open an issue and fix the test, in the same pull request if that is small. **Never push again only to get another draw.**

Only a change that can break the check itself runs the full list on a pull request: code in `check-mutations.py` outside its entries and `TEST_USERS`, `changed_items.py`, `check-mutation-shards.py`, `ci.yml`, a missing test or an unknown base.

**The risk:** these rules follow the text of a change and not its effects. We tried them on the ten runs of pull requests that had failed in this check by 1 January 2027. Seven of these named 20 mistakes that had escaped. The rules pick 19 of them without the draw. 20 is a lower bound, because a job then stopped at its first escape. The missed one came with [#264](https://github.com/IvanDuran02/ModernFlowBench/pull/264), which made the coordinator listen during a call. From then on somebody always read from the relay, so a test in another file no longer noticed if the relay waited for a reader. Neither that test nor the relay had changed. Only the full list on `main` finds such an effect at a distance, up to twelve hours after the merge or later if GitHub delays it. We accept this limit and have no special rule for it. A changed test helper is a known limit too: it replays at least one entry for each test file that uses it, and the other entries of these tests wait for the full list. Two more dependencies are followed only there: code that reads a changed file as data although that file is itself the source of an entry, such as `suite/schema.json`, and files that a Python check reads from another folder or runs.

In return, the rules pick 184, 600, 284 and 856 entries for [#295](https://github.com/IvanDuran02/ModernFlowBench/pull/295), [#301](https://github.com/IvanDuran02/ModernFlowBench/pull/301), [#285](https://github.com/IvanDuran02/ModernFlowBench/pull/285) and [#291](https://github.com/IvanDuran02/ModernFlowBench/pull/291), where all entries of the changed files were 550, 1,131, 483 and 1,316.

CI starts one job per 32 entries, up to twelve, so that a job stays under 12 minutes. With more than 384 entries the jobs take longer. A job goes on after a mistake that escapes, so one run names all of them. **Detection of known mistakes** repeats the selection, reports why, lists the previous versions of removed or changed entries and requires each selected entry exactly once. To repeat one full-list job locally, append `--shard 1` through `--shard 12`.

**On `main`** every merge runs [setup](.github/workflows/setup.yml). The full list runs at 10:17 and 22:17 UTC, because it needs up to twelve runners for about an hour and pull requests would wait for them. GitHub sometimes starts a scheduled run hours late. To check a merge sooner, start [CI](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/ci.yml) by hand on `main`, for example after a change that reaches far beyond its own code. Neither stops the other. Each run names the merges since the last full list that passed, and a failed one names the mistakes that escaped, both under Annotations.

If the full list or the [Linux labs](#linux-labs) do not pass on `main`, [Alert](.github/workflows/alert.yml) opens an issue with a link to the run, or comments on the one that is still open. **A mistake that escapes on `main` blocks the next merge into the same area until it is fixed.** Close the issue with the fix.

New pushes to a pull request cancel its older runs. Manual CI and release checks each run setup and the full list on their own commit.

### Linux labs

[Linux labs](.github/workflows/labs.yml) runs daily at 04:27 UTC and on manual dispatch from `main`. The labs of the verifier and all others run at the same time, each half on a fresh Ubuntu 26.04 runner of its own and one lab after the other. It has read-only repository access, uses no secrets and runs separately from pull requests. Check the [latest results](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/labs.yml) or the Linux labs badge in the README.

Run `bash scripts/lab/linux.sh` only in a trusted checkout on a disposable x86-64 Linux host. Append `grading` or `others` for one half. It runs the real sandbox, broker, [sender](docs/remote.md), supervisor build, isolated grading, scripted pilots and most [admission tests](docs/admission.md#reproduce) in release mode. They intentionally trigger memory and task limits and kill disposable processes. Each memory measurement starts a fresh test process. A failed group or a filter that matches no tests fails the run. The last two labs of `others` answer `bench prepare` in a terminal. It then builds a synthetic API, a Rust library and one with registry packages, each twice. They need the packages of `requirements-dev.txt`, so put `.venv/bin` first in `PATH`.

The labs need the [sandbox requirements](docs/trials.md#requirements), local storage in `/var/tmp`, cgroup v2 with peak counters, GCC 15 or newer, openssl, and system Python with SQLite and venv. The [preparation labs](docs/prepare.md) use the installed stable Rust toolchain for the Rust library and system Python 3.11+ for the API. The API lab sends loopback HTTP requests to a synthetic service and reads committed SQLite rows inside Bubblewrap. The standalone Rust build passed on Arch Linux and [hosted Ubuntu](https://github.com/IvanDuran02/ModernFlowBench/actions/runs/52596215922). The local package cache case has run on Arch Linux. The Ubuntu runner had GCC 15.2.0, systemd 259 and Bubblewrap 0.11.1 when this was written. Each run prints its versions.

The browser test runs in ordinary CI. The admission lab starts `crash_child` from `real_crashes`.

The tests below need a different host. Commits `1e8cf03` and `e97b814` are on [PR #38](https://github.com/IvanDuran02/ModernFlowBench/pull/38).

| Test | Why not | Where to run it | Last successful run (UTC) |
| --- | --- | --- | --- |
| `admission::worker::tests::concurrent_scopes` | Needs 4.1 CPUs, and the runner has 4 | [Admission lab](docs/admission.md#reproduce) | Arch Linux, 2026-12-29, `1e8cf03` |
| `suite::lab::a_mounted_folder_is_never_emptied` | AppArmor allows Bubblewrap but not a plain `unshare` | [Suite lab](docs/suite.md#reproduce) | Arch Linux, 2026-12-29, `1e8cf03` |
| `broker::tests::adapters::isolated_codex` | Needs the pinned Codex 0.180.0 | [Codex lab with a fake provider](docs/adapters.md#codex-evidence-and-tests) | Arch Linux, 2026-12-29, `e97b814` |
| `trial::harness::opencode::lab::opencode_edits_checks_and_answers`, `trial::harness::opencode::lab::opencode_from_a_home_folder_runs_as_a_neutral_copy`, `trial::harness::opencode::lab::opencode_builds_and_tests_with_the_prepared_packages`, `trial::harness::opencode::lab::opencode_survives_calls_that_nobody_offered`, `trial::harness::opencode::lab::opencode_repairs_arguments_like_the_relay`, `trial::harness::opencode::lab::opencode_shows_where_its_time_goes`, `trial::harness::opencode::lab::opencode_shows_a_check_that_moved_to_the_background`, `trial::harness::opencode::lab::opencode_shows_a_check_that_the_deadline_cut_off`, `trial::harness::opencode::lab::opencode_never_passes_a_check_whose_daemon_stopped`, `trial::harness::opencode::lab::opencode_never_passes_a_check_that_ran_without_its_daemon`, `trial::harness::opencode::lab::opencode_never_passes_a_check_that_it_stopped`, `trial::harness::opencode::lab::opencode_leaves_background_work_behind`, `trial::harness::opencode::lab::opencode_answers_although_a_process_stays_connected`, `trial::harness::opencode::lab::opencode_ends_during_an_open_call`, `trial::harness::opencode::lab::opencode_ends_while_it_still_asks_for_a_title`, `trial::harness::opencode::lab::opencode_stops_at_the_deadline_or_when_cancelled`, `trial::harness::opencode::lab::opencode_asks_again_after_a_reply_that_it_cannot_use`, `trial::harness::opencode::lab::opencode_gives_up_after_replies_without_an_answer`, `trial::harness::opencode::lab::opencode_ends_after_a_reply_without_the_call_it_stopped_for`, `trial::harness::opencode::lab::opencode_leaves_a_record_of_its_model_tokens_and_calls`, `trial::harness::opencode::lab::opencode_never_hears_of_a_reply_that_broke_off`, `trial::harness::opencode::lab::opencode_asks_for_exactly_the_model_and_effort_of_the_plan`, `trial::harness::opencode::lab::compaction::opencode_goes_on_after_it_summarized_a_long_conversation`, `trial::harness::opencode::lab::compaction::opencode_gives_up_after_two_summaries_that_it_cannot_use`, `trial::harness::opencode::lab::compaction::opencode_gets_no_call_and_no_time_for_a_summary`, `trial::harness::opencode::lab::compaction::opencode_summarizes_in_a_wide_window_before_a_request_is_too_long` and `trial::harness::opencode::lab::compaction::opencode_summarizes_when_it_would_by_itself`, `trial::harness::opencode::lab::limits::opencode_runs_eight_commands_at_once_within_the_limits_of_the_example` | Need the pinned OpenCode 2.6.7 | [OpenCode lab](docs/opencode.md#reproduce) | Arch Linux, 2027-01-01, `7c3917e` |
| `workflow::run::lab::a_locked_plan_runs_stops_and_resumes_in_the_real_sandbox` | Needs the pinned OpenCode 2.6.7 and a plan of `check-prepare-command.py --lab`, which starts it | [Run lab](docs/commands.md#reproduce-a-run) | Arch Linux, 2026-12-30, `ea18303` |
| `supervisor::tests::vm_resource_probes` and `supervisor::tests::vm_outlives_controller_then_expires` | Need KVM, one exact kernel and pinned archives | [VM lab](docs/vm-lab.md#reproduce-on-a-dedicated-host) | Arch Linux, 2026-12-29, `bc8097c` |
| `supervisor::tests::stack_isolation_cold_and_warm` | Needs the same host and the pinned stack guest | [Environment lab](docs/environment-lab.md#reproduce) | Arch Linux, 2026-12-29, `bc8097c` |

To switch a lab on, add it to [linux.sh](scripts/lab/linux.sh) or remove its `--skip` there, update the expected list in [check-linux-labs.py](scripts/check-linux-labs.py) and delete its row here. `./setup` lists the ignored tests without running them and fails if any are missing from both CI and this table.

Before a release, run the manual tests above on a suitable host and update the date and commit.

### Journal compatibility

M1.1 writes SQLite schema version 1. Replay checks every stored artifact, manifest, revision and dispatch against the pinned demo. For a version 0 M1 journal, use the Rust library function `modernflowbench::migrate_legacy` on a private copy with its original namespace (the suffix of the run ID). It verifies the old journal before adding a migration receipt and version stamp in one transaction. Preserve the original and reject unknown versions. This is a library operation. The CLI still accepts only the bundled demo.

## Where changes belong

- `crates/bench-core/` contains domain types. Keep scoring independent of the clock, network, filesystem and CLI.
- `crates/bench-cli/` contains the controller, SQLite journal, fake worker entry point and local reports. Keep the demo independent of the surrounding checkout and caller credentials.
- [docs/roadmap/](docs/roadmap/README.md) tracks the current delivery sequence, integration decisions and evidence required for each milestone.
- `plan/` contains the frozen design and audits. Propose subsequent versions in a separate directory with the changes, compatibility policy, independently computed examples and tests for earlier readers. Preserve the M0 files and checksums.
- `scripts/` contains the same checks used in CI. Keep ordinary PR checks deterministic, free of provider credentials and suitable for forks.
- `.github/workflows/` contains read-only CI, the alert for failed runs on `main` and the version-tag delivery job. Pin external actions to reviewed full commit hashes.

For a grading change, include the affected contract or law ID, an input that would expose a broken implementation, and the expected answer calculated independently. Explain whether a missing result counts as a failed delivery, invalid evidence or an unlaunched job.

## Pull requests

Start a short-lived branch from an up-to-date `main`. Make focused, tested commits with imperative subjects. Open a pull request targeting `main`, resolve review feedback and wait for CI to pass. Maintainers should squash each focused PR into one descriptive commit. Keep direct pushes and force pushes off `main`.

Keep changes focused. Explain the behavior, include the commands you ran and note any skipped checks. Use invented inputs or redistributable fixtures. Avoid screenshots with account information and never attach private workspaces, raw agent conversations, credentials or paid execution logs. Follow [SECURITY.md](SECURITY.md) for sensitive reports.

## Maintainer release process

[CI](.github/workflows/ci.yml) runs for pull requests, twice a day on main and on manual dispatches. [Draft release](.github/workflows/release.yml) is triggered by a pushed numeric version tag such as `v0.1.0`. Only maintainers should push release tags.

1. Review the release commit on main, including the workflow, license and version metadata. Check that [Setup](.github/workflows/setup.yml) passed for it, that the last full CI run on main passed and that the tag does not already exist. Confirm [Linux labs](#linux-labs) passed for that commit, dispatching the workflow on main if needed, and complete the manual tests.
2. Create an annotated tag at the approved commit and push that specific tag. The workflow reruns CI, verifies main ancestry and packages tracked files.
3. Inspect the draft GitHub release and its notes. Download both assets into one directory and run `sha256sum --check ModernFlowBench.zip.sha256`. Unpack into a new directory and repeat the contributor checks.
4. Publish the reviewed draft manually when ready. This workflow distributes a source and specification archive. It does not publish to crates.io, deploy a site or upload benchmark data.
