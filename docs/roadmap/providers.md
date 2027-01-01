# Providers, subscriptions and T3

[Roadmap](README.md) · Acceptance contract, tested with fakes in M2 and live in [M3](README.md#m3-work-packages) · [Frozen CLI](../../plan/m0/04-cli.md)

**Reuse the user's selection and supported sign-in. Start a fresh session for every independent attempt.** T3 Code is a launcher and orchestrator. Codex is one possible harness. The service, model, effort, billing route and context sources are separate choices. Benchmarking an executable directly answers a different question from benchmarking the complete T3 workflow.

## Feasibility tests

Begin M2.0 by reviewing each provider's current authentication and billing documentation. Record the source and review date. A fake provider can test the refusal path but cannot qualify a real subscription.

M2.0 should try the following layouts with synthetic credentials, a fake service and planted markers. Start with a trusted harness and a remote tool executor. Accept a layout only after demonstrating confinement. Keep the enhanced adapter closed if all fail.

| Layout | Test that can rule it out |
| --- | --- |
| Trusted harness with remote executor | Show every shell, edit, file read, plugin, hook, MCP tool, search and child operation is confined or disabled. A single local bypass fails. |
| Confined harness and separate worker | Give only the harness access to the supported account connection. Prove the worker cannot read its state and the harness cannot execute project code in its own boundary. |
| Worker with an inference proxy | Require a supported delegation protocol, private broker and bounded calls. Reject credential forwarding or a change in billing route. Record any change to the normal tool loop. |

For each layout record build, auth modes, enforcement granularity, reachable tools, session reset, identity and usage evidence, cancellation, differences from the selected workflow and remaining unknowns. Include a failing test for each required boundary. Separate a provisional design choice from live approval. M2.6b must repeat the relevant checks through the actual provider before use.

## Selection and permissions

1. **Resolve without inference.** An explicit trusted preset wins, then an authenticated launcher handoff, then an interactive choice. With no selection in CI return `2 approval_required`. A shell launched from an editor proves nothing about the active thread. Never infer selection from process names, a recent conversation, a checked-in config or the first key found in the environment.
2. **Negotiate capabilities.** Use a versioned, size-bounded protocol. Require a trusted installation and pinned adapter identity. Record supported, unsupported or unknown per feature and how each was checked. Detect auth presence through a supported local status interface. Mark unavailable checks unknown. Plain doctor, discovery and planning perform no remote account probes or inference.
3. **Preview before disclosure.** Show executable and version, requested and resolved mode, retained instructions, private scope exclusions, provider destination, potential quota draw, spend cap and unsupported comparisons. Treat all visible code, tool output, prompts and restored memory as potentially sent. Exclude secrets at source. Stop for unresolved sensitive material. Keep installation, dependency downloads, provider visibility, inference spend and later publication independent.
4. **Bind authority.** Store revocable grants outside the checkout. Bind the plan digest, operation, local principal, provider instance and account binding, destination, permitted data, model controls, deadlines and cap. Recheck before each mediated request and on resume. An opaque harness turn requires a provider-enforced grant for the whole turn, including all hidden calls. An outer process wrapper cannot attest to internal requests. Refuse metered routes with only local attempt-level control. A changed route, account, binary or widened scope requires a new plan and authorization. A token refresh for the same verified binding can continue.
5. **Launch and observe.** Issue one short-lived lease for one attempt. Start with a new context and pass only the frozen task, allowed context and mediated tools. Collect trusted events through a separate channel. Compare requested, resolved and observed settings at startup and throughout the run. Revoke the lease at stop.

### Routes to test

| Route | Low-friction path | Limit to demonstrate |
| --- | --- | --- |
| T3 selection import (`selection_import`) | First offer provider alias, model and options for confirmation as a trusted preset. ModernFlowBench starts the harness. | Agent-relayed values remain declared even after confirmation. Leave missing effort and service tier unknown. Label the result with the actual harness. |
| T3 execution (`t3_execution`) | A future T3-side integration would start the fresh session with T3's own instructions and tools through a controlled connection. | Require independent fresh sessions, scoped authentication and confined tools. A fork, resumed chat or shared worktree cannot prove these. |
| T3 using a signed-in CLI | Use the supported CLI sign-in through its trusted adapter. Show which connection will actually serve the request. | If the T3 and CLI routes differ, offer the CLI separately. Never label a terminal run as the T3 experience. |
| Standalone enhanced harness | First OpenCode, then Codex, both with structured lifecycle and usage events. Let its supported login flow handle missing or expired auth outside the repo. | A fresh session ID alone cannot prove absence of global instructions, memory, plugins, retrieval or persistent tools. |
| Generic noninteractive executable | Trusted preset pins executable, argument array, working directory, prompt via stdin, timeout and output protocol. No shell interpolation. | Run untrusted executables inside the worker with no credentials. Self-reported identity stays declared. Require mediated inference or provably free offline operation. |
| API, enterprise proxy or local inference | Bind a selected endpoint and credential reference in trusted settings. Allow a local service on a scoped channel. | Verify routing, charge policy and shared state. Reserve local inference RAM and accelerator capacity. No automatic switch between subscription, credits, API and local models. |

Automatic import depends on a launcher-owned bridge and an authenticated local protocol. No such API is assumed. Require a single-use reference bound to user, project, nonce and expiry. Reject forgery, replay, expiry and cross-project substitution. Neither this bridge nor full T3 execution blocks a confirmed standalone preset.

These are integration targets. An adapter can support only part of the table. Publish a tested matrix by launcher, harness build, provider route, auth mode and platform. Repeat probes when any dependency or permission changes. A new model on a supported route should need a capability check and evidence, without changes to the scoring engine.

## Keep authentication outside the experiment

The controller owns policy and the budget ledger. A trusted adapter outside the checkout holds the supported provider connection. A supervisor runs project tools in [disposable environments](environments.md). Permit only typed, bounded requests tied to the active lease, selected endpoint and remaining allowance. Block arbitrary proxying, ambient host tools, uncontrolled child calls and direct worker egress. Treat model-generated actions as untrusted even inside an authenticated harness.

Keep raw credentials, cookies, sign-in files and refresh tokens out of workers, project volumes, argv, telemetry, reports and SQLite. Use opaque private references. Never copy a home directory or scrape a session. Disable host shell, filesystem, plugin and remote-tool access unless independently confined and declared. If a harness combines unrestricted host tools with credentials and cannot separate them, block that integration. Offer the supported preset picker or offline checks. No silent fallback.

This deliberately narrows the [earlier reduced-isolation option](../../plan/engine.md) for M2. Generic support covers conforming adapters only. Explicit trust cannot waive credential separation or host confinement. Any future restricted mode needs separate review and cannot establish a clean comparison.

On expiry, pause launches. Only the trusted account owner or supported auth service may renew. On revocation, cancel outstanding work, reject late tool use and reconcile any outstanding charge. Avoid account names and raw provider IDs in diagnostics. Untrusted CI runs only the offline path. A future protected CI job needs its own grants and a supported unattended login method.

## Profile fidelity

With permission, inventory user-level instructions, skills, memory, plugins, hooks, MCP connections, defaults and permissions as well as repository files. Read only scoped metadata until approved. Before lock, show each component as retained, replaced, dropped or unknown in each arm. Apply identical mediated base tools and environment in both arms. Ordinary includes ordinary documentation. Current adds only the approved frozen differences.

Test a global instruction, a custom skill, a credentialed MCP service and a host hook together. Restore the approved instruction and skill in the current arm. Disclose blocked services and hooks. If material parts are missing, refuse a full-current claim. Offer a separately confirmed “portable current” comparison with its own plan, profile digest and visible exclusions. Unknown material controls prevent a matched conclusion. Never silently reduce the requested setup.

## What a run can claim

Keep a private evidence record for each field with source, version, scope, observation time and verification status. Include launcher, harness and adapter digests, provider alias, model release and routing, effort, service tier, tool permissions, client defaults, session isolation, memory, skill activation, cache behavior, usage units, cancellation and retry controls. Distinguish capability, configuration and actual use. “Skill available” does not establish activation.

- **Requested** comes from the selection. **Resolved** is what the adapter can configure. **Observed** comes from trusted runtime events or receipts. A script printing a model name supplies no independent evidence. Record missing values with a reason.
- **Matching rule.** Require authoritative evidence of the requested model ID, exact release, harness ID and version, effort, route and all controlled settings across the attempt. Verify the allowed profile differences. Use `drift: matched` only when these checks pass. A known deviation is `mismatch`. Missing proof, including an alias without release, is `unknown`. Retain observed grades, bounds and a null matched effect where required by [paired-1](../../plan/m0/01-data.md#frozen-reducer-paired-1). An explicitly required model or effort must be verifiable to start that arm.
- **Before lock**, reject unsupported required controls or incompatible tasks symmetrically. If no primary contrast survives, return 2. A permitted descriptive generic run may retain unknown identity. Exclude unverifiable settings from matched claims.
- **After lock**, stop the affected route on fallback or account drift. Preserve actual settings, spend, scheduled cells and independently verified outcomes. Mark the deviation and withhold matched estimates. An alternative model starts a new comparison. An infrastructure interruption without a grade stays invalid.
- **Context** starts from clean homes, isolated caches and synthetic history. Probe for excluded instruction markers, inherited chat, cross-arm tool state and memory writes. Restore only the approved snapshot in a personalized arm and discard writes. Keep learning across tasks for M5. Record unavoidable client defaults and unknown server-side caches. Randomize paired order, distinguish cold and warm runs and avoid claiming a raw model baseline.

### Metering and limits

**The user chooses how the provider bills calls.** A subscription draws on included usage. A per-use route bills each call. Either can use a key to sign in. ModernFlowBench never changes the account, buys credit or switches routes. M3 starts with subscriptions. Per-use execution still needs an enforceable spending limit and remains outside M3.

A subscription can cost extra. For example, [OpenCode Go](https://opencode.ai/docs/console/go/#usage-beyond-limits) can draw on a paid balance after the included usage ends. Go Teams starts with **Use balance** on (checked 2026-12-29). Warn the user before approval. A provider can keep accepting calls without reporting the change. Do not promise free usage. If the provider identifies a per-use route, refuse it. If a bill contradicts the declaration, keep the evidence, quarantine the affected pools and stop sending. Never turn that bill into included usage.

Show the provider, destination, model, effort, data in scope, time and call limits per attempt, repeats per place (0 or 1), and the maximum attempts and model calls including repeats. The user declares subscription billing and separately approves disclosure, use of the allowance, and sending a request again after its reply broke off for this plan. Name the most calls that this can add. Check all grants on resume and before dispatch. Give each attempt a new short-lived lease. A change of account, provider, destination, model, harness or scope requires a new plan and all approvals.

Report subscription usage with basis `subscription` and `cost_usd_micros` null, reason `unsupported` when there is no attributable price. Use `disputed` for conflicting evidence. Do not report unknown charges as zero. Show window, reset and quota units when available. An account-wide change of 12 units is an account observation. Attribute only traceable usage to the run.

#### Migration to subscription plans

The [synthetic broker](../broker.md#declared-subscriptions) can exercise these rules independently. The [subscription trial format](../trials.md#subscription-trials) records the evidence behind these decisions.

- Use an explicit new private `locked-plan-3` with subscription billing and a null dollar ceiling. Do not reinterpret zero. Existing plans keep their original bytes, the zero spending ceiling, synthetic execution, proof of included-only usage, approval per attempt, one window and no retries. Reopen them as written. To use the new rules, lock and approve a new plan.
- This changes three [frozen rules](../../plan/m0/01-data.md#outcomes-and-units). The user accepts an unknown dollar cost. Also, `timeout_seconds` bounds **each attempt**. A repeat gets the full time and call allowance. Add the time and calls of both attempts to the scheduled place. Record the gap between attempts separately. Hours waiting for a reset are nobody’s working time. Within an attempt, keep the full elapsed duration including pauses and rate limits.
- The third one is the deadline. An attempt [gets back the time](../trials.md#time-spent-waiting-for-the-provider) in which it had to wait for its provider, up to 10 minutes. **Why:** with a fixed deadline every wait takes time from the work, and an arm that makes more calls waits more often. If each timeout after a wait counted as a loss, that arm would lose because of the provider. If each were excused, even after one second in an hour, its slow attempts would be missing from the comparison, and that is no better. With the time back, a timeout is an ordinary loss again. Only after more than 10 minutes it says nothing about the worker.
- All of [G05](../../plan/m0/02-laws.md) still applies. Keep protected grants out of untrusted PRs. Refuse unenforceable hard budgets. Count calls across tools, retries and children. Exceeding the attempt’s own call limit or ordinary deadline loses the task. A global stop before launch leaves the place missing. A publication failure cannot change a local verdict.

#### When the allowance runs out

1. When the provider reports that the allowance is used up, stop new calls and launches for every plan in that account window immediately, even before the first call or after a successful last call. Keep accepted replies and conclusive results. A launched attempt ended by the limit is `invalid/infra`. Untouched places stay open until the user closes the run, when they become `unrun`.
2. Say which limit stopped the run, when it resets if known, how many places remain and how to continue. For example, “Subscription allowance used up. Two places remain. Resume this plan on the same account after the reset.”
3. Resume in locked order after the trusted adapter observes a new window on the same account. Keep the window of each attempt, previous receipts, outstanding reservations and all plan approvals. A timer or account balance alone cannot grant more usage.
4. Only if the coordinator itself observed the provider limit **end** the attempt may the plan give that place one fresh attempt before moving on. Keep both attempts and their usage. Without a repeat the pair stays incomplete. Never replace a conclusive failure, retry a cancellation or replay a call whose reply may still arrive.

**Short rate limits.** A proven refusal costs no model call. Pause all plans in that account window until the provider permits another call. Wait at least 1, 2 and 4 seconds for the first three consecutive refusals of one attempt, even when the delay is missing or zero. Count across inputs. Dropping a refused input keeps the count. An accepted answer resets it, even when reported usage is zero. Each new send needs a new operation ID. A throttle without proof of refusal still pauses peers and leaves the original call uncertain. Keep its reservation for reconciliation. The same request may be sent again as after any other [reply that broke off](../trials.md#a-reply-that-breaks-off).

**When a retry would be too late.** A retry at or after the last possible deadline of the active attempt, with all the time that it can get back, ends that attempt for a provider limit. A shorter shared pause leaves time for other attempts of the same plan. For example, a pause of two minutes begins when A has already waited for nine minutes and has 30 seconds left, and B has not waited at all. A could not make another call before its last possible deadline. B can continue after two minutes. Let the pause finish before handing out the next task. Waiting to start consumes no place.

**When rate limits stop a plan.** Four consecutive refusals on one attempt, or a pause lasting at least the longest possible time of a fresh attempt from now, stop that plan for this window. A rate refusal that arrives after the attempt ended or was revoked only sets the shared pause. Explicit exhaustion still stops the account window, however late it arrives. Other plans may continue once the shared pause ends. Say “Rate limits stopped this plan. Two places remain. Resume on the same account in the next window.” Never show a retry time as the allowance reset. A provider notice may supply the actual reset later.

Keep checking cancellation, approval and the deadline during each wait. Show the wait as it happens and pass its start and end to the [activity recorder](activity.md#what-to-record) as `allowance_wait`. Count the wait only up to the observed retry time, and no time in which the computer slept or the coordinator stood still. If the retry time precedes the last possible deadline, waking up late cannot earn a repeat. For example, a coordinator suspended through the end of a one-second wait and the deadline records at most one second of provider wait. The long absence gives `invalid/uncertain`. An ordinary timeout is a loss, because the wait came back. After a wait of more than 10 minutes it gives `invalid/infra` without a repeat. Show the time that came back and the excused timeouts of each arm next to the results. A slow reply alone never excuses a timeout, even if it never gets complete, as long as the model was [provably still writing](../trials.md#a-reply-that-comes-too-late) across the deadline. Signs of life from the connection or a gateway are not enough.

Example in USD millionths. With a 500,000 ceiling, 180,000 settled and 200,000 reserved, only 120,000 remains. Refuse a new 150,000 reservation. If the outstanding request settles at 130,000, 190,000 becomes available. Reserve atomically across controllers sharing the allowance. A spending limit shared with unrelated work needs independent attribution and a bound for this run. Keep authoring and pilot probes separately authorized and accounted.

Keep billed, estimated, subscription and unknown bases distinct. Track cached input and reasoning as subsets when applicable. An inclusive parent total of 800 tokens with a 300-token child is 800. An exclusive parent of 800 plus that child is 1,100. Unknown inclusion yields unknown total. Preserve partial coverage. Never derive a dollar price from a subscription quota or present an estimate as an invoice.

## Evidence before enabling a route

1. Use a fake launcher, simulated account and canary secrets. Exercise every refusal, leaked marker, host-tool request, stale token, conflicting account, cancellation, replay and rate-limit path. Inspect files, logs, process inputs, events and exports for leaks. Assert zero calls on rejected requests.
2. With permission and within the approved number of calls, use a disposable public fixture, two fresh sessions and a low-cost model. Verify the selected model and effort from reliable events, reset evidence, allowed tool reach, usage and cancellation. Missing confirmation leaves that route unverified. Never send private source as a probe.
3. Repeat for each supported selection import, T3 execution and standalone route using its own chosen model. Verify model and effort on every live route. Record differences, including inaccessible controls. Force a mid-run fallback using a fake, lose the final receipt and resume twice. Require unchanged denominators, no duplicate dispatch and no matched claim. Save redacted capability results, never a reusable credential.
