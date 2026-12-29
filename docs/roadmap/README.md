# ModernFlowBench roadmap

**M2 synthetic trials.** [Offline grading](../grading.md) rechecks suite controls, grades stored trials and seals the full schedule. The optional verifier lab checks HTTP responses against independent SQLite evidence. [Trials](../trials.md) run a locked plan with one confined, scripted worker at a time, answer its requests and record what it changed. Inference is synthetic. The [suite planner](../suite.md) validates authored cases, applies profiles and locks complete plans for a synthetic project. Its evidence comes from an in-process driver and an opt-in compiler lab. The [environment lab](../environment-lab.md) plans service dependencies and checks two isolated SQLite/API stacks in one disposable guest. Device leases are simulated. The [M2.8 admission library](../admission.md) lets independent scripted runs share one Linux resource pool. The [single-job supervisor](../supervisor.md) exercises synthetic quotas, recovery and an isolated compiler lab. The [VM lab](../vm-lab.md) tests fixed KVM guests and shutdown after coordinator loss. Production execution remains gated. The [adapter contracts](../adapters.md) exercise simulated launcher imports, generic executable v1 and Codex with synthetic provider evidence. The [feasibility record](feasibility.md) selects a provisional broker and dedicated VM. The [preflight CLI](../preflight.md) and M1.1 demo run offline. The [synthetic broker](../broker.md) implements consent, provider reservations, dispatch and reconciliation in a private runner ledger. Live accounts, installation, project execution and verified T3 selection remain closed.

The goal is to answer a practical question on a developer's own project. Does their usual coding setup deliver more correct changes for the time, money, quota and hardware it consumes? Start with one selected setup and a small, reproducible comparison. Show any missing evidence before suggesting a workflow change.

## A first audit

1. **Start where you work.** Start by confirming the selection imported from T3 Code. Automatic handoff requires a trusted bridge. A terminal user can choose a saved preset. Show the resolved harness, model, reasoning effort, account mode and controls that can be verified. A signed-in user should need no second key wherever supported. Start each trial fresh.
2. **Review the project.** Discover build roots, dependencies, services and tests without executing project code. Suggest the smallest complete environment for the selected tasks. Explain missing tools, ambiguous choices and omitted coverage. Reuse approved, unchanged recipes.
3. **See the bill and machine impact first.** Preview what leaves the machine, initial downloads, peak scratch space, cumulative evidence, time limits, concurrency, worst-case charges and quota uncertainty. Show what gets deleted. Offer a smaller plan before lock. Obtain separate permissions at the point of use.
4. **Run and inspect.** Each arm starts from the same revision and seed. Show the actual settings, completed, failed and missing cases, resource peaks, cleanup status and remaining disk use. Regrade retained edits offline. Everything stays local except explicitly authorized provider or dependency traffic.

The eventual single entry point (working name `bench audit .`) would guide the user through the [existing stages](../../plan/m0/04-cli.md#local-audit-lifecycle). It needs a versioned CLI proposal after those stages work. Keep each stage independently usable in CI. A saved preference can remove a repeated question. It cannot grant new privileges.

| Design | Key decision |
| --- | --- |
| [Providers, subscriptions and T3](providers.md) | Can we reproduce the selected setup, keep credentials out of the project and enforce the budget? |
| [Project integration and verification](environments.md) | Which parts of this repository need to run together, and who can prove that the result works? |
| [Hardware, storage and recovery](resources.md) | Will this fit, what happens if it grows, and how do we prove we cleaned up? |

## Delivery sequence

The [original plan](../../plan/README.md) remains frozen for provenance. This page updates sequencing and scope. The [M0 specifications](../../plan/m0/README.md) govern v1.0. Keep the [review gates](../../plan/review-02.md), including those moved earlier here. The old 2–4 person-week M2 estimate covered a basic runner. Re-estimate the expanded work after the provider and quota feasibility tests, then again after the first end-to-end repository. Track engineering time separately from machine time, integration access and review.

| Milestone | Decision to advance |
| --- | --- |
| M0, M1, M1.1 · delivered | Frozen definitions, synthetic inventory, offline replay, interruption handling and local reports. [Run the demo](../../README.md#quick-start). |
| M2 · approved test repositories | Prove safe execution on Linux Docker, with authored cases, one real enhanced adapter, a generic adapter and independently verified integration fixtures. See release gates below. |
| M3 · personal audit | Run bare, ordinary and current on permitted projects with symmetric preflight, randomized paired order, protected CI and explicit missingness. Reconcile provider totals. Validate the guided flow with first-time users. |
| M4 · task discovery | Mine history without future leakage, sample families, calibrate alternatives and partial fixes on unrelated projects, publish local exclusions and reserve holdouts. |
| M5 · workflow experiments | Isolate skill use, planning, review and memory. Compare fresh starts with declared chronological episodes. Bound team depth, fan-out, conflicts, total workers and inclusive cost. |
| M6 · evidence review | Independently validate reducers, power, uncertainty, blinded UI grading and decision thresholds. No winners from pilots. |
| M7 · site preview | After M3 reports, use synthetic data for an accessible Astro dashboard. May proceed alongside M4–M6. |
| M8–M9 · contribution and replication | After M6 and M7, test [account-free consent and withdrawal](../../plan/publication.md), Rust ingestion, PostgreSQL and suppression. Separate common-suite results from private paired effects. Require holdout replication for advice. |

## M2 work packages

Each row is a reviewable outcome, divisible into smaller PRs. Develop adapters and fault tests with fakes first. **No project build, service, installer or model call is implicitly enabled by landing an earlier package.** Run M2.0 and M2.1 independently. Block M2.2 until M2.0 records a viable route for each core requirement and M2.1 passes. Use synthetic inputs for feasibility tests. On disposable protected machines, require demonstrated single-job admission, job confinement and crash cleanup before executing project code. Also require tool mediation and separately scoped grants before live provider calls.

| Order | Deliverable | Evidence required to close |
| --- | --- | --- |
| M2.0 | Feasibility studies for [harness isolation and billing](providers.md#feasibility-tests) and [storage](resources.md#storage-feasibility) | Record go/no-go per topology, controls and platform. Distinguish lab evidence from live checks deferred to M2.6b. Revise scope and estimates if no route qualifies. |
| M2.1 | Read-only doctor, bounded discovery into private state, declared selection handling, typed policy records, install proposals and [runner ledger design](resources.md#runner-state) | Pass [hostile and large-tree cases](environments.md#safe-probes-and-snapshots). Test agent-relayed settings as declared with unknown missing fields. Empty home, ambiguous selection and missing tools yield actionable results. No inference, checkout execution, configuration changes or installs. |
| M2.2 | Auth broker, consent, subscription and API accounting, durable reservations and dispatch journal | Simulate expiry, refresh, concurrent reservations, charge uncertainty and denied overage. Rejected grants produce zero requests. |
| M2.3 | T3 selection import, generic executable protocol and enhanced Codex adapter | Demonstrate selection provenance, session separation and capability refusal with synthetic providers. Distinguish user-confirmed presets from verified execution. Require the live evidence below before advertising it. |
| M2.4 | Trusted supervisor, single-job admission, quota enforcement, ownership journal, isolated snapshots, approved provisioning and immutable dependency cache | Pass crash, quota and cleanup tests on synthetic jobs **before** running project recipes. Show a cold and warm build without source leakage or writable cache sharing. |
| M2.5 | Environment graph, service readiness, reset, target selection and device leases | Bring up two independent database/API stacks. Test the optional device path separately. Prove names, data, endpoints and failures are isolated. |
| M2.5b | Authored suite build, validation, freeze and plan lock, ordinary and current profile application | Use scripted controls with an isolated test driver. Demonstrate [profile fidelity](providers.md#profile-fidelity), symmetric exclusions and a complete locked matrix. Recheck the suite with the final verifier at M2.7. |
| M2.6 | Mediate agent tools, enforce the plan, cancel the whole tree and capture profile-relative edits | One-worker scripted run through capture. Block access to hidden grading inputs, host access, stale leases, active writers and undeclared network calls. |
| M2.6b | Live checks on authorized synthetic inputs after confinement passes | Complete the [route evidence checks](providers.md#evidence-before-enabling-a-route) for the core adapter. Record blocked and untested alternatives. |
| M2.7 | [Independent grading and offline regrade](../grading.md) | Exercise controls and real cross-service assertions. Reject forged passes. Regrade without inference, preserving the original verdict. |
| M2.8 | Concurrent admission, pressure handling, bounded reporting and restart reconciliation | Race two controllers, stream gigabytes, exhaust each resource separately and repeat the crash matrix at concurrency. Demonstrate retained bytes and actual reclamation. |
| M2.9 | [Offline pilot, compatibility report and audit scope](../pilot.md) | Reproduce the exit evidence below and resolve core blocking findings before M3. Track independent capability gates separately. |

### M2.1 command output

Keep the [v1.0 machine interface](../../plan/m0/04-cli.md#machine-interface). Text mode shows detailed findings and installation proposals. JSON mode writes one bounded result to stdout with the existing reason, references and next actions. Send additional redacted diagnostics to stderr. Doctor saves no file. Test declared selection internally in M2.1. The `--agent` selector belongs to `plan`. Structured findings or new selectors require a separately versioned interface.

### Feasibility record

M2.0 should leave one decision record per tested route and backend. Include the versioned setup, required privileges, reversible setup steps, measured overhead, failed and passed probes, evidence source and exact next test. Classify results as rejected, provisional for implementation or verified for a named capability. Fakes alone cannot establish live support. Use the record to pick the first supported environment and price the remaining work.

### What counts as done

- **Core gate.** On a pinned Linux runner, complete the library, API/database and large-workspace [fixtures](environments.md#reference-projects) using approved, redistributable projects. Run a real two-arm comparison on at least one of them using ordinary documentation and an explicitly controlled current setup. Require generic adapter conformance and a live enhanced Codex run with verified model ID and effort. A missing exact release permits an execution-only pilot with a null effect under the [matching rule](providers.md#what-a-run-can-claim). A synthetic transcript only tests the protocol. No claim about which workflow wins.
- **Integration gates.** Evaluate selection import, T3 execution, subscription mode and Android independently. Record supported, blocked and untested combinations with evidence. A blocked T3 route leaves that feature closed. A separately chosen supported preset can satisfy the core pilot under its own identity. An unverified Astra Medium selection never passes as Astra Medium. Require the full Android fixture on a capable dedicated runner before claiming device support. M3 may proceed on passed core targets while unsupported integrations remain visibly closed.
- **Safety gate.** Demonstrate [C08–C10, L09 and G03–G04](../../plan/m0/02-laws.md), plus early budget and drift checks from C11 and G05. Run cold and warm trials with identical source bytes and no shared writable state. For each test save revision, environment, fixture seed, expected result, observed result, absent side effects and redacted evidence. A required test skipped for lack of hardware or permission remains open.
- **Usability gate.** For a supported repeat run, demonstrate no manual service startup, credential copying, port edits, repeated dependency installation or manual cleanup. Record elapsed setup, downloads, number of decisions and actionable refusals for clean and warm starts. For unchanged inputs and warm caches require at most one review screen with independent grants, zero repeated downloads and at least one concrete next step on every refusal. Set time targets after M2.0.
- **Review gate.** Keep ordinary PRs offline with fakes. Run privileged integration infrastructure separately from checkout code. Independently review isolation, scoring and resource evidence. Record residual risks, unsupported targets and a rollback to the offline-only path.

### Compatibility and change control

Keep the Rust core deterministic. Trusted constructors mint authority only after checking current policy and evidence. A decoded record alone cannot launch, spend or delete. Bind private selection, environment, resource and retention policies to the plan through digested sidecars. Keep append-only usage, lease and cleanup receipts in private state with their own versions. Test readers with changed digests, unsupported revisions and interrupted migrations.

Do not extend frozen YAML, CLI enums or report fields in place. Before introducing a new wire field or command, ship a separate schema revision, field dictionary with units and disclosure rules, independent examples, negative cases and migration tests. Preserve v1.0 replay and reject unknown versions cleanly. Changes to scoring require a new reducer. No M2 telemetry is eligible for automatic publication.
