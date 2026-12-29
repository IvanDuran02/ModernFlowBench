# Providers, subscriptions and T3

[Roadmap](README.md) · Acceptance contract, tested with fakes in M2 and live in [M3](README.md#m3-work-packages) · [Frozen CLI](../../plan/m0/04-cli.md)

**Reuse the user's selection and supported sign-in. Start a fresh session for every independent attempt.** T3 Code is a launcher and orchestrator. Codex is one possible harness. The service, model, effort, billing route and context sources are separate choices. Benchmarking an executable directly answers a different question from benchmarking the complete T3 workflow.

## Feasibility tests

Begin M2.0 by reviewing each provider's current authentication and billing documentation. For each layout record the issuer, scope, validity and enforcement of [proof against paid overage](#metering-and-limits), or mark the zero-cap route blocked. Record the source and review date. A fake provider can test the refusal path but cannot qualify a real subscription.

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
| Standalone enhanced harness | First target is Codex with structured lifecycle and usage events. Let its supported login flow handle missing or expired auth outside the repo. | A fresh session ID alone cannot prove absence of global instructions, memory, plugins, retrieval or persistent tools. |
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

For each provider, document the authoritative proof type and issuer, identity binding, validity period, revocation behavior and supported limits. Accept a route contract that excludes paid overage for the full operation or a provider-enforced zero-overage grant bound to the requests. Validate at each dispatch, renewal and resume. Require coverage through settlement of any in-flight work. A balance snapshot, UI preference or stale permission is never sufficient, even if just read. Null or expired evidence blocks the zero-cap route, including unattended execution. No provider qualifies by default.

Test a change to paid credits mid-run, null policy fields, concurrent usage on a second machine and account substitution during refresh. Stop new calls on lost proof and reconcile prior requests. Local reservations cover only the coordinated runner. Other clients may consume account allowance. For included subscription usage set basis `subscription` and dollar cost to null with an explicit reason. A zero incremental charge ceiling is distinct from the cost of the subscription.

| Situation | Required behavior |
| --- | --- |
| Subscription with demonstrated no paid spillover | Allow a zero incremental charge ceiling only with proof that overage and paid fallback are disabled. Still require disclosure and permission to consume allowance. Show quota units, window, reset and attribution when available. |
| Shared subscription or background traffic | An account-wide change of 12 units during a run is an account observation. Attribute only traceable per-request usage. Show unknown for the rest. A hard quota request requires enforceability. |
| Metered calls or automatic credits | Default charge ceiling is zero. Require an approved cap and a provider-enforced bound or a proven worst-case reservation including hidden calls, tools, retries and children. Otherwise return `2 budget_unenforceable` before sending anything. Cancellation alone cannot bound charges. |
| Throttling or exhausted allowance | Pause the route and show retry timing. If trusted throttling prevents adjudication, record `invalid/infra` for dispatched work and `unrun` for blocked cells. Preserve conclusive outcomes. Do not attribute the provider delay to a task timeout. Never purchase credits or reroute. Retry only a proven infrastructure failure under the frozen retry policy. Default retries are zero. |
| Missing or delayed receipt | Keep the reservation outstanding. Reconcile with authoritative evidence. Do not count uncertainty as free, repeat a possible charge automatically or erase a failed attempt. |

Example in USD millionths. With a 500,000 ceiling, 180,000 settled and 200,000 reserved, only 120,000 remains. Refuse a new 150,000 reservation. If the outstanding request settles at 130,000, 190,000 becomes available. Reserve atomically across controllers sharing the allowance. A provider limit shared with unrelated work needs independent attribution and a bound for this run. Keep authoring and pilot probes separately authorized and accounted.

Keep billed, estimated, subscription and unknown bases distinct. Track cached input and reasoning as subsets when applicable. An inclusive parent total of 800 tokens with a 300-token child is 800. An exclusive parent of 800 plus that child is 1,100. Unknown inclusion yields unknown total. Preserve partial coverage. Never derive a dollar price from a subscription quota or present an estimate as an invoice.

## Evidence before enabling a route

1. Use a fake launcher, simulated account and canary secrets. Exercise every refusal, leaked marker, host-tool request, stale token, conflicting account, cancellation, replay and rate-limit path. Inspect files, logs, process inputs, events and exports for leaks. Assert zero calls on rejected requests.
2. With separate permission and a bounded budget, use a disposable public fixture and two fresh sessions. For the Astra Medium route, verify the selected model and effort from reliable events, reset evidence, allowed tool reach, metering and cancellation. Missing confirmation leaves that route unverified. Never send private source as a probe.
3. Repeat for each supported selection import, T3 execution and standalone route using its own chosen model. Verify model and effort on every live route. Record differences, including inaccessible controls. Force a mid-run fallback using a fake, lose the final receipt and resume twice. Require unchanged denominators, no duplicate dispatch and no matched claim. Save redacted capability results, never a reusable credential.
