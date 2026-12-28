# Implementation plan for a coding workflow benchmark

M0 specifications finalized • 28 December 2026 • Working command name `bench`

## The decision this product supports

A developer selects a project and their usual coding agent. For the same tasks and budget, which changes to their workflow improve accepted deliveries, elapsed time and resource use? The first release should be able to say “insufficient evidence” and show exactly which tasks got better or worse. A developer can use it locally without ever connecting to our service.

## Implementation decisions

1. Stable Rust CLI and engine, no desktop app or always-on daemon. One executable with local SQLite, content-addressed private artifacts and disposable Docker environments. Prefer established work in Harbor, AGENTbench and RepoBench through optional imports or adapters. Own the scoring, result schema and experiment controls. No runtime dependency on all three.
2. Launch a user-selected noninteractive executable through a generic adapter. Record the effective model, reasoning effort, harness, version and their verification status. Add native adapters incrementally. A clean harness baseline is specific to each combination. Pair ordinary docs, scrubbed docs and current setup. Reserve raw model labels for a separate standardized tool loop.
3. Scripts inventory the project, build an environment and mine tasks. AI can draft missing specs or checks. Independently calibrate each grader, freeze a versioned suite and replay it. Run each trial in isolation. Regrade stored changes in a new verifier. Compile-time state transitions, checked external inputs, executable property laws and golden fixtures guard the engine.
4. Primary result is the paired change in strict task success, averaged within task before averaging across tasks. Show regressions, eligible coverage, costs and latency alongside it. Separate historical workflow reconstruction, prospective tests, common public suites and private repository effects. Never average raw scores across unrelated private projects as a model ranking.
5. Account-free public contribution. Prompt once per project after showing the precise sanitized payload. Choices include this run, automatic future eligible runs, or local only. CI is silent and local unless explicitly enabled. Automatic sharing is limited to the approved schema and project. No source, prompts, paths or raw transcripts. Optional public alias. Store a separate management credential in protected storage for withdrawal or future account linking. Separate community reports and independently reproduced results.
6. Astro static public site with small interactive islands, versioned public aggregates on a CDN, a Rust ingest service and PostgreSQL for durable submissions and analysis. Keep raw local telemetry richer than submitted data. Local HTML report works offline. Recommendations begin as hypotheses and require project-specific holdout confirmation.
7. Ship in vertical slices. Begin with a fixture and fake agent, then one real CLI and one testable repository, then historical discovery and multiple workflows, then public read-only demo data, consent and ingestion, replication and recommendations. No public rankings until eligibility and uncertainty gates pass.

## Reading order

Start with the [M0 freeze and validation record](m0/README.md). The four final specifications cover [data and scoring](m0/01-data.md), [Rust contracts and laws](m0/02-laws.md), [benchmark fixtures](m0/03-fixtures.md) and [CLI behavior](m0/04-cli.md). They take precedence over older design prose for version 1.0. Retain the [second-pass release checks](review-02.md) for their milestones.

- [Engine, CLI and CI](engine.md) defines the trust boundary, installation, adapters, state machine and Rust contracts.
- [Evaluation protocol](protocol.md) defines generation, calibration, experiments, laws, scoring and recommendation criteria.
- [Site and publishing](publication.md) covers local reports, opt-in sharing, endpoints, tables, deletion and dashboard design.
- Three independent reviews cover [execution](audit-engine.md), [task generation and statistics](audit-science.md) and [reporting and publication](audit-publication.md). [Additional source checks](audit-workflows.md) cover agent teams and skill revisions. Review findings are source observations, not validation of the proposed system. The final sections of each design document incorporate reviewer changes and take precedence over draft defaults.

## Roadmap and exit gates

Effort bands are preliminary person-weeks for an experienced full-time developer with coding assistance. They exclude provider wait time, external audits, large experiments and ongoing dataset maintenance. Re-estimate after M1 and M3. Each gate requires a saved fixture and an automated check where possible. Do not start a dependent release while its gate is red.

| Milestone | Needs | Estimated effort | Deliverable and decision to advance |
|---|---|---|---|
| M0 • Definitions frozen | Design review | 0.5–1 | Write versioned schema examples, threat model, reviewed data dictionary and hand-scored cases. Classify every field by provenance, unit, sensitivity, retention and export. Resolve ambiguous denominators before coding reducers. |
| M1 • Offline end to end | M0 | 1–2 | Rust CLI, trusted fake executable, one synthetic fixture, deterministic external verifier, SQLite and HTML/JSON report. Same result on replay, order reversal, missing grades, zero delivery and duplicate events. No network or token spend. No execution of user repositories until M2 isolation passes. |
| M2 • Safe real runner | M1 | 2–4 | Docker, doctor and approved installs, Git/plain snapshots, one enhanced Codex adapter and generic runner. Test orphan, timeout, injected output, scope leakage, cold/warm parity and interrupted charge. Verify effective Astra Medium. If unavailable, stop that arm. An explicitly selected alternative starts a new labeled comparison. |
| M3 • Personal audit | M2 | 2–3 | Scrubbed, docs-only and current profiles, calibrated authored tasks and protected CI. Run randomized pilot on a permitted test repository. Reconcile worker usage to provider telemetry or mark coverage gaps. Inspect individual disagreements. No public claims. |
| M4 • Task factory | M3 | 3–5 | Historical replay, task-family sampling, fault injection, authoring assistant with independent checks. Publish local rejection funnel. Pass reference, incomplete, alternative and inline-test fixtures on two unrelated repositories. |
| M5 • Workflow studies | M3, validated cases | 3–5 | Component removal, skill activation, sequence memory, fresh-session, planning, review and bounded team graphs. Verify inclusive cost totals, episode pairing and conflict handling. Add framework plugins one at a time using conformance fixtures. |
| M6 • Evidence review | M4–5 | 2–4 | Independently reproduce reducer outputs, calibrate intervals on simulated nulls and effects, estimate power, adjudicate blinded patches and UI ratings. Hide ranking and recommendation labels until documented acceptance criteria pass. |
| M7 • Site preview | M1 schema, M3 report | 1–2 | Astro with labeled synthetic snapshots, fast HTML views, cohort comparisons and methods. Can proceed independently of M4–6. No submissions yet. |
| M8 • Contribution beta | M6–7 | 3–5 | Rust API, PostgreSQL migrations, opt-in grants, replay-safe ingest, withdrawal, cache and backup drills. Test suppression and abuse controls before opening public contribution. |
| M9 • Ongoing research | M8 | Continuous | Refresh versioned common suites, independently reproduce reference runs, measure drift and replicate recommendations locally on holdouts. Add accounts only for requested cross-device history. |

First useful local pilot is M3. M1 proves engineering feasibility. M6 is a research gate, not a deadline. A lack of trustworthy evidence is a valid reason to keep a feature descriptive. Public hosting is never required for CI.

## M1 implementation backlog

1. Implement the trusted inventory fixture and controls exactly as specified in M0. Keep frozen expected values outside the grader.
2. Implement distinct checked types for the M0 identifiers. Schema readers accept only explicitly supported revisions. Migration tests replay previous fixtures in a temporary copy and retain originals on failure.
3. Implement typed lifecycle and immutable blob store. Then add a scheduler limited initially to one worker, snapshot differ, isolated verifier and reducer. Expand concurrency only after replay parity.
4. Ship the first report with exact numerators, denominators, paired changes, missingness, spend and task drill-down. Confirm that zero cost, unknown cost and no successful delivery have different displays.
5. CI checks formatting, lint, unit and property suites, compile-fail cases, schema migrations and offline fixture replay on every change. Use separate scheduled isolated container, resource, fault-injection and cross-platform checks. Paid validation remains explicitly budgeted.

## Open decisions and defaults

- Launch on Linux Docker first. Verify actual T3 to CLI handoff with a disposable canary. If model, injected context or billing cannot be observed, mark unknown and restrict comparisons. Do not promise one-click IDE parity.
- Treat naming as optional. Start with a generated private receipt label and opt-in pseudonymous contribution. A visible public alias is a separate moderated feature. No unrestricted individual public feed.
- For hosted results prioritize useful evidence over a single score. Add preference-weighted indexes only after publishing their normalization and sensitivity to weights. Never use a single index for a release gate.
- Evaluate upstream licenses and benchmark redistribution rights before importing code or tasks. Keep third-party checkouts outside the future implementation repository. Audit links pin inspected revisions. No hosted workload execution, account database, billing or commercial provider commitment is required for the local pilot.
