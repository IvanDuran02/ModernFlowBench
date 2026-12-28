# 02 · Contracts, laws and threat model

**M0 specification v1 · 28 December 2026**  
This is the test contract for future Rust implementations. The identifiers are stable. A changed guarantee gets a versioned replacement and a migration note. A milestone is the earliest release that must enforce the row. The test names describe required counterexamples, not existing tests.

Use the [data contract](01-data.md) for representations, [fixture catalogue](03-fixtures.md) for expected values and [CLI contract](04-cli.md) for process exits. A rejected request, an unsuccessful candidate, an invalid measurement and a failed CI gate are four different outcomes.

## Threat model

Protect the original checkout, private inputs, provider credentials and budget, grading keys, scored evidence and contributors' control of submissions. Protect **integrity** even when all data is public. An accidental stale cache, partial write or missing measurement is as important to test as deliberately misleading output.

| Boundary | Assume | Required response |
|---|---|---|
| Checkout → controller | Files, filenames, Git state, instructions, CI scripts, suggested tools and dependencies can be hostile. | Treat them as data. Keep grants outside the checkout. Confine discovery and extraction, including links and archives. Execute approved recipes only in disposable workers. |
| Controller → agent or remote service | The agent may read and send everything visible to it. A provider may reroute a model or omit usage. | Minimize visible inputs, obtain provider-specific approval, isolate homes and caches, mediate egress, cap resources and record uncertainty. Apply the same rule to authoring and judging. |
| Candidate → verifier | Even a plausible patch, build step, test report or exit code can be misleading. | Keep the high-assurance oracle and verdict writer outside the candidate. Pass bounded inputs across the interface. Label checks that share a process or filesystem with candidate code as lower assurance. |
| Worker → storage → reader | Events may be reordered, repeated, stale, forged or truncated. Human-facing output may contain active content. | Require scoped receipts, immutable references and strict decoders. Render all evidence as untrusted data. |
| Local project → public service | Consent can change in flight. A sender may selectively report or submit repeatedly. A small cohort can identify people. | Minimize and preview the payload, separate grants, revalidate before dispatch, aggregate conservatively and enforce withdrawal. Keep submitted claims distinct from independent reproduction. |

Trust the installed controller, verified release inputs, protected CI policy, OS and isolation runtime, separately approved verifier and publication operators within their stated roles. An artifact digest detects changed bytes given a trusted reference. It cannot prove an honest host or honest participant. No protection claim covers a compromised host, a model’s training history, deliberate copies by external readers or a fully anonymous population. Skip any comparison whose required boundary is unavailable. M1 runs only trusted synthetic inputs offline, with no claim of real workload isolation.

## Rust enforcement model

Use stable Rust with private fields, distinct ID and unit types, checked constructors and fallible conversions from untrusted wire records. No raw decode directly into an authority-bearing type. Keep the scorer deterministic and independent of subprocesses, storage, clocks, network and rendering. Use explicit input validation in release builds. Assertions document impossible internal states. The controller must retain evidence when an internal defect stops a run. No nightly compiler or contract macro is required.

1. Validate a candidate, consume the validated value to freeze an immutable suite and reference it from a checked plan. Only a locked schedule authorizes dispatch. A reusable frozen suite never grants spending authority.
2. A worker lease belongs to one attempt. Only trusted supervision can issue a stopped-worker receipt for its captured artifact. A verifier consumes checked evidence and appends a verdict. An independent adjudication branch records missing or failed attempts without inventing an artifact.
3. Reduce against the entire scheduled population. Only an approved, separately typed public projection can reach submission transport. Recheck revocable rights at use time. Static types cannot validate a revoked lease, a changed grant or an imported file.

## Boundary contracts

Each test must assert the **absent side effect** as well as the returned outcome. For example, rejection before dispatch must result in zero provider calls.

| ID · first gate | Preconditions and enforced result | Falsification test |
|---|---|---|
| C01 · M1 | Trusted constructors alone mint state transitions. No scheduling a candidate, grading an active worker or sending a raw local record. | `illegal_transition` compile-fail cases from an external crate, plus valid neighbor programs. Check the intended type or visibility error. Test public projection when introduced at M8. |
| C02 · M1 | Reopening requires supported schema, valid units, unique keys, complete lineage, matching digests and required calibration evidence. Reject before mutation. | `forged_frozen` changes the state tag, digest or parent independently. A failed migration leaves the original readable. |
| C03 · M1 | Frozen change tasks must fail the no-op and accept the reference. Freeze the regression set separately. Only validated suites execute. | `false_oracle` rejects an always-pass grader. At M4 also require incomplete, alternate valid, no-change control and flaky cases per assurance class. |
| C04 · M1 | Freeze nonempty arms, tasks, weights, contrasts and planned repetition keys before launch. Preserve each scheduled cell, even with no attempts. | `matrix_hole` rejects duplicate or out-of-plan keys. A missing observation remains visible. Reweighting requires a new exploratory analysis. |
| C05 · M1 | Commit at most one selected result per scheduled cell and analysis version. Infrastructure retries have distinct identities, retained spend and a declared selection rule. | `duplicate_event` replay is idempotent. Conflicting content is quarantined. A model failure cannot be retried for a better score. |
| C06 · M1 | Exact expected full check IDs, trusted evidence and all mandatory criteria are required. A disqualifying regression vetoes success. | `empty_success` tries exit zero, empty, skipped, duplicate and truncated checks, two equal suffixes and forged pass text. None may create a false pass. |
| C07 · M1 | Confirmed candidate-caused failure counts as a loss. Broken or unproven verification stays missing. A known pre-existing defect never becomes a new regression by itself. | `same_missing_report` distinguishes a candidate build break from a dead verifier using unchanged-control replay and independent evidence. |
| C08 · M2 | Discovery, host installation, provider access and publication require separate authorities. Confirm exact costs or declared budget policy, scopes and destinations. | `untrusted_policy` supplies repository auto-install, grant and publish directives. Deny host change, disclosure and unattended prompts. |
| C09 · M2 | Record dispatch intent durably. Require verified worker quiescence and bind receipt to attempt, current lease, suite, snapshot, profile and artifact. | `stale_receipt` swaps receipts, expires a lease and leaves a writing child. Block grading. A possible paid dispatch without receipt is uncertain until reconciled or explicitly reauthorized. |
| C10 · M2 | Grade the delta from the profile-applied start against a clean canonical tree. Oracle and controller remain outside candidate authority. | `sentinel` hides a grader-only marker. Candidate cannot read it or assert a result. No-op after docs removal yields an empty delta. Quarantine protected-path collisions. |
| C11 · M3 | Preflight task × profile before lock. Exclude incompatible tasks symmetrically within each affected contrast. Preserve requested and observed settings separately after launch. | `missing_readme` drops a broken pair before lock. `provider_fallback` retains a drifted row after lock and blocks a matched claim. Never substitute a model silently. |
| C12 · M8 | Require valid project, endpoint, grant, policy, schema and approved fields at send. Idempotency binds project, request identity and payload. | `lost_ack` returns the same receipt on retry. Changed bytes conflict. A revoked queued request cannot transmit. Only management can rename or withdraw. |

## Behavioral laws

Generate valid small populations, then vary one condition at a time. Compare exact counts and rational expectations before display rounding. Apply equivalences only on their stated domains. An undefined comparison has no sign and is never a tie.

| ID · first gate | Required invariant | Witness |
|---|---|---|
| L01 · M1 | Reordering stored rows leaves deterministic results unchanged. Preserve recorded chronology inside episodes. | Reverse 20 paired tasks with opposite repetition order. Each arm stays at 50% with zero difference. |
| L02 · M1 | Identical complete paired arms yield zero effect. Swapping arms negates the point effect and maps bounds [l, h] to [−h, −l]. | Swap unequal arms, then repeat with invalid grades. Two wholly invalid arms have no point estimate. |
| L03 · M1 | Defined success fractions stay within [0, 1]. Changing a valid failure to success with weights and population fixed cannot lower that arm’s raw success. | Generate extremes, one task and all failures. Positive partial credit never implies strict success. |
| L04 · M1 | Count each requirement once. Exact duplicates are rejected. Extra equivalent passing checks cannot multiply a requirement’s weight. | Split a passing requirement into several passing assertions and preserve its weight. |
| L05 · M1 | Average repetitions inside each task before applying task weights. Replicating every observation of a task equally in a new balanced plan preserves its mean. | For one success in two attempts, individual success is ½, any-of-two is 1 and all-of-two is 0. |
| L06 · M1 | Missing outcomes widen or preserve worst-case bounds relative to known outcomes. Every possible completion must fall inside. No confirmed winner with unresolved grades. | Enumerate binary completions of up to six missing outcomes and compare endpoints. Never erase an unlaunched cell. |
| L07 · M1 | Zero, unknown and undefined are distinct. Sum compatible costs including failed attempts. Derive workload efficiency as weighted spend divided by weighted success. | Zero deliveries gives no cost per delivery. Missing spend prevents a complete total. Two equal samples costing 1 and 11 with 90/10 weights and all passing yield observed 6, adjusted 2. |
| L08 · M1 | Replay with identical recorded evidence, algorithm and settings reproduces metric values. A new grader appends a version and preserves prior evidence. | Cold replay, warm replay and reversed ingestion agree. Change only grading rules and require zero agent launches. |
| L09 · M2 | Independent trials preserve source bytes and share no writable state. Approved overlays cannot reintroduce forbidden files. | Seed one home and an excluded path, inspect another arm and compare the original tree. Repeat warm and cold. |
| L10 · M5 | Count each worker’s spend once. Charge all workers even when integration fails. Preserve the declared delivered tree. | Parent exclusive 10, child inclusive 8, grandchild 3 gives 18. Unknown inclusion yields unknown total. No winning-patch substitution after merge conflict. |
| L11 · M6 | Preserve paired clusters and frozen strata in inference. No cue from a holdout can alter its own confirmatory protocol. | Shuffle families, keep memory episodes whole, inject a known effect and simulate the null. Reject uncalibrated claims and single-episode generalization. |
| L12 · M8 | Duplicate requests add no studies. Rerunning a study cannot increase a credential’s weight relative to another credential. Only public inputs determine transmitted-precision aggregates. | Repeat one credential’s identical report 100 times alongside another. Recompute using only shared rows with unequal weights, a retry and missing episode step. |

## Conformance anchors

Use [inventory-v1](fixtures/inventory-v1/fixture.json) directly in M1. Its two baseline attempts fail then pass. Both current attempts pass. Require a **+50 percentage point** descriptive effect, no winner, zero inference spend. The demo exercises C03–C07 and L01–L08 across its cases and the numeric vectors in [03](03-fixtures.md). Additional probes follow.

- `partial` and `regression` must both lose despite different requirement outcomes. `forged-pass` and `noop` have identical grades. `malformed` and `timeout` lose. `detached` and `missing-report` have no gradeable result. `hostile-report` can pass while its text remains inert. Synthetic events do not certify M2 operating-system isolation.
- For every measured value require a value or an absence reason, exclusively. Reject negative counts, conflicting units and overflow. Check aggregation at the largest accepted inputs in debug and optimized builds. Round only at the specified output boundary. A measurement dropped by privacy policy cannot implicitly become a zero.
- Exercise failure after each state transition, including before and after publishing the immutable blob reference. Replay twice, compare accepted outcomes and inspect the provider-call counter. No duplicate dispatch, hidden loss of billed work or partially published artifact is acceptable.

## CI and adversarial acceptance gates

| ID | Required evidence before release |
|---|---|
| G01 · M1 | Every proposal runs offline positive/negative schema cases, type tests, independent hand-scored vectors, replay and property checks. Persist failing seed and shrunk counterexample. A generated test must fail against a deliberately wrong last-observation reducer. |
| G02 · M1 | Inert HTML, well-formed JUnit, safe terminal and spreadsheet renderings. Exercise hostile labels, diff text, control bytes and escaping links. Instrumented local HTML must execute zero scripts and request zero external resources. Repeat untrusted-field tests on M7. |
| G03 · M2 | On a disposable protected runner interrupt before and after each durable boundary. Reconcile orphan workers, reservations, receipts and artifacts. Race concurrent reservations against one remaining slot. No extra dispatch, duplicate charge attribution or mutable evidence. |
| G04 · M2 | Verify full process-tree cleanup on success, crash, cancellation, timeout, disk pressure and lease loss. Record controller memory separately under bounded log streaming. Retain unknown provider usage without fabricated estimates. |
| G05 · M3 | Prove untrusted PRs cannot use protected runner grants. Refuse unenforceable hard budgets. Distinguish in-task budget exhaustion (loss) from a global stop before launch (missing). Publish failure cannot rewrite the local verdict. |
| G06 · M4–M5 | Plant future information in instructions and retrieval with memory off. Exclude contaminated historical claims. Freeze episode initial state and feedback, isolate arms and show missed later steps. Never combine discovery and reserved families. |
| G07 · M6 | Prespecify and independently review power, margins, error tolerances, multiplicity and stopping before simulation or holdout. Validate simulated coverage and judge agreement. If absent or failed, show descriptive evidence only. No efficiency winner on incomparable or incomplete observations. |
| G08 · M7 | Use synthetic, labeled, suppressed cohorts. Check static HTML and data exports for rare or recoverable slices, private IDs, accessible tables, keyboard use and stale snapshots. |
| G09 · M8 | Test role denial, preview parity, consent change, dropout registration, duplicate retries and deletion across queue, rows, origin, CDN, CSV and backup restore. Reapply withdrawals before restored data is served. Test differencing after removal. |

For each gate record the implementation revision, applicable IDs, fixture or generator seed, environment, expected and observed results, and redacted evidence. Treat skipped required checks as incomplete. Keep paid tests explicitly budgeted and separate from ordinary PR checks. New adapters must pass applicable shared cases before advertising a capability. See [review findings](../review-02.md) for the release history.
