# ModernFlowBench roadmap

**M2 works offline, but no real agent has run yet.** A scripted worker can run a locked plan in a sandbox. An independent verifier grades the result, and a crash or an empty budget still leaves a complete record. The real comparison that M2 also asked for is missing. So its core gate stays open, and the work to close it is now part of M3. See [where M2 ended](#where-m2-ended) and [what comes next](#m3-work-packages).

The goal is to answer a practical question on a developer's own project. Does their usual coding setup deliver more correct changes for the time, money, quota and hardware it consumes? Start with one selected setup and a small, reproducible comparison. Show any missing evidence before suggesting a workflow change.

## A first audit

1. **Start where you work.** Start by confirming the selection imported from T3 Code. Automatic handoff requires a trusted bridge. A terminal user can choose a saved preset. Show the resolved harness, model, reasoning effort, account mode and controls that can be verified. A signed-in user should need no second key wherever supported. Start each trial fresh.
2. **Review the project.** Discover build roots, dependencies, services and tests without executing project code. Suggest the smallest complete environment for the selected tasks. Explain missing tools, ambiguous choices and omitted coverage. Reuse approved, unchanged recipes.
3. **See the bill and machine impact first.** Preview what leaves the machine, initial downloads, peak scratch space, cumulative evidence, time limits, concurrency, worst-case charges and quota uncertainty. Show what gets deleted. Offer a smaller plan before lock. Obtain separate permissions at the point of use.
4. **Run and inspect.** Each arm starts from the same revision and seed. Show the actual settings, completed, failed and missing cases, where the time went, resource peaks, cleanup status and remaining disk use. Regrade retained edits offline. Everything stays local except explicitly authorized provider or dependency traffic.

The eventual single entry point (working name `bench audit .`) would guide the user through the [existing stages](../../plan/m0/04-cli.md#local-audit-lifecycle). It needs a versioned CLI proposal after those stages work. Keep each stage independently usable in CI. A saved preference can remove a repeated question. It cannot grant new privileges.

| Design | Key decision |
| --- | --- |
| [Providers, subscriptions and T3](providers.md) | Can we reproduce the selected setup, keep credentials out of the project and enforce the budget? |
| [Project integration and verification](environments.md) | Which parts of this repository need to run together, and who can prove that the result works? |
| [Hardware, storage and recovery](resources.md) | Will this fit, what happens if it grows, and how do we prove we cleaned up? |
| [Where the time goes](activity.md) | How much of a run goes into tests and builds, and does that make changes more correct? |

## Delivery sequence

The [original plan](../../plan/README.md) remains frozen for provenance. This page updates sequencing and scope. The [M0 specifications](../../plan/m0/README.md) govern v1.0. Keep the [review gates](../../plan/review-02.md), including those moved earlier here. The old 2–4 person-week M2 estimate covered a basic runner. Re-estimate the expanded work after the provider and quota feasibility tests, then again after the first end-to-end repository. M3 now includes the open part of M2, so its old estimate of 2–3 person-weeks no longer holds. Estimate it again after M3.2. Track engineering time separately from machine time, integration access and review.

| Milestone | Decision to advance |
| --- | --- |
| M0, M1, M1.1 · delivered | Frozen definitions, synthetic inventory, offline replay, interruption handling and local reports. [Run the demo](../../README.md#quick-start). |
| M2 · offline part delivered | Safe execution, grading and recovery work with scripted workers and synthetic projects. The real comparison is open and moves to M3. See [where M2 ended](#where-m2-ended). |
| M3 · personal audit | Make results fair, record [where the time goes](activity.md) and connect the parts into one path. Then run bare, ordinary and current on permitted projects with symmetric preflight, randomized paired order, protected CI and explicit missingness. Reconcile provider totals. Validate the guided flow with first-time users. See the [work packages](#m3-work-packages). |
| M4 · task discovery | Mine history without future leakage, sample families, calibrate alternatives and partial fixes on unrelated projects, publish local exclusions and reserve holdouts. With permission, also read how long CI waited and ran for past changes. |
| M5 · workflow experiments | Start with [how much an agent checks its work](activity.md#from-time-to-correctness). Isolate skill use, planning, review and memory. Give skills with scripts, hooks and MCP servers a reviewed way into the current setup, which accepts only Markdown today. Compare fresh starts with declared chronological episodes. Bound team depth, fan-out, conflicts, total workers and inclusive cost. |
| M6 · evidence review | Independently validate reducers, power, uncertainty, blinded UI grading and decision thresholds, also for claims about checking. No winners from pilots. |
| M7 · site preview | After M3 reports, use synthetic data for an accessible Astro dashboard. Show time next to correctness and keep unknown time visible. May proceed alongside M4–M6. |
| M8–M9 · contribution and replication | After M6 and M7, test [account-free consent and withdrawal](../../plan/publication.md), Rust ingestion, PostgreSQL and suppression. Separate common-suite results from private paired effects. Activity totals need a consent of their own. Require holdout replication for advice. |

## Where M2 ended

Checked on 2026-12-29 at `bc8097c`. The default tests and 40 of the 41 opt-in tests passed again on one Arch Linux machine, including the virtual machine and the fake Codex lab. CI ran the last one, the browser test, and caught all 534 planted mistakes.

| Part | What works | What is missing |
| --- | --- | --- |
| [Preflight](../preflight.md) | `doctor` and `discover` inspect a project without running it | Nothing uses the inventory yet. M2 refused every project with a symbolic link ([#20](https://github.com/IvanDuran02/ModernFlowBench/issues/20)). M3.2 accepts [relative links to files](../preflight.md#symbolic-links). Links to folders are still refused ([#32](https://github.com/IvanDuran02/ModernFlowBench/issues/32)). |
| [Broker](../broker.md) | Consent, budgets and uncertain charges with a synthetic provider. M3 adds [concurrent calls](../broker.md#calls-in-progress). | A live provider. |
| [Adapters](../adapters.md) | Simulated T3 import, a generic program and a Codex answer without tools | No trial uses an adapter |
| [Supervisor](../supervisor.md) and [VM lab](../vm-lab.md) | Limits, crash recovery and shutdown without the coordinator | A connection to trials. Tests for power loss and reboot. |
| [Environment lab](../environment-lab.md) | Two separate database and API stacks in one guest | A connection to suites. Android devices are simulated. |
| [Suites](../suite.md) | Checked tasks, three profiles and locked plans | Real projects. `prepare` was designed for M2 and never built. |
| [Trials](../trials.md) | One confined worker at a time, relayed requests and a recorded edit | Real agents. M2 captured build output. [M3.0 reserves build folders](../suite.md#reserve-build-folders) ([#17](https://github.com/IvanDuran02/ModernFlowBench/issues/17)). M2 left pauses unmarked. [M3.0 records them](../trials.md#time-and-pauses) ([#26](https://github.com/IvanDuran02/ModernFlowBench/issues/26)). |
| [Grading](../grading.md) | A separate verifier, stored verdicts and offline regrading | Other projects. Only two built-in recipes exist, and they compare exact text. |
| [Admission](../admission.md) | Independent runs share one machine and recover | More than one worker per plan. M2 counted project files twice against memory. M3.4 [counts them once](../admission.md#what-fits) ([#28](https://github.com/IvanDuran02/ModernFlowBench/issues/28)). |
| [Pilot](../pilot.md) | Three scripted profiles through grading and recovery | A report. Graded runs do not reach the reducer yet. |

| [Gate](#what-counts-as-done) | State | Continues in |
| --- | --- | --- |
| Core | Open. No real comparison and no live Codex run. The reference fixtures are covered in part. | M3.3, M3.6 and M3.7 |
| Integration | Open. T3 import is simulated, subscription and metered routes are blocked, and Android is untested. | M3.6 for subscriptions through OpenCode and Codex. The others stay closed. |
| Safety | Shown offline. Protected CI, power loss, reboot and some [storage and device cases](resources.md#tests-required-for-release) are open. | M3.6 |
| Usability | Open. A repeat run needs no manual steps, but the review screen and separate permissions are untested. | M3.5 and M3.7 |
| Review | Every package had an independent review. One review of admission was cut off before its report. M3 fixed the rest of what it found ([#28](https://github.com/IvanDuran02/ModernFlowBench/issues/28), [#29](https://github.com/IvanDuran02/ModernFlowBench/issues/29)). At that time the labs never ran in CI ([#22](https://github.com/IvanDuran02/ModernFlowBench/issues/22)). Most of them now [run daily](../../CONTRIBUTING.md#linux-labs). | M3.0 |

## M3 work packages

M3.0 to M3.5 use a synthetic provider, so they need no account and no paid call. Of these, only M3.2 downloads anything, after approval. M3.6 and M3.7 each need the approval of the project owner first. They use a [subscription that the user has set up](providers.md#metering-and-limits). As in M2, merging a package enables no project build, service, installer or model call by itself.

Start with M3.0. M3.1 and M3.2 can then run side by side. M3.3 and M3.4 need M3.2. Use one small approved project until the whole path works.

| Order | Deliverable | Evidence required to close |
| --- | --- | --- |
| M3.0 | **Fair results.** [New plans exclude generated files and grade a clean copy](../trials.md#what-counts-as-the-edit) ([#17](https://github.com/IvanDuran02/ModernFlowBench/issues/17)). The [verifier](../grading.md#isolated-verifier) also runs on Ubuntu ([#18](https://github.com/IvanDuran02/ModernFlowBench/issues/18)). [Trials now record pauses](../trials.md#time-and-pauses) ([#26](https://github.com/IvanDuran02/ModernFlowBench/issues/26)). [New locks](../suite.md#lock-the-matrix) require one worker and at most 86,340 seconds ([#21](https://github.com/IvanDuran02/ModernFlowBench/issues/21)). The [Linux labs](../../CONTRIBUTING.md#linux-labs) run daily on hosted Ubuntu ([#22](https://github.com/IvanDuran02/ModernFlowBench/issues/22)). The [CI check for known mistakes](../../CONTRIBUTING.md#run-checks-separately) runs the full list in six parallel jobs ([#23](https://github.com/IvanDuran02/ModernFlowBench/issues/23)). | [The Parcel lab](../trials.md#build-output-lab) verified the same change with and without build folders, links and large caches. A planted header stayed out of the verifier. A Git commit by the worker did not change the grade, and the private record names new folders left out of the edit ([#49](https://github.com/IvanDuran02/ModernFlowBench/issues/49)). Trials record pauses. M3.5 still has to mark every reported time that includes one ([#26](https://github.com/IvanDuran02/ModernFlowBench/issues/26)). The labs pass on Arch Linux and on [hosted Ubuntu](https://github.com/IvanDuran02/ModernFlowBench/actions/runs/52575143658), except for those that [cannot run there](../../CONTRIBUTING.md#linux-labs). |
| M3.1 | **[Activity record](activity.md).** The [private format and calculation](activity.md#private-activity-1) split an attempt into checks, other tools, model waits and the remaining groups. | Rust and Python agree on hand timelines and [shell commands](activity.md#how-the-reader-recognizes-a-check). Still open are the rules in the locked plan, [scripted trials](activity.md#done-when), recovery and the cost of recording in every arm. |
| M3.2 | **`prepare`.** Turn a discovered project into a locked environment with its toolchain, dependencies and services. Pin the tools, so that a system update between two trials is noticed. Limit the dependency cache and evict old entries. Discovery and suites already accept [relative links to files](../suite.md#keep-linked-names-together) ([#20](https://github.com/IvanDuran02/ModernFlowBench/issues/20)) and [projects of up to 20,000 files and 96 MiB](../suite.md#limits). | A small library and an API with a database go from `discover` to a locked plan without hand-written digests. The second build works offline. If the build needs a README that one arm lacks, the task leaves every arm before lock. |
| M3.3 | **General verifier.** Grade with a project's own hidden tests and regression tests. | In both projects of M3.2 the unchanged and the incomplete version fail and two different solutions pass, each of them twice. Forged output and changed test files never pass. |
| M3.4 | **Real harnesses in the sandbox.** Run OpenCode first and then Codex, each with its tools in the [layout without credentials](feasibility.md#account-and-tool-boundary), against a synthetic provider. Allow large programs. OpenCode alone has more than 250 MB, and today's limit is a single worker file of 16 MiB. Take model, effort and time limit from the plan. Add a [plan version for subscriptions](providers.md#metering-and-limits). The synthetic broker now runs calls concurrently ([#19](https://github.com/IvanDuran02/ModernFlowBench/issues/19)). [Shared admission](../admission.md#what-fits) now counts project files once ([#28](https://github.com/IvanDuran02/ModernFlowBench/issues/28)). | Each harness edits, runs the tests and answers over several turns without network or credentials. Deadline and cancellation work during a call. The activity record matches a known timeline. When the provider reports a [used-up allowance](providers.md#when-the-allowance-runs-out), the run stops safely and continues after the reset with the same plan. A delay of the provider never counts against an agent. |
| M3.5 | **Commands and report.** Propose a versioned extension of the [CLI](../../plan/m0/04-cli.md), then connect suite, plan, run, grade and report. Show one review screen with separate permissions. Show stored data and delete it after its retention time. | One documented sequence leads from a project to a report without writing Rust. Every scheduled place appears, including the missing ones. A second calculation from the stored grades gives the same report. |
| M3.6 | **Live route.** Finish M2.6b with the connection that the user has already set up. Start with a low-cost DeepSeek model on an OpenCode subscription. Then check Codex with a low-cost GPT model. Send only a small public example, and make at most 100 model calls for both together. More need a new approval. Add protected CI. A [local model](providers.md#routes-to-test) is optional. API keys come later. | [Route evidence](providers.md#evidence-before-enabling-a-route) for both routes. [C11 and G05](../../plan/m0/02-laws.md) pass. Recorded usage matches the provider, or the report shows the gap. Recovery after power loss and reboot is tested before the first live call. |
| M3.7 | **First comparison.** Run ordinary and current on one approved project, then add bare. The project owner approves the model and the number of calls first. If the allowance runs out, continue later. Let first-time users try the guided flow. | Random paired order, a complete schedule and time next to correctness. This closes the core and usability gates of M2 or records why not. No claim about which workflow wins. |

Three things stay closed until they have evidence of their own. Projects that you do not trust need the [virtual machine](../vm-lab.md) as a boundary. T3 execution needs a bridge on the T3 side. Android needs a real device or emulator. The first comparison uses an approved project that you trust, so it needs none of them.

## M2 work packages

All rows except M2.6b are delivered. M2.6b continues as M3.6.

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

These are the gates of M2. The open ones continue in M3.

- **Core gate.** On a pinned Linux runner, complete the library, API/database and large-workspace [fixtures](environments.md#reference-projects) using approved, redistributable projects. Run a real two-arm comparison on at least one of them using ordinary documentation and an explicitly controlled current setup. Require generic adapter conformance and a live enhanced Codex run with verified model ID and effort. A missing exact release permits an execution-only pilot with a null effect under the [matching rule](providers.md#what-a-run-can-claim). A synthetic transcript only tests the protocol. No claim about which workflow wins.
- **Integration gates.** Evaluate selection import, T3 execution, subscription mode and Android independently. Record supported, blocked and untested combinations with evidence. A blocked T3 route leaves that feature closed. A separately chosen supported preset can satisfy the core pilot under its own identity. An unverified Astra Medium selection never passes as Astra Medium. Require the full Android fixture on a capable dedicated runner before claiming device support. M3 may proceed on passed core targets while unsupported integrations remain visibly closed.
- **Safety gate.** Demonstrate [C08–C10, L09 and G03–G04](../../plan/m0/02-laws.md), plus early budget and drift checks from C11 and G05. Run cold and warm trials with identical source bytes and no shared writable state. For each test save revision, environment, fixture seed, expected result, observed result, absent side effects and redacted evidence. A required test skipped for lack of hardware or permission remains open.
- **Usability gate.** For a supported repeat run, demonstrate no manual service startup, credential copying, port edits, repeated dependency installation or manual cleanup. Record elapsed setup, downloads, number of decisions and actionable refusals for clean and warm starts. For unchanged inputs and warm caches require at most one review screen with independent grants, zero repeated downloads and at least one concrete next step on every refusal. Set time targets after M2.0.
- **Review gate.** Keep ordinary PRs offline with fakes. Run privileged integration infrastructure separately from checkout code. Independently review isolation, scoring and resource evidence. Record residual risks, unsupported targets and a rollback to the offline-only path.

### Compatibility and change control

Keep the Rust core deterministic. Trusted constructors mint authority only after checking current policy and evidence. A decoded record alone cannot launch, spend or delete. Bind private selection, environment, resource and retention policies to the plan through digested sidecars. Keep append-only usage, lease and cleanup receipts in private state with their own versions. Test readers with changed digests, unsupported revisions and interrupted migrations.

Do not extend frozen YAML, CLI enums or report fields in place. Before introducing a new wire field or command, ship a separate schema revision, field dictionary with units and disclosure rules, independent examples, negative cases and migration tests. Preserve v1.0 replay and reject unknown versions cleanly. Changes to scoring require a new reducer. No M2 or M3 telemetry is eligible for automatic publication.
