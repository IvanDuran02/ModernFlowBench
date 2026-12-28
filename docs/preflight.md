# Offline project discovery

This first M2.1 slice identifies likely tools and context files on Linux. The inventory is descriptive and grants no authority to install, disclose or run anything. A successful doctor means the checks completed. Tool presence, host RAM and free space do not prove a runner will fit. Account status, provider selection, tool versions, effective quotas and isolation remain unverified. Installation proposals are manual guidance. `doctor --install` returns `2 unsupported`.

## Select the source

| Command after `bench` | Scope |
| --- | --- |
| `doctor --repo DIR` | Metadata only. No private state writes, credential reads or project processes. |
| `discover --repo DIR` | Git HEAD. Excludes uncommitted changes even when the tree is dirty. |
| `discover --repo DIR --revision REF` | HEAD, a full SHA-1 commit ID or a direct commit ref under `refs/heads/` or `refs/tags/`. No expressions, abbreviated IDs or annotated tags. |
| `discover --repo DIR --working-tree` | Required for plain directories. Includes local, untracked and ignored files. Excludes `.git` entries and directories named `target`, `node_modules`, `.venv`, `.dart_tool`, `__pycache__` and `.handoff`. |

The VCS label describes the selected root only. A subdirectory without its own Git metadata is a plain folder. The scanner never searches ancestor directories.

Use a trusted binary, trusted system tools and a stable local filesystem. The reader requires Linux `openat2` and procfs. It refuses symbolic links, non-UTF-8 names, special files, multiply linked files and nested mounts. Concurrent edits can invalidate a capture. This is an inventory, not an atomic filesystem snapshot. Never use it directly as a build input.

Git discovery uses `/usr/bin/git`, `/usr/bin/timeout` and `/usr/bin/prlimit` in a temporary bare store. It copies bounded local objects including unselected history. The reader recomputes the Git IDs of the selected commit, every reachable tree in that snapshot and each selected blob before publishing. These checks detect mismatched contents. They do not establish collision resistance, authenticate the author or verify earlier history. A local clone with hardlinked Git objects requires a separate clone made with `git clone --no-hardlinks` or an explicit working-tree scan. The checkout's Git config, index, hooks, remotes and filters stay out of that store. Standard packs and Git maintenance loose-object packs are supported. Partial packs, alternates and submodule entries are unsupported. Linked worktrees using the standard absolute pointer need interactive confirmation of the common Git directory on first use. Confirmation happens before staging and the scan timer. A successful check saves a private binding atomically. A damaged binding requires a fresh confirmation. Unattended discovery requires a matching binding provisioned outside the checkout. Verify the displayed location before approving. Delete the associated binding to require confirmation again.

## Limits and results

- Scan budget of 120 seconds checked between operations. Slow filesystem operations can outlast it. At most 120,000 entries, 512 MiB selected contents, 16 MiB per file, 24 MiB path or tree listing, 2,048 bytes per path and 64 nested directories. Git staging has separate limits of 120,000 entries and 256 MiB object contents plus filesystem overhead.
- If a scan stops, inspect stderr for progress. Choose a narrower root with `--working-tree` or a complete smaller checkout. No partial inventory is accepted. There is no automatic downgrade.
- `bench --ci --format json discover --repo DIR` writes one [CLI result](../plan/m0/04-cli.md#machine-interface). Look up `refs.inventory_id` on success. Diagnostics go to stderr. Keep both private.
- Inventories live under `$XDG_STATE_HOME/modernflowbench` or `~/.local/state/modernflowbench`. Choose a trusted state location outside the checkout. Remove an inventory directory when finished. Automatic retention and recovery are pending. During a scan, SIGINT and SIGTERM request cancellation at the next checkpoint. Cancellation before publication returns exit 3. Handled failures and cancellation attempt to remove staging. A crash may leave a hidden `.inventory_*` directory containing private Git objects. Inspect and remove only the specific abandoned directory after confirming no scan is active.

## Private inventory format

The [frozen inventory and manifest](../plan/m0/01-data.md#private-lifecycle) reference SHA-256 digests of compact JSON files. The manifest pins the inventory and the set of sidecar digests. The following local sidecars belong to producer `preflight_1`. They are sensitive, even with hashed paths.

| File | Meaning |
| --- | --- |
| `snapshot.json` | Map of relative UTF-8 path hashes to executable bit, space and SHA-256 of exact file contents. |
| `exclusions.json`, `context.json` | Sorted path hashes of explicitly skipped entries and potential context sources. Presence never proves activation. |
| `discovery.json` | Version 1 selection, revision where applicable, counts, bytes, manifest directories keyed by path hash, and heuristic indicators. Execution eligibility is always false. |

Signals come from filenames and a few content markers. They can miss secrets, build systems and dependencies. A missing indicator cannot clear a project for sharing. Confirming false positives, dependency graphs, protected CI provisioning, execution, and the shared runner ledger remain separate work.
