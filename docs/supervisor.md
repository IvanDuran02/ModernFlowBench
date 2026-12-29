# M2.4 single-job supervisor

[Controller](../crates/bench-cli/src/supervisor/mod.rs) · [Journal](../crates/bench-cli/src/supervisor/v1.sql) · [Resource gates](roadmap/resources.md) · [Environment gates](roadmap/environments.md)

This first slice accepts two built-in source variants and one pinned dependency. It exercises admission, durable ownership and cleanup on Linux. Ordinary tests simulate a job's demand. A separate opt-in lab compiles the same inputs under kernel limits. Neither path accepts a project recipe, installs software, invokes a model or publishes data. The CLI is unchanged. The [M2.8 admission library](admission.md) builds on it and lets independent scripted runs share one Linux resource pool.

## From approval to release

1. **Open a dedicated runner.** The trusted controller supplies a stable runner ID and a pre-provisioned, private 0700 directory outside checkouts on trusted local storage. The same protected directory checks and exclusive lock as the [broker](broker.md) apply. Use a separate directory for this synthetic pool. One process owns the pool and one slot. Different roots cannot coordinate the same hardware. The supervisor publishes the initialized private SQLite database by atomic rename without replacing an existing file. A failed bootstrap can leave a private staging file. Retry creation if the final database is absent. The controller never adopts or deletes stale staging files. Opening a database checks its schema and integrity and increments its epoch. Unknown revisions and foreign runner IDs are refused.
2. **Review the job.** The controller fixes principal, plan, attempt, suite, profile, source variant, dependency scope, limits and a Linux boot-clock deadline at most five minutes away. Approval to run and approval to populate the cache are distinct. A grant belongs to one coordinator session and is consumed by value. A committed attempt ID cannot be dispatched again. No grant reaches a worker.
3. **Reserve.** The trusted simulator supplies available capacity, emergency headroom, unallocated commitments and whether controls can be enforced. All resource fields must fit together. For each pool the required amount is the job claim plus the emergency and committed amounts. Checked integer arithmetic returns the first shortfall in that pool's units. The controller rechecks at reservation and before allocation. It also probes the journal filesystem for at least 16 MiB and 16 available inodes. Filesystems reporting zero total inodes are unsupported. This probe is an admission floor, not a disk reservation. An immediate transaction binds the cache decision, random ownership nonce and claims. A second active job is forbidden.
4. **Stage and dispatch.** The supervisor writes a small sealed snapshot image to an anonymous inode. It records device, inode, allocated bytes and content digest before linking the file into its private directory, then records the change timestamp. An interrupted creation leaves either an anonymous inode reclaimed by the kernel or a registered object. The controller verifies ownership and commits dispatch intent before synthetic preprocessing. It does not expose a path to the worker. Staging requires Linux `O_TMPFILE`, `RENAME_NOREPLACE`, flock, link support and procfs.
5. **Capture.** The built-in operation substitutes a pinned constant and hashes the result. The controller checks the lease, deadline and boot identity around dispatch and capture. It records simulated peaks, cumulative writes and output separately. A quota breach produces no successful capture. A stopped receipt binds the runner, lease nonce, job inputs, cache hit, pressure class and artifact. Only a matching finished journal entry verifies. This receipt carries no grading or billing authority.
6. **Reconcile.** The synchronous worker retains its original image lock through removal, so an unrelated fork holding a temporary copy cannot prevent completion. After a runtime handoff or a crash, the controller must reacquire that lock. The controller records stop intent, rechecks ownership, unlinks the exact registered image, verifies the link count and syncs the directory before releasing the slot. A missing published image before stop intent, a replacement, a second hard link or a changed digest holds the reservation. Preserve the private directory for operator inspection. Do not prune or delete the conflicting object. After a crash, resume abandons unfinished work and repeats cleanup without replaying a dispatch. A committed completion survives process exit. The broker and supervisor request [SQLite EXTRA synchronization](https://www.sqlite.org/pragma.html#pragma_synchronous) in DELETE mode to sync the rollback journal directory on commit. Power-loss testing remains outstanding.

Cleanup assumes a protected parent with no competing writers or external holders. After stop intent, recovery treats an absent name as an interrupted unlink. An outside writer moving that file could leave bytes behind. The VM backend must confirm reclamation using the backend identity before releasing the claim. The synchronous synthetic worker cannot leave a child process behind.

The [journal](../crates/bench-cli/src/supervisor/journal.rs) retains append-only job, allocation, dispatch, usage, capture, stop and release records. Limits are 4,096 jobs and 64 cache keys per disposable test pool. A full pool refuses new records. The cache holds only the checked header, keyed by trust scope, recipe, platform, toolchain and dependency digest. A hit is checked byte for byte and copied into a fresh snapshot. Source, edits, credentials and build products have no cache insertion path.

## Limits and evidence

| Resource | Synthetic class | Optional Linux lab |
| --- | --- | --- |
| CPU, RAM and swap | 500 millicores, 128 MiB RAM, zero swap | Reads actual cgroup CPU, memory and swap limits before building |
| Process count | 16 including helpers | Starts bounded sleeping children until the PID controller refuses a fork and checks its event counter |
| Scratch | 4 MiB and 128 files | Fills a 4 MiB private tmpfs and requires ENOSPC. The 128-file cap is simulated only. |
| Writes and output | 16 MiB cumulative writes and 64 KiB output | Trusted fixed program returns two 32-byte digests. No general stream limiter. |
| Time | Suspend-aware deadline checks | Per-build transient user service with a ten-second runtime cap and whole-group termination |

At 80% scratch usage the controller reports diagnostic suppression and at 90% a pause. There are no optional diagnostics or parallel admissions in this slice. A later run still needs successful cleanup and a fresh capacity check. Synthetic peaks are inputs to contract tests, never performance measurements.

## Reproduce

Run `cargo test --locked -p modernflowbench --lib supervisor::` for the ordinary suite. It includes abrupt process exit at eleven transitions, two consecutive restarts, expiry before reservation, after dispatch and during teardown, stale grants, quota bursts, swapped receipts, cache poisoning and ownership substitution. The tests use temporary private storage. The mutation suite checks that removing key safeguards breaks the designated tests.

The [optional lab](../crates/bench-cli/src/supervisor/lab.py) requires a trusted Arch Linux host with a user systemd session, delegated cgroup v2 controllers, unprivileged user namespaces, Bubblewrap, system Python and GCC in `/usr`. Run from a trusted checkout.

```sh
cargo test --locked -p modernflowbench --lib supervisor::tests::isolated_cold_warm_build -- --ignored --exact
```

Each of three builds starts a separate transient service and network namespace with an empty work directory, read-only system tools, a read-only header and source over stdin. The lab checks preprocessing against Rust, compares the cold and warm object digests and requires a different object for changed source. It verifies the header rejects writes and the preceding attempt's marker is absent. It uses the supervisor's reservation and staging records, then releases without issuing a successful grading receipt. It runs only on explicit invocation.

## Remaining M2.4 work

The [VM lab](vm-lab.md) now exercises the supervisor with fixed synthetic workloads, independent deadlines and a crash test under KVM. Recovery checks the image lock before stop intent. Keep project execution closed. The [dedicated VM design](roadmap/feasibility.md#storage-and-recovery) still needs production runtime identity and expiry, proof of shutdown for arbitrary service trees, actual host and guest headroom reconciliation, per-volume inode and I/O enforcement, bounded evidence streams and persistent cache retention. Admission across physical and provider pools is still separate. Run the remaining [G03 and G04 fault matrix](roadmap/resources.md#tests-required-for-release) on a protected runner before accepting any project command. No host execution fallback is available.

This continues in [M3](roadmap/README.md#m3-work-packages). M3.2 limits the dependency cache, and M3.6 tests power loss and reboot. The VM stays closed until it is needed for projects that you do not trust.
