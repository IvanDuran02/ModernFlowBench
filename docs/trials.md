# M2.6 mediated trials

[Roadmap](roadmap/README.md) · [Coordinator](../crates/bench-cli/src/trial/mod.rs) · [Sandbox](../crates/bench-cli/src/trial/sandbox.rs) · [Records](../crates/bench-core/src/suite/run.rs) · [Protocol schema](../crates/bench-cli/src/trial/fixtures/executable-v2.schema.json) · [Journal](../crates/bench-cli/src/trial/v1.sql)

A [locked plan](suite.md) says which task runs in which arm, and in which order. This library carries it out, one worker at a time. Each worker gets the prompt and the files of its arm in a sandbox of its own. The coordinator answers its requests, stops everything in the sandbox and then keeps what the worker changed.

This is a library for trusted Rust callers. [`bench run`](commands.md#run-the-comparison) uses it for [subscription plans](suite.md#subscription-plans) with an installed agent. No command starts any other worker. In the tests, projects are synthetic, workers are scripts or pinned installed programs, and a script answers in place of a provider. They use no account.

Use [shared admission](admission.md) to run independent plans concurrently. Call `Runner::create_pooled` and `Runner::open_pooled` with the same pool. The sandbox digest binds the pool and launcher. Ordinary runs keep their original digest. Reopening in a different mode fails with `Version`. A pooled run can also return `Admission` with a [pool refusal](admission.md#refusals). `Cleanup` preserves both a trial error and an error returning its reservation. Restore the pool and reopen the run before continuing.

## One trial

1. **Ask for a turn.** `Runner::turn` names the next place in the schedule and a random attempt. It allows nothing yet.
2. **Approve inference.** `Turn::scope` describes what has to be approved in the broker. The run fixes one inference budget for every arm. With inference disabled, workers run without approval and the first request ends the trial. Plans 1 and 2 need a fresh approval for each turn with inference. A [subscription plan](#running-a-declared-subscription) uses three approvals for the whole plan and a fresh lease for each turn.
3. **Start.** `Runner::run` or `Runner::run_subscription` records the attempt, prepares the sandbox and copies the files of the arm into it. The worker does not run yet.
4. **Launch.** Check that the whole trial still fits. Record the launch, then give the worker its task. After a crash this record is enough to count the place as used.
5. **Talk.** The worker can ask for inference, one request after the other, until it gives an answer. Anything else ends the trial.
6. **Stop.** The kernel kills every process of the sandbox at once, including those that left the session of the worker. This comes first, because the worker can change its files until then.
7. **Capture.** Only a stopped sandbox gives access to its files. The coordinator counts generated output and compares the remaining files with the arm's starting files. It records the whole edit or none of it. At the end the lease is revoked.

Before recording the launch, the coordinator checks that the service, pool reservation, lease and login still allow the full plan time plus 40 seconds for shutdown and collection. If time is short, the end is `not_started` and the place stays free. Opening the sandbox can use up the first 20 seconds of the 60-second allowance. In that case the record says how long opening took.

After the launch record the place is used even if the coordinator crashes before sending the task. A pooled worker waits up to ten seconds for a current pressure reading. The coordinator measures again if the pool was busy or a group disappeared during the reading. Cancellation, loss of consent or an emergency stops the wait. The same time check applies throughout. If time runs out now, the end is `interrupted`. When the coordinator stops the waiting sandbox before the worker starts, it records zero work time and zero paused time. A provider pause before launch leaves the place free. After launch, a worker can finish its work. The coordinator observes the pause if the worker needs another call.

The code and database both enforce the locked order. Plans 1 and 2 use each place once. A subscription plan may allow one repeat after a provider limit.

### Running a declared subscription

The coordinator uses the [declared subscription route](broker.md#declared-subscriptions). Give each arm `Quota::calls(calls_per_attempt)` and the same pinned worker. Review the terms returned by `Runner::subscription(principal)`. The route binds the provider, account, destination and harness build to the plan. Its model controls digest binds the expected identity and effort, the settings digest and the initial repository state. The broker checks the matching session and all three approvals before it issues a lease. The worker never receives them.

Call `Runner::run_subscription` with the turn, broker, principal, [provider](broker.md#sending-a-request), cancellation flag and a function to announce waits. The callback receives the retry time in milliseconds on the Linux boot clock. A pause before launch consumes no place or attempt time. Once the worker has started, the attempt [gets this time back](#time-spent-waiting-for-the-provider), and the coordinator records an `allowance_wait` in [private activity](roadmap/activity.md). It checks cancellation, consent and the window during the wait. Only a proven refusal, a proven unsent request or a [reply that broke off](#a-reply-that-breaks-off) allows another send, under a new operation ID. The plan's calls count accepted replies.

If a request could not leave because there is no connection to the provider, the coordinator tries again every second, each time as a new operation. Before each new try it checks whether 60 seconds have passed since the first failed one began. Then the attempt ends as `interrupted`. How long a single try may take is up to the [provider](broker.md#sending-a-request). All of this [counts as waiting for the provider](#time-spent-waiting-for-the-provider), from the start of the first failed try until the start of the try that gets through. The callback for waits is not called.

#### Time spent waiting for the provider

Without this rule the arm that asks more often would lose more attempts to the provider. So an attempt gets back the time in which it could not go on because of its provider, up to 10 minutes. The number is `provider_wait_seconds` in the [plan](suite.md#subscription-plans), always 600, and nobody can set it.

**Deadline = start + `timeout_seconds` + time waited so far**, where no more than 10 minutes count. With 15 minutes for the work, an attempt takes 25 at most. One number says all of it: `allowance_wait_ms` of the [trial](#subscription-trials), up to 600,000, is exactly how far the deadline has moved.

| What happens | Does it count? |
| --- | --- |
| A pause after a limit | Yes, up to the time at which the provider may be asked again. If another attempt makes it longer, the new end counts once the coordinator hears of it before the deadline |
| No connection | Yes, without a gap from the start of the first failed try until the start of the try that gets through, also during a pause of another attempt |
| The time to connect of the try that gets through | No, it is part of every call |
| A [reply that broke off](#a-reply-that-breaks-off) | Yes, all of the call and the pause after it |
| A slow reply | No |
| The computer sleeps, the coordinator stands still or wakes up late | No. A second or more of it in an unanswered trial still gives `interrupted` |
| Anything that shows up at or after the deadline | No, and it doesn't bring the attempt back. Only an outage that is known already goes on counting |

Only a try that fails proves an outage. So the one that gets through counts like any other call, although it may have begun while there was still no connection. With [OpenCode Go](remote.md) that is at most 15 seconds, because no try connects for longer.

The moment at which the provider has answered or failed decides, and not the one at which the coordinator has written that down. So a slow disk can't turn a failure just before the deadline into one after it.

How an attempt then ends:

| Situation | End | [Grade](grading.md#how-a-verdict-is-reached) |
| --- | --- | --- |
| Time over after a wait of at most 10 minutes | `timeout` | `fail/task_timeout`, because it had its full time |
| Time over after a longer wait | `timeout` | `invalid/infra`, without a repeat |
| A pause that would reach the last possible deadline, which is the start + `timeout_seconds` + 10 minutes | `interrupted` with `provider_limit` | `invalid/infra`, with the one repeat of the plan |
| The first try to connect still goes on when the time is over. Nobody can tell a missing connection from one that was about to be there | `timeout`. The `detail` is “The time ran out before there was a connection to the provider.” | `fail/task_timeout`. For [`bench run`](commands.md#run-the-comparison) it counts as a lost answer, and two in a row stop it |
| The same, but an earlier try of this outage has failed on its own | It goes on, because everything since the start of that try counts | Never a loss. After 10 minutes of waiting `invalid/infra` |

- **One deadline for everything.** An answer, the files, the [proof of a slow model](#a-reply-that-comes-too-late), the time in which a request may leave and the checks that were still running all use the moved one. Sandbox, lease and approval don't move. From the start they last for the longest possible attempt and the usual minute.
- **The worker learns nothing** of a wait or of its time. Neither the relay nor OpenCode has a time limit for a model call today. If one gets such a limit, a wait must not run into it.
- **Plans of earlier versions** have no `provider_wait_seconds`. Nothing comes back there, and a timeout after any wait is `invalid/infra`. They keep this rule, also when they are graded again.

#### A reply that breaks off

Some replies can no longer arrive, for example because the connection broke or the provider reported an error of its own. The call may still have used allowance. The user approves in advance that the coordinator then sends the same request again, as a new operation. The worker gets the later reply and never hears of the first one.

- **How often.** After the first break it waits 5 seconds, after the second in a row 30 seconds, and never less than the provider asks for. Most of these replies come from a provider with too much to do. In a [plan of an earlier version](#time-spent-waiting-for-the-provider), where this time does not come back, it waits one and two seconds. The third in a row or the tenth in all ends the attempt as `unsettled`. Only an accepted reply starts the row again. `ProviderReport::replies_kept_breaking` tells if this ended the attempt.
- **What counts.** These calls come on top of `calls_per_attempt`. A worker that keeps asking still loses at the same number of replies. What a broken call has used stays unknown, so the plan reserves ten more calls for each attempt.
- **Time.** The broken call and the pause count as [waiting for the provider](#time-spent-waiting-for-the-provider). The callback for waits is only called if the provider said when to ask again.
- **Near the deadline.** If the reply breaks off at or after the deadline, or if the pause would reach the last possible one, nothing more is sent and the attempt ends as `unsettled`. It is no loss, because nobody knows how long the reply would have taken. The place gets no repeat.
- **After an interruption.** A coordinator that was lost never sends the request again, and neither does a cancelled attempt or one without its approval.

If a call was paid outside the subscription, the worker does not get the reply and the attempt ends as `interrupted`. The call keeps its tokens. The next turn returns `Error::Provider`, because the broker has frozen the account.

A terminal limit after handoff appears in the [trial](#subscription-trials). Show its detail and check the next turn. If the limit stopped the plan or the whole account, the next call returns `Error::Provider` before starting a worker. Show the message. Wait for a confirmed new window on the same account. Reopen the same broker and run, establish the matching session and ask for a turn again. The plan and its approvals survive a reset. A changed account or route needs a new plan and approvals. A displayed reset time alone grants nothing.

If nobody knows whether a reply is still on its way, the attempt ends as `unsettled`, or as a `timeout` if the model was [provably still writing](#a-reply-that-comes-too-late) at the deadline. Recovery never sends an open operation or retries a launch just because a rate limit appears in the broker journal. Only the coordinator's committed result can grant a repeat. Closing a run leaves untouched places `unrun`.

## What a worker has

| | |
| --- | --- |
| Files | The project in `/work`, the files of the arm in `/home`, and an empty `/tmp` and `/dev/shm`. All four stay in memory, have a size limit and disappear with the sandbox. The programs in `/usr` of this computer, the [tools](#tools-of-a-prepared-project) and [packages](#registry-packages) of a prepared project and, for an installed worker, `/tools/agent` are read-only. `/etc` has only the three small files for [`localhost`](prepare.md#review-a-rust-build) and at most two [links to approved compilers](prepare.md#which-tools-are-pinned). No other folder takes files. |
| Outside | Standard input and output, which lead to the coordinator. No network, no other handle, no socket, no key of the user, no [other kind of socket](prepare.md#review-a-rust-build) than Unix, IPv4, IPv6 and Netlink, no io_uring, and no variable except `HOME`, `LANG`, `PATH`, those for a [supplied Cargo](#tools-of-a-prepared-project) and what a shell adds. |
| Rights | No capabilities, no new user namespaces, and no access to processes outside. |
| Limits | Memory including all files, free space in each folder, processor time, processes and time. The same for all trials of a run and for every arm. The files of the largest arm are taken off the memory of all of them, so that no arm has less for its work because it starts with more. This stays so even if a worker deletes them. |

**A program cannot start a sandbox of its own in a trial,** such as Bubblewrap or a browser that needs one, because that takes a user namespace. The preparation and grading have the same rule. A test of the project that starts a sandbox fails there or skips itself, however good the solution is. Choose tasks and named tests that do not need it.

The worker runs its own tools inside the sandbox. It cannot ask the coordinator to run, read or fetch anything. The sandbox does not use the `copies` folder of the suite store, which stays for sandboxes with a disk of their own.

### Tools of a prepared project

A plan with a [prepared project](suite.md#use-a-prepared-project) names every tool of the approved build with its digest. Pass the installation, for example from `rust::library`, to `Runner::create_installed` or `Runner::open_installed`. It must lead to the files in the record. Others are ignored. Workers find those below `/tools` at the same place, read-only and alike in every arm. Tools in `/usr` are checked too, but a worker already has them. A project whose tools are all in `/usr` needs no mount.

If GCC is approved, `/etc/alternatives/cc` and `/etc/alternatives/c++` lead to the approved compilers in every arm. On Debian and Ubuntu, `/usr/bin/cc` and `/usr/bin/c++` need [these two places](prepare.md#which-tools-are-pinned). A project without mounted tools and without these links keeps the sandbox digest of an ordinary run. Without a prepared project, `cc` may not work there. Call `gcc` instead.

If Cargo is among them, `cargo test`, `cargo clippy` and `cargo fmt` work without further settings:

| Variable | Value | Reason |
| --- | --- | --- |
| `PATH` | `/tools/bin:/usr/bin` | The approved toolchain comes before any other in `/usr`. |
| `CARGO_HOME` | `/tmp/cargo` | Locks and caches stay out of `/home`, which belongs to the arm. |
| `CARGO_NET_OFFLINE` | `true` | A dependency that is not in the lock fails at once with the name of the package. |
| `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER` | The compiler of the approved recipe | Cargo links with the approved file itself, not through `/etc/alternatives`. |

A toolchain can lack Clippy or rustfmt. The [approval screen](commands.md#prepare-a-discovered-project) says so and the record shows it. The coordinator supplies [no other Cargo tools](https://github.com/IvanDuran02/ModernFlowBench/issues/141), such as `cargo nextest` or `cargo deny`.

A worker still sees everything in `/usr/bin`. If the system has its own `cargo-clippy` or `cargo-nextest` there, `cargo clippy` or `cargo nextest` starts it, although the preparation does not include it. Every arm finds the same program, but nobody checks it. An update of it leaves only a [sign](#earlier-formats-and-edits).

A new run needs the installation of every tool below `/tools`. Without one it gives `Tools`, even if another run has left a [copy](#copies-of-tools) of it. A [pooled run](admission.md) takes no installation, so it cannot start with such a plan.

The coordinator checks the tools four times:

| When | Check | If a tool is not the approved one |
| --- | --- | --- |
| Creating or opening a run | All files are hashed, those outside `/usr` in their [copy](#copies-of-tools). A lost attempt is [recorded first](#how-a-trial-ends). | `Tools` names it. There is no run, or no new trial. |
| Before preparing a sandbox | Device, inode, length and change time. Only a file with a difference is hashed again. The same bytes are still the approved tool, for example after a repeated installation. | `Tools` names it. The place stays free. |
| Right before the launch | Device, inode, length and change time only. | `not_started`, and the detail names the tool. The place stays free. This holds even for the same bytes, because the open sandbox may have another file. |
| After stopping the worker | Device, inode, length and change time only. | `interrupted` in every arm, even for the same bytes, because nobody knows what the worker saw in between. A provider limit then permits no repeat. |

The checks hash hundreds of megabytes once per run and read only metadata after that. They assume a trusted installation. An update of tools in `/usr` stops the run until their approved version is back.

### Registry packages

If the lockfile of a prepared project lists registry packages, every worker finds [the same files at the same places](prepare.md#unpacked-packages) as both builds and the verifier: the packages in `/packages` and Cargo's settings in `/.cargo/config.toml`, both read-only. `cargo build`, `cargo test` and `cargo clippy` then compile them as in grading, without a network. The coordinator unpacks the approved archives once when it creates or opens a run, and deletes the files when the run is closed. The digest of the sandbox covers the archives and the code that unpacks them, so every trial of a run has the same.

Cargo reads the settings of the project first. An agent can therefore still use its own source, for example a folder in the project. What it can do with others was tried with Cargo 1.100:

| Command or edit | Result |
| --- | --- |
| `cargo update`, or `cargo test` without `Cargo.lock` | Works and gives the approved versions. |
| `cargo add` with a prepared package | Works and changes `Cargo.toml` and `Cargo.lock`. |
| `cargo add`, `cargo install` or a dependency with any other package, version or Git source | Fails at once with status 101. The message names the package. Nothing waits for a network. |

**A task that needs a new package cannot be solved this way.** Prepare the project with a lockfile that already has it.

The packages have no approved digest for each file, as the tools do. Any change to them therefore stops the runner until the run is opened again, even if the bytes are the same. The coordinator looks at the same four times as for tools, and the error or `detail` names `/packages`.

**Compiling packages needs much more space than the project itself.** All files in `/work` count against `project_bytes` and against the memory. This is one clean `cargo test --workspace --no-run` of this repository, with 58 registry packages, Cargo 1.100 and an AMD Ryzen 9 7900X:

| | 2 jobs | 24 jobs | 2 jobs, without incremental files |
| --- | ---: | ---: | ---: |
| `target` | 2,072 MiB | 2,072 MiB | 933 MiB |
| Most memory of the programs | 1,657 MiB | 1,837 MiB | 1,728 MiB |
| Most memory with all files | 3,106 MiB | 2,876 MiB | 2,473 MiB |
| Processes and threads | 35 | 185 | 35 |
| Time | 34 s | 20 s | 37 s |

Agents build more than once and with different settings, for example for `cargo clippy`, and each kind of build adds to `target`. So a project needs these limits:

| Project | `project_bytes` | `memory_bytes` | `tasks` |
| --- | ---: | ---: | ---: |
| Small, without packages | 512 MiB | 2 GiB | 1,024 |
| Of this size, with packages | 4 GiB | 8 GiB | 1,024 |

If the folder is full, commands fail with `No space left on device`. [The record does not say so yet](https://github.com/IvanDuran02/ModernFlowBench/issues/188).

### Processes and threads

An agent can start several commands in one reply, and the kernel counts every thread of them against `tasks`. This is what eight commands at once need with OpenCode on the same computer with 24 processors:

| | Processes and threads |
| --- | ---: |
| OpenCode, the relay and eight commands | 104 |
| Each build among them | about 170 more |

Cargo and `cargo test` start one job for each processor, whatever `cpu_percent` says. So a build needs about seven for each of them, and 1,024 leaves room for five builds at the same time on 24 processors. With 64 processors a build needs about 450. For three of them at once calculate 104 + 3 × 450, so about 1,500. Only the numbers for 24 are measured.

If the kernel refuses a process, a command of the agent can fail because of this limit and not because of its work. The record counts that in [`refused_processes`](#subscription-trials), and the [report](report.md#limits-of-a-run) names it.

### Copies of tools

A worker can read in `/proc/self/mountinfo` where each of its files comes from. A toolchain or program is often in a home folder, so its path would tell an agent the login name of the user. The coordinator therefore copies everything outside `/usr` to `/var/tmp/modernflowbench-1/` and mounts it from there. This holds for the tools of a prepared project and for an [installed program](#private-executable-protocol-v3), in every arm. If another user of the computer has this folder, the number is the next one up to 64.

| Rule | Details |
| --- | --- |
| Private | Only the user can open the folder. It is refused if it is a link or open to others. Copies are read-only even for the user. |
| Complete | Each list of files has one folder, named by its digest. The files are hashed while they are copied to a temporary folder and once more after they were moved into place. Runs that start at once share one copy. |
| Checked | Creating or opening a run hashes the whole copy. A missing or damaged file is made again from the installation, for example after `systemd-tmpfiles` deleted it. That service removes files in `/var/tmp` after 30 days by default, but leaves a folder alone while a run has it open. |
| Never replaced by other bytes | An update of the toolchain does not affect a run with a complete copy. If a file is lost as well, opening gives `Tools` with its place. Install the old version, or prepare the project again and start a new run. |
| Only while a run is open | [Registry packages](#registry-packages) have their own folder there, `packages-<n>`, for each open run. It is deleted when the run is closed. If the coordinator is killed, the next run that needs this place deletes it. When the same run is opened again, its last worker is stopped first. |
| Bounded | All copies and packages together take at most 2 GiB, enough for three Rust toolchains, and 2 GiB of the disk stay free. A damaged file does not count while its replacement is made, but the disk needs space for both. The copies unused for longest go first, but never one that an open run uses. The packages of an open run count as well. The toolchain and the installed program of one run have to fit together. If that is not enough, nothing is created or deleted, and `Space` says how many bytes are missing. |

A new copy of a Rust toolchain took 1.1 seconds on [the measured host](prepare.md#what-the-lab-measured), and checking it again 0.3 seconds. It has 98 files with 646 MB.

### What a worker learns about the computer

The [lab](#reproduce) installs a toolchain and a program below an invented login name. Then scripts and installed programs search everything that they can read outside `/usr`, in every arm. They find neither that name nor the login name, home folder, computer name or machine ID of the real user. They also find no name or serial number of its input devices, USB devices and disks, because a device such as "Ann's Mouse" often names its owner.

At the top of `/proc`, a worker can only read [a short list](../crates/bench-cli/src/trial/sandbox.rs) of files and folders that builds and tests use, such as `cpuinfo`, `meminfo` and `sys`. Every other file is unreadable and every other folder is empty, whichever drivers a computer has. The same holds for `/proc/sys` and its folders `fs` and `kernel`, where somebody can choose paths such as the one for memory dumps. For example, `asound` shows the name of the computer, `bus` those of input devices, and with ZFS `spl` shows data sets, which often have the login name. Something that a driver adds during a trial stays visible until that trial ends. A worker also cannot read the log of the kernel or watch other programs with `perf`, even on computers that let every user do that.

The number of the user stays visible in the options of mounts, for example `uid=1000`. So do the NIS domain of a computer that has one, the name of its kernel, which somebody who builds one can choose, and the labels and UUIDs of the file systems with `/usr` and the copies. The lab does not search the installed program itself, which can contain the path where somebody built it.

**Some names stay visible, and an agent can send them.** Bubblewrap shows where `/usr` and the copies are stored, for example `/dev/mapper/ann--laptop-root`. Any program can ask the kernel for its release, the NIS domain and the labels of these file systems. `trial::visible` returns all of these. [The user sees and approves them](commands.md#run-the-comparison) before a run, and any change asks again. The approval also says that the UUIDs of these file systems are visible, because they identify the computer across runs. **One case is not covered:** a Btrfs file system can span several disks. Linux names only one of them here, and nobody has checked yet whether a program can ask for the names of the others.

## How a trial ends

| End | Meaning | Phase |
| --- | --- | --- |
| `collected` | An answer in time, and files that can be compared. | `collected` |
| `unusable` | An answer, but the [link rules](#what-counts-as-the-edit) fail, source includes another special file, a path fails the [path rules](suite.md#when-something-is-refused), or the result exceeds the [capture limits](#limits). | `failed` |
| `exited` | The worker ended without an answer, with a status that only it can have chosen. | `failed` |
| `out_of_memory` | The kernel killed a process in the sandbox for lack of memory and the worker ended without an answer, ran out of time or was stopped for a provider limit. The count cannot say whether the worker or a child was killed. Even if the worker was still waiting for the provider, this rules out a repeat. | `uncertain` |
| `protocol` | A message that the [protocol](#private-executable-protocol-v2) does not allow, or a script that shut the connection down and went on. An installed program gets [`interrupted`](#how-a-trial-ends) for that. | `failed` |
| `refused` | The worker asked for inference without an approval, for more than was approved, or more times than the run allows. An installed program sent an unapproved request, or exceeded the request or provider context limit. Nothing is open at the provider. | `failed` |
| `timeout` | No answer before the deadline of the plan, which [waiting for the provider](#time-spent-waiting-for-the-provider) moves on a subscription plan. The clock starts just before sending the first line to the worker. It excludes the wait for the pool and includes inference time. A worker that only closes its output ends here too. One that [ends or shuts its connection](#how-a-trial-ends) before the deadline does so only with a proof that its model was still writing. If a model was [provably still writing](#a-reply-that-comes-too-late) at the deadline, its last call stays `uncertain`. | `failed` |
| `unsettled` | The worker has given no answer. A request may have used allowance, no receipt came back, and nobody can show that the model was [still writing](#a-reply-that-comes-too-late) at the deadline. It could have been the network or the provider instead of a slow model. Or [replies kept breaking off](#a-reply-that-breaks-off), or the last one did so with no time left. The same goes for a model that was still writing if the kernel also killed something in the sandbox for lack of memory. The next place can start, and [`bench run` stops only after two such ends in a row](commands.md#run-the-comparison). But what this attempt has reserved stays used up until somebody [reconciles the call](broker.md). | `uncertain` |
| `interrupted` | Something went wrong that is not up to the worker, so its files do not count. The coordinator was lost after the launch, or could not write its journal or read the files. Something outside ended the sandbox, or it was only stopped after the deadline. The worker gave no answer, and for a second or more nobody listened to it, because the computer slept, the coordinator was paused or another program blocked a journal. Or this computer could not start the thread that listens during a call, and then the time was over. The time of a provider does not count as that. It ended by a signal, and nobody knows who sent it. Nobody could tell whether the kernel killed something for lack of memory. Somebody wrote the installed program or a [tool of the prepared project](#tools-of-a-prepared-project) in the meantime. Its status was 126 or 127, which can mean that it never started, for example because its interpreter is not in `/usr`. The [exchange with an installed program](#private-executable-protocol-v3) broke while the program went on. A reply that the worker still needed contained a grader marker, or a message from the worker that is not its answer, also one that was too long or not finished. The approval ended early, the broker failed before it sent a request, there was no connection to the provider for a minute, a call was paid outside the subscription, or the provider returned a text that the protocol cannot carry. The `detail` of the record says which it was, except after a lost coordinator. | `uncertain` |
| `cancelled` | The coordinator saw a cancellation after launch or at its final check after stopping the worker. On a declared subscription this also holds during a call, which stays `uncertain`. With a single-use approval such a trial is `unsettled`. After an [answer during a call](#how-a-trial-ends) it ends only the wait for the bill. | `cancelled` |
| `not_started` | No launch was recorded. The place stays free for the next turn. | `cancelled` |

A `failed` phase normally points to the worker. A subscription timeout after [waiting longer than comes back](#time-spent-waiting-for-the-provider) keeps that phase and receives [the grade `invalid/infra`](grading.md#how-a-verdict-is-reached). A worker can cause some of the uncertain ends itself, for example with a signal to itself. Many of them in one arm are therefore a finding of their own, and no reason to leave those trials out.

**Incomplete messages.** Before recording a worker failure, the coordinator checks the unfinished message for literal grader markers. After stopping the sandbox it also checks up to another 8,912,896 bytes queued in the socket, including markers split across the two buffers. The longest request of either protocol and the longest answer fit in that together. If the worker closed the conversation, it also checks what is queued before the stop, up to the same bound and without waiting for more. It cannot detect bytes beyond this bound or bytes the worker never wrote.

**An answer during a model call.** A worker can be done while its last request is still open, for example because something in the background still talks to the model. The coordinator listens all the time. It decides in this order:

1. At the answer it stops the sandbox at once and takes the edit. Here the time of the attempt ends. The stop has to be over before the deadline, as always.
2. Then it waits for the reply, which is the bill of this call, for as long as for [any other reply](#a-reply-that-comes-too-late). This time is not part of the duration, the pauses, the model time in the activity or `allowance_wait_ms`.
3. Ctrl+C ends only this wait, and the call stays `uncertain`. An approval that ends now changes nothing any more.

For example, a plan allows ten minutes. An agent answers after three, but a call for a title takes twelve. The attempt took three minutes, its edit is graded, and the call stays `uncertain` or gets its usage if the reply still comes.

**What the reply says can change the bill and stop the run, but never the verdict of a finished attempt**, because its worker never got it. This holds for an error, a limit, a broken or missing reply, a grader marker, another model and a call paid outside the subscription. The request itself is checked before it is sent, as always. Only if the coordinator is lost during this wait, the attempt is lost too. The record of plans 1 and 2 has no place for an open call next to an answer, so there it stays `unsettled`.

**Other messages during a model call.** The coordinator looks at the lines in their order, also at those that it finds only after the stop. It checks each request number and the call cap and sends none of these requests. A malformed or overlong line or a wrong request number gives `protocol`, and a request beyond the cap gives `refused`. For an [installed program](#private-executable-protocol-v3), a request that is unapproved or over 8 MiB gives `refused` as well, and `broken_exchange` gives `interrupted`. None of this permits a repeat. Such a line does not stop the sandbox early. It is judged when the call has ended, as if it had come after the reply, so a call that stays open still gives `unsettled`, or `timeout` with [proof](#a-reply-that-comes-too-late). If more bytes were waiting than can be checked, an answer could be among them. That gives `interrupted`, with neither a loss nor a repeat.

**Too many units.** A plan of version 1 or 2 can also approve a number of units. The request that exceeds them gives `refused`, even if an answer is right behind it. Requests that were never sent because the answer came first are not checked for that, because they have used nothing.

**Unfinished lines.** A line counts only once all of it is here. An answer can be larger than the buffer of the socket, because the coordinator reads it during the call. If a provider limit comes in the middle of a line, the coordinator waits up to 1.5 seconds for the rest, but never beyond the deadline. Without the end, the beginning is neither an answer nor a mistake. Only a complete grader marker in its bytes counts. A script keeps its repeat then, because it may still wait for the reply. For an installed program see the next paragraph.

**A closed connection.** A worker that has shut its connection, in one direction or both, could not finish even with a reply. So no provider limit permits a repeat, and if this was seen before the deadline, waiting for a reply or a pause does not turn it into a `timeout`. The complete lines from before still count first. Without a conclusive one it depends on what the worker does next:

| After closing its connection | Script | Installed program |
| --- | --- | --- |
| It goes on | `protocol` | `interrupted`, like `broken_exchange`, because the relay and not the program closes this connection |
| It ends with a status of its own | `exited` | `exited` |
| It ends by a signal, or with 126 or 127 | `interrupted` | `interrupted` |
| Its call stays open | `unsettled`, or `timeout` with [proof](#a-reply-that-comes-too-late). With proof and an end by a signal, `interrupted` | The same |

A worker that only closes its handles looks the same as one that waits for the provider.

An installed program has its connection to the relay, not to the coordinator. Once it closes that during a call, the relay writes the beginning that [all its lines](#private-executable-protocol-v3) have in common. It completes the line as soon as it knows how the program goes on, after a second at the latest. If a provider limit comes before that, the coordinator waits for the rest as described above, and the table applies. If the rest does not come in those 1.5 seconds, the trial ends like `broken_exchange`. If the deadline or Ctrl+C comes first, that is the end. None of this permits a repeat. Three cases still do:

- The limit comes in the few milliseconds before the relay has noticed the closed connection.
- The beginning is found only after the stop. That stop has ended the program as well, and with it the connection, so this says nothing about a program that was waiting.
- A process that the program has started still holds the connection open. Then the program can close its own end and go on, and the relay sees no difference to waiting.

**At the deadline.** Nobody reads a line that comes later, so the trial is a `timeout`. If the answer came in time but the sandbox stopped only at or after the deadline, the trial is `interrupted`. The same goes for a conclusive line that the coordinator finds only after such a stop, because nobody can prove when it came. A long absence or uncertain memory status also prevents grading an answer that was found only after the stop.

**After a crash,** `Runner::open` first stops whatever is left of the last attempt and records it as `interrupted` or `not_started`. Only then it checks the tools and the installed program. If one of them changed, opening fails, but nothing is left open, so the finished trials can be graded and then reported. In a prepared project, grading needs the approved tools as well. Otherwise the run continues with the next free place. On a subscription run, asking for a turn after a runner error also recovers an unfinished attempt. If the service manager cannot say whether everything has stopped, opening fails and nothing is recorded. A sandbox also ends on its own about one minute after the last possible deadline, even if nobody comes back. If the coordinator is lost while a sandbox still starts, its worker finds nobody at the other end and does not run.

**After a loss of power** `bench resume` goes on in the same way. A request is on the disk in the journal and in the ledger before it leaves, so it still counts as possibly made, and it is never sent again. Its attempt has no result, and the next free place follows. If power is lost before the folder of the run is complete, `bench resume` does not know the run, and `bench run` starts it after another question. No request has left by then, because both commands first make sure that the name of this folder is on the disk. The ledger and the run always fit together afterwards, so no command takes one of them for an [older copy](commands.md#copies-of-private-state). The [power lab](#power-lab) tests this with a [model of a disk](#what-the-disk-may-lose). **Nothing here protects against a disk that reports data as stored and then loses it.**

## Time and pauses

With a new plan, the coordinator records [private activity](roadmap/activity.md#private-activity-1) separately. The worker may write a report in scratch. For OpenCode the [relay does](opencode.md#where-its-time-goes). The grader never reads activity. A missing report, failed counter or failed sample leaves a gap in the evidence. That gap has no effect on the edit, grade, deadline or schedule.

[Live sampling](roadmap/activity.md#sampling-files) can still affect a running worker. Opening a file can send `SIGIO` to a worker holding a Linux write lease. By default the signal ends the process. If it kills the worker before it answers, the trial can end as `interrupted` with no answer.

The [duration](../plan/m0/01-data.md#outcomes-and-units) and the deadline still include gaps. Read `Trial::report().paused_ms` alongside `duration_ms`. For example, a trial lasting 1,500 ms with 1,200 ms paused still took 1,500 ms. Its answer counts if it arrived and the sandbox stopped in time. The pause total itself changes no grade. An absence of at least one second during an unanswered trial can still leave too little evidence to blame the worker.

The [watch](../crates/bench-cli/src/trial/watch.rs) compares two Linux clocks from the start of the first write until the worker stops. The boot clock includes system sleep. The monotonic clock excludes it. The difference in their advances measures sleep, even below one second. A gap of at least one second of awake time between observations also counts in full. Sleep inside that gap counts once. The coordinator keeps checking during provider work and while waiting for the sandbox to empty.

A positive pause total marks the time in the trial. The frozen attempt refers to it by `evidence_digest`. The [pilot](pilot.md) prints the sum as `trial_paused_ms` beside the dispatch and total timings. Those two timers use a monotonic clock and include work outside trials, so do not subtract the sum from them. [Private reports](report.md) mark pauses on elapsed times, first checks and summaries. Unknown measurements keep their reason.

## What counts as the edit

An edit is the difference between the arm's starting files and the source left in `/work`. Empty folders and permissions other than the executable bit are no part of it. If a source name is invalid UTF-8, the private refusal identifies the closest parent that is a valid project path, when there is one.

The [locked list of build folders](suite.md#reserve-build-folders) applies at every depth and in every arm. Inside them the coordinator counts entries using metadata only. It never opens a file for reading or follows a link. The private evidence keeps totals and a bounded folder summary. As with scratch space, the contents are unavailable for later inspection, including for grader markers. An unexpected file elsewhere stays in the edit, even if a build produced it or the worker added it to `.gitignore`.

If the verifier cannot find a new source file, check `omitted.folders.paths` in the private trial. For example, `"src/build": {"files": 1, "bytes": 42}` means the whole directory was left out. If `omitted.folders.unlisted` is positive, more folders were skipped than the record can show. Put new source in a directory the plan keeps.

Under the expanded policy a worker may use `git init`, `git add` and `git commit`. The coordinator drops a `.git` directory even in a subproject. Files alongside it still count, whether committed or not. Outside reserved directories a `.git` file can point elsewhere. The coordinator never follows it and refuses the capture because project files cannot have that name. The trial ends as `unusable`. Whether future workers start in a repository is open.

The coordinator refuses a symbolic link in place of a build folder. If a tool hard-links a source entry into a cache, the coordinator still checks the contents or symbolic link text at the source path. It counts the cache name as output. The [verifier](grading.md#isolated-verifier) rebuilds from the complete snapshot with the source edit applied. It gets independent files. The scorer rejects a submitted patch under a reserved folder, including when it reopens a trial.

Outside those folders the coordinator reads each symbolic link's target text through the link's own handle. It never opens the destination through the link. Every entry must have a valid name and fit the [capture limits](#limits). A file cannot also be a folder. Link text must be UTF-8.

**Managed paths** belong to a component that some arm lacks, such as `AGENTS.md` or a README. On capture and replay, the coordinator sets changes to those paths aside before resolving any links. It keeps the changes as private evidence. A managed link's text can be up to 4,095 bytes, even if it is absolute, escapes the project, forms a loop, points to a folder or has no destination. The coordinator never recreates that link from the evidence or sends its text to a driver or verifier.

For example, suppose the project has `CLAUDE.md -> AGENTS.md` in a managed component. An arm can delete `AGENTS.md`, replace it with a folder or link it back to `CLAUDE.md`. Another arm can recreate names it never received. All arms are graded with the original pair from the full project.

**Ordinary source** keeps the [rules for relative file links](preflight.md#symbolic-links), including the 2,048-byte limit and the checks against absolute paths, escapes and loops. An arm may keep a [project link](suite.md#keep-linked-names-together), change its target, delete it or replace it with a regular file. A new link, including one in place of a regular file, makes the edit unusable. Every source link must still end at a selected file after output and managed edits are removed. Any step into managed context counts as a missing target in every arm.

For example, discovery flags `bin/tool -> ../target/debug/tool` if the build is expected to produce the destination. A suite needs that destination up front. Selecting it makes `target/` source for every arm. If a worker instead points an existing source link into a new output folder, the destination is absent after output is removed. The coordinator refuses the edit and never copies the generated file back.

- **Protected paths** are named by the author of the case. The coordinator checks them after setting managed edits aside. If anything left touches a protected path, it keeps the edit and prevents grading. For example, if the case protects `docs/` and the arms manage `docs/AGENTS.md`, changing that file alone is allowed. Changing an ordinary file such as `docs/api.md` prevents grading in every arm.
- **Grader markers** in a changed file, a file name or the answer show that the worker has seen a file of the grader. They prevent grading even in managed edits.

`Trial::result` gives the complete project with the edit, or nothing if it must not be graded. [Offline grading](grading.md) rechecks the suite, records the verdict and can close the run. Once closed, the runner cannot launch another worker.

## Private executable protocol v2

[Example](../crates/bench-cli/src/trial/fixtures/session.jsonl) · [Negative cases](../crates/bench-cli/src/trial/fixtures/invalid.json)

The worker is one executable file, started as `/adapter --mfb-v2` in `/work`. A script needs an interpreter in `/usr`. [Version 1](adapters.md#private-executable-protocol-v1) has one request and one reply. Version 2 is a conversation, and neither side accepts the other version.

Every message is one JSON object in UTF-8 on a line of its own, at most 524,288 bytes including the line feed. Duplicate, missing or extra fields, `null` for an omitted field and other sessions are refused. Texts are not empty and contain no NUL. Standard error is discarded.

| Message | Field | Values | Meaning |
| --- | --- | --- | --- |
| All | `version` | Integer 2 | Second private revision. |
| | `session` | 32 lowercase hex digits | The attempt. It grants nothing. |
| Task, to the worker | `model` | Text or `null` | The requested model of the plan. `null` means unknown. |
| | `prompt` | Text | The task. |
| Request, to the coordinator | `infer.id` | Integer, 1 for the first request and one more for each other | Position in the conversation. |
| | `infer.input` | Text | What the provider would get. |
| Reply, to the worker | `output.id` | Integer | The request that this answers. |
| | `output.text` | Text | What the provider would return. |
| Answer, to the coordinator | `answer` | Text | The last message. Nothing after it is interpreted. |

Everything from the worker is untrusted, and so is every file that it leaves. All fields are private. None may appear in a report, telemetry or publication.

## Private executable protocol v3

[Schema](../crates/bench-cli/src/trial/fixtures/executable-v3.schema.json) · [Example with three possible endings](../crates/bench-cli/src/trial/fixtures/installed.jsonl) · [Negative cases](../crates/bench-cli/src/trial/wire.rs) · [Stand-in](../crates/bench-cli/src/trial/fixtures/standin.py)

OpenCode has [its own page](opencode.md). For any other program that takes the relay's address, use `Installed::inspect` on a trusted executable before each `Runner::create_installed` or `Runner::open_installed`. The program and Python together may be up to 2 GiB. Inspection hashes the program and refuses even a grader marker prefix. The launch binds it read-only at `/tools/agent`, from a [copy](#copies-of-tools) unless it is in `/usr`. The kernel can share its file pages. Only the small relay is copied per trial. Neither the host path nor the installed file goes in the journal. Keep the installation available to resume.

The controller checks device, inode, byte length and change time of the mounted file before launch and after stopping. An update of the installation does not affect an open run. A change detected before launch leaves the turn free. A change during a trial invalidates its result. This assumes a trusted installation and does not defend against a hostile host. The worker digest is the SHA-256 of the installed program. The settings digest binds the installed files, relay, model, effort, tools, output limit in tokens, disabled header and chunk timeouts and both line limits. It enters the sandbox digest and the approval scope. Opening with changed settings or the other protocol fails. Existing scripts and stored runs keep v2 unchanged. There is no automatic conversion.

The [relay](../crates/bench-cli/src/trial/harness/relay.py) starts as `/adapter --mfb-v3`. It gives the program a loopback URL and JSON settings as arguments and writes the prompt to standard input. The stand-in posts one request at a time to `/v1/chat/completions` and writes the answer to standard output. Only the coordinator may dispatch. No HTTP headers, destination or authority cross this interface. The coordinator owns the deadline and cancellation.

The way the program ends decides how the relay ends, also during a call.

| Program | Relay |
| --- | --- |
| Exits with another status than 0, ends by a signal or cannot start | Ends without an answer, also during a call. Its status is that of the program, 128 plus the number of the signal, or 127 if the program could not start. Before that it passes on what it would drop, see below. |
| Exits 0 | Writes the answer and exits 0. If a request still waits for its reply, the relay writes the answer first and exits when it has read the reply or its input closes. |
| The same, but a request was not complete or not passed on yet | The same. That request is never sent and costs nothing. Its text goes along with the answer in `dropped`, see below. |
| Closes its connection during a request or before the reply, then ends within a second | As above. The second starts when the connection closes. If the call is open, the relay writes the [beginning of its last line](#how-a-trial-ends) at that moment. |
| The same, but still runs after that second | Reports `broken_exchange`. |
| Sends an HTTP request that the relay does not support | Reports `broken_exchange` at once. This also covers a fault in the relay or in a reply that it reads. What still arrives after the end of the program cannot cause this any more. |
| Sends a request over 8 MiB | Reads it to the end and passes on the last 8 MiB as a line that is too long, see below. Not if the program has closed the connection and ends within a second. |
| Prints more than an answer may contain | Ends with status 1 and passes on the text. |

The [usual rules](#how-a-trial-ends) then apply to the status, including the check for an out-of-memory kill. A program that prints partial text and exits 3 counts as `exited`, just like a script. `broken_exchange` ends the trial as `interrupted`, without an edit, because the program did not choose to end. After an `error` the relay waits until the coordinator stops it, so the record has no exit code that could be taken for one of the program. Nothing follows an answer or an `error`, not even a request from a background process. A reply counts as delivered once the connection has taken all of it. The relay passes the printed bytes on unchanged, and the coordinator refuses an empty answer, a NUL or invalid UTF-8 as `protocol`.

**Text without an answer.** A program that fails can have printed something, or sent a part of a request. The relay sends up to 1 MiB of that as the beginning of a line that never ends, and only as much as the socket takes at once, so it cannot delay the end. Requests come first, and of a longer one only its end, where a conversation grows. Then follows the beginning of the output, if there is room. The coordinator looks for grader markers in it, as in the [unfinished line](#how-a-trial-ends) of a script. A marker makes the trial `interrupted` instead of `exited`. The text itself is never stored. Some texts stay unchecked: what a program has printed when the coordinator stops it, one that waits behind an open call, and the headers of a request.

**A request that is too long.** The relay passes on its end, and the coordinator reads all of that before it refuses the line, as it does for a script. A grader marker in it makes the trial `interrupted` instead of `refused`. What does not fit into the line stays unchecked. That is the beginning, which was in an earlier request already, because a conversation grows at its end. Nobody can read a line without its beginning as JSON, so a marker with letters written as `\u006d` is not found in it. Ordinary programs do not write letters like that. After a [summary](opencode.md#long-tasks) the conversation starts again with that and the latest results. In the lab this first request had 70 KB, so all of it is checked.

**Output at the deadline.** What a program has printed by then is not checked, and the trial is a `timeout` with or without a marker. All that the model has seen was in a request or a reply, and both are checked. Only output after the last reply is left. No request with it was sent, so it cannot have led to anything. But a marker there would still mean that text of the grader got into the sandbox, and this trial does not show it.

**Requests behind an answer.** A program can end well while something in the background still talks to the model. Right before the relay passes a request on, it asks the kernel whether the program is still there and holds the connection open. So nothing is sent or counted after the end. Then the relay reads what has already arrived on at most seven connections: the one in progress and the six that Linux lets wait. It waits for nothing else, because processes left behind could keep a connection open or connect again for ever. It puts the text of these requests in the field `dropped` next to the answer. The coordinator checks it like a complete request, including letters that JSON writes as `\u006d`. A marker makes the trial `interrupted`. Without one the trial counts exactly as if the field were not there, and nothing of it is stored. The field has room for the last 1 MiB in JSON. Bytes before that are not checked, and neither are the other texts named above. None of this refuses an answer or waits for anybody. If something goes wrong with these requests, the answer goes out without the field. In a measurement with idle, half-sent and endless requests, and with up to 24 processes that kept on connecting, an answer came 1 to 15 ms after the end of the program. Twelve processes that sent requests of 2 MB without a pause made it 55 ms.

The relay [watches the program itself](https://man7.org/linux/man-pages/man2/pidfd_open.2.html) and drains queued output when it exits. A background process holding the pipe open cannot delay the answer. The same byte limit applies while draining. The relay serves one connection at a time. A connection without a request holds up the next request until it closes, or until the deadline, but no request is lost or sent twice. An answer counts from the moment it comes, [also if a request of the program is still open](#how-a-trial-ends).

The v2 dictionary and privacy rules apply with these changes. Request bodies and replies stay in memory. Both journals retain operation identifiers based on digests. The worker's final answer and edits remain private evidence and may themselves repeat input.

| Message | Field | Meaning |
| --- | --- | --- |
| All | `version` | Integer 3. Either side rejects any other version. |
| Task | `model` | Required `model_id` of the plan. It is the [label](opencode.md#model-and-effort) of the model, not the provider's name for it. |
| Request | `infer.input` | UTF-8 text containing a JSON Chat Completions request. The entire protocol line, including escaping and line feed, fits in 8,388,608 bytes. |
| Reply | `output.text` | A complete JSON Chat Completions reply as text. The relay emits server-sent events, preserving reasoning, tool calls, usage and `finish_reason`, including `length`. |
| Answer | `dropped` | Optional and never empty. The end of requests that nobody sent, as text, for the marker check only. Bytes that are not UTF-8 are replaced, and it can begin with a part of a character, but never with half an emoji from JSON, which would make the line invalid. It does not count for the limit of the answer, but the whole line fits in 8,388,608 bytes. |
| Alternative last message from worker | `error` | Always `broken_exchange`, for the cases above. It counts as `interrupted`. |

Tasks, replies and answers still have a 524,288-byte line limit. The output token budget is the limit of the model in the agent file. With little room left in the window the program may ask for less. Tokens do not guarantee a byte length. A provider reply that cannot fit interrupts the trial. A request over 8 MiB is refused before dispatch and counts as a failure. So does the error `context_length_exceeded`, but only if the provider returns it as an accepted reply. OpenCode Go rejects such a request instead, so with a subscription [the run stops and no arm is blamed](opencode.md#long-tasks).

The [coordinator](../crates/bench-cli/src/trial/harness/request.rs) requires the provider's own name for the model, not its label, `reasoning_effort` as in the plan or none if the plan has `null`, and `max_tokens` for DeepSeek or `max_completion_tokens` otherwise, from 1 up to the approved limit. It accepts only `stream: true` with usage enabled from the program and asks the synthetic provider for a complete reply with `stream: false`. No other top-level fields beyond these controls, `messages` and `tools` are allowed. `tools` may be missing, as in some [requests for a summary](opencode.md#long-tasks). JSON must have unique keys, safe integers, at most 32 levels of containers and 250,000 values.

Messages contain a role and text. An assistant may include `reasoning_content` and function calls with IDs, names and argument strings, with null content allowed for calls. Tool results carry `tool_call_id`. Only function tools with name, description, parameter schema and optional `strict: false` are supported. A tool may be offered as `read`, `glob`, `grep`, `shell`, `opencode_worktree_remove` and either `patch` or `edit` and `write`, [by the name of the model](opencode.md#model-and-effort). A call in the history may have any name of 1 to 64 letters, digits, `_` and `-`, because a model can ask for a tool that does not exist. Tool descriptions, schemas and results are untrusted. The coordinator never executes them.

## Approve inference

A scope names one attempt, one plan, one route and what leaves the computer. The data is the same for all attempts of a plan, because the broker binds each plan to one. It covers every prompt and every file of the plan and the program that reads them. With another worker it has to be decided again.

`Runner::run` refuses a lease for anything else, and a route that is billed per use, because a plan cannot limit money yet. The lease and the login must cover the plan timeout, the [time that can come back](#time-spent-waiting-for-the-provider) and 60 seconds when checked before preparation. The coordinator checks the remaining time again during handoff. Every turn must match the saved request count, total units and per-request cap, even after reopening. A mismatch leaves the place free. The coordinator checks consent while reading and writing, right before it sends a request, and after stopping the worker. If approval ends early, the result cannot be graded.

On plans 1 and 2 a temporary throttle during preparation leaves the worker’s existing approval in force. The broker still blocks new requests while the throttle lasts. The lease ends with the trial, also if the trial fails or never starts. The broker checks every request on its own and keeps what was used. Right before it sends one, it asks the coordinator again whether the trial was cancelled or its time is over.

The coordinator writes a request into its own journal, then the broker [records and sends it](broker.md#sending-a-request). The trial clock runs on while the provider answers. That wait starts once the broker has released its lock, and ends before it takes the lock again to record the receipt. The coordinator keeps checking the clock meanwhile, so a slow provider alone never counts as a pause.

### A reply that comes too late

A provider hears of a cancellation at once and can stop waiting. After the deadline it still has up to 20 seconds for the reply to a request that has left. The worker cannot use it any more, but it proves that the model was too slow, so the trial is a `timeout` and the call keeps its usage. After an [answer during the call](#how-a-trial-ends) the trial is over, and the reply only adds its usage. The 20 seconds are what stopping and collecting leave of the minute after the deadline, and a sandbox that opened slowly leaves less. The worker can go on for at most about that minute, but nothing it does then counts.

If the reply is still not complete by then, there are two questions with separate answers:

- **What did the call use?** Nobody knows. It stays `uncertain` and is never sent again. What the attempt has reserved stays used up.
- **Does the attempt count?** If the worker had already answered, it does. Otherwise, on a declared subscription the [connection's evidence](broker.md#sending-a-request) decides. If the model was provably still writing at the deadline, it was too slow and the trial is a `timeout`. Its `detail` says “the model was still answering”. Without this proof the trial is `unsettled`. If the connection broke, the [rules for broken replies](#a-reply-that-breaks-off) apply.

**The proof** needs all of this:

1. What has come is the proper beginning of a streamed reply. None of its complete events reports an error or has an unknown form, and nothing shows that something else paid.
2. A part of the model's own output came in the last 5 seconds before the deadline, and another one 2 seconds or more after it. From the first to the second there was no pause of more than 5 seconds.
3. The connection did not break until nobody waited any more.

Only a complete event with more text, reasoning or a part of a tool call is output. A gateway can also send comments, empty pieces and headers while the model behind it is gone, so they do not count. The time of an event is when the end of its data was here. The empty line after it can also belong to a comment of the gateway. The deadline is the real one and not the moment at which the coordinator notices that it has passed, up to 0.1 seconds later.

- **Why both sides?** If the network is gone from 30 seconds before the deadline until 3 seconds after it, everything that waited arrives then. That looks like a model that is still writing.
- **Why 2 seconds?** What waited on this computer, for example during a short sleep, comes right after the deadline. If the computer or the coordinator stands still for a second or more, the trial is `interrupted` anyway. Only if somebody stops curl alone and lets it go on later, nobody notices.
- **Why 5 seconds?** A model that streams its reply writes several times a second. A longer silence can also be an outage.

If every open call were `unsettled`, the arm with the slower model would lose too few attempts, and nobody would see it. This is still so for a model that says nothing around the deadline, for example before its first word. [#200](https://github.com/IvanDuran02/ModernFlowBench/issues/200) stays open for that.

## When something is refused

| Refusal | Next step |
| --- | --- |
| `Refused` | See the [reasons of the planner](suite.md#when-something-is-refused). `Limit("worker")` means an empty worker file or one above 16 MiB. `Leak("worker")` means that this file contains a grader marker. A run that was made with such a file can still be read, but it starts nothing. `Config("limits")` means a limit below 1, a size that is not a multiple of the memory page of this computer (usually 4,096 bytes), too little memory, or an invalid inference budget. After the files of the largest arm, 32 MiB and the size of the worker have to be left. `Mismatch` means another plan, or a journal or records that do not belong to this run. |
| `Storage` | The path is relative or contains `..`. Use an absolute one. Or the folder or journal is missing, damaged, moved, linked or open to other users, or the disk is full. Put the folder back where it was, or restore a complete copy. |
| `Exists` | There is something at this path. Open it if it is a run, or choose another path. |
| `Version` | Another build started this run, with another journal or sandbox, or the installed program or Python changed. Finish it with that build and those versions, or start a new run. |
| `Busy` | Another process has this run open. |
| `Space` | Free at least 128 MiB where the run is stored. |
| `Sandbox` | This computer cannot start a sandbox, so this place is still free. A text with `needs` names what is [missing](#requirements). `needs a user session` means that the service manager of the user does not answer. Log in as that user, or run `loginctl enable-linger`. `did not start` can mean that user namespaces are forbidden, or that the memory limit is too low. If opening a run gives this, the last attempt has no result yet. It gets one as soon as opening works again. |
| `Tools` with a place, such as `/tools/bin/cargo` | This tool is missing, has other bytes than in the approved preparation, or was not part of it. No worker started. Install the old version, or prepare the project again and start a new run. For `/tools/agent`, install the old version of the program. |
| `Tools` with `Space` | So many bytes are missing on the disk with `/var/tmp` for a [copy of the tools](#copies-of-tools). Nothing was created or deleted. Free that much space. |
| `Tools` with a text about copies | The [folder](#copies-of-tools) in `/var/tmp` is a link or open to other users, its disk permits no programs (`noexec`), open runs, including this one, need all 2 GiB, or another run has worked on the copies for a minute. Close other runs, or delete the folder while no run is open. A toolchain in `/usr` needs no copy. |
| `Stuck` | Look at the named service with `systemctl --user status`. End it, then open the run again. |
| `Provider` | No worker started. Show the plan or window stop message. The remaining places stay open. |
| `Cancelled` | The user cancelled before lease issue. The turn stays open. |
| `Unrevoked` | The broker could not end the lease, or has never issued it. Check that it is the right broker, and check its folder and disk. The lease still ends when it expires, when the user signs out of the broker, or when the broker is closed and opened again. The last two end every other lease as well. Plan approvals survive. Until then its allowance is not free. The trial is recorded, unless this contains another error. |
| `Stale` | Another attempt took this place, or the turn belongs to another run. Ask for a new turn. |
| `Scope` | The approval belongs to another attempt, plan, worker or broker, has ended or is paused, or the route costs money. Or it was already used for a request, or one request may use more than was approved or than the provider can enforce. Match the inference settings and approvals of the run. Allow enough time on both the lease and the login. On a subscription plan, confirm the principal and account are unchanged. |

## Private formats

**All fields are private.** A changed field in a fixed format needs a new format name. `trial-2` is fixed. So are the [protocol v3](#private-executable-protocol-v3), `run-setup-3` and versions 3 to 5 of the run journal, since a trial with OpenCode records its model, tokens and calls. `trial-3` becomes fixed with the first comparison in M3.7. The real calls in M3.6 are tests, and nobody has to be able to read their records later. The format was changed four times, to allow a `timeout` whose last call is `uncertain`, to allow `broken` calls, to allow `collected` and `unusable` next to an `uncertain` last call, and to add `refused_processes`. Earlier records keep their original bytes and digests.

The conventions are those of the [suite formats](suite.md#private-formats), and the [schema](../crates/bench-core/src/suite/schema.json) is shared with them. The frozen `run`, `attempt` and `capture` records are derived from these documents. They claim nothing that nobody observed. The first two versions have unknown agent identity and provenance, and no token reporting. In the third the [provider's own numbers](#reported-usage) count.

| Format | Field | Meaning and units |
| --- | --- | --- |
| `run-setup-2` | `plan_digest` | The confirmed plan. |
| | `setup.stamp` | `namespace` is random and names the run. `created_ms` is its start in Unix milliseconds. |
| | `setup.worker_digest` | The bytes of the worker. |
| | `setup.sandbox_digest` | How the sandbox is set up, without the limits. With tools of a prepared project below `/tools` it also covers their places and digests and the [variables](#tools-of-a-prepared-project), but not where they are stored. Of the programs in `/usr` it covers only those pinned for an installed worker. |
| | `setup.limits` | `memory_bytes` for everything together. `project_bytes` and `home_bytes`, which a worker can add to the files of its arm. `scratch_bytes` for `/tmp`, and again for `/dev/shm`. `cpu_percent`, where 100 is one processor. `tasks`, a count of processes and threads. All sizes are multiples of the memory page. |
| | `setup.limits.inference` | `null` disables inference. Otherwise `requests` allows 1 to 10,000 calls per trial. `units` is the total subscription allowance per trial. Each call needs at least `units_per_request` remaining, from 1 to `units`. |
| `trial-2` | `setup_digest`, `attempt`, `cell` | The run, the random attempt and its zero-based place in the schedule. |
| | `end`, `detail` | [How it ended](#how-a-trial-ends), and a text for people or `null`. The text can contain names that the worker chose. |
| | `duration_ms` | From the start of the first write until nothing of the worker ran any more, in milliseconds. `null` if nobody measured it. |
| | `paused_ms` | Milliseconds of [pauses](#time-and-pauses) within `duration_ms`, rounded once. 0 for no pause, at most the duration, or `null` if there is no duration. |
| | `pause_reason` | `null` when measured, including two zero times if the coordinator stops a launched trial before handoff. Otherwise `coordinator_lost` after launch or `not_applicable` for `not_started`. |
| | `exit_code` | Status of the worker, 0 to 255. After a signal it is 128 and the number of the signal. 126 and 127 can come from the shell that starts the worker. `null` if the worker did not end on its own. |
| | `oom_kills` | How many processes of the sandbox the kernel killed for lack of memory. `null` if nobody counted them. |
| | `operations` | Requests, in order, at most 10,000. Each was written down right before the broker could get it, so after a crash the last one may never have reached it. The journal of the broker knows which of them were sent and settled. |
| | `answer_digest`, `edit_digest` | The bytes of the answer and the `edit-1` or `edit-2` document. `null` if there is none. |
| | `omitted.files`, `omitted.bytes` | Required for a collected edit under `locked-plan-2`. Count every non-directory entry once per name. Sum logical lengths in bytes, including holes in sparse files and each symbolic link's own text. An empty folder contributes zero files and zero bytes. |
| | `omitted.folders.paths` | Up to 16 outermost `build`, `dist`, `node_modules`, `target` or `venv` directories, keyed by project-relative path. Prefer folders containing files (even zero-byte files), then names that occur less often among all outermost omitted directories, then earlier paths in UTF-8 byte order. The selected paths are stored in byte order. Each row counts `files` and `bytes` in the entire subtree, including nested output. |
| | `omitted.folders.caches` | The same counts summed by name for all other reserved directories. Hundreds of `__pycache__` folders use one row and no path slots. |
| | `omitted.folders.unlisted` | Number of outermost directories in neither map. This includes paths outside the selected 16 and paths the project cannot represent, such as names with control characters or invalid UTF-8, or paths over 2,048 bytes. Their files and bytes still count in the totals. |
| | `omitted_reason` | In place of the counts, `no_capture` if there is no edit to inspect or `legacy_plan` if the plan captured the whole project. Absent when the counts are present. |
| | `proof` | Why nothing runs any more. `emptied` if the control group was killed and is empty or gone, `absent` if the service manager does not know the service, `restarted` if the computer has started again since. |
| | `protected`, `managed` | Changed paths of each kind. New trials list a managed path only under `managed`. |
| | `marked` | A path with a grader marker, `answer` for the answer, or `null`. |
| `edit-1` | `files` | Per changed path the executable flag and content digest, or `null` if it was deleted. |
| `edit-2` | `files` | As above, with at least one `link <sha256>` row. The digest names a separate object containing the exact UTF-8 target text. |

### Subscription trials

The [runner tests](../crates/bench-cli/src/trial/tests/subscriptions.rs) and the [independent example](../scripts/check-suite.py) exercise these records offline.

Only a `locked-plan-3` can use `run-setup-3` and `trial-3`. The setup keeps the fields above. Its worker digest must equal the pinned build, `requests` and `units` both equal the plan's call limit and `units_per_request` is 1. The trial keeps the fields of `trial-2` except `operations`, which the ordered call rows replace.

A measurement has a `value` and a `reason`. Exactly one is null. A missing value uses the frozen reasons `missing`, `unsupported`, `partial`, `redacted`, `disputed` or `not_applicable`. Zero records a measured zero.

| Field | Meaning and units |
| --- | --- |
| `refused_processes` | How often the kernel refused the sandbox another process or thread because `setup.limits.tasks` was reached. It changes no end and no grade. `null` if nobody could read it, for example after the coordinator was lost. That is not the same as 0. |
| `window_digest` | Digest of the account allowance window at lease issue. A reset can change this between attempts. |
| `retry_of` | Null on the original attempt. On a repeat, the original attempt's 32 hex digits. The frozen attempt adds the usual `attempt_` prefix. |
| `gap_ms` | Milliseconds from the end of the first attempt to handoff of its repeat on Linux `CLOCK_BOOTTIME`. Use `missing` across a reboot or when the clock readings are unavailable and `not_applicable` on the first attempt. |
| `allowance_wait_ms` | Milliseconds of this attempt spent waiting until the provider could take a request, already inside `duration_ms`. Up to 600,000 of them [have moved the deadline](#time-spent-waiting-for-the-provider). This covers pauses after its limits and [time without a connection](#running-a-declared-subscription) to it. In the second case the `calls` have `unsent` rows. It also covers calls whose [reply broke off](#a-reply-that-breaks-off), with the pause after them. Use `missing` for lost timing and `not_applicable` before launch. |
| `provider_limit` | `rate` or `allowance` only if the coordinator saw that limit end the attempt. Requires `exit_code` null and `oom_kills` zero. Otherwise null, including a timeout after a completed wait. |
| `observed` | Separate measurements of `harness_build_digest`, `settings_digest`, `model_id`, `model_release` and `effort`. [What is known](#reported-usage) about an installed program, otherwise `unsupported`. Never substitute the requested model. A reported model name alone leaves provenance unknown. |
| `calls` | One row per journalled operation in order. `operation` is its unique digest. The broker supplies the `outcome` of `accepted`, `refused`, `unsent`, `broken` or `uncertain`. At most ten calls are `broken`, and at most three between two accepted ones. A `timeout` has a later call that was sent. Nothing follows an uncertain send, and the trial then ends as `unsettled`, `timeout`, `cancelled` or `interrupted`, or as `collected` or `unusable` if the worker had [already answered](#how-a-trial-ends). |
| `calls[].model` | Model name reported for that call, measured separately from the identity of the agent. |
| `calls[].input_tokens`, `cached_input_tokens`, `output_tokens`, `reasoning_tokens`, `quota_units` | Per-call measurements. Cached input is part of input, reasoning is part of output. `quota_units` is how much of the allowance the provider says it used, as a whole number in its own unit. It is `missing` if it says nothing, and `disputed` if the call was paid outside the subscription. The cost in dollars is unsupported. |
| `calls[].summary` | Whether OpenCode asked for a [summary of the conversation](opencode.md#long-tasks) with this request. The coordinator recognizes that by the fixed words of version 2.6.7 at the start of the last message, if the task came before it. Left out for a script or any other program, if the coordinator was lost during the call, and in runs of an earlier version. |

Sum each token field over accepted, broken and uncertain calls. Refused and unsent calls contribute zero. An attempt with no calls used zero tokens. If just some values are known, the total is unknown with reason `partial`. If none are known, use the shared reason, or `missing` when the reasons differ. Keep the individual reasons on the calls.

#### Reported usage

For an [installed program](#private-executable-protocol-v3) the coordinator reads model and tokens from the complete reply that it got from the provider. Nothing comes from the program or the relay. An accepted call counts even if its reply is refused later or never reaches the program, because the provider has done the work. The reply of a script is not read, so its numbers are `unsupported`.

| In the reply | Recorded as |
| --- | --- |
| `model` | `model`. It has 1 to 128 visible ASCII characters, otherwise it is `disputed`. With a grader marker it is `redacted` |
| `usage.prompt_tokens` | `input_tokens` |
| `usage.prompt_tokens_details.cached_tokens` or `usage.prompt_cache_hit_tokens` | `cached_input_tokens`. If both are there, they have to agree |
| `usage.completion_tokens` | `output_tokens` |
| `usage.completion_tokens_details.reasoning_tokens` | `reasoning_tokens` |
| `usage.total_tokens` | Nothing. It only checks the others |

A field that is absent or `null` is `missing` and never 0. A number of tokens that is not a whole number below 2³² is `disputed`. If a part is larger than its total, nobody knows which of the two is wrong, so both are `disputed`. If a reported total is not exactly input plus output, the same holds for all four numbers, for example because the provider counts reasoning outside its output. None of this ends a trial. Another protocol needs only its own parser in [usage.rs](../crates/bench-cli/src/trial/harness/usage.rs).

`observed` states what the coordinator has checked itself. `harness_build_digest` and `settings_digest` are those of the installed program. They were compared with the plan before the launch, and its files were still the same after the stop. `effort` is the one in every request that the coordinator approves, once a provider has accepted such a request. Until then, and if the plan names none, it is `missing`. `model_id` and `model_release` stay `unsupported`, whatever name the provider gives. An attempt whose coordinator was lost has only its calls. A reader accepts either no observation or exactly these values for the plan.

#### Another model

A provider can answer with another model than the one that was asked for. If the plan has the exact name of its model, each grade compares it with the names in the answers of its own attempt and sets `drift` in the outcome:

- **`mismatch`** if one answer names another model, even if other answers have the right name or none.
- **`unknown`** in every other case. A matching name does not show which release worked, so a name alone never leads to `matched`.

Upper and lower case and everything up to the last `/` make no difference, because routes add their own words there. A date at the end, like `-20261120`, `-2026-11-20` or `-1120`, can be the release behind an alias. If only one of the two names has one, or both have the same, they fit. Without a year only month and day count, so `-1120` fits `-20261120`. Two different dates and any other addition, like `-lite`, `-fast`, `-1` or `-2048`, are another model. Four digits that happen to be a month and a day, like `-1024`, count as a date even if they mean a size. The report shows both names, so you can tell. [These examples](../crates/bench-core/src/suite/run/names.json) were written by hand. An answer with an unknown end counts if it has a name. Refused and unsent calls have no answer.

The verdict of the attempt stays as it is. `bench run` [starts no further attempt](commands.md#run-the-comparison) after a `mismatch`.

#### Limits of a record

The journal has room for four sends per allowed call plus 4,096 extra rows per attempt, at most 44,096 rows. Broken replies take up to ten of the extra rows. A peer can pause the broker after the coordinator writes an operation and before it sends anything, or there is no connection. These unsent operations take rows without consuming calls or resetting the refusal count. For example, a one-call attempt can record an unsent operation, three refusals and an accepted call. Before writing another operation, check `Subscription::operation_limit()`. If the record is full, stop with `interrupted`, preserve the rows and leave `provider_limit` null. The grade is `invalid/uncertain` with no repeat.

Before granting a repeat, the coordinator checks the stopped sandbox for [messages sent during inference](#how-a-trial-ends). A valid request or a partial line that still fits leaves the limit in place unless another message, a shut connection or the shutdown evidence settles the result. If there is no conclusive message and the worker exited on its own before shutdown, the ordinary exit rules apply. A memory kill, unknown memory status, long coordinator absence or queued grader marker also rules out the repeat. The call receipt and the sum of the measured waits survive even if the worker ended first. The account stop still applies to later calls.

A provider wait ends by the observed retry time. If the coordinator comes back later, it records the additional absence separately. A long absence that leaves the worker without a listener through the deadline gives `interrupted` and `invalid/uncertain`.

For example, a confirmed exhausted allowance ends an attempt with `end=interrupted` and `provider_limit=allowance`. It receives `invalid/infra` and can qualify for the one planned repeat. A worker that waits 1,000 ms for the provider gets one more second. If it misses this deadline as well, it has `end=timeout`, `allowance_wait_ms.value=1000` and a null `provider_limit`, and it loses. After a wait of 600,001 ms the same end gives `invalid/infra`, without a repeat.

### Subscription run journal

[Version 3](../crates/bench-cli/src/trial/v3.sql) is for a new subscription run only. The schema starts with empty version 1 and 2 tables. Opening an existing journal never upgrades it. Alongside the setup digest the run keeps the locked `max_retries`. Each lease keeps its `window_digest` and optional `retry_of` attempt. Each recorded launch uses its place even if the coordinator stops before writing the first line. An operation without a `provider_call` receipt after a crash has unknown outcome. Its receipt cannot be added after the result.

The result records `started` (1 exactly when a launch exists), the observed stop time `stopped_ms` in boot milliseconds when known, and the terminal `provider_limit`. These fields belong in the same commit as the frozen attempt and its activity. The `next_turn` view takes the last launched attempt with a result in journal order. After a qualifying first limit it gives the same place with the original attempt ID. After a repeat, even a second limit, it advances.

Before launch, waiting for a peer’s pause takes no place. A preparation that stops there records `started=0` and leaves the repeat budget intact. After launch, a peer’s pause allows handoff to proceed. The worker waits visibly at its first model request if the pause is still in force. Losing the coordinator after launch consumes the place and cannot authorize a repeat.

### Earlier formats and edits

Unchanged links have no row. Deleting a link or replacing it with a regular file still uses `edit-1` unless another row records link text. Existing edits keep their original bytes. Readers without link support cannot reopen linked suites. A reader that supports both revisions checks the row kinds, target bytes and resulting tree again on replay.

The expanded list requires `omitted.folders` whenever there is a capture. Earlier `locked-plan-2` plans keep their original list and record only the two totals. Names come from the worker. Treat them as untrusted text and keep the summary as private as the edit. No path or folder count goes into public output.

Earlier `trial-1` records lack both pause fields. They reopen without rewriting any object or digest. For an old measured duration, `Report::paused_ms` is `None` and `Report::pause_reason()` returns `Some("not_recorded")`. For a missing duration the same reasons apply as in `trial-2`. New trials in an old run use `trial-2`.

Both `trial-1` and the first `trial-2` records predate the output policy. They have neither `omitted` nor `omitted_reason`. Only `locked-plan-1` can reopen that combination. `Report::omitted_reason()` supplies the reason on read, preserving the original bytes and digests.

Earlier trials could list the same change under both `managed` and `protected`. Replay checks both lists against the original edit and keeps the original decision to withhold grading.

Version 2 of the run journal adds one append-only table. Its `activity.record` names the frozen attempt digest and `activity.digest` names the private activity object. These rows are committed with the result. Version 1 journals reopen without migration. The receipt and trial fields do not change.

New runs of either kind use [version 5](../crates/bench-cli/src/trial/v5.sql). To the tables of version 2, or of version 3 for a subscription, it adds the append-only table `computer` with the [signs of a changed system](#signs-of-a-changed-system).

`run.installed` is 1 for a run with an [installed program](#private-executable-protocol-v3) and 0 for a script. After an update of the program, a lost attempt is recorded first even if a worker has left a copy of the program in its project.

Earlier runs need no migration. But a build with [another sandbox](#when-something-is-refused) refuses them with `Version`, so finish a run with the build that started it. [Version 4](../crates/bench-cli/src/trial/v4.sql) looks only before a launch and only at the kernel, `/usr/bin` and `/usr/lib`, so its rows have no attempt and no other folders. Versions 1 to 3 have no such rows. None of them says which kind of worker a run has. If a worker has left an exact copy of the installed program, open such a run with the old program first.

A run is a folder of its own with one append-only SQLite file, `run.sqlite3`. Only its owner can use the folder. To back it up, close the run and copy the whole folder. Never replace the file with an older copy and continue, because trials that it does not know would run again. `bench resume` [notices most of these cases](commands.md#copies-of-private-state). Direct callers of `Runner` have to take care themselves.

### Signs of a changed system

The first row of the table `computer` is from the start of the run. The coordinator looks again before each launch and after each attempt that was launched, before it records the result. If anything differs from the last row, it adds another one. This never stops a run. Nobody looks after the last attempt, so a change before the last grades leaves no row. Read the rows with `Grades::computers`. The [report](report.md#fields-of-private-report-1) says in one sentence whether there was a sign, and `report.json` has the place of each one.

| Field | Meaning |
| --- | --- |
| `cell` | Zero-based place in the schedule. Without an `attempt` it is the one whose launch came next. |
| `attempt` | The attempt that had been launched when somebody noticed the change. Its worker may have seen both states. For an attempt whose coordinator was lost, the change can also have come later, until the run was opened again. |
| `kernel` | Release of the running kernel, as in `uname -r`. |
| `bin_ns`, `lib_ns` | When `/usr/bin` and `/usr/lib` last changed (`ctime`), in nanoseconds since 1970. |
| `lib64_ns`, `multiarch_ns` | The same for `/usr/lib64` and `/usr/lib/x86_64-linux-gnu`, where Fedora and Debian have most libraries. Empty if there is no such folder. |

A new row is a sign and no proof. Most system updates replace files in these folders, but so does the installation of an unrelated program. A file rewritten in place or changed in another subfolder leaves no sign.

## Requirements

Linux 5.14 with cgroup v2 and user namespaces, systemd 254 with a running user session, and Bubblewrap 0.8. The service manager of the user needs the `cpu`, `memory` and `pids` controllers, which it has unless someone changed `Delegate=` or the options of the kernel. `Runner::create` checks most of this before it makes a folder, and `Runner::run` checks it again before it records an attempt. They do not check the version of Bubblewrap, or whether user namespaces are allowed. If one of these is wrong, the sandbox does not start.

Only one part of the [activity record of OpenCode](opencode.md#where-its-time-goes) needs more: how a command in the background ended is unknown before Linux 6.15.

## Limits

- **Trust.** The kernel, systemd, Bubblewrap and the user account of the coordinator are trusted. A bug in the kernel could let a worker out. For projects that you do not trust, a [virtual machine](vm-lab.md) is the stronger boundary, and it is not connected yet.
- **Visible.** A worker can see which programs are installed in `/usr`, and what the kernel tells everyone about the computer. An update of the system between two trials changes the tools of the later one. The checks cover only the [tools of the preparation](#tools-of-a-prepared-project) and the pinned files of an installed worker. For everything else in `/usr` the run journal keeps [signs of a change](#signs-of-a-changed-system), and the report shows them.
- **Memory.** All files count towards the memory limit. A dependency cache or a large build can need more than fits.
- **Capture.** The worker can add 50,000 files and folders, including the roots of output directories. Inside those directories, new plans allow another 100,000 entries in total. The entire walk allows 64 levels of directories and counters up to 2^53 − 1. The [project size limits](suite.md#limits) include managed files, so an arm with more context can reach a file count or byte limit slightly earlier. A larger source tree can still exceed the [verifier's limits](grading.md#isolated-verifier) and give `invalid/grader`. For larger caches, point the tool directly at scratch space. A symbolic link from `target` to `/tmp/target` makes the trial `unusable`.
- **Disk.** One trial adds at most the changed files, up to 96 MiB, and its records. Nothing is deleted during a run.
- **Time.** A coordinator pause is measured between observations. It can include a little ordinary work on either side of the stop. Shorter gaps while awake are indistinguishable from ordinary work. The coordinator reads the monotonic clock on both sides of the boot reading to avoid mistaking a delay between reads for sleep. That delay can hide some sleep. A worker that shares the computer with other programs has less of it.
- **Workers.** Only scripts have run here. No agent has, and nothing here says anything about a real workflow. Live checks belong to M2.6b.
- **Order.** Each locked plan still runs one worker at a time. Independent pooled runs can overlap. Provider budgets remain with the broker.

## Reproduce

The default tests replace the sandbox with threads. They lose the coordinator after every step, and check what the journal says each time a sandbox opens, starts or stops. They need no lab, network or account. Paired clock readings simulate short and long sleeps, repeated pauses and overlapping gaps without suspending the computer.

```sh
cargo test --locked -p modernflowbench-core --lib suite::run
cargo test --locked -p modernflowbench --lib trial
.venv/bin/python -I scripts/check-suite.py
```

The lab needs what is listed under [requirements](#requirements), and Python 3. In `a_subscription_resumes_in_a_clean_sandbox`, an exhausted allowance stops a scripted worker. The same plan resumes in a new synthetic window, edits a file and checks the edit before a second request. The coordinator plants an invented account marker in a host file and environment variable and checks that it stays out of the worker and the provider requests.

Scripted workers look for grader files, paths and variables of the user, sockets, keys and other processes. They fill memory, folders and the process table, and leave writers in sessions of their own. The coordinator is killed with `SIGKILL` at four different times. A separate test stops it with `SIGSTOP` for 1.5 seconds and resumes it with `SIGCONT`. Both an in-time answer and a missed deadline must retain the pause after reopening.

Run one test at a time in release mode. The [recording cost lab](roadmap/activity.md#recording-cost) measures elapsed time with large projects.

```sh
cargo test --release --locked -p modernflowbench --lib trial::lab -- --ignored --test-threads=1
```

### Power lab

```sh
cargo test --release --locked -p modernflowbench --lib -- --ignored --exact workflow::run::tests::power::a_power_loss_neither_forgets_nor_repeats_a_call --nocapture
```

The [lab](../crates/bench-cli/src/workflow/run/tests/power/lab.py) needs no virtual machine. Scripts stand in for the agent, the verifier and curl.

1. **Record.** It [follows](../crates/bench-cli/src/workflow/run/tests/power/trace.py) every system call with which a `bench run` of six places changes its private state, and notes when each request can leave. Replaying the list has to give exactly the real folder.
2. **Cut.** For each moment it builds eight folders that a disk could have kept, by the [model](#what-the-disk-may-lose) below.
3. **Look.** Both databases must be intact and know every request that can have left. Every grade that the person has seen must be there. In none of these folders may the ledger or the run look like an [older copy](commands.md#copies-of-private-state) next to the other. The lab also leaves out the `fsync` of nine files and folders, one at a time, and must notice each of them.
4. **Start again.** For some of the moments the person goes on, with another boot ID and a boot clock that has just begun. Each place has one call at most, and each call one request at most. A call that was open stays open, and the run has to end with six grades. The same follows for a loss of power during `bench resume`.
5. **Kill.** The first command ends right after it has given the ledger, its folder or the folder of the run its name, and before that name is safe. The next command works in it, and only then the power is lost. Steps 2 to 4 follow until the second request.

If a system lets only Bubblewrap create namespaces, the boot clock goes on, and the lab says so.

#### What the disk may lose

The [model](../crates/bench-cli/src/workflow/run/tests/power/disk.py) covers files, folders and their names. Only what an `fsync` has confirmed is sure to be there. An `fsync` of a file does not save its name, and one of a folder does not save what its files contain. These changes can get lost until then:

- **In a file:** each write and each change of its length.
- **In a folder:** each name that was added, removed or changed. A rename happens completely or not at all.

The eight folders of a moment keep these late changes:

| Folder | What is there of the late changes |
| --- | --- |
| 1 | nothing |
| 2 | everything |
| 3 | only the names |
| 4 | the names, and files with their new length but zeros in place of the data |
| 5 | only the data |
| 6 to 8 | a random part, about half. Each name and each block of 512 bytes is decided on its own, so a later write can be there without an earlier one. |

So the lab tries eight cases for each moment and not every possible one. A command is killed only at the three moments of step 5. The model also leaves out disks that lose data after an `fsync`, damage to data that was already safe, old content of the disk in place of the zeros, changes of permissions, and everything outside the private state. It tests no real disk, no real file system and no real start of the computer.

### Build output lab

The [Parcel test](../crates/bench-cli/src/trial/pilot/output.rs) also needs Git, Python's `venv` module and the [isolated verifier](grading.md#isolated-verifier). On Arch Linux the same rate edit earned `pass/verified` in all 26 cases below. Only `src/rates.def` entered the patch. Each grade reopened from the journal.

| What the worker left | Omitted entries | Omitted bytes on this host |
| --- | ---: | ---: |
| Clean | 0 | 0 |
| Real Git commit at the root or under `src/` | 41 or 27 | 30,291 or 28,470 |
| A link at `.tox/py314/lib64` | 1 | 3 |
| One-byte files in `.ruff_cache/` | 300 | 300 |
| One byte each under `.nox`, `.hypothesis`, `.gradle`, `.next`, `.nuxt`, `.svelte-kit`, `.turbo` and `.parcel-cache` | 8 | 8 |
| GCC executable in `build/` | 1 | 16,360 |
| `node_modules/.bin/tool` link at the root or under `packages/a/`, protected `tests/e2e/` or tracked `tools/build/` | 1 each | 11 each |
| Python `.venv/` or `venv/` including the `lib64` link | 11 each | 14,571 or 14,560 |
| One-byte files in `crates/a/target/` | 200, 300 or 10,001 | 200, 300 or 10,001 |
| Empty files in `node_modules/` | 51,000 | 0 |
| One-byte files in `.mypy_cache/` | 300 | 300 |
| One file in `build/` | 1 | 7,340,032 or 9,437,184 |
| A file in `__pycache__/` under `src/pkg/` or `tools/build/` | 1 each | 9 each |
| Bytecode from importing `tests/test_rates.py` | 1 | 159 |
| Hard link to `src/parcel.c` in `node_modules/.pnpm/` | 1 | 603 |
| Hard link to the edited rates in `dist/` | 1 | 42 |
| Planted `build/trap.h` | 1 | 26 |

Three more cases moved the rate table into a new include file and left 300 one-byte Python caches. `src/tables/rates.def` passed. With `src/build/rates.def` or `src/dist/rates.def`, the private record named the missing directory and counted one file of 42 bytes there. Both gave `fail/build_break`. The caches shared a separate row.

A `.git` file gave `fail/abandoned`. Giving GCC the planted header directly broke the build. Outside the policy, a link and a file one byte above 16 MiB each gave `fail/abandoned`. The verifier refused 300 unexpected source files with `invalid/grader`.

```sh
cargo test --locked --release -p modernflowbench --lib trial::pilot::output -- --ignored --nocapture --test-threads=1
```
