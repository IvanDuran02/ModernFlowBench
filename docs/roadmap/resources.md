# Hardware, storage and recovery

[Roadmap](README.md) · Design, built in part in M2 and continued in [M3](README.md#m3-work-packages) · [Frozen contracts](../../plan/m0/02-laws.md)

**A large simulation must fit even when it fails.** Estimate before launch, enforce limits outside the job and reconcile what remains. Apply this to dependency builds, setup, calibration, agents, services, independent verification, regrades and cleanup. A one-worker setting alone cannot contain a single large job.

## Runner state

M2.1 introduces a private state root outside all checkouts. Default to `$XDG_STATE_HOME/modernflowbench` or `~/.local/state/modernflowbench`. Discover stores immutable inventories there. Keep M1.1 per-run journals intact. M2.2 implements provider reservations, leases and unresolved charges in a separate [local SQLite ledger](../broker.md). Physical resource ownership and release remain supervisor work. Require a protected parent, owner-only access and a stable runner identity. Use one trusted coordinator and ledger for each shared resource pool. For an ephemeral runner, host that coordinator on durable infrastructure outside the guest and access it through a scoped channel. Keep SQLite on the coordinator's local disk. Separate users, alternate state roots and machines cannot independently reserve the same shared capacity.

Use a single writer and short immediate transactions to check and reserve together. Never hold the transaction across an external call. Persist intent, then append the outcome. Use unique operation keys for reconciliation with run journals. Refuse unknown versions. Migrate under exclusive access on a verified copy, retain the original on failure and record the source digest. Test concurrent opens, abrupt termination and migration rollback. A read-only doctor neither creates nor migrates the ledger.

### Ledger transaction protocol

The [v1 schema](../../crates/bench-cli/src/broker/v1.sql) and [in-memory checks](../../scripts/check-ledger.py) remain the design baseline. The [v2 migration](../../crates/bench-cli/src/broker/v2.sql) adds immutable leases and claims, account windows, plan binding and quota accounting. New [v3 ledgers](../broker.md#private-ledger-version-3) also record plan approvals, confirmed refusals and allowance stops for declared subscriptions. The [writer](../../crates/bench-cli/src/broker/ledger.rs) covers the synthetic provider path. A valid row alone never authorizes a request. No credentials, prompts, checkout paths or raw receipts belong here.

1. **Open.** Validate protected storage, expected runner identity, schema version, integrity and both foreign keys and recursive triggers on every connection. Refuse to open if either pragma is off. Require durable commits and a single fenced writer. Increment the coordinator epoch on takeover. Reject stale writers and leases, including after reboot. Compare boot ID and a suspend-aware boot clock against the deadline. Recheck provider expiry independently. Revocation stops new work and preserves every outstanding obligation. Each attempt has one immutable lease identity. On expiry or takeover, reconcile that attempt without reissuing its lease. Any authorized replacement uses a new attempt ID.
2. **Reserve.** Identify each pool by physical resource and unit, including CPU millicores, RAM bytes, volume bytes and inodes, provider slots and account or plan budget windows. In one immediate transaction check the entire vector against live headroom and ceilings, then insert the attempt lease and its claims together. Use the [admission rule](#preview-and-admission) below. Roll back on missing data, overflow, contention beyond the deadline or a single exhausted pool.
3. **Allocate.** Commit a creation operation and random ownership nonce before creating anything. Tag the object and record the backend instance ID on success. On interruption, locate it by verified ownership and generation before cleanup. Quarantine ambiguous records. Release each claim only after proving its resources reclaimed or transferred to another reservation.
4. **Dispatch.** Revalidate the plan, grant, principal, route and lease. Within a transaction reserve the maximum request cost against every applicable budget claim. Count settled usage plus outstanding request caps within the lease. Commit the dispatch intent and its `dispatch_claim` links before sending. Require the account claim even for included usage, using a provider slot or allowance claim when the dollar cap is zero. The writer checks pool units, completeness, remaining capacity and non-revocation. Never send twice for one operation. Missing or delayed evidence stays in `unresolved`, even after cancellation. Do not retry a possible charge on restart.
5. **Settle.** Use a globally scoped receipt key bound to provider, account and request. Append a receipt with a digest of the canonical evidence including basis and amount. An identical duplicate is a no-op. Only a single unambiguous receipt within the cap enters `settlement`. Conflicting evidence, receipt reuse across operations and bills above the cap remain in `quarantine` and `unresolved`. Freeze every affected budget pool on quarantine, including late conflicts after prior release. Preserve the actual charge and require manual reconciliation before any readmission. This design has no automatic quarantine override. Keep subscription dollars null. Require positive evidence for an unsent request. Carry settled spend into window totals when releasing unused budget, without counting it twice. Hold unresolved funds independently of VM cleanup.
6. **Recover.** Replay committed operations into the run journal by stable operation key. Reconcile claims, owned objects, provider receipts and the run journal before readmission. Preserve partial evidence on failure. Migrate only a consistent offline copy, checking all outstanding obligations and the previous digest before atomic replacement. Exercise the [fault matrix](#tests-required-for-release) before relying on this protocol.

## Storage feasibility

M2.0 should first test a disposable Linux VM with Docker inside and preallocated, fixed-capacity storage. Reserve physical backing on the host, cap host-side logs and snapshots, and isolate the recovery ledger from job storage. Partition writable job capacity from shared runtime and emergency space. Require enforceable per-job limits or dedicate the bounded guest to a single job. Compare with a pre-provisioned runner using quota-backed filesystems. Do not assume a container root-layer limit covers volumes, logs or build caches.

Test both ext4 and XFS hosts. Independently overflow a root layer, volume, build cache, runtime log, temporary directory and inode pool. Verify host reserves survive abrupt termination and repeated runs. Reject any backend with unbounded writable paths. Select a default only after measuring cold setup, peak overhead, enforcement and complete teardown. Record device acceleration separately.

One-time setup must list runtime and image sources, digests, host space, virtualization or filesystem permissions, required administrator steps and undo. Prefer an existing verified backend. Offer isolated provisioning by approval. Leave privileged host changes to explicit administrator provisioning. Undo releases only recorded, inactive guest images and resources owned by this installation. Doctor reports the precise missing capability and a supported alternative.

## Preview and admission

Read effective limits from the host, parent resource group, trusted runner policy and backing stores. Include the actual Docker storage location, state directory, temporary files and any external device runner. Group paths on the same filesystem into one pool. Treat separate volumes and machines independently. Report available capacity, reserved headroom, prior observations, uncertainty and hard limits separately.

- Estimate each phase from declared bounds and previous peaks for the same recipe, platform and workload size. During a first run offer an authorized, capped calibration on synthetic or approved inputs. A past peak is an estimate. Require an enforceable ceiling before execution.
- Reserve CPU, RAM, swap policy, process count, scratch bytes, file count, sustained I/O where required, device slots, ports, provider slots, time and [spend](providers.md#metering-and-limits). Include helper processes, compiler fan-out, service logs, database growth, emulator snapshots, local inference and every child. Reserve shared assets once per actual copy.
- Budget for simultaneous phases. Sum peaks for phases allowed to overlap. Use the maximum only for phases forced to run sequentially after verified release. Reserve persistent evidence for **all** cells, allowed attempts, controls and exports. Account for temporary copies during compression, verification and atomic writes.
- Use integer units and checked arithmetic. For each pool, subtract emergency headroom, planned fixed growth and outstanding commitments from available capacity. Reconcile observed usage against reservations so already allocated bytes are counted once. For identical jobs take the minimum of the worker ceiling and each positive-demand pool's whole slots. For mixed jobs admit only if the full vector fits.
- Atomically reserve across concurrent controllers on the same runner. Lock shared device and provider capacity too. Recheck live headroom before allocation. If an external pool lacks a reliable shared owner, serialize under an exclusive lease or refuse it. Never assume other processes will leave available space untouched.

### Worked capacity example

Illustrative values for a protected test runner, **not** measured requirements. One attempt occupies a slot until its verifier and scratch cleanup finish. Release agent scratch before starting the verifier. For large trees use a shared immutable base and bounded writable changes per job. The example assumes a single storage pool and no other jobs. For a VM these numbers apply inside a provisioned guest. Check host backing and guest overhead separately.

| Pool | Available now | Reserved outside slots | Per slot | Slots |
| --- | ---: | ---: | ---: | ---: |
| CPU | 12 cores | 2 cores | 4 cores | 2 |
| RAM | 32 GiB | 8 GiB | 10 GiB | 2 |
| Disk | 90 GiB | 15 GiB emergency + 12 GiB new layers + 3 GiB evidence | 24 GiB | 2 |
| Emulators | 1 | 0 | 1 | 1 |

Assume 12 cells, zero retries, at most 192 MiB retained per cell and 768 MiB for controls, indexes and reports. That is 3 GiB total. Each 24 GiB scratch limit includes 6 GiB workspace/build, 4 GiB database and device state, 10 GiB simulation files and 4 GiB temporary capture space. Assume one task, two arms and six repetitions. The scratch allocation can be reused. Cumulative writes still matter for throughput and storage wear. Only one runs here because the emulator limits concurrency. With two emulators and sufficient provider capacity the same plan could fit two slots before lock.

| Phase | Illustrative cumulative writes |
| --- | ---: |
| Setup | 12 GiB of new layers |
| Calibration | 4 controls × 2 runs × 10 GiB = 80 GiB |
| Agents | 12 cells × 1 simulation × 10 GiB = 120 GiB |
| Independent verification | 12 cells × 1 simulation × 10 GiB = 120 GiB |

That is 332 GiB of modeled writes before build churn, exports, other probes and retries. These are example writes, separate from retained capacity. A storage quota alone cannot bound repeated overwrites. Track cumulative I/O independently.

The first slot requires at least 54 GiB free including reserves. With 50 GiB available, show a 4 GiB shortfall. Reducing workers cannot fix it. Offer a different scratch volume, removal of eligible owned caches or a smaller reviewed workload. Recompute coverage and budgets before approval. Never silently shorten a simulation, drop tests, change target or weaken a cap.

## Enforcement and measurement

| Resource | Enforcement and evidence |
| --- | --- |
| CPU and memory | Put the entire process tree under supervisor-controlled Linux cgroups with CPU quota, memory, swap and PID limits. Include runtime helpers in their own bounded groups. Record CPU time, throttling, peak memory, swap, pressure and OOM events. Report controller RSS, concurrent worker RSS and group memory separately. |
| Disk and I/O | Use quota-backed storage or dedicated bounded filesystems for writable layers, volumes, caches, emulator images, temporary files and logs. Bound bytes and inodes. Limit runtime log duplication. Constrain I/O where required. Measure physical allocation, logical bytes written, peaks, free space, inode use and residuals per pool. |
| Time and devices | Enforce phase deadlines and the frozen cell clock. Track queue, prepare, worker, grading and cleanup separately. The [activity record](activity.md) divides the worker phase further. Lease accelerators and device slots exclusively where sharing would affect results. Include GPU memory and local inference services when applicable. |
| Evidence | Stream through bounded buffers. Separate structured check evidence from diagnostics. Bound record length, event count, uncompressed bytes, compression workspace and total retained bytes. Prevent worker writes to the journal and reserve space for recovery. |

Probe actual enforcement on the target backend with a disposable job. An advisory free-space poll cannot replace a quota. If a required control is unavailable, block before work with `2 unsupported` and show the missing capability or suitable runner. Do not run natively as a fallback. Keep journal and emergency capacity outside worker reach.

**Proposed initial pressure policy.** At 80% of an attempt's storage allowance, warn and suppress optional diagnostics. At 90%, pause new admissions on that pool. Allow active jobs to finish within hard quotas while host reserves remain intact. Enforce the hard limit even for a sudden burst. When host emergency headroom is breached, stop admissions immediately and cancel affected work if safety cannot be maintained. Resume only after reconciliation and restored headroom. Freeze thresholds and cancellation order in policy. Keep optional capture changes visible. Never discard required checks to save a run.

Preserve the [M0 duration and outcome rules](../../plan/m0/01-data.md#outcomes-and-units). Queue time and independent grading stay outside agent duration. A proven task deadline or spend exhaustion counts as failure. Host pressure, lost devices or missing required evidence leave affected dispatched cells invalid unless already conclusively adjudicated. Unlaunched cells remain unrun. Separate setup cost and cleanup overhead from task metrics. Flag changed hardware, contention, cache state and resource classes before comparing speed.

Freeze per-task resource ceilings and any failure policy equally across arms. Use `fail/veto` for a task-caused storage or memory breach only with a predeclared veto, authoritative attribution to the candidate or agent, healthy host headroom and a passing unchanged resource control under identical limits. The control checks resource use independently of the task's expected no-op failure. Otherwise use `invalid/infra` for an unresolved breach. Test the same failure under host contention and under a proven local quota breach. Apply the [provider throttling rule](providers.md#metering-and-limits) before attributing deadline losses.

## Artifact policy

| Class | Default handling |
| --- | --- |
| Working data | Delete disposable checkouts, mutable layers, databases, simulation output, recordings and emulator state as soon as required evidence is secured. Stream summaries during execution. Never keep every frame by default. |
| Diagnostics | Proposed ceiling of 1 MiB of redacted excerpts per failed attempt within the evidence budget. Prefer structured counts, seed, failure step and bounded before/after samples. Raw traces and video require explicit consent and space, expire within 7 days. |
| Replay evidence | Reserve and retain the approved patch, pinned inputs, required observations, manifests, receipts, usage and private results for 30 days after closure by default. Support explicit earlier purge and user pinning. Never truncate a patch or verdict to fit. |
| Reusable cache | Quota and expiry per trust scope. Evict unpinned inactive entries least recently used first. Protect active leases and references required for offline replay. Show reclaimable bytes separately from shared layers. |
| User exports | Persist until the user removes them. Exclude these and the original checkout from automatic cleanup. |

Set retention and byte budgets together before lock. If required evidence exceeds its allowance, stop safely, preserve the reason and withhold unsupported verdicts. Keep raw diagnostics outside the required replay graph. Track expiry across deduplicated blobs, backups and derived copies. Remove unreachable owned bytes after a grace period. Do not resurrect purged evidence from caches. Missing replay inputs return `3 incomplete` on verify. Keep the original historical outcome where retained.

## Cleanup and recovery

Use the same lifecycle for setup jobs and verifier resources as for agent attempts. Give every resource an owner, unique operation and generation, immutable runtime or filesystem identity, expected location, lease and release state. A name prefix, PID or expired lease alone cannot authorize deletion.

Use a temporary per-run supervisor independent of the CLI. It exits after cleanup or durable transfer of unresolved ownership. Use a monotonic clock that includes suspend time and bind leases to boot identity. On wake, fence expired work before permitting new actions. On reboot invalidate prior leases and reconcile before admission. If the supervisor dies, runtime-enforced limits must still contain the job. Require independent expiry and shutdown enforcement or reject the backend.

For ephemeral CI, durably record dispatch intent off the disposable machine in protected runner state before sending requests. Persist receipts, unsettled charges and cleanup state there as they occur. Require an external finalizer for abandoned jobs. Block charged CI without this recovery path. Keep records private and exclude checkout-controlled artifacts.

1. **Reserve and record intent.** Persist the job identity, exact resource claims, ownership nonce and deadlines before creation. Register each created handle immediately. Use deterministic labels to rediscover a creation interrupted before registration. Persist dispatch intent before any possible billable request.
2. **Fence and stop.** On completion, error, timeout, cancellation, lost lease or crash recovery, block new actions, revoke tool access, cancel inference and stop the entire group. Allow bounded graceful exit, then force-stop remaining descendants and services. A runner-side watchdog enforces lease expiry even if the CLI dies. Verify no live writers, open bridges or stale device sessions.
3. **Capture and release.** Seal the bounded delta and required evidence. Remove forwarding, processes, containers, networks, scratch volumes and ephemeral files in dependency order. Check ownership again before each action. Confirm release and record the stopped-worker receipt bound to the current lease, attempt, suite, snapshot, profile and artifact. Only then allow grading. Clean the independent verifier with the same discipline.
4. **Reconcile.** Compare owned resources and actual free space before and after. Record allocated, reclaimed, retained, externally shared and unexplained bytes separately. Detect deleted files still held open. Release each reservation only on corresponding proof. A stopped worker does not settle a provider charge.
5. **Recover idempotently.** On the next trusted stateful operation or protected runner finalizer, reconcile abandoned leases and interrupted deletion before new admissions. Leave read-only doctor as a preview. Never delete by wildcard, follow replacement links, touch user volumes or run a global prune. Quarantine ambiguous ownership or unconfirmed shutdown, block affected capacity and report precise recovery actions. A failed cleanup cannot be reported as clean.

Resume reconciles input digests, grants, pending charges, resource claims and existing outcomes. A possible dispatch without a receipt returns `3 uncertain_dispatch` unattended. A replacement needs reconciliation or explicit renewed authority within the remaining limits. Never replay completed cells. Preserve partial reports where storage is healthy. Apply [CLI precedence](../../plan/m0/04-cli.md#machine-interface), including exit 4 for internal storage failure. Surface unresolved cleanup as incomplete even if the grade is already final. Keep minimal unresolved ownership records until safe reconciliation.

## Tests required for release

- **G03.** Kill the CLI, supervisor and runtime separately. Suspend past expiry, reboot and destroy a disposable CI runner. Kill the controller immediately before and after each durable transition, including resource creation, dispatch, capture, release and receipt commit. Resume twice. Race two controllers for one slot and the last budget reservation. Require at most one dispatch, immutable evidence, exact charge attribution or explicit uncertainty, and no double release.
- **G04.** On capped disposable storage, generate multi-GiB simulation data, a single huge line, many small files, runaway children, OOM, disk pressure, a busy mount and a lost device. Interrupt the verifier too. Assert bounded usage, no false pass, zero live owned workers after successful cleanup and no change to unrelated sentinel resources. Measure residual bytes after repeated runs against the expected retained set.
- **Ownership.** Replace a path with a link, reuse a name, leave another run active and swap cleanup receipts. Require refusal without foreign deletion. Simulate runtime loss, restore it and prove repeated recovery converges. Check expired, pinned and shared blobs plus user exports.
- **Performance.** On a pinned Linux runner drain 1 GiB of synthetic logs across four workers. Measure controller peak RSS separately with an initial target below 100 MiB and warm help below 200 ms. Publish observed methodology and variance before fixing release thresholds. These are engineering targets, not current measurements.
