# Project integration and verification

[Roadmap](README.md) · Design, built in part in M2 and continued in [M3](README.md#m3-work-packages) · [Resource limits](resources.md)

A project may be a small library, a monorepo with multiple toolchains, or several processes and a device. Discover the parts needed for each task. Build one explicit dependency graph. Give the user a reviewable proposal and a short list of decisions the tool could not resolve.

## From checkout to locked environment

| Stage | Automatic work | Stop or ask when |
| --- | --- | --- |
| `doctor` | Probe trusted installed runtimes, platform, isolation, quota support, free space, device acceleration and [auth presence](providers.md). Separate required, optional and unsupported features. | Missing tools get a proposal with source, version, digest, size, privileges, destination and undo. Only `doctor --install` with per-change approval may install. Prefer pinned images. No automatic elevation. |
| `discover` | Inspect manifests, lockfiles, workspace roots, CI, Make targets, service declarations, test drivers and context files as data. Record source and confidence for each inference. | Conflicting versions, ambiguous entry points, external services, missing assets, secret matches or an incomplete scan need resolution. Show why each matters. |
| `prepare` | Validate a trusted recipe, reserve capacity, fetch approved dependencies, build in isolation and test startup, repeatability and existing failures. Return a pinned environment. | Reject unsupported privileges, unresolved inputs, unstable readiness or insufficient capacity. Explain the smallest missing capability. |
| `suite build`, `validate`, `freeze` | Bind authored cases, expected assertions, regressions and controls to the exact environment. Import only checked, bounded blobs. | Reject unstable or non-discriminating tests. Show eligibility and rejected cases. History mining and generated tests wait for M4. |
| `plan` | Expand tasks and profiles. Verify the environment works for every selected arm. Lock revisions, recipe, budgets, resource class, grants required, seed and order. | Exclude incompatible tasks across arms before lock. Show lost coverage. Split plans for incompatible targets. Retain every scheduled cell after lock. |

### Safe probes and snapshots

Plain doctor makes no persistent changes. Discover may write only its inventory and bounded private evidence to [runner state](resources.md#runner-state). Prefer reading metadata over invoking tools. Resolve trusted absolute paths outside the checkout, ignore project PATH entries and shims, use a neutral directory and minimal environment, deny network and auto-install, and isolate transient writes. If safe probing cannot be demonstrated, report unknown. Never start a runtime to test for its presence.

Use Git HEAD by default and show excluded edits. Working tree and plain folders require explicit scope. Record shallow history, unresolved submodules, Git LFS pointers, ignored inputs and external roots. No implicit fetch, checkout hooks, filters, credential helpers, build scripts or repository-supplied plugins during discovery. Read source through a confined, bounded reader. Reject escaping links, special files, archive expansion beyond limits, path collisions and changes during capture. Workers receive independent copies with no source remote, live checkout mount or future history.

Do not evaluate Git configuration includes, run filesystem monitors, refresh the index, honor alternates or replace refs, or lazily fetch missing promisor objects. For a linked worktree, validate its exact gitdir, backlink and common directory against a trusted repository binding. On first interactive discovery, show the resolved common directory and ask the user to confirm it before reading repository content outside the selected root. Store the verified binding in private state with the inventory. CI requires a binding from trusted runner policy. Refuse an absent or changed binding in unattended mode. A new location or filesystem identity requires fresh confirmation. Open only necessary metadata and objects read-only through stable handles. Validate submodule gitdirs against approved roots and pinned commits separately. Recheck identities during capture. Reject forged, swapped or ambiguous pointers. Never mount this metadata in a worker.

Plant checkout-local fake Git, Codex and Cargo binaries, missing pinned toolchains, a filesystem monitor and a partial clone. Verify no planted process, downloads, cache writes or checkout changes. Include clean and dirty linked worktrees, forged gitdirs and a pointer changed during capture.

For large trees, stream inventories and bound file count, depth, bytes, decompression and time. Show what was skipped. Hash manifests and dependencies incrementally against verified input bytes. Construct a graph of package roots, generated inputs, shared schemas, build tools, services and reverse test dependencies. Isolate conflicting runtime versions by node. Include downstream regressions for shared changes. If edges are uncertain, expand to the full relevant suite or block that coverage. A selected package alone cannot stand in for the whole repository.

For M2.1 generate a 100,000-file fixture with 1 KiB files and a deep subtree. On a pinned runner propose initial acceptance limits of 120 seconds and 256 MiB controller RSS for a complete scan. Repeat under separate 10,000-file, 8 MiB content and short time ceilings. Bound metadata and output too. Report scanned scope, skipped roots, stop reason and a suggested narrower root. Incomplete coverage cannot authorize preparation until resolved or explicitly rescoped and rescanned. A secret false positive needs a private decision bound to the exact file digest, rule and scope. A change invalidates it. Never save the matched secret in diagnostics.

### Reusable recipes

Start with built-in templates and explicit review of uncertain values. Store approved recipes in trusted local state keyed by project, platform and input digests. A future portable recipe needs its own strict schema. A repository proposal can describe requirements, never authorize execution. Keep [v1.0 project preferences](../../plan/m0/04-cli.md#configuration-and-trust) unchanged.

| Recipe section | Required information |
| --- | --- |
| Inputs | Scoped roots, snapshot and lockfile digests, platform, architecture, runtime versions, immutable image and toolchain digests, generated inputs, externals and fixture licenses |
| Nodes | Stable ID, build, one-shot job, service, client or verifier role, approved argv, working root, environment allowlist, dependencies, target and resource limits |
| Edges | Successful completion or ready condition, bounded probe and deadline, private endpoint mapping, synthetic seed and reset policy |
| Boundaries | Permitted build downloads, offline runtime paths, trusted driver, protected files, outputs, evidence limits, teardown order and ownership |
| Coverage | Task-to-target map, required regression IDs, known failures, unsupported features and assumptions about substitutes |

Reject cycles, duplicate names, unknown dependencies, mutable inputs, arbitrary host mounts and unbounded jobs. Revalidate on changes. Show a diff for renewed approval. A new task edit need not redownload unchanged dependencies. Cache only verified immutable inputs keyed by platform, recipe, toolchain, dependency closure and trust scope. Keep secrets, source-derived build output, mutable package state, hidden tests and solved patches out of shared layers. Never promote candidate writes. Exercise cache poisoning, cold/warm parity and offline rebuilds. Pin or record any unavailable dependency.

## Multi-service topology

The trusted supervisor manages sibling containers in a private runtime. It translates an approved subset of the project setup into isolated resources. A Make target that starts Compose provides discovery evidence. Never run that target on the host or pass through a project Compose file unchecked. Reject privileged services, host networking, host credentials, external volumes, daemon mounts and unrestricted builds. No nested Docker required.

Each attempt gets a unique namespace, private network, writable layers, generated test credentials and disposable data. Start dependencies in order and wait for actual readiness. Gate dependents on successful migrations. During a run, detect restarts, disconnects and hung jobs. Stop in reverse order and reclaim resources through the [ownership journal](resources.md#cleanup-and-recovery). Allow only necessary service paths. Keep build downloads, application traffic and provider traffic separate. No access to production endpoints or unrelated local services.

### Editing a running stack

Expose supervisor operations for build, restart, status, bounded redacted logs and named tests. Scope each operation to recipe nodes and the active development lease. Keep verifier services unreachable. Rebuild candidate Dockerfiles only in an isolated builder with a confined context, pinned inputs, no host secrets and the same resource and egress controls. Apply changed migrations to fresh disposable state. Detect suites that expect a Docker API, including Testcontainers. Mark unsupported until a reviewed mapping exists.

Freeze a dependency policy and an immutable package mirror or vendor set for both arms and the offline verifier. State whether dependency changes are allowed and which versions are present. If permitted packages are unavailable, classify the affected launch as infrastructure failure and withhold a build-break verdict. A prohibited change requires a predeclared policy to count as a veto. Test a new dependency, changed Dockerfile, changed migration and unmapped Docker API consumer.

### Worked example · synthetic multiplayer game

| Dependency | What the supervisor does | Proof |
| --- | --- | --- |
| PostgreSQL → migrations | Create an empty private volume, wait for database readiness, apply pinned migrations once and seed a test account. | Expected schema and starting balance. No user data or reused database. |
| Migrations → Go API | Build the selected server, inject synthetic credentials and wait for a bounded health check. | Exercise authenticated HTTP and WebSocket paths with the seed. A listening port alone is insufficient. |
| API → Flutter client | Pin SDK, driver, emulator image and app entry point. Lease an isolated emulator with a clean snapshot, unique serial and ports. Route the app's test URLs to the leased API through a scoped bridge. | Confirm the real app connects to this attempt's backend. Block preview mode, physical devices, unrelated device servers and stale forwarding. |
| Client → independent driver | Seed a pending reward, tap collect twice rapidly, interrupt and restore connectivity, then relaunch. | Check visible balance and errors, response semantics, reconnect state and exactly one committed reward. Preserve evidence for each required check. |

Use an isolated device runner when acceleration or networking requires a different trust boundary. Reserve its memory, writable snapshot, bridge and exclusive device slot. No broad host device access. Do not attach to the developer's running emulator. Use private service discovery inside the network and ephemeral scoped endpoints for crossings. Give each lease a private ADB server, key directory and port. Never issue a global kill-server command. Remove forwarding before releasing the device. Assert stable accessible actions, state transitions and observable outcomes. Accept alternate valid layouts without pixel matching. An unavailable Android runner blocks the Android case. A separately validated desktop or web case can have its own plan.

For live external systems that cannot be reproduced, specify a seeded emulator, replay fixture or contract stub and label the exact coverage it provides. A stub cannot certify the live service. If a real dependency is mandatory and unavailable, exclude the task before lock. Do not create cloud resources or use production accounts as a convenience.

## Independent grading

1. Preflight unchanged behavior and known failures. Run no-op, incomplete, reference and alternate valid implementations at least twice under identical seeds. For a change task require stable rejection of the first two and acceptance of both valid solutions. Reject flaky controls. Pin fixture versions, time and randomness where possible.
2. Give the agent a fresh profile-applied tree and optional development stack. Capture only its delta from that start after verified worker shutdown. Include deletions, additions, modes and binary changes. Check size, paths and protected collisions. Removing documentation for an arm produces no candidate edit.
3. Apply the delta to a clean canonical checkout. Rebuild in a fresh verifier environment with independent services and data. No reuse of the agent's process, database, test output or writable cache. Keep the trusted driver, assertion IDs, hidden inputs and verdict writer outside candidate control. An in-process check gets lower assurance. A screenshot or agent log alone cannot establish correctness.
4. Compare exact trusted observations, including required regressions. Distinguish a proven candidate build break from an unhealthy verifier with unchanged-control replay. If causal evidence is missing, mark invalid. Follow [M0 outcomes](../../plan/m0/01-data.md#outcomes-and-units). Regrade retained patches offline with new evidence and report IDs.

## Reference projects

All public fixtures use synthetic data. The Android row gates device support independently. Required runs include clean and warm starts, cancellation and a second run on the same machine. Verify the original tree, user services and unrelated runtime resources are unchanged.

| Fixture | Required falsification |
| --- | --- |
| Small Rust library, Git and plain snapshots | Escaping path, dirty source, essential README removed, forged pass text, wrong but compiling fix |
| Multi-root API and database with migrations | Conflicting toolchains, missing shared dependency, delayed readiness, failed migration, occupied default port, two simultaneous stacks and a stale volume |
| Flutter + API + database on Android | Wrong device, stale seed, preview UI, fake client-only balance, duplicate write, reconnect failure and a disappearing emulator |
| Large synthetic workspace and simulation | Partial inventory, many small files, large binary delta, endless output, full quota, interrupted capture, orphaned child and pressure during verification |

Record supported versions, startup time, measured peaks, calibrated control outcomes, coverage and cleanup evidence per fixture. Real private projects are optional local pilots with distinct approval. They never become public test data.
