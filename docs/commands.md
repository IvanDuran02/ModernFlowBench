# Passing a project between commands

## Report a saved run

Use the exact run ID from a registered project run. The following ID is
illustrative. The first command shows the primary comparison. The second
requires a plan with a `bare` arm.

```sh
bench report --run run_dddddddddddddddddddddddddddddddd
bench --ci --format json report --run run_dddddddddddddddddddddddddddddddd --treatment bare
```

Both commands read stored runs. For a run of an installed agent through a
subscription the report also shows the model that every request asked for,
the names in the answers, tokens, second attempts, the time spent waiting
for the provider and the timeouts that this excuses. See [its fields](report.md#fields-of-private-report-2).
Run the [offline check](../scripts/check-report-command.py) after setup
to exercise the examples in temporary storage. Demo IDs and older unregistered
journals are unsupported. The original demo and preflight commands still use
their version 1.0 results. No migration runs.

The text starts with correct changes and missing places. Open runs show
which places are still available. Each successful export creates a fresh
`report_<id>` directory under `$XDG_STATE_HOME/modernflowbench` or
`$HOME/.local/state/modernflowbench`. Keep its [three files](report.md)
private. Repeating the command leaves earlier exports alone. Custom
destinations and named regrades are unavailable in this version.

The reader resolves `runs/run_<p>` and `plan_<p>` with the same 32 lowercase
hex digits. It checks the plan, run and grade journal together. It does not
install a grade journal, seal a run, launch a worker or contact a provider.
SQLite may roll back an interrupted transaction. A busy run can be retried.
[`bench resume`](#run-the-comparison) grades what an interrupted run left. Until
then such a place of a subscription run has no verdict, and the report says that
this is not final. The same holds for a grade that the run can still
[repeat](grading.md#grading-again-after-other-programs). Without any grade there
is no report yet.

### Report result 2.0

JSON mode writes one newline-terminated [command result](../crates/bench-cli/src/commands/report-result.schema.json).
The [example](../crates/bench-cli/src/commands/report-result.example.json)
shows a successful export of a run that failed its regression gate.
The [1.0 contract](../plan/m0/04-cli.md) still defines global flags.
Keep the result private. It includes local IDs and filenames. It contains
no project paths or worker output and sends nothing to a provider.

| Field | Meaning |
| --- | --- |
| `kind`, `schema_version`, `command` | Exactly `cli_result`, `2.0`, `report`. |
| `exit_code`, `reason` | Exported (0), bad input, unsupported operation or busy (2), unfinished work (3), or damaged storage or failed export (4). Use the reason for automation. |
| `message` | A short explanation for the reader. |
| `refs` | The run ID for unfinished work or an export, plus the report ID once a file has been published. |
| `files` | Completed files in order. A partial export can list fewer than three. |
| `next` | `inspect_report` on success, `resume` for unfinished work, otherwise empty. |
| `evaluation_exit_code` | Only on successful export. The original evaluation succeeded (0), failed its regression gate (1), or is incomplete (3). A gate failure still gives export status 0. |

## Stage storage

`discover` saves a private record next to its unchanged 1.0 inventory. Older
inventories have no saved path. Looking one
up returns `Unknown`, even when another inventory is available. Discover the
original project again to make a new binding. There is no automatic migration.

## Private discovery record

Discovery needs the absolute project path to check the scope again. The
inventory contains only a hash of that path. Keep the path in a separate
private file so preparation can return to the same project from any working
directory. `discover` calls `stages::save_inventory` with its own values and
`prepare` calls `stages::inventory` with the requested ID. Both check the
exact manifest bytes. Preparation still has to verify the scope, snapshot
and referenced files. A lookup grants no permission to build or send data.

The file is `stage_inventory_<32 lowercase hex digits>.json` in the private
state directory, beside the inventory folder. Only the inventory ID may
appear in a command result. Keep every field out of reports.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `inventory-stage-1`. Other versions are refused. |
| `record.inventory_id` | `inventory_` and 32 lowercase hexadecimal digits. Must match the requested ID. |
| `record.root` | Absolute Linux path as 1 to 4,095 unsigned bytes. Preserve non-UTF-8 names. Reject NUL bytes, parent steps and any overlap with private state. |
| `record.manifest_digest` | Lowercase SHA-256 of the inventory's complete `manifest.json` bytes, including any final newline. |
| `digest` | Lowercase SHA-256 of `record` as compact UTF-8 JSON with sorted keys and no final newline. Detects accidental changes. Anyone who controls private state could replace both values. |

Both reads and writes take a short exclusive lock on private state. The
record and manifest each have a 24 KiB limit. The writer syncs an unnamed
file with mode 0600, links it under the final name without replacing any
existing file and syncs the directory. The Linux filesystem must support
`O_TMPFILE` and hard links. A crash before publication leaves no file
to block a retry. A reader refuses symbolic links, shared files, duplicate
fields, extra fields, added white space and damaged data.

Every discovery gets an ID of its own. Saving the same ID a second time is
refused as already in use, even with the same values. An intact record in
another format asks for the version that saved it, even if it has fields that
this version does not know or is larger, up to 3 MiB. Repeating a command does
not repair a damaged record. Restore it from a trusted backup or repeat the
stage that made it.

See the [schema](../crates/bench-cli/src/stages/schema.json) and
[example](../crates/bench-cli/src/stages/example.json). The
[independent check](../scripts/check-stages.py) uses a synthetic manifest
fragment to test the byte calculation. It does not build a project.

## Prepare a discovered project

```sh
bench discover --repo DIR --working-tree
bench prepare --inventory inventory_0123456789abcdef0123456789abcdef
```

`discover` keeps the project's path in the private record above and prints the
second command with its ID. `prepare` reads the same source again, shows what
it would run and asks one question. After a yes it builds twice in the offline
sandbox. If both results are equal, it saves an
[environment](#prepared-environment-record) and prints its ID. The command
needs the [sandbox tools](trials.md#requirements), the systemd user session
and private state on a local disk.

| Option | Meaning |
| --- | --- |
| `--entry FILE` | `Cargo.toml` or `app.py` inside the project, if there are several. In a Cargo workspace it is the `Cargo.toml` of [one crate](prepare.md#a-crate-of-a-workspace). |
| `--target KIND:NAME` | `lib:NAME` or `bin:NAME` of that crate, if there are several. In the name of a library `-` and `_` are the same. Also names the program to build without a library that is not supported. |
| `--toolchain DIR` | Installed Rust toolchain outside the project, if there are several. |
| `--packages DIR` | Folder with the archives of the project's [registry packages](#projects-with-registry-packages). |
| `--memory-mib N` | Memory of each build, 64 to 65,536, default 512. Half of it can hold new files. |
| `--timeout-seconds N` | Time of each build, 1 to 3,600, default 30. |

The screen shows the project folder and commit, how much was left out, build
scripts and Cargo settings that also take part, the tools, the registry
packages, the exact command and its folder, the service settings of an API and
the limits. It also says
if the toolchain lacks `cargo clippy` or `cargo fmt`, because agents get no
others later. All open choices are listed at once with what was found. Without
a terminal the result names only the reasons, because the details contain
private paths.

If files look like they hold a secret, `prepare` names them and stops. Under
"Sensitive files", [this page](preflight.md#optional-private-settings) explains
how to confirm that a file is harmless.

A yes counts for the same source, entry, target, tools, packages and limits. A repeat
builds again, but asks nothing and also works without a terminal. A new
discovery asks again, even for the same files, because it is a new record.

| Code | Reason | What happened |
| --- | --- | --- |
| 0 | `ok` | The environment is saved. |
| 2 | `approval_required` | Nobody could answer, or the answer was no. Nothing ran. |
| 2 | `config` | A choice is open, a registry package is missing, the project changed or it does not build. |
| 2 | `usage`, `busy`, `invalid_artifact`, `missing_dependency`, `unsupported` | The message names the next step. |
| 3 | `incomplete` | Too little free memory, disk space or processes. Nothing ran. A yes is kept. |
| 4 | `internal` | Private state is damaged or cannot be written. |

One command builds at a time. The folder `work` in private state holds build
copies only and can be deleted while nothing runs. Ctrl+C saves nothing. A
build that already runs ends at its own time limit. 1 GiB of memory, 2 GiB of
disk space, 256 processes and 10,000 files stay free for everything else.

**A build needs room for 1,280 processes and threads,** 1,024 of them for
itself. It rarely uses that many, but a limit of the computer that stops a build
or a grade [leaves no trace](grading.md#when-an-edit-uses-up-all-processes). So
all of them have to be free before it starts. An ordinary computer has room for
many more. A container or server with its own limit needs a `pids.max` of at
least that plus what already runs there. The process limit of your user
(`ulimit -u`) is [not checked](https://github.com/IvanDuran02/ModernFlowBench/issues/298).
Before, 304 were enough. If something is missing, the command names it with both
numbers and nothing runs, for example "This needs 1,280 free processes and
threads, and only 600 are free."

A Python API can be prepared, but this version cannot freeze tasks for one, and
the result says so. JSON output follows the
[result schema 2.0](../crates/bench-cli/src/commands/prepare-result.schema.json)
([example](../crates/bench-cli/src/commands/prepare-result.example.json)).
`open` lists the reasons of open choices, and `packages` if archives are needed.
`discover` keeps its 1.0 result.
[`check-prepare-command.py`](../scripts/check-prepare-command.py) types the
answers in a real terminal. Without Bubblewrap it checks only the refusals.
With `--lab` it also says yes and builds a synthetic API and a Rust library.
`--lab --packages` does the same with registry packages.

### Projects with registry packages

If `Cargo.lock` lists packages from crates.io, name a folder with their
archives:

```sh
bench prepare --inventory inventory_0123456789abcdef0123456789abcdef --packages DIR --memory-mib 4096 --timeout-seconds 600
```

`DIR` holds one file `name-version.crate` for each package. It can hold more, and
a file can be a link. Cargo usually keeps these files in a folder of
`~/.cargo/registry/cache/`, and `cargo fetch` in the project gets the missing
ones. **`bench` never looks there by itself and downloads nothing.** Without
`--packages` it stops before the question and lists the files that it needs. It
also lists the files in `DIR` that are missing or unusable. Each list has up to
20 names and then says how many more there are.

- **One question covers all of it.** Before the answer the command only reads
  the names and sizes of these files. The screen shows how many there are, how
  large they are together and where they come from. Afterwards it reads each file
  once and compares it with the checksum in `Cargo.lock`. Only the bytes that
  were compared are stored and used.
- **A private copy is kept for the next commands**, in the folder `packages` of
  private state. It holds at most 1 GiB and is deleted after 30 days without use.
  `prepare` with the same tools and options, `suite build` and `suite validate`
  work without `DIR` for as long as it is there. If it is gone or changed, they
  say so, and the other two print the `prepare` command that brings it back. It
  names everything that you chose for that build, because another crate, target,
  toolchain or limit would make another build. Only `DIR` is left for you. With
  the same archives the earlier IDs then work again. If `prepare` finds a folder
  and a copy, it uses the folder and says so.
- **A suite brings its packages along.** `suite freeze`, `plan`, `run` and
  `resume` never read the private copy or `DIR`.
- **The default limits are often too low.** They fit a project without
  packages. The tests of a workspace with 58 packages took 3.1 GiB together with
  the files that they made. While the limits are low, the screen therefore
  suggests `--memory-mib 4096 --timeout-seconds 600`. Agents need
  [more than that](#the-agent-file-agent-preset-1).
- **Unpacking needs space as well**, up to 174 MiB on the disk with private state
  and 96 MiB of memory. For the agents it is the disk with `/var/tmp`. If that
  disk fills up meanwhile or a quota is used up, `run` and `resume` say so.

Packages from Git or another registry are not supported. All archives together
can have 96 MiB, one alone 16 MiB. Unpacked they can have 96 MiB and 20,000
files. `bench` accepts only archives in
[the form that Cargo writes](prepare.md#which-archives-are-accepted). In your
terminal it names one that it refuses and says why. Names of packages appear only
there and in private state.

## Save cases for a prepared project

```sh
bench suite build --environment environment_0123456789abcdef0123456789abcdef --cases FILE
```

`prepare` prints this command with its ID. `FILE` is one JSON file with the
tasks, their checks and example edits. The command reads the project again,
compares it with the discovery and checks every case. It then saves the file
and prints a candidate ID for each case. It runs nothing of the project, so
it asks nothing and needs no sandbox. A project with registry packages needs its
[private copy](#projects-with-registry-packages) of them. It also means that
nothing shows yet that the cases work. [`bench suite validate`](#try-the-cases) tries them.

Keep the file outside the project, because it contains the answers. The
command refuses a file inside the project folder, also through a link, and a
project that contains the marker of a case. Copies elsewhere are up to you.

### Choose tasks that fit into one suite

All tasks of a suite start from the same commit, build the same crate and are
asked with the same probe. So decide these three first:

- **One commit.** It has to be older than the solution of every task, and every
  solution has to work on it. If you take tasks from past changes, start before
  the oldest of them. A later change can need code that came in between. Then
  write its solution again for this commit, or leave the task out. Two changes to
  the same lines are fine, because every task starts from the commit alone.
- **One crate.** In a workspace, a task can change any member, but the checks only
  see what the prepared crate shows. Its own tests can be
  [named tests](grading.md#add-the-projects-tests), those of other members not.
- **One probe.** It has to compile with the crate of that commit and with every
  solution. A call of a function that only one solution adds leaves all other
  tasks without answers. If the tasks need different functions, write one
  `rust_source` that reads the kind of question from its input and calls the
  function for it. All these functions have to exist already.

A solution that needs a registry package which was not prepared cannot be built.
And nothing in a task may need [a sandbox of its own](trials.md#what-a-worker-has).
Tasks that do not fit together can go into several suites.

### The file `authored-cases-1`

Start with the [example](../crates/bench-core/src/suite/authored.example.json).
It has two cases for a Rust library whose function `cost(n)` returns `n * 7`.
The [schema](../crates/bench-core/src/suite/authored.schema.json) works in
editors. IDs and digests of the frozen records are derived from the file.

| Field | Meaning |
| --- | --- |
| `format` | Exactly `authored-cases-1`. |
| `verifier.probe` | How the checks reach the project. `"executable"` for a program that reads standard input. For a library `{"rust_function": "cost"}` or a small program in `{"rust_source": "…"}`, which has to repeat the marker of one case. See [probes](grading.md#prepared-project-verifier). |
| `verifier.question_timeout_seconds` | Time for one answer, 1 to 3,600. |
| `verifier.memory_mib`, `verifier.timeout_seconds` | Limits of each grading build, 64 to 65,536 and 1 to 3,600. Left out, they are those of the preparation. Half of the memory can hold new files. |
| `verifier.project_tests` | Optional. `target` names a file in `tests/` without `.rs`, `names` lists its tests to run in any order. Every case then needs the check `project_tests`. |
| `cases[]` | 1 to 1,000 cases. |

Each case has these fields. [Write a case](suite.md#write-a-case) explains
checks and edits.

| Field | Meaning |
| --- | --- |
| `task_id` | A name of its own, 1 to 64 characters from `a-z`, `0-9`, `_` and `-`, starting with a letter. |
| `task` | `family_id`, `stratum`, `weight` and `category`. |
| `canary` | A marker of its own, `mfb-canary-` and 32 lowercase hexadecimal digits. Without one, the command shows a new one to paste. It never adds one itself, because then nobody could recognize a copy of the original file. Write it literally, without JSON escapes such as `\u002d`. |
| `prompt` | The task for the agent, up to 64 KiB. |
| `requirements` | Each with `requirement_id`, `weight`, `mandatory` and its `checks`. |
| `regression_checks` | Checks for behavior that has to stay. Can be empty. |
| `protected` | Files and folders that no edit may touch. |
| `checks` | Each with `check_id`, `input` and `expected`. |
| `partial`, `reference`, `alternative`, `regression` | The example edits. Leave `regression` out if `regression_checks` is empty. |

### When cases are refused

The command lists the first fault of every case at once, including a name or
marker that an earlier case already has. Another fault of the same case shows
up once the first one is corrected. Wrong `verifier` settings come first. A
missing marker in `rust_source` comes last, because it can belong to any case.

In your own terminal the list names the case and says what to change, and it
can quote the file. Everywhere else the file is private: a log without a
terminal or with `--ci` and the `faults` of the JSON result only have the
position of a case and a reason. The names of saved tasks also appear only in
your own terminal, not in a file or pipe that takes the output. Nothing is
saved until every case is accepted.

| Reason | What to change |
| --- | --- |
| `format` | A field is missing, unknown or of another type. The terminal names the place. |
| `limit` | The file, a case or the edited project is too large, or there are no cases. |
| `path` | A path leaves the project, or is both a file and a folder. |
| `leak` | The project contains the marker of the case, or its prompt contains any marker. |
| `canary` | The marker is missing, has another form or is written with JSON escapes, which would hide a copy of the file. |
| `prompt`, `requirements`, `checks` | A value is empty, too long, repeated or not linked as described above. |
| `duplicate` | Two cases share a `task_id` or a marker. |
| `project_tests` | The check and the verifier setting do not belong together, or the setting has no usable names. |
| `protected`, `protected_link`, `protected_path` | A protected path is not usable, or an edit touches one. |
| `redundant_edit` | An edit changes nothing, or two edits are the same. |
| `regression_control` | `regression` and `regression_checks` have to come together. |
| `probe`, `verifier` | The probe does not fit what the environment builds, or a limit is out of range. |
| `unsupported` | This version cannot use the case. |

| Code | Reason | What happened |
| --- | --- | --- |
| 0 | `ok` | The cases are saved. Each run saves a new set, also for the same file. |
| 2 | `config` | The cases, their place or the project need a change, or the private copy of its packages is gone. |
| 2 | `unsupported` | This version cannot grade the environment, for example a Python API. |
| 2 | `usage`, `busy`, `invalid_artifact`, `missing_dependency` | The message names the next step. |
| 4 | `internal` | Private state is damaged or cannot be written. |

JSON output follows the
[result schema 2.0](../crates/bench-cli/src/commands/suite-build-result.schema.json)
([example](../crates/bench-cli/src/commands/suite-build-result.example.json)).
[`check-suite-command.py`](../scripts/check-suite-command.py) gives the command
good and bad files for a synthetic library.

## Try the cases

```sh
bench suite validate --candidate candidate1_0123456789abcdef0123456789abcdef
```

`suite build` prints this command with all its candidates. Repeat
`--candidate` for each case that you want, all from one run of `suite build`.
The command builds the unchanged project and every example edit, each time from
scratch in the offline sandbox, and asks the checks of the case. Everything
runs at least twice. Each case is then eligible or rejected with a reason. The
command prints a validation ID for each eligible case and the
[next command](#freeze-the-suite).

Because this runs code of the project, the command first shows what it will do
and asks one question. The screen lists the project, the cases, the tools, the
build command, how the checks reach the project, the limits, what is kept, and
the most builds and the longest time. An example edit with an
[outdated lock file](grading.md#an-outdated-lock-file) starts one build more,
which Cargo refuses before it compiles anything. There is no option that answers
for you.
A yes counts for the same source, tools, `verifier` settings, cases and grading
code of ModernFlowBench. A yes to `prepare` is not enough. After the yes
everything is read again, and any difference stops the command.

| Reason of a rejected case | What to change |
| --- | --- |
| `unstable` | The same edit gave different answers. |
| `base_regression` | A regression check fails without any edit. |
| `already_met` | A requirement holds without any edit. |
| `reference_rejected`, `alternative_rejected` | A correct edit does not build or fails a check. |
| `partial_accepted` | The incomplete edit passes everything mandatory. |
| `partial_unchanged` | The incomplete edit does not build or changes no answer. |
| `regression_missed` | The harmful edit fails no regression check, or something else. |

A case without a usable result is `unverified`. Then nothing is saved, not even
for the other cases, and the exit code is 3. The yes is kept, so a repeat asks
nothing. These are the causes:

- **A limit on time, memory or processes** stopped a build or an answer. That can
  happen because the computer is busy, so it never counts for or against an
  edit. Try again. An edit that needs more every time cannot be tried: make it
  faster, raise `question_timeout_seconds`, `timeout_seconds` or `memory_mib`,
  or leave the case out. In your own terminal, the line below the case names the
  example edit and the limit that it reached. Nobody can raise the one of
  [1,024 processes and threads](grading.md#when-an-edit-uses-up-all-processes).
- **The unchanged project hangs or runs out of memory on a check.** It hits the
  same limit each time, so a repair of this cannot be a case. Ask something that
  the unchanged project answers wrongly within the limits.
- **An example edit cannot load with the original tests.** Only with
  `project_tests`, because the verifier restores the folder `tests/`. Examples
  are a new Cargo package below `tests/`, a helper program moved out of it and a
  `Cargo.toml` that Python's `tomllib` cannot read. Trying again does not help.
  [Grading](grading.md#add-the-projects-tests) describes what is restored. Change
  the edit or leave the case out.
- **The verifier itself failed.** Try again.

An answer that depends on time in another way, for example because the program
gives up early by itself, can still change on a busy computer. If both runs of an
edit differ, the case is `unstable`. If both change in the same way, nothing
notices it, so keep time out of what the checks read.

The same holds for a program that something else on the computer kills, such as
a memory guard like `earlyoom`. The verifier notices when its own limits stop a
program or when the [kernel](grading.md#when-other-programs-get-in-the-way) kills
it, but not when another program does.
A killed compiler looks like an edit that does not build, and a killed program
like one that gives no answer. It has to happen at the same place in both runs to
change a result. Do not run `suite validate` or `bench plan` while such a guard
is stopping programs.

### When a time limit is too tight

Other programs on the computer slow a solution down, and the verifier can't
always notice that. So
[each limit should be at least three times](grading.md#when-other-programs-get-in-the-way)
what the slowest correct solution needs. The command measures its reference and
alternative edits anyway. If one of them needed more than a third of a limit, it
says so:

```text
Slow        candidate1_0123456789abcdef0123456789abcdef   free_tenth
            A correct edit took 0.9 s for the question. The limit is 2 s.
            That is more than a third. With other programs on the computer, a correct solution can miss such a limit.
            Set question_timeout_seconds to 3 in the cases file and run bench suite build again. If the computer was busy just now, run this command again first.
```

`timeout_seconds` is the limit for a build and, on its own, for the project's
own tests together with their build. `question_timeout_seconds` is the limit for
one question. Neither can be higher than 3600 seconds, and the warning says if
that is still too little. In the JSON result the same is in `tight[]`. It is
only a warning.
The cases stay eligible and you can freeze them. The times aren't saved, so
`suite freeze` doesn't show them again.

### What the result does not show

The checks only had to tell your example edits apart. That does not show that
they notice every mistake. The text says so each time, and `cases[].regression`
in the JSON result says who looks for broken old behavior:

| Value | Meaning |
| --- | --- |
| `external` | At least one regression check compares an answer outside of the project. |
| `co_resident` | Only `project_tests`. These tests run together with the edited code, which can influence them. |
| `none` | The case has no regression checks. Nothing would notice broken old behavior. |

| Code | Reason | What happened |
| --- | --- | --- |
| 0 | `ok` | At least one case is eligible. The evidence is saved. |
| 2 | `approval_required` | Nobody could answer, or the answer was no. Nothing ran. |
| 2 | `config` | No case is eligible, a selected case needs another one, the project or the saved cases changed, or the private copy of its packages is gone. |
| 2 | `missing_dependency` | A tool is missing or not the one of the preparation. |
| 2 | `usage`, `busy`, `invalid_artifact`, `unsupported` | The message names the next step. |
| 3 | `incomplete` | Too little free memory, disk space or processes, or a case without a usable result. |
| 4 | `internal` | Private state is damaged or cannot be written. |

The rejected cases of a run without an eligible one are in `rejected` as well.
Names of tasks appear only in your own terminal. JSON output follows the
[result schema 2.0](../crates/bench-cli/src/commands/suite-validate-result.schema.json)
([example](../crates/bench-cli/src/commands/suite-validate-result.example.json)).
The same reserve as for `prepare` stays free, and only one of both commands
builds at a time. Ctrl+C saves nothing.

## Freeze the suite

```sh
bench suite freeze --validation validation1_0123456789abcdef0123456789abcdef
```

The command runs nothing of the project and asks nothing. It takes exactly the
eligible cases of one validation, reads the stored evidence again and derives
every result from it. It also reads the project, the tools and the cases again.
If one of them is not the one that was tried, or a version of ModernFlowBench
with other grading code tried them, it refuses. There is no option to go on:
restore the old state or run `suite validate` again.

To leave out an eligible case, validate the others alone. With only a part of
the validation IDs the command stops and `refs.validation_ids` names all of
them. Freezing the same validation twice gives the same suite. Rejected cases
stay listed in the suite with their reason. The command prints the next one,
[`bench plan`](#plan-the-comparison).

Codes and reasons are those of `suite validate` without 3 and
`approval_required`. JSON output follows the
[result schema 2.0](../crates/bench-cli/src/commands/suite-freeze-result.schema.json)
([example](../crates/bench-cli/src/commands/suite-freeze-result.example.json)).
[`check-prepare-command.py`](../scripts/check-prepare-command.py) with `--lab`
follows every printed command from a synthetic Rust library to a locked plan.

## Plan the comparison

```sh
bench plan --suite suite_0123456789abcdef0123456789abcdef --agent agent.json --setup setup.json
```

The command tries every task in every arm, shows the complete comparison and
asks whether to lock it. **It sends nothing and starts no agent.** After a yes it
prints the `bench run` command, which [will ask again](#run-the-comparison)
before it does.

| Option | Meaning |
| --- | --- |
| `--suite ID` | A frozen suite. |
| `--agent FILE` | [Which agent works, and through which subscription](#the-agent-file-agent-preset-1). |
| `--setup FILE` | [What each arm keeps of your setup](suite.md#describe-the-current-setup), a file `profile-components-1`. |
| `--profiles LIST` | `ordinary` with `bare`, `current` or both, separated by commas. Default `bare,ordinary,current`. |
| `--repetitions N` | Runs of each task in each arm, 1 to 100, default 1. |
| `--timeout-seconds N` | Time of each run of the agent, 1 to 85,740, default 900. If it has to wait for the provider, it [gets up to 10 minutes back](trials.md#time-spent-waiting-for-the-provider), so a run with the default can take 25 minutes. |

Keep both files outside of the project, so that the project cannot choose who
does the work or what is compared. A project with a `README.md` and an
`AGENTS.md` can use this setup:

```json
{
  "format": "profile-components-1",
  "components": [
    {"component_id": "readme", "kind": "documentation", "state": "available",
     "material": true, "paths": ["README.md"], "files": {}},
    {"component_id": "rules", "kind": "instructions", "state": "available",
     "material": true, "paths": ["AGENTS.md"], "files": {}}
  ]
}
```

1. The command reads the suite and both files. It lists every wrong field of the
   agent file together with every file that an agent might load and that has no
   owner in the setup. Mistakes within the parts of the setup come one at a time.
2. It builds the unchanged project and the reference edit of each task in every
   arm, in the same offline sandbox as `suite validate`. The yes to that command
   covers these builds. A task that does not work in every arm is left out of
   all of them, with its reason. If the project needs a file such as `README.md`
   in order to build, declare it as `essential`.
3. The screen shows the tasks, the arms and what each keeps, the agent, the
   provider's own name for the model, the account, the limits of each run, and
   the most runs, calls and time. It also names what nobody knows, such as the
   exact release of the model, and which `--profiles` need fewer runs.
4. After a yes it reads the suite, both files and the agent's program again. If
   anything differs, it saves nothing. Otherwise it saves the plan with a
   [launch record](#launch-record) and prints its ID.

If an arm would start with the same files as `ordinary`, or if `current` would
lack a part that you marked as material, the command stops before the first
build and names the `--profiles` that work. There is no option that locks a plan
without a person, so `--ci` and `--format json` only check the files.
`--config`, `--max-workers`, `--max-spend-usd-micros` and
`--fail-on-new-regression` are refused for now.

### The agent file `agent-preset-1`

This file has no place for a key and allows no request. This version supports
[OpenCode](opencode.md) with a subscription.

| Field | Meaning |
| --- | --- |
| `format`, `harness` | Exactly `agent-preset-1` and `opencode`. |
| `program` | Absolute path of the installed program. The plan fixes its content. |
| `model` | The provider's own name for the model. Starts with a letter, at most 64 letters, digits, `.`, `_`, `-`, `/` or `:`. |
| `effort` | A setting of the model such as `high`, or `null` if it has none. Then nothing is sent and the provider decides. |
| `context_tokens` | The size of the model's context window in tokens, larger than `output_tokens`. Look it up on the provider's page about the model. If it is above 1,200,000, [use that](opencode.md#long-tasks). Close to it, OpenCode [summarizes the conversation](opencode.md#long-tasks), and each summary counts as a call. |
| `output_tokens` | The most tokens of one answer. Use what the provider allows for this model. |
| `subscription.provider`, `subscription.account` | Your names for the provider and the account, 1 to 64 characters. **Use exactly the same names in every file for one account.** They decide which plans share its usage window. With another spelling, one plan does not notice that another has used up the allowance. |
| `subscription.destination` | Address of the requests, with `https://` and without a user name, password, `?` or `#`. |
| `calls_per_attempt` | The most calls to the model in one run, 1 to 10,000. |
| `max_retries` | 0, or 1 to repeat a run once after a limit of the provider ended it. |
| `limits` | `memory_mib` for everything in one run, including files. `project_mib`, `home_mib` and `scratch_mib` for new files. Each 1 to 65,536. `cpu_percent`, where 100 is one core, and `processes`. |

**How much an agent needs** depends mostly on registry packages, because it
compiles them in its own folder:

| Project | `project_mib` | `memory_mib` | `processes` |
| --- | ---: | ---: | ---: |
| Small, without packages, as in the example | 512 | 2048 | 1024 |
| A workspace with 58 registry packages | 4096 | 8192 | 1024 |

Several commands at once need more processes and threads than one, and every
build starts one job for each processor. 1,024 is meant for up to 24 processors.
With more, [calculate your own number](trials.md#processes-and-threads).
`bench run` waits until this computer has all of this free. If a run reaches the
limit on processes or memory, the [report](report.md#limits-of-a-run) says so.

You declare that the account is a subscription. ModernFlowBench cannot check it.
It can still cost extra, for example when the included usage is used up. See the
[schema](../crates/bench-cli/src/preset.schema.json) and
[example](../crates/bench-cli/src/preset.example.json).

| Code | Reason | What happened |
| --- | --- | --- |
| 0 | `ok` | The plan is locked. |
| 2 | `approval_required` | Nobody could answer, the answer was no, or the yes of `suite validate` is gone. |
| 2 | `config` | A file or an option needs a change, no task works in every arm, or something changed while the question was open. |
| 2 | `missing_dependency` | The agent's program or a tool of the project is missing or not the expected one. |
| 2 | `usage`, `busy`, `invalid_artifact`, `unsupported` | The message names the next step. |
| 3 | `incomplete` | Too little free memory, disk space or processes, or no usable answer for a task. Nothing is saved. |
| 4 | `internal` | Private state is damaged or cannot be written. |

JSON output follows the
[result schema 2.0](../crates/bench-cli/src/commands/plan-result.schema.json)
([example](../crates/bench-cli/src/commands/plan-result.example.json)).
`faults` names the file and one word for each kind of fault. Names of tasks,
files and parts appear only in your own terminal.

## Run the comparison

```sh
bench run --plan plan_0123456789abcdef0123456789abcdef
bench resume --run run_0123456789abcdef0123456789abcdef
```

**So far this works only with [OpenCode Go](remote.md#with-bench-run)**, where a
[first small run](remote.md#the-first-real-run) worked. With any other address
both commands end with `unsupported` and send nothing.

`run` starts a locked plan. There is one run per plan, with the same 32 digits.
A second `run` launches nothing and says how far the first one is. `resume`
goes on with an open run. Both can [stop after a chosen
place](#stop-after-a-chosen-place). `--config`, `--out`, `--max-workers`,
`--max-spend-usd-micros` and `--close` are refused for now.

1. The command compares the agent, its settings and every tool of the project
   with the plan. It then asks **once** and shows everything together: provider,
   account and address, the provider's own name for the model, the effort, the
   most calls and time, what is sent, that a request is
   [sent again](trials.md#a-reply-that-breaks-off) after its reply broke off,
   what can cost extra, and the names of this computer that
   [an agent can see](trials.md#what-a-worker-learns-about-the-computer)
   and pass on: disks and folders, labels of disks, the kernel and the NIS
   domain. Waits that the provider asks for before a run come on top of the time
   in "At most", and nobody can tell in advance how long they are.
2. After a yes it reads all of this again. If anything differs, nothing starts.
   The yes is kept for this run and this text, so `resume` does not ask again. A
   new name of a disk or another part does ask again, and without a terminal the
   command then stops. These names are compared before each launch as well.
   **`run` asks whenever it has to make the run**, also if you have already
   allowed this plan. Otherwise an old yes could send all calls a second time
   after the run was moved away or deleted. The screen then says this first, but
   only if the rest of it is still the same text. After an update of the kernel,
   of ModernFlowBench or a new name of a disk it asks without this hint, and a
   yes sends all calls again as well.
3. A finished run of an earlier command that has no grade yet gets it now. This
   needs the same checks as step 5, but no key. If every place was used and no
   second attempt is due, no key is needed at all.
4. The connection asks for the key of the subscription. What you type is not
   shown. The key is kept in memory only, so every command asks again. Without a
   terminal, or with `--ci` or JSON output, nobody can type it and the command
   stops with `provider`.
5. The verifier has to agree with the examples of the suite again. This happens
   once in each command and again after an hour or more of waiting. The screen
   says how long it took.
6. The agents get their tasks one after another, in the order of the plan. When
   one has ended, the screen says how long it took and how many calls it made,
   but not whether its work is good. Calls that the provider refused, or that
   never left because there was no connection, do not count. Each finished run
   is graded before the next one starts, so that a changed tool or a full disk
   shows early. Before each grade the tools are compared with those of
   `bench prepare`, and afterwards once more before it is saved. If one is
   different, nothing is graded or launched, and the command names it. Put the
   tool back, and `resume` grades the place.
7. After the last run of an agent, some results can be
   [graded again](grading.md#grading-again-after-other-programs), because other
   programs got in the way. The screen only says that it happens. Before each
   round the command waits up to ten minutes until the others use less of the
   processors. No result is graded more than three times, and this limit is the
   same for every arm.
8. After the last grade the run is closed. A closed run never changes.

### Stop after a chosen place

```sh
bench run --plan plan_0123456789abcdef0123456789abcdef --stop-after 1
bench resume --run run_0123456789abcdef0123456789abcdef --stop-after 1
```

With `--stop-after N` a command uses only the places 1 to N of the plan. As soon
as all of them are graded, it stops with code 3 and `incomplete`. Nothing is sent
for the next place. The run stays open, and `bench report` can show it.

- **The question names only the runs, calls and time up to place N,** so a yes to
  it covers no later place. Going on with a higher N or without the option asks
  again, unless you have already allowed that for this run.
- **N counts from the start of the plan,** not from this command. So you can repeat
  the same command after Ctrl+C, a crash or a lost answer, and it still uses no
  place after N. A second attempt after a limit of the provider belongs to its
  place, so place N can have one too, and the question counts it.
- If place N already has its grade, the command asks nothing, needs no key and
  says so. If an earlier command left an agent without a grade, also at a place
  after N, that grade comes first. Nothing is sent for it.
- Two lost answers in a row stop the command earlier, as without the option.
- Results that other programs got in the way of are graded again only after the
  last place of the plan. Until then such a place has no verdict.
- With N as high as the number of places, or higher, the option changes nothing.

`bench plan` shows which task and which arm come first. The order is random, and
each new plan has its own.

### While it runs

**Do not update the system or its tools before the run is closed.** A run
compares every arm with the same tools, and the repeated grades come last. Also
keep other programs quiet, above all containers and builds. If a tool stays
changed, `bench report` still shows every saved result.

**Keep the computer awake.** A sleep can cost an agent its run, and a whole
comparison takes hours. `bench` does nothing about that by itself. With systemd
you can start it like this, and Ctrl+C and the exit code work as before:

```sh
systemd-inhibit --what=idle:sleep:handle-lid-switch bench run --plan plan_0123456789abcdef0123456789abcdef
```

With OpenCode Go, one line for each limit of the subscription says how much of it
is used: after the sign-in, before each launch and at the end. These numbers come
from the [usage page](remote.md#what-an-answer-means) and only inform you. If one
is missing or strange, the line says that it is not known, and the run goes on.

While a run is open, both commands show counts and never a grade. Otherwise
somebody could stop because of a result. A place counts as graded after its
first grade, also if it gets another one later. Before they ask for a key, and
before each launch and each grade, they wait until enough memory, processes and
disk space are free. With registry packages this includes the disk with
`/var/tmp`. After such a wait they look at all of it again. If the provider
still asks to wait when the next agent could start, this wait comes before the
looks at the free space and at the age of the checks in step 5.

**Ctrl+C** ends the agent and stops the command. The place of that agent counts
as used and gets no verdict, because only the edits of an agent that has
finished are kept. An agent can be
[done while its last model call is still open](trials.md#how-a-trial-ends). Then
the screen says that its work counts and that only the bill is missing. Ctrl+C
skips this wait and stops the command, and the work still counts. `resume` first
grades finished runs that have no grade yet. Only then does it ask for a key and
go on. It never repeats one.

**Only one run at a time** uses a provider. The [record of all calls](broker.md)
in `$XDG_STATE_HOME/modernflowbench/broker` keeps a lock for it. If this record
is missing or damaged, no run goes on and no other one starts, because nobody
could tell which calls were made for the same account.
[Restore it from a copy](#copies-of-private-state). Without one, a new record
starts only after you have moved both `broker` and `runs` away. That gives up all
open runs, and the new record does not know what was used before.

If a limit of the provider ends an attempt, the command says which one. An
attempt that a limit ended is repeated once if the plan allows it. If the
allowance is used up, the command stops before the next attempt with what the
provider said, and `resume` goes on once the connection reports that calls are
possible again. After the last place that it may use, nothing is left to stop.

**If the last answer of the provider to an agent does not arrive**, the command
says so and goes on with the next agent, if one is left. The place counts as
used and gets no other try. **After two such ends in a row the command stops**,
because a bad connection would use up one place after the other. `resume` goes
on with the next place and counts from zero. If it stops soon as well, try again
later. Results that are due to be [graded
again](grading.md#grading-again-after-other-programs) wait for that too.

These ends count, and most of them leave the place without a verdict:

| What happened | Verdict | In `bench report` |
| --- | --- | --- |
| The attempt ended as `unsettled`, or after a minute without a connection. Or something on this computer ended it while there was no connection | None | Counted for each arm as lost without an answer |
| The time ran out before the last call had a connection | **`fail/task_timeout`, a loss for this arm.** [Nobody can tell](trials.md#time-spent-waiting-for-the-provider) a missing connection from one that was about to be there. Only after more than 10 minutes of waiting it is excused, in a [plan of an earlier version](trials.md#time-spent-waiting-for-the-provider) after any wait | A timeout like any other, or an excused one |
| The agent was already done, and nobody knows what became of its last call. The model can have been slow, or you pressed Ctrl+C | The one that its work gets | Only the call, as "1 with an unknown end" |
| Something on this computer ended the attempt during a call, for example because it slept | None | The end `interrupted`, and the call as "1 with an unknown end" |

- **Any other end sets the count back to zero**, also a limit of the provider,
  Ctrl+C while the agent was at work and a model that was too slow. If the time
  runs out during a call, that is certain only if the complete reply still comes
  in the next 20 seconds at most, or if the model was
  [provably still writing](trials.md#a-reply-that-comes-too-late).
- **A crash changes nothing**, and neither does a stop for another reason. The
  count comes from the saved attempts, so `resume` still knows of a lost answer
  right before it. Only if the command ends right after it has graded the second
  one, the message about the two can be missing, and `resume` counts from zero.

Some answers mean that the next call would most likely end in the same way, for
example an [unknown form](remote.md#what-an-answer-means) or a refused key. The
command then names the reason. A later command does not know it. **`resume` takes
the next place and will most likely stop there again**, so go on only once the
reason is gone.

If a call was paid by something other than the subscription, nothing more is sent
for this account, also not for another plan. Look at the billing page of the
provider. `resume` then asks nothing and only grades what has no grade yet. The
open run of another plan for this account gets its missing grade as well, but
with places left it still asks for the key, and only then says why nothing goes
on.

If an answer names [another model](trials.md#another-model) than the plan, that
attempt still ends and gets its grade, but no further one starts in any arm. The
command names the model that was asked for and the ones that answered. `resume`
then asks nothing, sends nothing and only grades what has no grade yet. The run
stays open, `bench report` shows it, and another model needs a new plan. If this
happens at the last place, nothing is left to stop. The run then closes as
usual, and only `bench report` says that another model answered. But if a limit
ended that attempt and the plan allows a second one, the run stays open as well.

A run has its own folder `runs/run_<32 hex digits>` in private state. Besides
the journals it can hold `provider.log`, which says for each agent how its calls
ended. It contains no text of the provider, no key and no name of an account.
The program never reads it.

| Code | Reason | What happened |
| --- | --- | --- |
| 0 | `ok` | Every run has ended and is graded. |
| 1 | `regression` | The same, but there is a new regression and the plan forbids them. |
| 2 | `approval_required`, `config`, `busy`, `missing_dependency`, `invalid_artifact`, `unsupported`, `usage` | This command started nothing. The message names the next step. |
| 3 | `provider` | The provider does not go on for now, two agents in a row did not get their last answer, one came from another model or was paid outside the subscription, or the sign-in does not fit. The run is open. |
| 3 | `cancelled` | Ctrl+C. The run is open. |
| 3 | `incomplete`, `busy`, `approval_required`, `missing_dependency` | The run is open, also after `--stop-after`, or it is closed and not every place has a usable grade. |
| 4 | `internal` | The run, the plan or the record of calls is damaged or cannot be written. |

A command that may have sent something never ends with 2. JSON output follows
the [result schema 2.0](../crates/bench-cli/src/commands/run-result.schema.json)
([example](../crates/bench-cli/src/commands/run-result.example.json)).
`progress` counts the places of the plan, those whose task an agent got, and
those of them with a grade. A place counts from the moment in which its agent is
launched, also after a crash. If the files of the run are damaged or another
command holds them for too long, only the places of the plan are known, and
`launched` and `graded` are missing. `next` is `resume` for an open run that can go on
and `inspect_report` for a closed one, after an answer of another model or after
a call paid outside the subscription. Progress goes to the error output.

### Copies of private state

**Copy `broker` and `runs` together, while no command runs, and again after the
last command.** Both keep the attempts of each plan. Before a question, a key or
a look at the usage page, `run` and `resume` compare them:

| What they find | What it means |
| --- | --- |
| The record has a call of an attempt that the run does not know. | The folder of the run is an older copy, or it is gone. Going on would send calls again. |
| The run has started an attempt that the record does not know. | The record is an older copy and misses calls. |

Then the command ends with `invalid_artifact`, says which of the two is too old,
and asks, sends and grades nothing. The run stays the same byte for byte. In the
record only a counter goes up that counts how often it was opened. Restore the
older one from a newer copy.
Without one, only a new plan goes on. It starts from nothing and has limits of
its own. `bench report` still shows a run that is there. Other plans in the same
record do not matter, and neither does a command that ended early or a
[loss of power](trials.md#power-lab).

**Some older copies look right, and nobody can tell:**

- `broker` and `runs` come back from the same older copy. Then `resume` sends
  the calls after that copy again. It asks no question as long as the yes to this
  plan is there, and that one is older than the first call.
- A copy made while an agent was at work can miss its later calls. Its place
  counts as used in both, so none of them is sent again. If only `runs` comes
  back from such a copy, a result that was finished later is lost: `resume` sends
  nothing for this place and treats it as interrupted.
- An attempt made no call, and `runs` comes back from a copy before it. Its place
  counts as free again and gets a new agent, because only calls count.
- Other things that only the record knows, such as an approval that somebody took
  back or a limit of the provider, can be missing in an older copy of it in which
  no attempt is missing.

### Reproduce a run

```sh
.venv/bin/python scripts/check-prepare-command.py --lab
.venv/bin/python scripts/check-prepare-command.py --lab --packages
```

On a dedicated Linux host with the [requirements of a trial](trials.md#requirements),
this goes from a synthetic Rust library through all commands to a locked plan
and then runs it. A test calls the same code as `bench run`, with the real
sandbox, OpenCode 2.6.7 and the real verifier. Only the provider is a script.
The test stops the third agent, resumes and expects the other places to be used
and graded exactly once. After the stop, the requests go through the
[connection to OpenCode Go](remote.md) with another script in place of curl. Set `BENCH_TEST_OPENCODE` if the program is not
`/usr/bin/opencode`. No model is called. The second command does the same for a
library with two registry packages, which Cargo packs from a few made up lines.
It also deletes the private copy of the archives as soon as the suite is tried.

## Permissions

Nothing in this document gives permission to run something, apart from a
[grant](../crates/bench-cli/src/permission/mod.rs). It is written after a
person has answered a question in a terminal with `y` or `yes`. End of input
and any other answer are a no. Keys pressed before a question was visible, or
left over from the answer to an earlier one, never count. The question
therefore follows its screen only after a second without any key, whether or
not it was Enter. Keys do not appear in that time, and Ctrl+C works. If they do
not stop within five seconds, the answer is no. If another program ends the
command in that time, `stty sane` repairs the terminal. There is no option that
answers for the user.

Names from the project cannot imitate the screen. Control, direction and
invisible characters appear as `\u{…}`, and a line that is too long goes on
below after `>`.

1. The command reads its inputs, shows them and asks. It holds no lock while
   it waits.
2. After a yes it reads all inputs again. If the digest or anything on the
   screen is different, it stops. Nothing is stored or run.
3. It stores the grant and goes on with the inputs from step 2. If another
   command uses private state, it waits up to 30 seconds. After that the
   answer is lost and has to be given again.

Later the same operation with the same digest needs no question. Without a
terminal, with `--ci`, `--format json` or `CI=true`, only a stored grant
counts. The one exception is a `bench run` that has to make its run: it
[always asks](#run-the-comparison), and its grant only serves `bench resume`.

A grant is a file `grant_<32 lowercase hex digits>.json` in private state. It
uses the lock, permissions, size limit, checksum and publication steps of the
discovery record and never changes.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `grant-1`. |
| `record.id` | `grant_` and 32 lowercase hexadecimal digits. Matches the file name. |
| `record.operation` | `build` (this source with these tools), `check` (example edits and tests), `run` (a plan's worker and the checks of its edits) or `verify` (grade saved edits with another verifier). |
| `record.subject` | Lowercase SHA-256 of the exact record that the user approved. For `build` it is the [prepared record](prepare.md), for `check` the [subject](#validation-record) of a validation. For `run` it is the array `["run-1", <digest of the plan>, <text of the screen>]`. |
| `record.user` | Numeric Linux user ID of the person who answered. |
| `record.granted_ms` | Time of the answer in Unix milliseconds. For display only, a grant does not expire. |
| `digest` | SHA-256 of `record` as above. |

A damaged file, another version, another user or an unknown field allows
nothing and does not hide an intact grant. A file `withdrawn_<grant ID>.json`
ends the grant, whatever it contains. Sending project data to a provider and
using a subscription are not grants. The [broker](broker.md) keeps those
approvals. See the [schema](../crates/bench-cli/src/permission/schema.json)
and [example](../crates/bench-cli/src/permission/example.json).

## Prepared environment record

The file `stage_environment_<32 hex digits>.json` binds a finished
[preparation](prepare.md) to its inventory. It holds no copy of the source
and none of the build. A later command reads the source again through the
inventory and compares every tool with the record.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `environment-stage-1`. |
| `record.id` | `environment_` and 32 lowercase hexadecimal digits. Every preparation gets a new one. |
| `record.inventory_id` | The discovery it was built from. Its manifest digest must be the one in `prepared`. |
| `record.prepared_digest` | Lowercase SHA-256 of `prepared`, which is also the subject of the build grant. |
| `record.prepared` | The complete [prepared record](../crates/bench-core/src/suite/prepared/schema.json): recipe, tools, lock files and limits. |
| `record.service` | The service document of an API, otherwise null. Its digest must be the one in the recipe. |
| `record.toolchain` | Absolute path of the installed toolchain as 1 to 4,095 bytes, or null. Private, like the project path. |
| `record.artifact_digest` | Lowercase SHA-256 of the file that both builds produced. |
| `digest` | SHA-256 of `record` as above. |

The size limit is 3 MiB. See the
[schema](../crates/bench-cli/src/stages/environment.schema.json) and
[example](../crates/bench-cli/src/stages/environment.example.json).

## Saved cases record

The file `stage_cases_<32 hex digits>.json` keeps one accepted file of cases
with its environment. The candidate IDs `candidate<position>_<32 hex digits>`
end with the same digits. The record contains prompts, answers and example
edits, so it stays private. A later command checks all of it again.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `cases-stage-1`. |
| `record.id` | `cases_` and 32 lowercase hexadecimal digits. |
| `record.environment_id` | The saved environment that the cases were checked against. |
| `record.cases` | The complete file as written, [`authored-cases-1`](#the-file-authored-cases-1). |
| `digest` | SHA-256 of `record` as above. |

The size limit is 32 MiB plus 4 KiB. See the
[schema](../crates/bench-cli/src/stages/cases.schema.json) and
[example](../crates/bench-cli/src/stages/cases.example.json).

## Validation record

The file `stage_validation_<32 hex digits>.json` says what a validation tried.
The validation IDs `validation<number>_<32 hex digits>` end with the same
digits, and so do the ID and the store of the later suite. The number follows
the order of the task names.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `validation-stage-1`. |
| `record.id` | `validation_` and 32 lowercase hexadecimal digits. Every validation gets a new one. |
| `record.environment_id`, `record.cases_id` | The environment and the saved file of cases. |
| `record.positions` | The selected cases by their position in that file, from 1. |
| `record.subject` | SHA-256 of `["check-1", verifier, cases]` as compact JSON, also the subject of the `check` grant. `verifier` is the digest of the [verifier document](grading.md#prepared-project-verifier), which names the source, tools, build command, limits, probe and grading code. `cases` is the digest of the `verifier` settings and the selected cases as written. |
| `record.object_digest` | SHA-256 of the suite record that can be frozen. |
| `digest` | SHA-256 of `record` as above. |

The evidence already lies in the store `suite_<32 hex digits>`, together with a
copy of the project and the cases. Only `suite freeze` adds the index below, so
no other command finds the suite before that. See the
[schema](../crates/bench-cli/src/stages/validation.schema.json) and
[example](../crates/bench-cli/src/stages/validation.example.json).

## Frozen suite and plan records

All plans for a suite share its [private store](suite.md) under the suite
ID. Each distinct project file or evidence blob takes one row there. An
index named `stage_<id>.json` next to the store links a suite or plan ID to
the digest needed for replay. The file uses the same lock, permissions,
size limit, checksum and publication steps as the discovery record. The
lookup holds the lock through replay. Only stage IDs can leave the store
in a command result.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `frozen-stage-1`. |
| `record.id` | `suite_` or `plan_` and 32 lowercase hexadecimal digits. Matches the lookup ID and the ID in the replayed object. |
| `record.suite_id` | The suite's own ID, also present in every plan made from it. |
| `record.object_digest` | Lowercase SHA-256 of the complete stored suite or plan record. |
| `digest` | SHA-256 of `record` as above. |

The controller commits the objects before publishing the index. A missing
index never selects a store by guesswork. Repeating a save with the same
object checks that all its data are still readable. A different object with
that ID is refused. When reading or saving a plan, the controller checks
that the suite is registered as a suite in that database and that the
plan names its exact digest. Reopening a plan still checks the suite's
contents. This applies to both ordinary and subscription plans. Neither
authorizes a build or a provider call.

If the index exists but the suite database is missing, damaged or lacks
the registration, check storage permissions and free space. Restore the
complete store from a trusted backup or freeze a new suite. If the database
format has changed, try the version that saved it.

An older suite store stays readable by digest. Registration needs the
checked suite or plan. No object or manifest is rewritten. See the
[schema](../crates/bench-cli/src/stages/frozen.schema.json) and
[two examples](../crates/bench-cli/src/stages/frozen.example.json) from
the one-round synthetic Parcel plan.

## Launch record

The file `stage_launch_<32 hex digits>.json` belongs to the plan with the same
digits. A plan only has digests of the provider, account and address, and a
short name of the model. This record keeps the real names, so that a person can
read them before a run and in its report. It is written before the plan and
allows nothing.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `launch-stage-1`. |
| `record.id` | `launch_` and the digits of the plan. |
| `record.environment_id` | The saved environment whose tools grade the work. |
| `record.plan_digest` | SHA-256 of the stored plan. |
| `record.agent` | The complete [agent file](#the-agent-file-agent-preset-1). Everything that the plan fixes by digest has to match it. Without `context_tokens` it is from an earlier version. `bench report` still reads such a run, but only that version can finish it. |
| `digest` | SHA-256 of `record` as above. |

See the [schema](../crates/bench-cli/src/stages/launch.schema.json) and
[example](../crates/bench-cli/src/stages/launch.example.json).
