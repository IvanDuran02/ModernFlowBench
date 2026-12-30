# Passing a project between commands

## Report a saved run

Use the exact run ID from a registered project run. The following ID is
illustrative. The first command shows the primary comparison. The second
requires a plan with a `bare` arm.

```sh
bench report --run run_dddddddddddddddddddddddddddddddd
bench --ci --format json report --run run_dddddddddddddddddddddddddddddddd --treatment bare
```

Both commands read stored, scripted runs. No command yet creates one.
Run the [offline check](../scripts/check-report-command.py) after setup
to exercise the examples in temporary storage. Demo IDs, older unregistered
journals and subscription reports are unsupported. The original demo and
preflight commands still use their version 1.0 results. No migration runs.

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
Use a build with execution enabled to resume grading an interrupted run.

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

The stage store is a library. The existing `discover` command and its 1.0
inventory stay unchanged. Older inventories have no saved path. Looking one
up returns `Unknown`, even when another inventory is available. Discover the
original project again to make a new binding. There is no automatic migration.

## Private discovery record

Discovery needs the absolute project path to check the scope again. The
inventory contains only a hash of that path. Keep the path in a separate
private file so preparation can return to the same project from any working
directory. The controller calls `stages::save_inventory` with the values from
one discovery, then `stages::inventory` with the requested ID. Both check the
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

## Permissions

Nothing in this document gives permission to run something, apart from a
[grant](../crates/bench-cli/src/permission/mod.rs). It is written after a
person has answered a question in a terminal with `y` or `yes`. End of input
and any other answer are a no. Keys pressed before a question was visible, or
left over from the answer to an earlier one, never count. There is no option
that answers for the user. Names from the project cannot imitate the screen:
control, direction and invisible characters appear as `\u{…}`, and a line that
is too long goes on below after `>`.

This is the library behind the coming `prepare` command. No command asks a
question or writes a grant or an environment record yet.

1. The command reads its inputs, shows them and asks. It holds no lock while
   it waits.
2. After a yes it reads all inputs again. If the digest or anything on the
   screen is different, it stops. Nothing is stored or run.
3. It stores the grant and goes on with the inputs from step 2. If another
   command uses private state, it waits up to 30 seconds. After that the
   answer is lost and has to be given again.

Later the same operation with the same digest needs no question. Without a
terminal, with `--ci`, `--format json` or `CI=true`, only a stored grant
counts.

A grant is a file `grant_<32 lowercase hex digits>.json` in private state. It
uses the lock, permissions, size limit, checksum and publication steps of the
discovery record and never changes.

| Field | Meaning |
| --- | --- |
| `record.format` | Exactly `grant-1`. |
| `record.id` | `grant_` and 32 lowercase hexadecimal digits. Matches the file name. |
| `record.operation` | `build` (this source with these tools), `check` (example edits and tests), `run` (a plan's worker and the checks of its edits) or `verify` (grade saved edits with another verifier). |
| `record.subject` | Lowercase SHA-256 of the exact record that the user approved. For `build` it is the [prepared record](prepare.md). |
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
