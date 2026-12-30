# M2.8 shared admission

The [Rust library](../crates/bench-cli/src/admission/mod.rs) lets trusted controllers reserve capacity together on one Linux computer. Independent [scripted trials](trials.md) can run at the same time. The [single-job supervisor](supervisor.md) keeps its original journal. There is no new command. Provider slots and charges stay in the [broker](broker.md).

## Run independent plans

Use the [trial lab requirements](trials.md#requirements) and a private local filesystem. Set the pool parent to the user manager’s `ControlGroup` followed by `/app.slice`. Verify that services and scopes land there. Use the same filesystem for the run journals and pool. Reserve fixed growth for every run’s setup, retained edits, receipts, database overhead, helpers and recovery. Budget all planned cells and attempts before creating runs. A later free-space reading cannot guarantee permanent space for them.

Call `Runner::create_pooled(pool, dir, plan, stamp, worker, limits)` once per run. Keep a different directory and coordinator for each. Call `turn` and `run` in order as for a single [trial](trials.md#one-trial). A capacity refusal before the lease leaves the cell free. Retry with a fresh turn after resolving the refusal. Reopen with `Runner::open_pooled(pool, dir, plan)`. Switching pools or using an ordinary runner changes the sandbox digest and fails. Ordinary runs and other users do not participate in these reservations.

Each attempt reserves ten millicores per CPU percentage point, the declared memory and task limits, 208 MiB of scratch and eight file slots. Scratch covers a 96 MiB capture, a rollback copy and 16 MiB for staging and metadata. Persistent trial evidence stays in the run journal under the fixed budget. The worker writes only to memory-backed mounts. Its cgroup has the declared memory less the largest arm’s input allowance, as in M2.6. The coordinator checks the actual group, CPU quota, memory, zero swap and task limit before copying inputs. The trusted service shell holds a locked file across startup and closes that handle in the sandbox.

A service starts with no task. The coordinator checks admission before launch and again before sending the task. On either check it takes a new reading if the pool was busy or if a group may have disappeared while reading `populated`, `memory.stat` or `pids.current`. The [handoff time limit](trials.md#one-trial) bounds the wait after launch. The worker clock starts after this wait. The coordinator polls pressure during the conversation and after stopping the group. An interruption after dispatch uses the existing trial outcome rules. The original broker owns approval, dispatch and uncertain charges. On recovery, the full recorded group and an inherited handle to the pinned staging inode must identify a live service before a kill. A name collision alone authorizes nothing. The runner checks every prior lease against the pool’s release records, including a crash after the result commit. It refuses to proceed if cleanup remains uncertain.

## Use one pool

Use one user, one stable machine ID, one host cgroup v2 hierarchy, one parent group and one local scratch filesystem. All controllers must see the same groups, boot clock and private directory. Keep that directory outside checkouts and out of worker reach. Use a protected parent and mode 0700. Require procfs, flock, anonymous temporary files, hard links and atomic rename without replacement. Never clone the machine ID, share this directory across hosts, move it, replace its files or create independent pools for the same resources.

1. Call `admission::create(dir, &policy)` once. Supply a normalized absolute group path below the root. Set positive ceilings and emergency reserves in all five units. Fixed growth can be zero. Each sum must fit a signed 64-bit integer. Include journal growth and recovery space. Creation publishes a staged database atomically. Preserve abandoned staging files for inspection.
2. Each controller calls `Controller::open(dir)`. This checks the journal and reconciles prior owners. Keep the handle alive. Serialize its calls and never pass it to a child.
3. Call `reserve(&claim)` with a new attempt ID, positive CPU, memory and process limits, and a deadline in boot milliseconds including suspend. Use `broker::boot_ms()`. Allow at most 24 hours ahead. Give a scratch directory on the pool filesystem and positive byte and file limits. For no disk use, omit the path and set both to zero. Keep the path and its mount stable.
4. Optionally call `stage(attempt, input)` once for up to 1 MiB of private bytes. Include the allocation and 4096 bytes for an optional excerpt in the claim. Call `prepare(attempt, group)` with a unique absent or empty group strictly inside the parent. Only after success may the controller populate it. Never queue a launch that could still create a process after the owner exits. Its entire tree must stay there. Never nest active job groups, reuse their names, move their processes or repopulate an empty group. The job must wait for its task and exit on controller loss while waiting. Call `start(attempt)` before sending anything. It checks live capacity again. On failure, withhold the task and tear down the waiting job. Enforce the deadline independently.
5. Check the returned pressure levels on reserve, prepare and start. Call `pressure()` for fresh host values. During staging and execution, call `report_scratch(attempt, bytes, files)` with trusted counters for other files after preparation. The pool adds the stage itself. Only the owner may `renew(attempt, later_deadline)` before expiry. The same 24-hour bound applies.
6. After the job ends, close all handles, including handles to files in memory. Call `release(attempt)` even after expiry. An unused reservation can be returned directly. A committed attempt ID can never be reserved again.

## What fits

[Measurements](../crates/bench-cli/src/admission/computer.rs) precede the immediate SQLite transaction. A reading over one second old always needs a retry. A pressure transition or repeated adverse report also invalidates any earlier measurement for admission or handoff. Check freshness and the deadline on both sides of a commit. A delayed commit can leave a record without granting authority. The sole owner then blocks further use of that attempt, except for cleanup. For every resource, use the lowest applicable host and ancestor limit, including the parent. An unlisted controller adds no limit at that level. A listed controller must supply its values. The kernel value `max` removes that bound.

- CPU uses online processors, effective CPU sets and quota divided by period, rounded down to millicores.
- RAM uses `MemAvailable` and the lower of `memory.high` and `memory.max`, less current usage excluding inactive file pages.
- Process capacity uses the lower of the PID and thread limits less the task count in `/proc/loadavg`. Each group contributes its remaining PID allowance.
- All scratch paths on the same device share the bytes and inodes available to an unprivileged user. Zero total inodes and devices with major number zero are unsupported. This excludes tmpfs and many virtual or shared filesystems.

`admission::free(folder)` takes the same reading for a single job without a pool. It includes the limits of the user's service manager and its `app.slice`. It reserves nothing, so only one such job may run at a time.

For each positive demand, add it to all active reservations and compare with the ceiling. Separately add it to emergency space, fixed growth and outstanding amounts and compare with live availability. Report the larger deficit in the first affected resource. Start already has a reservation, so it adds nothing. All five claims commit together.

Outstanding means the claim less observed usage, with a floor of zero. For each populated group, including one waiting to start, read active plus inactive anonymous pages in bytes and the current task count before and after measuring availability. Credit the smaller observation for each. Refuse unreadable usage. Credit at most the claim. Never raise available capacity above total host memory, task limits or any ancestor limit. CPU gets no credit. Only a verified, published staging file gets disk credit for its allocated blocks and one inode. Publication, removal and release invalidate older readings. Other disk use can count twice until release. Samples cannot prevent changes between reads or replace hard quotas.

Linux charges the initial project and home files to the coordinator. Before the worker gets a task, the coordinator measures how many blocks the writes used on each private tmpfs. It also frees the temporary copy of the worker after Bubblewrap has copied it into the group. The pool credits the smaller of the bytes in the measured blocks and the claim minus the verified group limit. A one-byte file can use a whole page.

Another controller can see the drop in free memory while a copy is in progress. The pooled launcher retries with fresh readings for up to one second after the first memory shortage or pause. An emergency stops the launch immediately.

For example, with a 256 MiB claim and an 80 MiB group limit, an arm that uses 150 MiB of blocks gets 150 MiB of credit. An arm using 100 MiB gets 100 MiB. Both workers still have 80 MiB for their work. Deleting inputs cannot increase that limit, so the credit can safely stay until release. Only active attempts get credit. A crash before recording the blocks earns none. Every controller checks actual free memory for emergencies before applying credit.

The worker’s memory limit covers files it creates, including [generated output omitted from the edit](trials.md#what-counts-as-the-edit). Capture counts logical lengths after the worker stops. Those counts never change the initial file credit. The pool gives no credit for the kernel memory used by directory entries in the starting project or generated output.

Allow about 112 MiB of extra room per 100,000 short names across concurrent trials. In [Arch Linux tests](https://github.com/IvanDuran02/ModernFlowBench/issues/48), 100 MiB sometimes fell short. Measure again for longer names or other kernels. A memory refusal before the lease limits how many trials can run at once but leaves the cell free and changes no result or grade.

## Pressure and recovery

The [roadmap](roadmap/resources.md#enforcement-and-measurement) sets thresholds for each attempt. A report of at least 80% of its byte or file allowance suppresses diagnostics. At 90% the pool pauses new disk jobs. The pause ends below 80% and the warning below 70%. Controllers share the last reported level until a new observation or proven release. The library cannot observe unreported writes or enforce a quota. The backend must provide those observations and enforce hard limits.

Separately, shared admission checks the share of each ceiling the computer can no longer supply. This leaves the last slot usable on a healthy computer. Add the same bounded usage credit before measuring lost capacity. Use raw free space for the emergency check and its recovery threshold. Subtract emergency space and growth from availability. Clamp the remainder to zero through the ceiling. The missing fraction of the ceiling determines the level.

| Level | Enter | Leave |
| --- | --- | --- |
| SuppressDiagnostics | At least 80% missing | Below 70% |
| Pause | At least 90% missing | Below 80% |
| Emergency | Availability below emergency space | Below 90% missing |

A measurement while a peer copies files can push missing RAM to 90%. If the file credit later brings it back to 80–89%, the pause stays in effect until it falls below 80%. This can [delay a new claim](https://github.com/IvanDuran02/ModernFlowBench/issues/48) even after the files fit.

A falling level can still leave a lower restriction in force. Pause blocks new claims needing that resource. Emergency blocks reserve, prepare and start. Capacity refusals still commit pressure changes. `order()` reconciles and lists active attempts for possible cancellation. Fenced or expired attempts come first. Within each class the newest reservation comes first. Both built-in runners withhold every new handoff in emergency. In an emergency, a running coordinator reconciles lost jobs and samples again. It checks the order in the same transaction as that second reading and interrupts its job only if it heads the list. Lost jobs remain charged until proven stopped. The policy alone cannot kill other controllers’ processes.

Pool connections check a busy database lock at one-millisecond intervals, with up to five seconds of sleep per lock. If the first reading expires while waiting, the one-second retry window starts at that failure. The expired reading cannot authorize work.

While a job is running, another controller may report pressure, change an allocation or release a job during the measurement. The running job can continue with optional capture suppressed if its own fresh reading agrees with the shared report about emergencies. Even at normal pressure a concurrent release can therefore suppress the resource probe’s optional excerpt. Pooled trials do not use that excerpt. That check cannot change shared pressure, admit work or authorize a handoff. After a change in file credit, staging or releases, the pool needs a new reading before it can cancel a job. The monitor checks ownership and the deadline even when readings overlap.

Each controller locks an anonymous file before publishing its name. Another controller that obtains the lock records permanent loss before inspecting jobs. A missing lock file alone proves nothing. Expiry alone frees nothing. Open, reserve and order repeat recovery. Only three proofs release claims.

- **unstarted** means the owner returned the claim or was fenced before a group was bound.
- **ended** means the library observed a missing group or `populated 0` after preparation, even if the task never started. Unclear status retains the claim.
- **restarted** means the same computer has a different boot ID.

Staged files also require cleanup before release. Creation writes a random 32-byte prefix and the input to an anonymous file. Registration precedes publication. Only the trusted launcher gets a read-only locked handle. After shutdown, cleanup validates the private file, link count, device, inode, change time, allocation and digest. It obtains the exclusive lock and checks the group again. It records removal intent, unlinks the verified name, truncates the pinned file, syncs it and checks zero allocated blocks. A second open handle therefore keeps no payload. Cleanup never sweeps a directory. A reboot ends processes and still requires file reconciliation.

`usage(attempt)` is available after release. `staged` counts allocated bytes. `reclaimed` counts verified blocks freed in bytes. It is absent if recovery only observed a missing name after an interrupted publication or deletion. `retained` counts optional payload bytes. These remain charged against the scratch ceiling after release. `discard_excerpt` explicitly clears a closed attempt’s excerpt once. It preserves the digest and records the discarded length. Freed SQLite pages can be reused. No physical shrink of the database or settlement of provider charges is implied.

## Bounded diagnostics

`Output::drain` hashes raw bytes incrementally with SHA-256. It uses a 64 KiB read buffer and a 4096-byte private prefix, even for an endless line. Use a timed or nonblocking reader and a cancellation callback. Oversize input, a read error or cancellation yields no complete record. Suppression clears the prefix for the rest of the stream. Retain only after the job stops. Never display untrusted bytes as markup or commands.

`Controller::run_fixture` runs a fixed offline resource probe under systemd and Bubblewrap. It accepts one of two synthetic inputs, an attempt ID, a byte count up to 512 MiB and a cancellation flag. The controller validates a separate digest response and exact diagnostic length through EOF. It samples kernel memory and task peaks, OOM kills and throttled periods before acknowledging completion. Diagnostics supply no trial result or grading evidence. Trials keep the independently bounded [executable protocol](trials.md#private-executable-protocol-v2) and discard worker stderr.

## Refusals

| Error | Next step |
| --- | --- |
| Busy | Wait for the writer or inherited file lock to close. Retry with a fresh reading and a valid deadline. |
| Storage | Stop and inspect permissions, journal integrity, free space and filesystem support. Preserve all evidence. |
| Version | Preserve the pool. Finish or recover its jobs with the matching version, then create a new pool in a fresh directory. |
| Exists | Open the existing pool. |
| Computer | Return to the original machine and verify its identity. |
| Invalid | Correct the path, units, signs or integer bounds. |
| Volume | Choose an existing scratch directory on the pool device. |
| Group | Check the parent, population and overlap with active groups. |
| Lost | Stop using this handle. Open a new controller and reconcile. |
| Expired | Check the boot clock and deadline bounds. Clean up expired work before another attempt. |
| Interrupted | Work was cancelled, evidence was incomplete or a commit finished late. Stop the group and release the claim. Use a new attempt. |
| OutputLimit | Stop the producer. Review the byte cap before a new attempt. |
| Duplicate | Inspect the prior reservation or start. Never replay its task. |
| Ownership | Verify the live owner, original staging file and recorded group. Preserve replacements for inspection. |
| Running | Stop the entire group or restore visibility and retry release. |
| Unmeasured(name) | Restore the named kernel value, host view or supported local storage. |
| Short(pool, amount) | Wait for capacity or review the workload and ceiling. The amount is the deficit in pool units. |
| Paused(pool, amount) | Check host headroom and each paused job. The amount is the larger of the host deficit and total units those jobs must shed. Report fresh counters and recheck the claim. |
| Emergency(pool, amount) | Stop admissions. Restore this many units to leave emergency, reconcile and check for pause. |

## Private format admission-pool-7

The [base schema](../crates/bench-cli/src/admission/v1.sql) plus [preparation](../crates/bench-cli/src/admission/v2.sql), [quota observations](../crates/bench-cli/src/admission/v3.sql), [staging](../crates/bench-cli/src/admission/v4.sql), [discard](../crates/bench-cli/src/admission/v5.sql), [pool identity](../crates/bench-cli/src/admission/v6.sql) and [initial files](../crates/bench-cli/src/admission/v7.sql) create `pool.sqlite3` at user version 7. These are installation steps on empty tables. Earlier private revisions cannot be resumed or upgraded in place. The supervisor locks its directory for life and abandons active work on resume. Sharing its journal would require a new lock model and a migration. This journal is separate. Keep it private. Unknown schemas and versions are refused.

| Record | Fields and units |
| --- | --- |
| instance | singleton 1, nonce of 32 random bytes bound into the pooled trial sandbox digest |
| pool | singleton 1, machine SHA-256 hex of the 32 lowercase machine ID digits, parent group path |
| policy | resource 0 CPU millicores, 1 RAM bytes, 2 task count, 3 scratch bytes, 4 inode count. ceiling, emergency and growth use that unit |
| pressure | resource as above, level 0 normal, 1 suppress diagnostics, 2 pause, 3 emergency. revision counts transitions and repeated adverse reports |
| lease | number in reservation order, attempt as 32 bytes, controller as SHA-256 hex of a random nonce, boot as SHA-256 hex of the boot UUID text. cpu, ram, processes, scratch and files use policy units in order |
| scratch_pressure | attempt, resource 3 or 4, level 0 through 2 as above, needed bytes or files to leave pause |
| term | attempt, deadline in boot milliseconds. The largest deadline applies |
| start | attempt, unique job group path bound before allocation |
| ready | attempt authorized once to receive its task |
| initial_files | attempt from start, bytes of memory credited for the private input mounts after the writes and before ready. One immutable row per pooled trial, with no file names or content |
| stage | attempt, device and inode in decimal text, SHA-256 digest of prefix and input as 32 bytes, allocated bytes |
| published | attempt, inode change time in Unix seconds and nanoseconds within that second |
| removing | attempt with deletion intent |
| reclaimed | attempt, observed 1 for verified zero allocation or 0 for inferred absence |
| diagnostic | attempt, streamed byte count, 32-byte SHA-256 digest, suppressed 0 or 1, excerpt of at most 4096 bytes |
| discarded | attempt, retained byte count before explicit disposal |
| stage-&lt;attempt hex&gt; | 32-byte random prefix followed by at most 1 MiB of input |
| release | attempt, proof as defined above |
| lost | controller identity |
| controller-&lt;identity&gt; | 32 random bytes, locked while the controller lives |

Only pressure, scratch_pressure and explicitly discarded excerpts change in place. The private `pooled-trial-1` sandbox digest hashes a JSON array of the format name, ordinary sandbox digest, trusted shell script and pool nonce in hex. No host paths enter that array. Each closed controller adds its own loss record on recovery. The active view excludes released attempts and adds the group, latest deadline and loss flag.

## Reproduce

Run from the checkout on Linux after `./setup`. Ordinary tests use synthetic kernel files, a controlled clock and injected disk readings. Four processes race for one and two slots. Each resource is exhausted separately. SIGKILL tests cover both sides of 15 journal and ownership transitions and 10 staging and reclamation transitions. Recovery opens twice and checks for duplicate releases.

```sh
cargo test --locked -p modernflowbench --lib admission::
.venv/bin/python -I scripts/check-mutations.py
```

The opt-in labs require a disposable Linux user session, cgroup v2 with peak counters and group kill, Bubblewrap, Python 3 and local storage in `/var/tmp`. They deliberately trigger a bounded OOM, hit a task cap and fill a private 4 MiB tmpfs. Run the release test alone in a fresh process for each memory measurement.

```sh
cargo test --locked -p modernflowbench --lib admission:: -- --include-ignored --test-threads=1 --nocapture
cargo test --release --locked -p modernflowbench --lib trial::lab -- --ignored --test-threads=1 --nocapture
cargo test --locked --release -p modernflowbench --lib admission::worker::tests::concurrent_scopes -- --ignored --exact --nocapture
```

## Evidence and limits

Recovery now checks all open handles for the staging lock, including when Dash moves it. The resource probe sets `OOMPolicy=continue` so that it can report a child’s memory failure. On Arch Linux the recovery lab passed and the quota lab passed three consecutive runs. The first [hosted Linux labs run](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/labs.yml) on `main` after these changes merge will provide the remaining Ubuntu evidence for [#22](https://github.com/IvanDuran02/ModernFlowBench/issues/22), [#36](https://github.com/IvanDuran02/ModernFlowBench/issues/36) and [#37](https://github.com/IvanDuran02/ModernFlowBench/issues/37).

On one shared Linux host, three fresh release runs each drained four simultaneous streams of 512 MiB without line breaks. The mutation suite was running at the time. Elapsed time includes launch and cleanup. Controller peak RSS comes from `/proc/self/status` (`VmHWM`). Each worker group’s `memory.peak` includes its helpers. These measurements describe this lab only.

| Run | Total bytes | Seconds | Controller peak KiB | Worker group peak range in bytes |
| --- | ---: | ---: | ---: | ---: |
| 1 | 2,147,483,648 | 1.965 | 9,968 | 7,356,416–9,113,600 |
| 2 | 2,147,483,648 | 2.373 | 10,560 | 7,221,248–7,614,464 |
| 3 | 2,147,483,648 | 2.445 | 10,372 | 7,790,592–8,790,016 |

Each job reclaimed a 4096-byte stage and retained a 4096-byte excerpt plus its journal records. The separate open-handle test confirms zero blocks after cleanup and checks that the retained excerpt alone can prevent admission. In the final paired trial run each journal grew from 65,536 to 73,728 allocated bytes. The lab counts filesystem blocks in 512-byte units.

Two pooled sandboxes on Arch Linux each held 20,000 input files with 96 MiB of content, split evenly between the project and home mounts. Both were active before the workers started deleting files. Each worker counted 182,534,144 allocated bytes in its files, exactly the credit the pool recorded. Each group had a limit of 65,421,312 bytes under a 256 MiB claim. An injected test puts two claims at the exact memory boundary and checks that the second controller sees the first controller’s credit.

Two independent scripted trials overlapped while their service shells held separate locked files. Each resumed at the next cell. A conflicting service survived a refused launch. The trial lab killed a coordinator at eight points, including after both mounts were filled and just before their credit was committed. Each case reopened twice with exactly one receipt. The resource lab killed a controller immediately before and after 15 operations with a second real job running. The live peer stayed intact.

The lab observed CPU throttling, a kernel OOM kill, a 32-task peak, tmpfs exhaustion, 4096 small files and cancellation of a detached child. The small-file test measures fan-out. Only injected tests exhaust the host inode pool. Worker temporary files use memory quotas. This is a finite synthetic lab with trusted coordinators and a pre-budgeted evidence set. It offers no per-mount inode quota or isolation from independent users consuming host space.

Real suspend and reboot, power loss, disposable CI destruction, absent devices, busy mounts, multiple disk backends, live provider recovery and production execution still need separate [release evidence](roadmap/resources.md#tests-required-for-release). These tests do not establish a general G03 or G04 pass.
