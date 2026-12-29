# M2.8 shared admission, part one

The [Rust library](../crates/bench-cli/src/admission/mod.rs) lets trusted controllers reserve capacity together on one Linux computer. Neither the [single-job supervisor](supervisor.md) nor trials use it yet. There is no command. Provider slots and charges stay in the [broker](broker.md).

## Use one pool

Use one user, one stable machine ID, one host cgroup v2 hierarchy, one parent group and one local scratch filesystem. All controllers must see the same groups, boot clock and private directory. Keep that directory outside checkouts and out of worker reach. Use a protected parent and mode 0700. Require procfs, flock, anonymous temporary files, hard links and atomic rename without replacement. Never clone the machine ID, share this directory across hosts, move it, replace its files or create independent pools for the same resources.

1. Call `admission::create(dir, &policy)` once. Supply a normalized absolute group path below the root. Set positive ceilings and emergency reserves in all five units. Fixed growth can be zero. Each sum must fit a signed 64-bit integer. Include journal growth and recovery space. Creation publishes a staged database atomically. Preserve abandoned staging files for inspection.
2. Each controller calls `Controller::open(dir)`. This checks the journal and reconciles prior owners. Keep the handle alive. Serialize its calls and never pass it to a child.
3. Call `reserve(&claim)` with a new attempt ID, positive CPU, memory and process limits, and a deadline in boot milliseconds including suspend. Use `broker::boot_ms()`. Allow at most 24 hours ahead. Give a scratch directory on the pool filesystem and positive byte and file limits. For no disk use, omit the path and set both to zero. Keep the path and its mount stable.
4. Call `prepare(attempt, group)` with a unique absent or empty group strictly inside the parent. Only after success may the controller populate it. Never queue a launch that could still create a process after the owner exits. Its entire tree must stay there. Never nest active job groups, reuse their names, move their processes or repopulate an empty group. The job must wait for its task and exit on controller loss while waiting. Call `start(attempt)` before sending anything. It checks live capacity again. On failure, withhold the task and tear down the waiting job. Enforce the deadline independently.
5. Check the returned pressure levels on reserve, prepare and start. Call `pressure()` for fresh host values. During staging and execution, call `report_scratch(attempt, bytes, files)` with trusted quota counters for each disk job. Only the owner may `renew(attempt, later_deadline)` before expiry. The same 24-hour bound applies.
6. After the job ends, close all handles, including handles to files in memory. Call `release(attempt)` even after expiry. An unused reservation can be returned directly. A committed attempt ID can never be reserved again.

## What fits

[Measurements](../crates/bench-cli/src/admission/computer.rs) precede the immediate SQLite transaction. A reading over one second old or superseded by a pressure transition or a repeated adverse reading needs a retry. Check freshness and the deadline on both sides of a commit. A delayed commit can leave a record without granting authority. The sole owner then blocks further use of that attempt, except for cleanup. For every resource, use the lowest applicable host and ancestor limit, including the parent. An unlisted controller adds no limit at that level. A listed controller must supply its values. The kernel value `max` removes that bound.

- CPU uses online processors, effective CPU sets and quota divided by period, rounded down to millicores.
- RAM uses `MemAvailable` and the lower of `memory.high` and `memory.max`, less current usage excluding inactive file pages.
- Process capacity uses the lower of the PID and thread limits less the task count in `/proc/loadavg`. Each group contributes its remaining PID allowance.
- All scratch paths on the same device share the bytes and inodes available to an unprivileged user. Zero total inodes and devices with major number zero are unsupported. This excludes tmpfs and many virtual or shared filesystems.

For each positive demand, add it to all active reservations and compare with the ceiling. Separately add it to emergency space, fixed growth and outstanding amounts and compare with live availability. Report the larger deficit in the first affected resource. Start already has a reservation, so it adds nothing. All five claims commit together.

Outstanding means the claim less observed usage, with a floor of zero. For each populated group, including one waiting to start, read active plus inactive anonymous pages in bytes and the current task count before and after measuring availability. Credit the smaller observation for each. Refuse unreadable usage. Credit at most the claim. Never raise available capacity above total host memory, task limits or any ancestor limit. CPU and disk get no credit. Written files can therefore count twice until release. Samples cannot prevent changes between reads or replace hard quotas.

## Pressure and recovery

The [roadmap](roadmap/resources.md#enforcement-and-measurement) sets thresholds for each attempt. A report of at least 80% of its byte or file allowance suppresses diagnostics. At 90% the pool pauses new disk jobs. The pause ends below 80% and the warning below 70%. Controllers share the last reported level until a new observation or proven release. The library cannot observe unreported writes or enforce a quota. The backend must provide those observations and enforce hard limits.

Separately, shared admission checks the share of each ceiling the computer can no longer supply. This leaves the last slot usable on a healthy computer. Add the same bounded usage credit before measuring lost capacity. Use raw free space for the emergency check and its recovery threshold. Subtract emergency space and growth from availability. Clamp the remainder to zero through the ceiling. The missing fraction of the ceiling determines the level.

| Level | Enter | Leave |
| --- | --- | --- |
| SuppressDiagnostics | At least 80% missing | Below 70% |
| Pause | At least 90% missing | Below 80% |
| Emergency | Availability below emergency space | Below 90% missing |

A falling level can still leave a lower restriction in force. Pause blocks new claims needing that resource. Emergency blocks reserve, prepare and start. Capacity refusals still commit pressure changes. `order()` reconciles and lists active attempts for possible cancellation. Fenced or expired attempts come first. Within each class the newest reservation comes first. This part kills nothing.

Each controller locks an anonymous file before publishing its name. Another controller that obtains the lock records permanent loss before inspecting jobs. A missing lock file alone proves nothing. Expiry alone frees nothing. Open, reserve and order repeat recovery. Only three proofs release claims.

- **unstarted** means the owner returned the claim or was fenced before a group was bound.
- **ended** means the library observed a missing group or `populated 0` after preparation, even if the task never started. Unclear status retains the claim.
- **restarted** means the same computer has a different boot ID.

These proofs cover the job under the caller contract. They do not show that persistent files were deleted or provider charges settled.

## Refusals

| Error | Next step |
| --- | --- |
| Busy | Retry with a fresh reading and a valid deadline. |
| Storage | Stop and inspect permissions, journal integrity, free space and filesystem support. Preserve all evidence. |
| Version | Use a matching reader. Preserve the original for offline migration. |
| Exists | Open the existing pool. |
| Computer | Return to the original machine and verify its identity. |
| Invalid | Correct the path, units, signs or integer bounds. |
| Volume | Choose an existing scratch directory on the pool device. |
| Group | Check the parent, population and overlap with active groups. |
| Lost | Stop using this handle. Open a new controller and reconcile. |
| Expired | Check the boot clock and deadline bounds. Clean up expired work before another attempt. |
| Interrupted | The commit finished late. Withhold work, stop the group and release the claim. Use a new attempt. |
| Duplicate | Inspect the prior reservation or start. Never replay its task. |
| Ownership | Use the original live controller and an active attempt. |
| Running | Stop the entire group or restore visibility and retry release. |
| Unmeasured(name) | Restore the named kernel value, host view or supported local storage. |
| Short(pool, amount) | Wait for capacity or review the workload and ceiling. The amount is the deficit in pool units. |
| Paused(pool, amount) | Check host headroom and each paused job. The amount is the larger of the host deficit and total units those jobs must shed. Report fresh counters and recheck the claim. |
| Emergency(pool, amount) | Stop admissions. Restore this many units to leave emergency, reconcile and check for pause. |

## Private format admission-pool-3

The [base schema](../crates/bench-cli/src/admission/v1.sql), [preparation step](../crates/bench-cli/src/admission/v2.sql) and [quota observations](../crates/bench-cli/src/admission/v3.sql) create `pool.sqlite3` with user version 3. The unpublished first revision lacks a safe preparation step. The second lacks quota observations. Neither can be resumed or upgraded in place. The supervisor locks its directory for life and abandons active work on resume. Sharing its journal would require a new lock model and a migration. This journal is separate. Keep it private. Unknown schemas and versions are refused.

| Record | Fields and units |
| --- | --- |
| pool | singleton 1, machine SHA-256 hex of the 32 lowercase machine ID digits, parent group path |
| policy | resource 0 CPU millicores, 1 RAM bytes, 2 task count, 3 scratch bytes, 4 inode count. ceiling, emergency and growth use that unit |
| pressure | resource as above, level 0 normal, 1 suppress diagnostics, 2 pause, 3 emergency. revision counts transitions and repeated adverse readings |
| lease | number in reservation order, attempt as 32 bytes, controller as SHA-256 hex of a random nonce, boot as SHA-256 hex of the boot UUID text. cpu, ram, processes, scratch and files use policy units in order |
| scratch_pressure | attempt, resource 3 or 4, level 0 through 2 as above, needed bytes or files to leave pause |
| term | attempt, deadline in boot milliseconds. The largest deadline applies |
| start | attempt, unique job group path bound before allocation |
| ready | attempt authorized once to receive its task |
| release | attempt, proof as defined above |
| lost | controller identity |
| controller-&lt;identity&gt; | 32 random bytes, locked while the controller lives |

Only pressure and scratch_pressure change in place. Each closed controller adds its own loss record on recovery. The active view excludes released attempts and adds the group, latest deadline and loss flag.

## Reproduce

Run these from the checkout on Linux.

```sh
cargo test --locked -p modernflowbench --lib admission::
cargo test --locked -p modernflowbench --lib admission::tests::real_measurements -- --ignored --exact
.venv/bin/python -I scripts/check-mutations.py
```

Ordinary tests use synthetic kernel files, a controlled clock and injected disk readings. Four processes race for one and two slots. SIGKILL tests interrupt publication, lease changes, pressure and recovery, then open twice. The opt-in test reads actual values under the current group and uses a private directory in /var/tmp.

Concurrent trials, independent job termination, bounded output, retained byte accounting, proof of deletion, power loss and the real-worker [G03 and G04 tests](roadmap/resources.md#tests-required-for-release) remain open.
