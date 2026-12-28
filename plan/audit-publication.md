# Publication and reporting source audit

28 December 2026 • Static source review of pinned Git revisions. No live runs, uploads, or verification of hosted scores. The SkillsBench website and AgentBeats submission repository are separate paths. Do not assume the latter SQL generated the former site's published numbers.

## SkillsBench • c4fd665 • 9 December 2026

- The [worker](https://github.com/benchflow-ai/skillsbench/blob/c4fd665ad7221c9071263668fd77adf6ad3703d7/skillsbench_agentbeats/worker.py#L395-L427) records task, suite digest, condition, trial, time, eligibility and infrastructure errors. It marks eligible positive rewards as passing. That convention works for binary rewards. A future partial grader returning 0.1 could count as a pass if copied directly.
- The [site data](https://github.com/benchflow-ai/skillsbench/blob/c4fd665ad7221c9071263668fd77adf6ad3703d7/website/src/data/leaderboard-data.ts#L18-L60) explicitly models missing controls, confidence intervals, coverage, timeouts and notes. It documents mixed timeout limits. [Independent evaluations](https://github.com/benchflow-ai/skillsbench/blob/c4fd665ad7221c9071263668fd77adf6ad3703d7/website/src/data/independent-evaluations.ts#L1-L10) separate incompatible protocols. [Published rows](https://github.com/benchflow-ai/skillsbench/blob/c4fd665ad7221c9071263668fd77adf6ad3703d7/website/src/data/leaderboard-data.ts#L185-L188) are typed literals.
- Adopt the presentation conventions. Generate our static rows from versioned aggregates, keep per-task limits fixed within a comparison and implement strict acceptance separately from partial credit. Import public suite IDs only with matching versions, permissions and grading semantics. No need to port the site framework.

## SkillsBench AgentBeats leaderboard • 820ee3d • 8 July 2026

- The [submission schema checker](https://github.com/benchflow-ai/skillsbench-leaderboard/blob/820ee3df9e7227b04f0c60ffe1415aad8a14eebc/scripts/validate_results_schema.py#L61-L91) checks required fields and primitive types. This code alone cannot establish that a reported pass is consistent with a verifiable outcome. Reject nonfinite, out-of-range, contradictory or duplicate rows. Syntax validation cannot earn an independent verification badge.
- The [overall SQL](https://github.com/benchflow-ai/skillsbench-leaderboard/blob/820ee3df9e7227b04f0c60ffe1415aad8a14eebc/queries/overall.sql#L1-L35) groups by participant ID. Its numerator counts distinct eligible tasks with any pass, its mean reward averages eligible rows and missing times contribute zero. **Worked example, not an observed leaderboard error** — if two eligible attempts for task X are 0 and 1 under one participant, this query yields 100% tasks passed and mean reward 0.5. A different result would be expected for per-attempt success. The query alone does not separate protocols or conditions.
- Build explicit attempt IDs and protocol comparison keys. A replaced transport retry must never add a scored roll. Use named estimands, per-task means and complete-case cost coverage. Group by suite revision, matched treatment definition, model, harness, effort, budget and grading protocol before ranking.

## agent-benchmark • 22f48bf • 30 May 2026

- [Output writer](https://github.com/bence-toth/agent-benchmark/blob/22f48bfc7ce692fa80a11b16ea77516fceef2140/lib/report.js#L13-L40) stores summary, events and patch separately. Even the [summary](https://github.com/bence-toth/agent-benchmark/blob/22f48bfc7ce692fa80a11b16ea77516fceef2140/lib/report.js#L196-L219) includes prompt, base commit, branch, errors and diff metadata. Keep these fields private and build the contribution payload independently from typed, bounded fields. Do not upload a filtered local report.
- [Pricing](https://github.com/bence-toth/agent-benchmark/blob/22f48bfc7ce692fa80a11b16ea77516fceef2140/lib/pricing.js#L1-L26) uses fixed cache multipliers and one combined weighting for input and output. Reuse the idea of showing comparable estimates alongside billed cost. Implement a versioned per-model price table, separate token classes and explicit unknowns. A subscription estimate must not be summed with invoices.

## Release tests suggested by these findings

1. Feed paired 0/1 outcomes for each task in either order. Show 50% per attempt and 100% for any success in two, identical after duplicate transport delivery. Separate mismatched timeout groups and suppress deltas for unpaired profiles.
2. A failed mandatory requirement with positive partial reward cannot pass. Exclude invalid graders from valid-only means and retain their scheduled counts. Missing cost or time cannot win a cheapest or fastest designation.
3. Seed a unique canary in path, branch, prompt, error, diff and labels. Confirm it never enters network payload, ingest logs, static snapshots or public exports. Reject unexpected keys and attacker-controlled HTML.
4. Compare local and server outputs on one frozen fixture. Independently recompute every displayed denominator. Delete one contribution and verify small-cell suppression across filters and refreshed CDN exports.

## Review of the proposed public service

The plan separates a local evidence archive from a small typed upload, recommends a static dashboard, and keeps PostgreSQL for integrity and joins. I support these choices. The following are release conditions for implementation.

- **P0, authority and receipts.** Split upload, read-receipt and manage/delete capabilities. A worker with an upload grant cannot withdraw prior results or claim the project. Only a trusted publisher outside the agent containers holds that grant. No secrets in CLI arguments, URLs, referrers, logs or analytics. Test a forked CI run, an accepted submission with lost acknowledgement and a copied receipt link without its credential.
- **P0, lifecycle.** Define retention for accepted source rows, rejected payloads, queued envelopes, access logs and tombstones. A withdrawal must remove linkable rows and derived exports, not just set a status. Keep minimal replay protection. Apply it before restoring queues and backups. Prove the 24-hour target with an archived snapshot URL and a cached CSV, and ensure differencing controls survive removal.
- **P1, evidence class.** A completed upload with a plan field is retrospective. To call a run prospective, record a server-timestamped immutable plan ID before the first trial. Bind the final matrix to that ID and retain expired or abandoned plans in coverage statistics. Public fixed suites need canonical public task IDs and suite digests to validate coverage. Random per-upload IDs suffice for private tasks.
- **P1, provenance.** Add explicit catalog fields for declared versus observed agent identity, native versus external orchestration, environment class, resource limits and cost scope. Ensure cohort rollups distinguish missing trace data from observed zero. A project credential represents a reporting installation, not proof of an independent repository. Validate split installations and duplicate reports before claiming population effects.
