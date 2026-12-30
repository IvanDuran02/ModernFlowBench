# Offline project discovery

M2.1 identifies likely tools and context files on Linux. The inventory is descriptive and grants no authority to install, disclose or run anything. A successful doctor means the checks completed. Tool presence, host RAM and free space do not prove a runner will fit. Account status, actual provider selection, tool versions, effective quotas and isolation remain unverified. Installation proposals are manual guidance. `doctor --install` returns `2 unsupported`.

## Select the source

| Command after `bench` | Scope |
| --- | --- |
| `doctor --repo DIR` | Local metadata and optional private policy only. No state writes, credential reads or project processes. |
| `discover --repo DIR` | Git HEAD. Excludes uncommitted changes even when the tree is dirty. |
| `discover --repo DIR --revision REF` | HEAD, a full SHA-1 commit ID or a direct commit ref under `refs/heads/` or `refs/tags/`. No expressions, abbreviated IDs or annotated tags. |
| `discover --repo DIR --working-tree` | Required for plain directories. Includes local, untracked and ignored files. Excludes `.git` entries and directories named `target`, `node_modules`, `.venv`, `.dart_tool`, `__pycache__` and `.handoff`. |

The VCS label describes the selected root only. A subdirectory without its own Git metadata is a plain folder. The scanner never searches ancestor directories.

Use a trusted binary, trusted system tools and a stable local filesystem. The reader requires Linux `openat2` and procfs. It refuses links in the path to the root, non-UTF-8 names, special files, multiply linked entries and nested mounts. [Project file links](#symbolic-links) have separate rules. Concurrent edits can invalidate a capture. This is an inventory, not an atomic filesystem snapshot. Never use it directly as a build input.

Git discovery uses `/usr/bin/git`, `/usr/bin/timeout` and `/usr/bin/prlimit` in a temporary bare store. It copies bounded local objects including unselected history. The reader recomputes the Git IDs of the selected commit, every reachable tree in that snapshot and each selected blob before publishing. These checks detect mismatched contents. They do not establish collision resistance, authenticate the author or verify earlier history. A local clone with hardlinked Git objects requires a separate clone made with `git clone --no-hardlinks` or an explicit working-tree scan. The checkout's Git config, index, hooks, remotes and filters stay out of that store. Standard packs and Git maintenance loose-object packs are supported. Partial packs, alternates and submodule entries are unsupported. Linked worktrees using the standard absolute pointer need interactive confirmation of the common Git directory on first use. Confirmation happens before staging and the scan timer. A successful check saves a private binding atomically. A damaged binding requires a fresh confirmation. Unattended discovery requires a matching binding provisioned outside the checkout. Verify the displayed location before approving. Delete the associated binding to require confirmation again.

## Symbolic links

Discovery reads a Git link blob (mode `120000`) or the text of a working-tree link through a pinned handle. It never opens the destination through the link. An alias such as `CLAUDE.md -> AGENTS.md` counts as a second entry, with nine bytes of its own. Both names appear as hashes in the context index. The target text can reveal private paths. Keep the inventory private.

Use a relative UTF-8 file target of at most 2,048 bytes. Start from the folder holding the link. Leading `../` steps may go up to the selected root. For example, `docs/rules -> ../AGENTS.md` is allowed. A parent step after a named component is ambiguous if the component is itself a link, so put all parent steps first. The resulting name must be a [valid project path](suite.md#when-something-is-refused). Absolute paths, escapes, loops and chains longer than 40 links stop the scan. [Directory aliases](https://github.com/IvanDuran02/ModernFlowBench/issues/32) could expose a whole subtree under another name, including agent settings. The scan refuses links to known directories, including empty and excluded directories. Git usually omits empty directories from commits. In that case the target is missing from the selected revision. Use individual file links instead. These rules apply to the selected entries only. Git objects, refs, policy and private state still require regular files.

A destination missing from the selection may be ignored by Git or produced by a build. Discovery records the link and flags each link in the incomplete chain. Check `discovery.json` and select a complete source before making a suite. Nothing is fetched.

## Optional private settings

The defaults need no configuration. For a tighter budget or an agent-relayed selection, create `preflight.json` under `$XDG_STATE_HOME/modernflowbench` or `~/.local/state/modernflowbench`. Use an owner-only directory (0700) and file (0600) outside the project. Never put credentials in this file. No repository configuration is loaded as policy.

```json
{
  "version": 1,
  "limits": {"entries": 10000, "bytes": 8388608, "seconds": 30},
  "selections": [{"provider": "example", "harness": "codex", "model": "example-model"}]
}
```

Only `version` is required. Supply all three positive integer limits together, each at or below the defaults below. The file is limited to 64 KiB. Unknown or duplicate keys, positional records and unsupported versions fail closed. Labels start with an ASCII letter or digit and allow up to 96 ASCII letters, digits, dots, underscores, plus signs and hyphens in total.

- **Selections.** Up to 16 declarations with provider, harness and model labels. Optional `effort` and `tier` stay unknown when omitted. Doctor previews a single declaration. Multiple declarations are ambiguous. No selection is verified or activated. A terminal launched by an editor supplies no identity evidence.
- **Package proposals.** The optional `packages` array accepts one record per tool with `tool`, `source` and `version` labels, positive integer download `bytes` up to 9,007,199,254,740,991 and a lowercase 64-digit hex `sha256`. Use only reviewed catalog data. Supported names are `git`, `timeout`, `prlimit`, `docker`, `bwrap`, `qemu-system-x86_64`, `mkfs.ext4` and `mkfs.xfs`. Doctor checks `/usr/bin` and also checks `/usr/sbin` for the two filesystem formatters. For a missing tool, doctor shows the supplied pin, intended destination, privilege and removal guidance. Without a pin it asks for a reviewed package or provisioned runner. It never fetches or verifies packages. The optional lab list is a partial capability check. See the [full prerequisites](roadmap/feasibility.md).
- **Private display.** Doctor prints model labels and package pins only in interactive text mode with all streams attached to a terminal. Use `--ci` or `--format json` for automation. `CI=true` also suppresses private display.
- **Sensitive files.** Review the `sensitive_review.open` records in the private `discovery.json`. The `sensitive_name` rule flags `.env`, `.env.*`, `*.key` and `*.pem`. The `private_key` rule looks anywhere in a file for PEM or PGP private-key headers with labels up to 64 uppercase ASCII letters, digits or spaces. This includes quoted and embedded headers. Verify the file independently. Compute SHA-256 over its relative UTF-8 path without a leading `./` or newline and over its exact bytes. For a confirmed false positive, copy that complete record into the policy's `false_positives` array (up to 128 unique records). Rerun discovery. A matching scope, path, content and rule move the record into the reviewed list. An edit, path change, different root identity or switch between commit and working tree reopens it. This never clears a file for disclosure. The policy can hold fewer decisions than a scan can report. If you have more than 128 false positives or the policy exceeds 64 KiB, the remaining findings stay open. For separate reviews, explicitly choose smaller roots and verify each new scope.

## Limits and results

- Scan budget of 120 seconds checked between operations. Slow filesystem operations can outlast it. At most 120,000 entries, 512 MiB selected contents, 16 MiB per file, 24 MiB of paths and link targets, 24 MiB Git tree listing, 2,048 bytes per path and 64 nested directories. At most 4,096 sensitive findings and 32 MiB per sidecar. Git staging has separate limits of 120,000 entries and 256 MiB object contents plus filesystem overhead.
- Above 20,000 files and links or 96 MiB of selected contents, discovery can still finish. Its summary explains which [suite limit](suite.md#limits) the selection exceeds. Select a smaller root before preparing a suite.
- If a scan stops, inspect stderr for progress. Choose a narrower root with `--working-tree` or a complete smaller checkout. No partial inventory is accepted. There is no automatic downgrade.
- `bench --ci --format json discover --repo DIR` writes one [CLI result](../plan/m0/04-cli.md#machine-interface). Look up `refs.inventory_id` on success. Diagnostics go to stderr. Keep both private.
- Inventories live under `$XDG_STATE_HOME/modernflowbench` or `~/.local/state/modernflowbench`. Choose a trusted state location outside the checkout. Remove an inventory directory when finished. Automatic retention and recovery are pending. During a scan, SIGINT and SIGTERM request cancellation at the next checkpoint. Cancellation before publication returns exit 3. Handled failures and cancellation attempt to remove staging. A crash may leave a hidden `.inventory_*` directory containing private Git objects. Inspect and remove only the specific abandoned directory after confirming no scan is active.

## Private inventory format

For [preparation](prepare.md#start-with-discovery), the library also returns the resolved root, inventory ID and manifest digest privately. The CLI output and discovery files omit the root path.

The [frozen inventory and manifest](../plan/m0/01-data.md#private-lifecycle) reference SHA-256 digests of compact JSON files. The manifest pins the inventory and the set of sidecar digests. Projects without links keep producer `preflight_3` and the same sidecar formats. Projects with links use `preflight_4` and the [linked snapshot and discovery schema](../crates/bench-cli/src/preflight/schema.json). They are sensitive, even with hashed paths. Producer `preflight_2` recognized fewer context files, so its context index can differ for the same source.

| File | Meaning |
| --- | --- |
| `snapshot.json` | Map of relative UTF-8 path hashes to executable bit, space and SHA-256 of exact file contents. With links, `{"format":"tree-2","files":{…}}` wraps this map. A link row is `link`, a space and SHA-256 of its exact target text, including any `./`. |
| `exclusions.json`, `context.json` | Sorted path hashes of explicitly skipped entries and potential context sources. The [shared filename rules](../crates/bench-core/src/context.rs) cover READMEs, known agent instruction files and agent directories. Presence never proves activation, and an unlisted file can still influence an agent. |
| `discovery.json` | Version 2 selection and revision where applicable, effective limits, policy digest, scope, counts, bytes, sensitive findings, manifest roots and heuristic indicators. Each indicator has one example path hash in `indicator_examples`. Execution eligibility is always false. Version 3 adds `links`, keyed by the same path hashes. Each value has `target` (exact UTF-8 text) and `missing` (whether the chain ends without a selected file). Counts include links and their text in bytes. |

Signals come from filenames and a few content markers. They can miss secrets, build systems and dependencies. A missing indicator cannot clear a project for sharing. Workspace, Make target, runtime pin, test, service and migration hints need human review. Resolving the dependency graph, provisioning protected CI, executing projects and implementing the [runner ledger design](roadmap/resources.md#runner-state) remain separate work.
