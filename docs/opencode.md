# OpenCode in the sandbox

[Settings](../crates/bench-cli/src/trial/harness/opencode.rs) · [Relay](../crates/bench-cli/src/trial/harness/relay.py) · [Lab](../crates/bench-cli/src/trial/harness/opencode/lab.rs) · [Protocol](trials.md#private-executable-protocol-v3)

The controller can run the installed OpenCode 2.6.7 as the worker of a trial. [`bench run`](commands.md#run-the-comparison) starts it. The labs answer it with scripted replies. In the [first real run](remote.md#the-first-real-run) it also worked with a real model.

Use `Installed::opencode` on the program before `Runner::create_installed` or `Runner::open_installed`. It accepts exactly one build for Linux x86-64 (SHA-256 `cff1806e924875ca92d97f15c9c50d3a61c85a8d7d5a6a5f1d5ab3e82ccab9f1`, the one in Arch package 2.6.7-1). Another build can print other events or send other requests, so it needs its own check first ([#96](https://github.com/IvanDuran02/ModernFlowBench/issues/96)).

## Compared with an ordinary start

OpenCode runs once per trial as `opencode run --standalone --format json --title trial` in `/work`, with an empty home folder apart from the files of the arm. The controller writes all settings. They never come from the user's own OpenCode, and they are the same in every arm.

| Setting | Here | Ordinary start | Can it change a result? |
| --- | --- | --- | --- |
| Instructions | `AGENTS.md` of the project, otherwise its `CLAUDE.md`. Also those in subfolders and in the home folder | The same files | No. The first requests were identical, except that a linked `AGENTS.md` is named by its target |
| Project settings, agents, commands, plugins, skills | Off, and refused in an arm | [Loaded](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/config.mdx) | Yes, so nothing is left out silently |
| Compaction | [On](#long-tasks), but never ahead of time in the background. `keep` and `buffer` are what this version does by itself | [On](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/compaction.mdx), also in the background | Hardly. In the background it asks for a summary before it needs one, and may never use it. That would cost a call. Above 1,200,000 tokens [it starts earlier](#long-tasks) |
| Tools | `read`, `glob`, `grep`, `shell` and `edit` with `write`, or `patch` for [GPT-5 and later](#model-and-effort) | [Also](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/tools.mdx) web, questions, subagents, skills and MCP | Yes. The sandbox has no network and nobody can answer |
| Permissions | These tools may do everything, also outside the project | [Some actions ask first](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/permissions.mdx) | Only where somebody would say no. The sandbox is the limit |
| Title of the session | Fixed | A second request to the model writes it | No, and it saves a call |
| Time limits for a reply | Off | After a while OpenCode asks again | No. The trial has its own deadline, and a slow reply is not paid for twice |
| Snapshots | Off | [On](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/snapshots.mdx), for undo | No |
| Updates, sharing, model list | Off | Uses the network | No |

OpenCode also offers `opencode_worktree_remove` although no rule allows it. In the lab it refused the project, a subfolder and `/tmp`, and left them intact.

An arm with OpenCode settings, agents, commands, plugins or skills is refused before a run exists, with `Config("OpenCode settings or skills in an arm")`. This covers `opencode.json`, `opencode.jsonc`, `.opencode/`, `.claude/skills/`, `.agents/skills/` and, in the home folder, everything of OpenCode except its `AGENTS.md`. Mark such a component as `blocked_host` in the [profile](suite.md) and accept a `portable` comparison, or keep it out of the comparison.

## Model and effort

`Installed::opencode` takes the provider's own name for the model, such as `deepseek-v4.1-flash`. OpenCode gets exactly this name, and a request with any other name is refused. The name may have letters, digits, `.`, `_`, `-`, `/` and `:`. Anything else is refused with `Config("model name")` before a run exists. With a `#`, for example, OpenCode never sent a request.

A plan cannot hold every name, so its `model_id` is a label. `harness::model_id` makes it: lower case, with `-` for `.`, `/` and `:`, up to 64 characters and a letter first. `deepseek-v4.1-flash` becomes `deepseek-v4-1-flash`. Two models can have the same label. The settings digest pins the exact name, and a run does not open with another one. Compare names, never labels.

The name also decides the tools and the field for the token limit, without regard to capitals, as in OpenCode. A name with `gpt-` gets `patch`, unless it has `oss` or `gpt-4`. A name with `deepseek` gets `max_tokens` instead of `max_completion_tokens`.

The effort of the plan is in every request as `reasoning_effort`. If it is `null`, none is set and the provider decides. OpenCode adds no effort of its own then, and a request that has one is refused.

## Long tasks

Once the conversation fills most of the model's window, OpenCode asks the model for a summary and goes on with that and the latest text. It starts when 15% of the window is left. From a window of 32,000 tokens on, it starts with 16,000 tokens left at the latest. The size of the window is `context_tokens` in the [agent file](commands.md#the-agent-file-agent-preset-1). A wrong number there starts this too late or too often, and in a window below about 32,000 tokens it can happen every few steps.

- **A summary is a call like any other.** It counts toward the cap on calls and runs against the deadline. The coordinator records it before it leaves. It uses the same model and effort.
- **With little room left, OpenCode asks for a shorter answer,** and for a summary without offering tools. The coordinator allows any output limit from 1 up to the approved one and passes on what was asked for.
- **A summary without the required headings** gets a second try. If that fails too, OpenCode exits with 1. It does so at once if a summary stops at the token limit. The trial ends as `exited` with the detail “no answer after a summary of the conversation”, which counts as a failure of the arm.
- **The number of summaries** is in the [report](report.md#fields-of-private-report-2) as `summary_calls`. OpenCode does not report them, so the coordinator recognizes the fixed words with which version 2.6.7 asks. The first message of a request is the task and never counts, whatever it says.

**A request can have up to 8 MiB,** and a longer one ends the trial as `refused`. `context_tokens` can be 1,200,000 at most, so that there is room for 8 bytes per token until a summary starts. Code has about 4. Use 1,200,000 for a model with a larger window. Then OpenCode starts a summary earlier than in an ordinary session.

One step can still add so much that the next request no longer fits into the window. OpenCode only learns that from an error of the provider, and nobody knows whether such a call was paid. So the run stops, in the same way in every arm, and `bench run` says that the provider does not accept the request. Compare `context_tokens` with the provider's page about the model. A smaller number leaves more room, but needs a new plan. Going on after such an error is [#235](https://github.com/IvanDuran02/ModernFlowBench/issues/235).

## Answer and calls

The answer is the text of the last step, after all work in the background. OpenCode has to exit with 0 after a step that ended normally, or that stopped for a call without having one. After a step with a call it always goes on, so if another step is missing, the output is incomplete. Everything else follows the [table of endings](trials.md#private-executable-protocol-v3). Output that the relay cannot read counts as `broken_exchange`, so the trial is invalid and neither a loss nor a pass.

| What the model does | What OpenCode does |
| --- | --- |
| Calls `bash` | Runs it as `shell` and says so. The history keeps `bash` |
| Calls another unknown tool, or sends arguments that are no JSON | Reports the mistake to the model, which can go on |
| Calls a tool with a name over 64 characters, or without a name | Repeats a long name, which the coordinator refuses (`refused`). Without a name it exits with 1 (`exited`) |
| Stops with `tool_calls`, but calls nothing | Exits with 0, after its work in the background. The text of this step is the answer, and the edit is graded like any other. Without text the trial ends as `protocol` like any empty answer |
| Replies with nothing, stops at the token limit or gives an unknown reason for stopping | Asks again. After three replies without an answer or without an end it exits with 1 |
| Starts a command that takes longer than its limit | Moves it to the background, waits for it before it exits and tells the model the result |
| Leaves a process behind | Does not wait for it, even if the process holds the output open |

OpenCode does not wait for a call in the background, such as the one for a title. With the settings above it makes none. If one is open at the end, the answer [still counts](trials.md#private-executable-protocol-v3), and a call that was not passed on by then is not made.

Each call that is made counts like any other. The coordinator approves the names of tools that OpenCode offers. A name in the history is only a report, so any name of 1 to 64 letters, digits, `_` and `-` may stand there.

## Where its time goes

The [activity record](roadmap/activity.md) shows how long the agent spent on checks, on other tools and with the model, and whether the last check passed. The coordinator sees only the model calls. The rest comes from the events of OpenCode, which the relay turns into an [activity report](roadmap/activity.md#how-the-library-handles-a-report). All of it is a claim from inside the sandbox. It never decides a grade, an ending or an answer.

| What happened | What the report says |
| --- | --- |
| A tool is over | Its start and end by OpenCode's clock. Both must lie between the reply that asked for it and the event. If they do not, or if the clock of the computer was set in between, its time is unknown |
| A command exits with 0, or with 1 to 125 | `passed`, or `failed` |
| It is killed, exits with 126 or more, or OpenCode could not start it | `unfinished`. A check did not come to a result |
| It runs in the background, or moves there | It runs until its process ends. The kernel says how, with the same meaning as above. OpenCode tells it only in a message to the model, which the command could imitate, so the relay does not read that. This needs [Linux 6.15](https://github.com/torvalds/linux/blob/v6.15/include/uapi/linux/pidfd.h) or newer (`PIDFD_INFO_EXIT`). On an older one the outcome of these commands stays unknown |
| OpenCode may have stopped it, because it has `background` and a `timeout` and ran at least that long | `unfinished` if a signal ended it. Otherwise unknown, because a program can answer the signal with 0. This begins 0.1 seconds before the limit |
| It still runs at the deadline or a cancellation | `running`. Until its end OpenCode says nothing about it, so the relay looks for its process among those that OpenCode started, first half a second after the reply. It counts as unfinished until the stop |
| The model calls a tool that does not exist, or `shell` without a command | Nothing, because nothing ran |

OpenCode repairs some calls before it runs them, but its events show what the model wrote. So the relay repeats this: `bash` and `Bash` are `shell`, `cwd` is the folder if there is no `workdir`, and arguments can be a text with JSON.

The relay writes the report anew after each change, because a deadline comes without a warning. A fault in it removes the report (`not_reported`). It never costs the answer. At the end of the program it has one second to finish, and up to one more for the outcome of commands in the background that have just ended. If that is not enough, the report is removed too, because an old one would look complete.

Some things stay unknown or can mislead:

- The outcome of `cargo test | tail`. OpenCode knows only the status of the whole line.
- Everything after a command without a known end, unless another tool ran at that moment. Whenever OpenCode and the relay contradict each other, nobody picks one of them. The same happens to a command that was asked for less than half a second before the deadline, and to several at once if only some of them still run and the relay cannot tell which.
- A command in the background that is over before the relay has read that it moved there.
- A command that moves to the background while 512 others run there. The relay keeps a file open for each one that it watches, and it needs the rest of its 1,024 for the requests of OpenCode.
- A command in the background whose first thread ends itself just before another one ends the program. The kernel can then tell the code of that thread, which may be 0. We know of no check that does this.
- One folder with two names, such as `~` or a link. A second check there does not count as a repeat.
- A process that a command leaves behind on its own. OpenCode ends the others together with their shell. Its time counts as idle, and nothing shows that it changes a file.
- The start of OpenCode, about one second, counts as idle.
- Calls in one reply run at the same time. A check next to an edit has no clear version, unless no file changed.
- The report is in `/tmp`, in every arm. An agent that looks there finds it, and could change it.

## Needs

- The [requirements for trials](trials.md#requirements) and ripgrep as `/usr/bin/rg`. Without it, OpenCode's `glob` and `grep` fail in the sandbox, because they cannot download it. `Installed::opencode` refuses such a computer.
- About 22 MB of `/tmp` and 1 to 4 MB of the home folder for OpenCode itself. In the lab 512 MiB of memory, 96 processes and threads and 64 MiB for each of these folders were enough, without a compiler and with up to five commands at once. With eight in one reply, the process that starts all commands of OpenCode stopped every time, and with it their results.
- For eight commands at once, two of them with a compiler, the limits of the [example file](commands.md#the-agent-file-agent-preset-1): 2 GiB of memory, 512 MiB for new files, 1,024 processes and threads. A project with many packages [needs more](trials.md#processes-and-threads). If an agent reaches a limit, the [report says so](report.md#limits-of-a-run).
- For a request of 8 MiB, which only a very wide window reaches, the relay takes up to 105 MiB more for a moment.
- About one second until the first request.

## Reproduce

The ordinary tests use a stand-in that prints the events of OpenCode. The lab needs the real program and never contacts a provider or reads your settings:

```sh
cargo test --locked --release -p modernflowbench --lib -- --ignored --test-threads=4 harness::opencode::lab
```

Set `BENCH_TEST_OPENCODE` if the program is not `/usr/bin/opencode`. The lab edits with both kinds of tools, runs a failing command and answers. It also covers a program from a home folder, unknown tools, processes left behind, idle connections, also after the end, a deadline, a cancellation, three signals during an open call, replies that OpenCode cannot use, that [broke off](trials.md#a-reply-that-breaks-off) or that stop for a call without having one, and an end while the call for a title is open, late or only half sent. Seven trials check the [record of its time](#where-its-time-goes): failing, passing and repeated tests between edits, tests that move to the background, that the deadline or OpenCode cuts off, or that run while the process that starts all commands is gone, and calls that OpenCode repairs. Models with a dot, a slash, a colon and capitals in their name are asked for by exactly this name, with and without an effort. One runs eight commands at once, two of them with a compiler, at the limits of the example file, and again with too few processes, which the record has to show. One trial on a subscription plan checks that the stored run has the model, tokens and calls of the script and nothing else ([reported usage](trials.md#reported-usage)).
