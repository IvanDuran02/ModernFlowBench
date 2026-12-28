# 04 · CLI and CI contract 1.0

**Planned interface.** M0 freezes the behavior below. These commands are acceptance examples for a future Rust binary. A milestone provides only its listed capabilities. An unavailable later command must fail before side effects with `2 unsupported`.

## First run and automation

M1 has one offline path. The bundled fixture, fake agent, verification driver and four synthetic cells are fixed. Ignore the surrounding repository, configuration, provider credentials and sharing settings. Never accept a fixture path, arbitrary executable, network dependency or paid call. Use one worker. No Docker isolation is claimed.

```sh
bench demo --fixture inventory-v1
bench --ci --format json demo --fixture inventory-v1 --out "$RUNNER_TEMP/bench-demo"
```

Expected human summary, with illustrative IDs:

```text
Synthetic inventory-v1   4/4 graded   $0
Baseline   1/2     Current   2/2     Difference   +50 pp
Descriptive only. No winner declared.
Run run_demo   Report report_demo   Local only
```

IDs in the synthetic examples are fixed within a disposable test namespace. Repeated user invocations get independent IDs and output directories. The fixture contains an intentional failure. A correct reproduction exits 0. A disagreement with the frozen fixture expectations is an internal error. Separate [fault controls](03-fixtures.md) never contribute to the demo score.

Global syntax is `bench [--ci] [--format text|json] <command> [options]`. Use `bench --help`, `bench <command> --help` or `bench --version` without opening state or probing the network. Text is the default. `--ci`, `--format json`, a noninteractive terminal or `CI=true` disables prompting, ANSI and unsolicited uploads. No implicit consent on EOF. Flags are unique unless explicitly repeatable. Reject unknown flags, conflicting selectors and malformed values before dispatch.

### Machine interface

- JSON mode writes one newline-terminated UTF-8 [CLI result](schemas/cli-result.schema.json) to stdout, including on handled errors. Set command to `unknown` on an unrecognized command. Help and version are plain text exceptions. Progress and redacted diagnostics go to stderr. Never forward child stdout or provide shell strings for automation to execute.
- [Example result](examples/cli-result.json) contains status and stable references. The analytical artifact is [report.json](examples/report.json). Consumers branch on exit code and reason, never wording. Success returns the ID for the produced stage. On error include known resumable IDs. Local IDs match `^[a-z][a-z0-9_-]{0,63}$`. Registration and submission IDs contain 32 lowercase hex digits. All IDs are opaque, case-sensitive lookups. Never accept paths as IDs, infer a latest run or treat possession of an ID as authorization. A bulk command may read IDs from one `--ids-file <path>` containing a JSON array instead of repeating its selector. Reject duplicates and mixing both forms.
- `demo`, `run`, `resume`, `verify` and `report` write `report.json`, `report.html` and `junit.xml` to a new private directory. Preserve partial reports after interrupted work when storage is healthy. Default to a new directory per operation in private state. Use `--out <dir>` for a caller-selected new directory under a trusted parent. Refuse existing destinations, escaping links and paths inside the tested tree. Validate before launch, write atomically and list only completed files in `files`. A later `report` can regenerate exports. Render untrusted content as inert data under [engine rules](../engine.md).
- Each report JSON contains exactly two arms. The default is the locked primary comparison. Secondary comparisons are descriptive with separate IDs. The original evaluation gate and JUnit cover the full scheduled run, including any third arm.
- JUnit contains one testcase per planned cell, stable ID and verdict metadata. Mark missing evidence as error and evaluated failures as failure. Preserve these even if a comparative study permits failures. Import as informational where necessary. Use the command exit status for CI gating.

| Exit | Meaning | Examples |
|---|---|---|
| 0 | Requested operation completed, required gates passed | Descriptive study, validated preview, authorized submission queued by service |
| 1 | Explicit evaluation gate failed | Confirmed new disqualifying regression in a graded cell |
| 2 | Input, authorization or prerequisite blocked | Unknown selection, missing tool, unapproved scope, unenforceable hard budget |
| 3 | Operation incomplete or required decision inconclusive | Pending charge, unresolved grade, interrupted run, missing receipt |
| 4 | Internal contract or local storage failed | Corrupted internal state or fixture disagreement |

An input error stops before launch. After dispatch prefer 4, then a proven gate failure 1, then 3, then 0. Report every blocked or missing cell. A failed task alone does not fail a descriptive run. A complete, underpowered descriptive run can return 0. `report` exits on export success and leaves recorded outcomes and original evaluation exit unchanged. Publication has its own status and cannot replace an evaluation status.

## Local audit lifecycle

M2 exposes discovery and a real runner for approved test repositories on Linux Docker. M3 adds protected CI and the standard three-profile audit. M4 adds historical mining and optional authoring. M5 adds multi-agent and memory studies. No real run may substitute the synthetic M1 path.

| Invocation following `bench` | Contract |
|---|---|
| `doctor --repo <dir> [--install]` | Check engine, runtime, auth presence, space, tool versions and isolation. Show required, optional and unsupported items. No inference. |
| `discover --repo <dir> [--revision <rev> \| --working-tree]` | Return `inventory_id`. Default Git HEAD with a notice for ignored dirty state. Working tree is explicit. Plain folders require visible snapshot scope. Do not follow hooks, filters or escaping links. |
| `prepare --inventory <id>` | Resolve pinned dependencies, probe base health and return `environment_id`. Separate approved build downloads from inference. |
| `suite build --environment <id> (--cases <manifest> \| --history)` | Return `candidate_ids`. Read a JSON array of [candidate records](01-data.md) bound to the selected environment or mine historical tasks. No provider call by default. Generated checks are untrusted. |
| `suite validate --candidate <id>` | Repeat `--candidate` per unique case. Run controls, show rejected cases, assurance and exclusions, return `validation_ids`. Empty eligibility blocks freeze. |
| `suite freeze --validation <id>` | Repeat `--validation` for the complete selected set. Check lineage, lock eligible inputs, return `suite_id`. |
| `plan --suite <id> [--agent <preset>] [--config <path>]` | Resolve selected launch context, profiles and cost, preflight all cells, then return locked `plan_id`. No model call. No feasible primary contrast returns 2. Replanning after changes requires new approval. |
| `run --plan <id>` | Launch a locked plan once. Return `run_id`, `report_id` and evaluation status. Concurrent or duplicate requests return existing run identity and status without rescheduling. Use a new plan for independent reruns. |
| `resume --run <id>` | Reconcile prior leases, provider receipts and budget before continuing. No replay of finished cells. |
| `verify --run <id>` | Regrade retained patches offline using the pinned verifier. Append separate evidence and report. Missing evidence yields 3. No implicit inference or overwrite. |
| `report --run <id> [--report <id> \| --treatment <arm-id>]` | Export the primary report, a named regrade, or a secondary comparison of a different planned arm to the same baseline. Never charge or publish. |

Use an explicit trusted agent preset, else the trusted launcher's selection. With neither, ask interactively or return `2 approval_required`. Display resolved model, harness, reasoning, retained defaults, source of identity, and unsupported controls. Unknown settings stay unknown. Never fall back to another agent. Reduced isolation requires specific approval and ineligible contrasts stay excluded.

## Configuration and trust

[Project example](examples/config.yaml) • [strict schema](schemas/config.schema.json). Read one UTF-8 YAML mapping at `.bench.yaml` in the selected root or replace it with `plan --config <path>`. Parse only JSON-compatible values. Reject duplicate keys, unknown fields, extra documents, aliases, tags, merges and interpolation. Require quoted version `"1.0"`. Default values come from the schema, applied by the CLI after validation. The fixture ignores project settings. A plan must fit the 50,000-cell wire limit before any job launches.

For a standard profile comparison the harness, selection, task prompt, base developer tools and verifier are held fixed. `bare` removes declared nonessential documentation, project instructions, custom skills and memory. `ordinary` restores ordinary documentation only. `current` restores permitted customizations with a frozen starting memory snapshot. All start from fresh sessions. Preflight verifies the allowed difference manifest and build health. Show mandatory retained defaults. Uncontrolled settings prevent claiming clean isolation. If only ordinary and bare are present, use bare minus ordinary. For cost-capped subscriptions record enforceable spending and quota separately. A zero invoice is not evidence of zero usage.

For planning only, `--profiles bare,ordinary,current`, `--repetitions N`, `--timeout-seconds N`, `--max-workers N`, `--max-spend-usd-micros N` and `--fail-on-new-regression` override project preferences within the same bounds. No implicit environment overlays. Show effective values and provenance before lock. Retain the effective configuration with the plan. Never reload mutable project preferences during run or resume.

- Ordinary documentation is the baseline for project studies. Include at least one other profile. Compare current to ordinary first when present. A profile list replaces the whole previous list. One repetition means once per task per profile. Map `timeout_seconds`, `repetitions` and `max_workers` directly into the plan. Timeout applies per cell, including team orchestration. Worker limits count children. Gate enabled means any confirmed new disqualifying regression fails the run, missing required regression evidence blocks a pass.
- Permission limits always win. Enforce the strictest trusted resource ceilings and all mandatory gates. Reject out-of-policy plans with a corrective message. Never silently weaken a profile or expand a budget. Project YAML cannot name an executable, access credentials, allow a network destination, install software, authorize spend or enable sharing. Protected CI pins permitted profiles, gates, budget, task suite and provider scopes independently of the checkout.
- One USD equals 1,000,000 microdollars. Default ceiling zero blocks chargeable or unbounded work. A positive limit sets the requested `global_usd_micros` ceiling only. Default to equal deadlines with `cell_limit = 1000 × timeout_seconds` in milliseconds and `max_retries = 0`. Store the effective gate policy and bind its digest to the plan. Verify enforceability across retries, agents and delegated work. If a provider cannot enforce the cap and a worst-case reservation cannot be proven, return `2 budget_unenforceable`. Never equate missing cost with zero. A separately approved authoring phase must have its own ceiling.

## Consent, recovery and CI

Run prerequisite checks automatically. A plain `doctor` is read-only. For missing tools show the installation proposal. `doctor --install` asks per change, verifies the pinned source and integrity, installs only approved items, then probes again. Prefer isolated images. Never use automatic privilege escalation. Declining an optional item disables only its feature. A required missing item returns `2 missing_dependency`. Unattended installs require an exact preapproved package, digest and destination from trusted runner policy.

```text
Install <tool> <version> from <source> into <destination>?
Download <size>   Integrity <digest>   Privileges <scope>   Undo <action>
Install [y/N]

Plan <id>   <cells> cells   <workers> workers   <provider>   <ceiling> USD
Provider-visible data <approved paths and context categories>   Excluded <scopes>
Allow provider access [y/N]
Authorize this run within the displayed cap [y/N]
```

Record grants outside the repository bound to the exact operation, plan or authoring input, provider, scope and cap. Changes invalidate approval. No blanket `--yes`. On interrupt stop launches, settle all workers, preserve receipts, emit the run ID and return 3 if safely handled. After a crash, unknown prior charges require reconciliation or explicit additional approval within remaining limits. An unattended replay returns `3 uncertain_dispatch` until resolved.

Example protected job, with the state volume, trusted executable, plan, provider grant and budget provisioned independently. Ordinary untrusted PRs run only the offline fixture. Keep exports private. Capture the original status even when uploading local CI artifacts.

```sh
bench --ci --format json run --plan "$PLAN_ID" --out "$RUNNER_TEMP/bench-report"
```

## Optional publication from M8

Only eligible interactive runs offer sharing after saving the local result. Default to keep local. Show exact sanitized payload, destination, retention, linkage and deletion limits before first approval. Choices are keep local, send once or automate future eligible submissions for the approved project and disclosure. Never publish synthetic demos. If automatic delivery fails, show a warning and preserve the run status. An explicit publishing job reports its own error.

| Command | Boundary |
|---|---|
| `bench register --plan <id>` | Sealed prospective plan before execution with separate consent. Return `registration_id`. Completed work stays retrospective. |
| `bench publish --run <id> --preview --out <dir>` | Write exact `preview.json` privately, offline. No upload or consent change. |
| `bench publish --run <id>` | Recheck consent and eligibility. Reuse submission ID on retry. Return `submission_id` and `receipt_state` on acknowledgement. |
| `bench receipt --submission <id>` | Read-only `receipt_state` using a separate receipt credential. |
| `bench name --submission <id>` | Interactive, moderated alias prompt with management authorization. No name inferred. |
| `bench sharing status --repo <dir>` | Read local policy and pending queue. Never mutate either. |
| `bench sharing off --repo <dir>` | Revoke local automation and cancel unsent entries. Prior submissions remain until withdrawal. |
| `bench withdraw --submission <id>` | Confirm targeted deletion with management permission. Preserve suppression and withdrawal timelines. |

Publication credentials come only from protected storage. Use a separate trusted CI publisher with upload-only authority. Never expose secret values in argv, stdout, logs or public links. Follow [publication retention and scope](../publication.md) on every retry.

## CLI acceptance checks

Validate the supplied YAML and result against their schemas. Reject a repeated profile, a project-supplied grant, an invalid exit/reason pair and duplicate YAML keys. Snapshot clean text and JSON runs, missing tool refusal, denied provider visibility, cap failure, malformed ID, interrupt/resume, mid-run fallback, retained historical grade, preview, consent drift and withdrawal. Check that noninteractive modes never wait on stdin, untrusted report fields cannot execute, and an empty home can run M1 offline without Docker.
