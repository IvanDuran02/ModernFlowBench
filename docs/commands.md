# Passing a project between commands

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
record and manifest each have a 24 KiB limit. The writer syncs a new file
with mode 0600, renames it without replacing an existing entry and syncs
the directory. A crash before the rename leaves no visible binding. A later
discovery uses a fresh ID. A reader refuses links, shared files, duplicate
fields, extra fields and damaged data.

See the [schema](../crates/bench-cli/src/stages/schema.json) and
[example](../crates/bench-cli/src/stages/example.json). The
[independent check](../scripts/check-stages.py) uses a synthetic manifest
fragment to test the byte calculation. It does not build a project.
