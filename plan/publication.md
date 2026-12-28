# Public statistics and dashboard

## Default experience

The CLI works offline for discovery and reporting. No account, analytics beacon or upload on install. After a completed interactive audit show the local report first. Offer a short disclosure with the destination, exact JSON preview, linkage, retention, eligibility and deletion limits. Example prompt:

> Share this comparison with the community? Sends coarse project characteristics, configurations and paired outcomes. Future reports from this project can be linked. View payload / send once / always for this project / keep local (default).

Let a user optionally name a submission via a management-authorized CLI action. Receipts are read-only. Generate a neutral label by default. Use a separate explicit moderated display-name action, never derive a name from a repo, branch, hostname or username. A receipt is visible immediately to its holder, inclusion in public statistics is delayed until moderation and cohort thresholds. No public individual drill-down by default.

Store consent outside the checkout in trusted user settings bound to random project identity, destination, schema, approved field set and policy version. No secrets in Git. A changed endpoint, expanded disclosure or changed project requires new opt-in. In unattended CI require a protected publisher credential and trusted config. No interactive fallback. `bench sharing status` only inspects consent and pending uploads. `bench sharing off` revokes automatic sharing locally and cancels queued uploads. `bench withdraw` removes previously sent data subject to retention disclosures. Revoking consent and deleting history are distinct actions.

## Local report vs public payload

| Category | Private by default | Eligible shared fields |
|---|---|---|
| Project | Paths, remote, revision, commits, source, detailed dependency graph | One random project pseudonym per destination, broad stack, size/test maturity bands, project type |
| Agent | Raw version strings, commands, system prompts, memory, skills, session IDs, MCP names | Catalog IDs for model/release, harness/version, effort, capability and isolation levels, treatment flags and role counts |
| Context | File contents, retrieval logs, timestamps, tool traces | Bucketed supplied vs observed context size, number of skills available/activated, memory mode, freshness class |
| Task | Issue text, diffs, screenshots, tests, judge rationales, exact seeds | Within-submission random task, family and sequence IDs, broad category, origin, difficulty method, grader versions, confidence, weight, suite version for public tasks only |
| Attempt | Exact logs, artifacts, timestamps, process metrics, trace tree | Arm, repetition, status, mandatory outcome, regression severity, missingness, retry totals, team size, elapsed time, resource and token totals where known, cost basis and price version |
| Experiment | Private plan, environment and receipts | Protocol version, planned matrix, inclusion/exclusion counts, budget regime, pairing, stopping rule, declared primary contrasts and completion state |

Contributions are pseudonymous. Combinations can still identify a project. Bucket or omit rare dimensions, disallow arbitrary strings and hash-derived private identifiers. Share resource totals at disclosed precision. Mark absent values null with reason. Allow stricter minimal sharing, then mark unsupported analyses unavailable. Locally retain raw traces only with separate opt-in, redaction and expiry. Make future recommendations by matching coarse public cohorts locally and running holdouts locally. Richer fields need a new consent version.

## Ingest, trust and storage

Use a small Rust HTTP service with PostgreSQL, one scheduled rollup worker and object storage/CDN for aggregate snapshots. SQLite stays local. Public queries repeatedly join runs, arms, tasks, model versions and outcomes. Unique keys, transactions and relational checks matter more than flexible documents. Use [PostgreSQL JSONB](https://www.postgresql.org/docs/current/datatype-json.html) only for versioned optional allowlisted metrics. No separate NoSQL datastore, queue cluster or warehouse until measured load justifies it.

1. Generate an independent random project credential in the OS keychain or protected CI storage. Issue project management capability at anonymous registration. Store only its verifier server-side. Generate random submission ID and private receipt token before sending. Keep credentials out of URLs and logs. Provide recovery export and explain that losing secrets prevents self-service recovery. Future accounts claim projects via proof of possession. Never merge by alias.
2. HTTPS POST /v1/submissions with strict schema, idempotency ID and authenticated project scope. Cap bytes, nesting, task counts and decompression, rate-limit registration and ingest, reject unknown fields, check units, arm identity, finite values and matrix completeness. Duplicate ID and same payload returns the prior receipt. Changed payload conflicts. Persist transactionally then validate asynchronously. Offline retries use bounded encrypted local storage or explicit manual resend. Recheck consent and withdrawal before each retry.
3. Recompute only allowlisted aggregate metrics from reported outcomes and frozen plans. A private task verdict remains self-reported. Do not infer requirement scores or independently verified correctness from a pass flag. Include missing cells and retry spend. Reject impossible totals, quarantine outliers and duplicate patterns. Never execute uploaded scripts. Separate community self-reports, prospectively registered plans with recorded dropouts, and independently run public suites on controlled infrastructure. Registration alone cannot prove honesty. No cash or leaderboard rewards for self-reported wins.
4. GET /v1/receipts/{id} with private authorization returns queued, accepted, held, rejected, withdrawn or published status and reasons. DELETE /v1/submissions/{id} withdraws. Disable replays via tombstone, recompute affected rollups and invalidate cached snapshots. Proposed SLA 24h for removal from controlled public views, 30 days for backup expiry. Externally copied data cannot be recalled. Restore jobs reapply withdrawals before serving. Disclose retention before launch and test actual expiry.

### Logical tables

- projects(project_id, capability_verifier, created_month, revoked_at)
- submissions(id, project_id, protocol, schema_version, consent_version, payload_digest, study_class, suite_version, plan_id, reducer_version, status, received_at)
- arms(submission_id, arm_id, baseline_id, model_release_id, harness_release_id, effort, profile_id, isolation, budget_class)
- tasks(submission_id, task_id, family_id, sequence_id, episode_id, step_index, stratum, category, weight, grader_version, quality_band)
- cells(submission_id, task_id, arm_id, repetition, terminal_status, strict_pass_nullable, regression, usage, duration_ms, cost_microunits, cost_basis, retry_count, observed_identity_id, observed_controls, drift_status, missing_reason)
- dimensions and catalog tables for project bands, protocols, treatments, price schedules and grader definitions
- rollups(snapshot_id, cohort_key, metric, estimate, interval, eligible_projects, task_count, missing_count), withdrawals and moderation_events

Composite primary keys on arms, tasks and planned cells. Foreign keys prevent cross-submission joins. Index project/status, eligible suite/model/harness and affected snapshot keys. Create pending cells from the plan before accepting outcomes. Keep failed uploads out of analytics. Store no private blobs on the public service.

## Site and product roadmap

Use [Astro islands](https://docs.astro.build/en/concepts/islands/) with static HTML for methodology, model and workflow pages. Ship HTML tables first, a small filter/chart island only where interaction helps, React optional. Serve versioned JSON shards for approved cohorts with an atomic current-snapshot pointer. Incremental refresh per changed cohort. No live arbitrary SQL from browsers. Dynamic receipts are private, uncached and excluded from indexing.

- **Home** asks “Does this workflow help on projects like mine?” Choose workflow, stack and model. Show scope, sample count, missingness, update date and evidence class before the result.
- **Workflow comparison** shows paired success difference and uncertainty, cost per accepted delivery, wall time, regressions, wins and losses. Switch equal-budget versus equal-deadline. Include negative and inconclusive results.
- **Model baselines** show absolute scores only on identical versioned common suites with harness and effort visible. Never combine self-reports with independently reproduced rankings.
- **Methods** publishes tests, eligibility, protocol history, exclusions and downloadable suppressed aggregate tables. **My results** begins as local HTML plus private receipts. Optional accounts later.
- Proposed public gate requires at least 10 distinct project credentials per private cohort, dominated-project checks and complementary suppression across filters, adjacent snapshots and exports. This is a starting policy, not an anonymity guarantee. Publish only precomputed partitions after disclosure review. Withhold unsafe slices including single-project changes recoverable by differencing. Separate public fixed-suite results from private cohorts.
- Test keyboard navigation, narrow screens, no-JS reading, accessible data tables, empty cohorts, uncertainty labels and stale snapshots. Initial page target under 50 KiB compressed application JS excluding optional interactions. Measure real loads before adding heavier UI.

Launch with synthetic labeled data. Before accepting contributions, test credential loss, schema drift, abuse, malicious payloads, retry/revoke races, cache invalidation, deduplication and provider costs that cannot be compared. No account system required.

## Binding API and lifecycle decisions after review

- Separate short-lived upload-only grants for trusted CI publishers, private read-only receipts, and long-lived management grants for withdrawal or claiming. Store separate verifiers and scopes. No credentials in argv, URLs, referrers or logs. Replaying an accepted request after losing the acknowledgement must recover its receipt without double counting. A copied link alone grants no access. Test forbidden delete with upload-only scope.
- Prospective contributors opt in **before** running through POST /v1/plans. Timestamp the immutable matrix, public suite digest and canonical task IDs where applicable, budget, resource class, expected model, effort, harness and control settings, orchestration type, deadline and timeout policy. Record dropout at expiry. Completed uploads alone are retrospective. Private preregistration uses random within-study IDs. Credential count is not verified repository count. Split installations and repeated reporting require sensitivity checks.
- Proposed limits for release review are 7 days for unsent local envelopes, immediate discard for rejected request bodies, 7 days for minimized operational logs, 12 months for accepted linkable rows and prospective plans, and 30 days for rolling backups. Expire or withdraw by deleting linkable rows, payloads, exports, archived versions and queued copies. Purge CDN and origin, including CSV. Keep only a nonlinkable revoked request ID for 60 days, beyond the allowed 7-day retry window and backup period. Reject delayed requests from revoked grants. Force restore and deletion drills before launch. No immutable public archive of private contributions.

## Replay and drift

Store expected arms and schedule in immutable plan records. Attach observed catalog IDs, provenance (verified, declared or unknown), activation, isolation, resource class and any fallback to individual cells after execution. Retain mismatches as deviations. Never pool them with matched runs, relabel by majority or silently drop them from scheduled counts. Report incomplete evidence descriptively.

Persist planned episode and step order, weights, independent cluster, planned repetitions and contrasts. Cell totals include all billed retries and descendants exactly once. Record unknown totals explicitly. Preserve original scheduled rows even for missed steps. A versioned reducer manifest pins canonical ordering, public deterministic resampling seed, random generator, resample count, interval convention, quantiles, ties, units and rounding. Round only for display. If privacy bucketing loses precision, compute the public estimate on the disclosed inputs and mark its precision. Withhold any metric whose necessary fields were omitted. Replay the submitted payload locally with the same reducer before preview. Test server parity without private evidence.

For the primary prospective estimate lock the first eligible preregistration per project credential, comparison and fixed UTC reporting month before results. Keep withdrawals, drift and dropouts out of estimates without substituting a later win. Honor deletion and do not retain identifying data to enforce this after erasure. Show retrospective submissions separately, averaging repeat study effects within credential before weighting credentials equally. Never claim unique repositories or deduplicate private tasks across studies by their random IDs.
