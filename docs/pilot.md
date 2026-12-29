# M2.9 offline pilot and compatibility

**Decision — keep the [core gate](roadmap/README.md#what-counts-as-done) open.** The scripted Linux pilot reproduces grading and recovery across three profiles. The required real comparison of ordinary documentation with a controlled current setup is still pending. No live route has demonstrated enforceable billing, identity and effort under M2.6b. Matched effect stays null. There is no workflow ranking or M3 clearance.

## What ran

On 2026-12-29 the [pilot](../crates/bench-cli/src/trial/pilot/mod.rs) exercised the runner from `80ccb21` with the test harness in `c0f914f`. Linux 7.3.11-arch1-2 x86-64, systemd 263, Bubblewrap 0.13.1, Rust 1.100.0, GCC 16.2.1, Python 3.14.10 and Python SQLite 3.55.0. These are observations on one lab host. The [verifier pin](grading.md#isolated-verifier) covers selected tools only. A fully pinned machine image remains required.

The control seed is 7 and schedule seed is 11. Plan digest prefixes were `376ac14bccc0` and `733b892e774a` for Parcel, `6b9a7bafa583` and `d033aa036d29` for Rewards. The command below prints full plan and verifier digests. Each fixture uses one repetition per task and profile. The runner reopens the locked plan from its objects, admits one worker at a time and reopens after every attempt. The [script](../crates/bench-cli/src/trial/pilot/worker.py) reports the names and SHA-256 of every project and home file to the local double. The controller compares them with each locked start. Bare omits docs, ordinary includes them, and current adds project and home instructions, skills and memory. The synthetic owner explicitly marks the unavailable ticket service and format hook immaterial. Neither is enabled. A material omission still blocks full current in the [planner tests](../crates/bench-core/src/suite/tests.rs).

| Control | Required observation | Result across two cycles |
| --- | --- | --- |
| Parcel heavy | 21 and 30 kg cost 15, 31 is refused and old bands are preserved | Six passes, only the rate table changed |
| Parcel zero | A no-op still accepts zero. A printed PASS cannot count. | Six requirement failures, empty edits even with docs removed |
| Parcel coverage | Removing the README changes the bulk baseline. Letter touches a managed path. | Both tasks absent from all arms before lock |
| Rewards | One committed award, no second write on reconnect, unchanged read and correct outage | Six passes, only the policy header changed. [HTTP and database controls](grading.md#isolated-verifier) separately reject display-only and duplicate awards. |

All 18 collected attempts had a verified empty group, one distinct operation per run position and one settled synthetic included unit. The subscription ledger returned no dollar price. Each pool was empty between attempts. The pilot dropped the runner and account before verification, sealed the original cells and appended 18 regrades. All check identifiers, external assurance, decisions and unknown drift agreed with expectations. Reopening reproduced both sets of digests, with the run journal byte-identical and closed to dispatch. This exercises synthetic v2 trials and existing grade records. It changes no wire format, reducer, CLI command or permission.

A separate six-place Parcel run used a four-unit account. The second request within an attempt was refused, and a 16 MiB plus one byte file exceeded the capture format limit, independently of host disk capacity. Both were losses. Cancellation after the first request and a lost reply were invalid. The latter kept one unit uncertain. Exhaustion before another launch left two places unrun. Two reads of the sealed schedule preserved all six places and the broker stayed at four calls.

## Time and space

Setup includes verifier initialization, calibration, lock and replay for each cycle. Pool creation is outside the timer. Repeat uses the same pool, source bytes, schedule and seeds with a fresh plan ID, run directory, worker homes, scratch, broker and databases. Each plan has one original run. Fixed fixture IDs are scoped to these disposable tests. The host page cache was uncontrolled. Each total includes dispatch, reopening, verification, regrade and seal, excluding setup and final directory removal. Measurements below come from one serial debug run.

| Fixture | First / repeat setup ms | First / repeat total ms | Dispatch ms | Run + grade allocated bytes | Stage bytes reclaimed per cycle |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parcel | 6,126 / 6,217 | 15,846 / 15,941 | 3,848 / 3,939 | 319,488 / 311,296 | 24,576 |
| Rewards | 3,173 / 3,143 | 7,750 / 7,778 | 1,974 / 2,010 | 204,800 / 200,704 | 12,288 |

The largest controller VmHWM reading at a cycle boundary was 16,764 KiB. Journal figures count allocated blocks of the two named files only. Reclaimed blocks come from the pool's per-attempt records. They exclude broker storage, the pool database and worker tmpfs. Worker and verifier peaks for these plans remain unmeasured. In the separate admission lab four streams totaling 2 GiB drained in 5.48 s with 9,944 KiB controller high water. The simultaneous four-group probe used 8 MiB of output and measured group peaks of 5,812,224–6,508,544 bytes. These are separate loads.

On pre-provisioned tools both cycles needed zero downloads, manual service starts, port edits, copied credentials or manual cleanup. The harness supplied a synthetic consent per attempt and one lock confirmation per plan. There were zero interactive decisions. This leaves the real review-screen and independent grant flow untested. On exhaustion stop launches and reconcile outstanding entries before requesting another allowance. On a closed run read the sealed cells or start a new plan. For pressure, check [capacity and pending cleanup](admission.md#refusals) before retrying. Restore the pinned tools and rerun controls on a verifier mismatch.

## Compatibility and open evidence

| Target | Status and boundary |
| --- | --- |
| Small Rust library | **Partial.** The [library probe](../scripts/lab/pilot-library.py) independently checked plain and Git snapshot bytes, dirty edits, unchanged index and rejection of an escaping link without inventory. A fixed copy compiled in Bubblewrap. Removing its README broke the build. The no-op and wrong rounding fix both printed PASS and failed the numeric comparison. Only ceiling division passed. Git and dirty working-tree discovery plus build controls took 0.30 and 0.31 s. Initial plain discovery, repository setup and final cleanup are outside this timer. Cumulative child high water reached 45,652 KiB. No Rust recipe in the pooled verifier or end-to-end cancellation here. |
| API and database | **Partial.** Rewards uses subprocess HTTP messages and fresh SQLite state. [Two-stack evidence](environment-lab.md) comes from an earlier guest lab. The pinned QEMU package set was missing during the pilot. The guest lab passed again on the merged code afterwards, with the packages from the public Arch archive. Multi-root deployment, toolchain conflicts, occupied ports and stale volumes remain open. |
| Large workspace | **Partial.** 100,000 files took 1.69 s plain and 1.79 s Git, child high water 52,944 KiB. Signals and entry, byte and time limits left no partial inventory. Output, quotas, orphan cleanup and oversized edits ran separately. A full simulation, interrupted large capture and pressure during verification remain untested together. |
| Generic executable | **Offline only.** [v1 framing and process tests](adapters.md) check session isolation, bounds and refusal. The v2 worker is scripted. No arbitrary executable route is enabled. |
| Codex | **Offline only.** The [pinned 0.180.0 binary](roadmap/feasibility.md#account-and-tool-boundary) ran in two namespaces against a loopback fake. Each returned 8 input and 4 output tokens, no authorization header and unknown identity. Live execution still needs approved mediation, verified model and effort, and the [subscription checks](roadmap/providers.md#metering-and-limits). |
| T3 selection / execution | **Simulated / untested.** Import tests cover challenge expiry, ambiguity and replay. No authenticated live bridge or T3 worker ran. Do not label these results Astra Medium. |
| Subscription / metered | **Live blocked in M2.** Synthetic rejection, drift, lost replies and reservation tests only. M3.6 connects a [subscription that the user has set up](roadmap/providers.md#metering-and-limits) after a separate approval. Per-use billing needs an enforceable spending limit and comes later. Never switch billing routes. |
| Android | **Untested on device.** Synthetic fencing only. The full Flutter, API, database and emulator failure matrix needs a dedicated runner. |

## Audit scope and rollback

- **C08, C11 and early G05.** Offline policy, adapter and broker tests refuse missing grants, substitution and unsupported controls before calls. Drift stops the simulated route. Discovery grants no execution. Protected CI grants and real provider limits remain untested.
- **C09, G03 and G04.** The [trial](trials.md#reproduce) and [admission](admission.md#reproduce) labs passed seven pooled crash boundaries, concurrent reservations, process-tree teardown, pressure and preservation of a conflicting service. Broker and grade tests reopen interrupted journals. Power loss, host reboot, all durable boundaries under combined contention and privileged runner destruction remain open.
- **C10 and L09.** The script checks profile presence, excluded service configuration and fresh home and scratch markers. The controller compares file inventories, edit paths and the complete result of applying each captured patch to the canonical source. Existing hostile worker and verifier tests cover protected paths, hidden markers and forged replies. The script is trusted instrumentation. Arbitrary workers cannot attest their own isolation. No system-wide inventory of unrelated services was taken.

Independent Astra review of the code and local logs found no blocking issue for this offline scope after the plan identity and offline setup corrections. The review did not certify live integrations.

Keep privileged labs outside ordinary CI. On a failed check stop the lab, retain uncertain ledger entries and use [owner-checked recovery](admission.md#pressure-and-recovery). Never delete a shared service by name. The offline fallback is to omit the opt-in commands and use the [bundled demo](../README.md). No installation, database migration or account change needs reversal. For a source rollback revert the pilot changes together, preserving prior private evidence and the frozen plan.

## Reproduce

Use a trusted checkout on a dedicated non-root [trial host](trials.md#requirements) with the [compiler prerequisites](grading.md#isolated-verifier), local disk under `/var/tmp` and a reviewed Rust sysroot. Keep heavy checks serial. On the measured host each command ran in a user scope capped at 8 GiB with swap disabled, six Cargo jobs and cached dependencies. Transient systemd services have their own limits. Use an absolute target directory and a trusted temporary directory. Provision the Rust components, cached Cargo dependencies and a local `.venv` with `requirements-dev.txt` before disconnecting.

The debug pilot skips the later [recording cost lab](roadmap/activity.md#recording-cost), which needs a release build.

```sh
export CARGO_BUILD_JOBS=6 CARGO_NET_OFFLINE=true PIP_NO_INDEX=1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
limited() { systemd-run --user --scope --quiet -p MemoryMax=8G -p MemorySwapMax=0 "$@"; }
limited ./setup
limited python3 -I scripts/lab/pilot-library.py
limited cargo test --locked -p modernflowbench --lib trial::pilot -- --ignored --nocapture --test-threads=1
limited cargo test --locked -p modernflowbench --lib -- --ignored --test-threads=1 --skip trial::lab::activity_cost_at_the_suite_limits suite::lab verifier::tests trial::grading trial::lab supervisor::tests::isolated_cold_warm_build
limited cargo test --locked -p modernflowbench --lib admission:: -- --include-ignored --test-threads=1 --nocapture
limited .venv/bin/python -I scripts/check-preflight.py --large "$CARGO_TARGET_DIR/release/bench"
```

Run the [separate worker](broker.md#evidence-and-limits) and [fake Codex adapter](adapters.md#codex-evidence-and-tests) commands under the same limit only with their reviewed inputs. Do not pass live credentials.
