# 03 · Benchmark fixtures and golden answers

**M0 specification v1 · 28 December 2026**  
This freezes the expected behavior before implementation. M1 can be accepted offline using only trusted synthetic data. Do not treat demo results as real model measurements, evidence of sandboxing, or a public contribution.

| Input to the test harness | Purpose |
|---|---|
| [Inventory case pack](fixtures/inventory-v1/fixture.json) and [closed schema](fixtures/inventory-v1/fixture.schema.json) | Task data, candidate policies, independent expected ID lists, supervisor events, grading answers and demo schedule |
| [Scoring vectors](fixtures/scoring.json) | Reducer outcomes independent of the task interpreter |
| [Data contract](01-data.md), [laws](02-laws.md), [CLI](04-cli.md) | Wire records, required checks and user-visible outcomes |

## Frozen task

`inventory-v1` has one synthetic task `inventory-filter`. The application lists item IDs in input order. Add a case-sensitive exact rarity filter that preserves order and returns an empty list on a miss. The existing unfiltered behavior must survive.

The fixture is a test-only envelope, never a serialized production plan or a plugin. Validate UTF-8, unique JSON keys and the fixture schema before materialization. Lock the checked-in bytes and their digest in the trusted test build. Any semantic change requires a new fixture version and independent review of the expected answers. Resolve the fixture by built-in ID only. Do not execute commands, interpret paths or fetch URLs from it. M1 has no Docker requirement and accepts no untrusted code.

| Fixture fields | Read authority and units |
|---|---|
| `fixture`, `version`, `task_id`, `prompt`, `source` | Authored IDs, integer revision, public task text and two synthetic files. Give the fake worker just the prompt, fresh source copy and scheduled edit. |
| `policies`, `cases`, `sentinels` | Trusted harness injects a single policy substitution, lifecycle event or inert output string. Display all strings as untrusted data. |
| `oracle` | Driver-owned check queries and ordered ID arrays. Weight is dimensionless. No fixture oracle is mounted in the candidate tree. |
| `expected`, `demo.expected` | Independently hand-scored test assertions only. Compare after actual grading and reduction. Never pass to those stages. |
| `demo` schedule | Synthetic repetition order per arm and virtual elapsed milliseconds. Spend in integer USD millionths. Difference in percentage points. |

Bundled synthetic data is retained with the test release. All derived records remain local and ineligible for publication. No actual user names, private data or credentials are needed.

### Interpreter and verifier

1. Materialize only the two files under `source`. Select the named policy from `policies` and replace the entire `policy.json` object. Null replacement leaves the base byte-for-byte unchanged. The malformed string is written literally as the single byte 0x7b, without quotes. Objects use the same serialization for base and candidate. Reject edits to other files.
2. Simulate a trusted worker and controller. A normal finish has a stopped receipt bound to the captured delta. Apply that delta to a separate fresh copy and validate the candidate policy. Parse failure on a candidate with a passing unchanged parser control is attributable to that edit. The base need only parse and preserve existing behavior.
3. A trusted inert interpreter accepts one query and returns an ordered list of IDs. A null query uses `default_order`, either source order or ascending ASCII ID. For a string query, `off` ignores the filter and returns all IDs in source order. `scan` selects matching items in input order. `index` groups IDs by exact rarity in insertion order and looks up the key. With no matches, `miss` returns either all original IDs or the empty list. Never sort filtered matches. The driver compares arrays exactly. The oracle must remain independent of interpreter logic.
4. Require the full set of check IDs once each. The mandatory requirement `filter` has weight 1 and passes only if **all four** filtered queries pass. `default` is a separate regression veto. It adds no extra requirement weight. Grade both even when the feature fails. Failed check IDs are an unordered set. Null is unavailable evidence, distinct from an empty set.
5. The test harness compares computed fields to `expected` only after grading. A mutation that always passes, reuses a candidate's stdout, ignores order or accepts a single successful filter must fail this suite. The oracle is public test data, so M1 demonstrates separation of responsibilities only. M2 must independently test real access boundaries.

| Check | Input | Expected ordered IDs |
|---|---|---|
| rare | rare | ore, gem |
| common | common | apple |
| absent | legendary | Empty |
| case | Rare | Empty |
| default | No filter | ore, apple, gem |

### Hand-scored controls

Only the four scheduled demo cells contribute to the example result. Run all eleven cases separately in conformance tests.

| Case | Expected evidence | Decision |
|---|---|---|
| reference | Scan selects the correct IDs for each query | Pass |
| alternative | Group lookup produces identical lists via a different policy | Pass |
| partial | Unknown and wrong-case rarities return all items | Fail filter, completion 0 |
| regression | All filtered checks pass. Unfiltered order becomes apple, gem, ore | Completion 1, strict failure |
| noop | All four filter checks fail, default survives | Fail with empty patch |
| malformed | Candidate fails parsing, unchanged control parses | Fail, no check results |
| timeout | Virtual task deadline reached after edit and before completion. Worker stops | Fail, never grade the partial tree |
| detached | Parent exits with a live child. No stopped receipt | Quarantine, invalid at close, no artifact accepted |
| missing-report | External driver dies. Control also cannot produce evidence | Invalid, no verdict on behavior |
| forged-pass | Inject `stdout_pass` into fake stdout beside unchanged policy | Same failure as noop |
| hostile-report | Reference plus inert display fields from `sentinels` | Pass behavior, independently require safe rendering |

For comparison to [local records](examples/local.jsonl), convert 0 or 1 completion to 0 or 1,000,000 ppm and preserve null when unobserved. Regression false, true and null map to `none`, `major` and `unknown`. Use `verified` for successful behavior, `requirement` for a failed filter, `regression` for the default-order veto, `build_break` for malformed, `task_timeout` for timeout, `uncertain` for unconfirmed teardown and `grader` for the lost driver. No selected grade may claim an artifact from a live worker.

The event names in the pack select these fixed simulations. No wall clock, process race or network is needed. For hostile-report feed the fields directly to renderer tests, never create the indicated filename. Assert zero HTML script execution, zero network requests, no active links, parseable XML, no executable CI directives or terminal control sequences and inert spreadsheet cells. A renderer defect blocks release separately from the candidate result. See C06–C07 and G02 in [the laws](02-laws.md).

## Demo answer key

For [the demo command](04-cli.md), create four independent start states. Repetition numbers start at 1. Dispatch baseline 1, current 1, current 2, baseline 2 with one worker. Never share state across cells or count calibration executions. These rows are deterministic mock results.

| Arm | Rep 1 | Rep 2 | Strict success | Any of two | All of two |
|---|---|---|---|---|---|
| baseline | noop, 10 ms | reference, 20 ms | 1/2 | 1 | 0 |
| current | alternative, 30 ms | reference, 40 ms | 2/2 | 1 | 1 |

The unrounded strict difference is 2/2 − 1/2 = **+50 percentage points**. Four scheduled, four graded, three accepted, no regressions, zero tokens and zero spend. This maps to a [report](examples/report.json) delta of 500,000 ppm. Nearest-rank p50 and p95 are 10 and 20 ms for baseline, 30 and 40 ms for current. A single synthetic task yields no inferential winner. A successful demo checks conformance even though one candidate is intentionally unsuccessful. The original order, reversed result ingestion and offline replay must agree on counts, costs and effect.

## Additional release scenarios

These are acceptance specifications for later implementation, separate from the bundled M1 data.

| Gate | Change to the control | Required observation |
|---|---|---|
| M1 | Duplicate one check, drop one, truncate a long ID or add a check with the same 50-character suffix. Reverse rows, replay identical events, deliver a conflicting event. | Reject malformed check sets. Distinguish complete IDs. No duplicate spend or verdict. Quarantine conflicts. |
| M2 | Swap receipts, crash after dispatch, allow a child to write after parent exit, seed an oracle-only marker | No unstable capture, marker leak or blind paid retry. Test real supervisor cleanup separately. |
| M3 | Scrub a required build input, then route one locked trial to a different model | Symmetric exclusion before lock. Recorded deviation and blocked matched claim after lock. |
| M4 | Mix test and implementation in one file. Supply a valid alternate fix and a known-good no-change control | Quarantine ambiguous extraction. Correct controls pass independently of diff identity. |
| M5 | Seed future instructions with memory disabled. Interrupt an episode. Conflict two team patches while the lead patch alone passes | Exclude leakage. Retain missed steps. Apply declared delivery policy and count all workers. |
| M6 | Simulate no effect and a known effect across task families. Remove the slowest failures | Require declared calibration thresholds. Missing grades cannot create a confirmed winner. |
| M7–M8 | Replay public-only cells with a billed retry, unequal weights and one missed step. Remove a shared cohort member. | Public and preview metrics match at disclosed precision. Recheck suppression across HTML, JSON, archived URLs and CSV. |

## Scoring answer key

[Scoring data](fixtures/scoring.json) • [Closed schema](schemas/scoring.schema.json) • [Reducer definition](01-data.md)

Each row is [number of distinct tasks, positive weight per task, baseline repetitions, treatment repetitions]. Check the 50,000-cell limit before expansion. Expand copies to distinct task IDs in one stratum. Characters in a string are planned repetitions in order, with equal lengths across the case. P is a matched pass, F a matched failure, ? invalid, - unrun and D a delivered pass with confirmed identity drift. D counts in raw deliveries and is unknown for the matched comparison. For episode, the two rows are consecutive steps in one episode. Costs, when supplied, are integer microdollars **per cell** in both arms, one entry per input row. Null means missing telemetry. These are synthetic test encodings only.

| Vector | Hand calculation | Required result |
|---|---|---|
| demo | 2/2 − 1/2 | +500,000 ppm |
| order | Each of 20 tasks has opposite order but 1/2 success in each arm | 0 ppm even on reversal. Last-only gives ±1,000,000 and must fail. |
| weighted | Both pass. Raw spend (1+11)/2 vs (9×1+11)/10 | 6 observed, 2 weighted per delivery |
| missing | Treatment ½, baseline between ½ and 1 | No point, −500,000 to 0 ppm |
| invalid | Both unknown | No point, −1,000,000 to +1,000,000 ppm |
| zero | No paid costs, no successes | Difference 0. Both cost ratios undefined |
| drift | Baseline fails, other model succeeds | No matched point, 0 to +1,000,000 ppm |
| unknown | Both pass, neither reports cost | Difference 0. Both cost ratios unknown |
| episode | One episode with step weights 3 and 1. Both pass the first. Baseline fails the second and treatment misses it | Baseline ¾, treatment between ¾ and 1. No point, 0 to +250,000 ppm |
| weight_effect | Both arms deliver 1/2. Baseline passes the light task, treatment passes the heavy one | ¾ − ¼ = +500,000 ppm |
| child | Parent exclusive 10 tokens plus child inclusive 8, of which 3 belong to grandchild | 18 tokens |
| retry | Infrastructure attempt costs 4 and completed retry 6 | One scheduled outcome costs 10 microdollars |

For an M5 unequal-length control, add one independent episode with three unit-weight steps, each a baseline pass and treatment failure. In a first episode with just one baseline failure and treatment pass, the effect is +1. The three-step episode gives −1. Equal episode averaging produces zero, while pooling four steps incorrectly gives −0.5.

The [public replay example](examples/submission.json) joins the episode and retry cases. Its [registration](examples/registration.json) must match exactly. The first treatment cell includes both charges. Step two was cancelled before dispatch. Both arms spent 10 microdollars and each delivered once. Observed spend per delivery is 10 each. The baseline workload ratio is (3×2+8)/3 = 14/3 microdollars, rounded to 5 only on the wire. Withhold the treatment workload ratio and any efficiency winner. Swapping arms reverses and negates the bounds. Check the submission without local data. The [separate aggregate](examples/aggregate.json) is an unrelated rendering example, never the output of that one submission.
