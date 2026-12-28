# Providers, subscriptions and T3

[Roadmap](README.md) · Proposed M2 acceptance contract · [Frozen CLI](../../plan/m0/04-cli.md)

**Reuse the user's selection and supported sign-in. Start a fresh session for every independent attempt.** T3 Code is a launcher and orchestrator. Codex is one possible harness. The service, model, effort, billing route and context sources are separate choices. Benchmarking an executable directly answers a different question from benchmarking the complete T3 workflow.

## Selection and permissions

1. **Resolve without inference.** An explicit trusted preset wins, then an authenticated launcher handoff, then an interactive choice. With no selection in CI return `2 approval_required`. A shell launched from an editor proves nothing about the active thread. Never infer selection from process names, a recent conversation, a checked-in config or the first key found in the environment.
2. **Negotiate capabilities.** Use a versioned, size-bounded protocol. Require a trusted installation and pinned adapter identity. Record supported, unsupported or unknown per feature and how each was checked. Detect auth presence through a supported local status interface. Mark unavailable checks unknown. Plain doctor, discovery and planning perform no remote account probes or inference.
3. **Preview before disclosure.** Show executable and version, requested and resolved mode, retained instructions, private scope exclusions, provider destination, potential quota draw, spend cap and unsupported comparisons. Treat all visible code, tool output, prompts and restored memory as potentially sent. Exclude secrets at source. Stop for unresolved sensitive material. Keep installation, dependency downloads, provider visibility, inference spend and later publication independent.
4. **Bind authority.** Store revocable grants outside the checkout. Bind the plan digest, operation, local principal, provider instance and account binding, destination, permitted data, model controls, deadlines and cap. Recheck before each request and on resume. A changed route, account, binary or widened scope requires a new plan and authorization. A token refresh for the same verified binding can continue.
5. **Launch and observe.** Issue one short-lived lease for one attempt. Start with a new context and pass only the frozen task, allowed context and mediated tools. Collect trusted events through a separate channel. Compare requested, resolved and observed settings at startup and throughout the run. Revoke the lease at stop.

### Routes to test

| Route | Low-friction path | Limit to demonstrate |
| --- | --- | --- |
| T3 managed connection | Trusted local bridge supplies a short-lived selection reference bound to the requesting user, project, nonce and expiry. Resolve it once with the launcher. | Reject forged, replayed, expired or cross-project references. Verify independent fresh sessions and confined tools. A fork, resumed chat or shared worktree cannot prove either. |
| T3 using a signed-in CLI | Use the supported CLI sign-in through its trusted adapter. Show which connection will actually serve the request. | If the T3 and CLI routes differ, offer the CLI separately. Never label a terminal run as the T3 experience. |
| Standalone enhanced harness | First target is Codex with structured lifecycle and usage events. Let its supported login flow handle missing or expired auth outside the repo. | A fresh session ID alone cannot prove absence of global instructions, memory, plugins, retrieval or persistent tools. |
| Generic noninteractive executable | Trusted preset pins executable, argument array, working directory, prompt via stdin, timeout and output protocol. No shell interpolation. | Run untrusted executables inside the worker with no credentials. Self-reported identity stays declared. Require mediated inference or provably free offline operation. |
| API, enterprise proxy or local inference | Bind a selected endpoint and credential reference in trusted settings. Allow a local service on a scoped channel. | Verify routing, charge policy and shared state. Reserve local inference RAM and accelerator capacity. No automatic switch between subscription, credits, API and local models. |

These are integration targets. An adapter can support only part of the table. Publish a tested matrix by launcher, harness build, provider route, auth mode and platform. Repeat probes when any dependency or permission changes. A new model on a supported route should need a capability check and evidence, without changes to the scoring engine.

## Keep authentication outside the experiment

The controller owns policy and the budget ledger. A trusted adapter outside the checkout holds the supported provider connection. A supervisor runs project tools in [disposable environments](environments.md). Permit only typed, bounded requests tied to the active lease, selected endpoint and remaining allowance. Block arbitrary proxying, ambient host tools, uncontrolled child calls and direct worker egress. Treat model-generated actions as untrusted even inside an authenticated harness.

Keep raw credentials, cookies, sign-in files and refresh tokens out of workers, project volumes, argv, telemetry, reports and SQLite. Use opaque private references. Never copy a home directory or scrape a session. Disable host shell, filesystem, plugin and remote-tool access unless independently confined and declared. If a harness combines unrestricted host tools with credentials and cannot separate them, block that integration. Offer the supported preset picker or offline checks. No silent fallback.

On expiry, pause launches. Only the trusted account owner or supported auth service may renew. On revocation, cancel outstanding work, reject late tool use and reconcile any outstanding charge. Avoid account names and raw provider IDs in diagnostics. Untrusted CI runs only the offline path. A future protected CI job needs its own grants and a supported unattended login method.

## What a run can claim

Keep a private evidence record for each field with source, version, scope, observation time and verification status. Include launcher, harness and adapter digests, provider alias, model release and routing, effort, service tier, tool permissions, client defaults, session isolation, memory, skill activation, cache behavior, usage units, cancellation and retry controls. Distinguish capability, configuration and actual use. “Skill available” does not establish activation.

- **Requested** comes from the selection. **Resolved** is what the adapter can configure. **Observed** comes from trusted runtime events or receipts. A script printing a model name supplies no independent evidence. Record missing values with a reason.
- **Before lock**, reject unsupported required controls or incompatible tasks symmetrically. If no primary contrast survives, return 2. A permitted descriptive generic run may retain unknown identity. Exclude unverifiable settings from matched claims.
- **After lock**, stop the affected route on fallback or account drift. Preserve actual settings, spend, scheduled cells and independently verified outcomes. Mark the deviation and withhold matched estimates. An alternative model starts a new comparison. An infrastructure interruption without a grade stays invalid.
- **Context** starts from clean homes, isolated caches and synthetic history. Probe for excluded instruction markers, inherited chat, cross-arm tool state and memory writes. Restore only the approved snapshot in a personalized arm and discard writes. Keep learning across tasks for M5. Record unavoidable client defaults and unknown server-side caches. Randomize paired order, distinguish cold and warm runs and avoid claiming a raw model baseline.

### Metering and limits

| Situation | Required behavior |
| --- | --- |
| Subscription with demonstrated no paid spillover | Allow a zero incremental charge ceiling only with proof that overage and paid fallback are disabled. Still require disclosure and permission to consume allowance. Show quota units, window, reset and attribution when available. |
| Shared subscription or background traffic | An account-wide change of 12 units during a run is an account observation. Attribute only traceable per-request usage. Show unknown for the rest. A hard quota request requires enforceability. |
| Metered calls or automatic credits | Default charge ceiling is zero. Require an approved cap and a provider-enforced bound or a proven worst-case reservation including hidden calls, tools, retries and children. Otherwise return `2 budget_unenforceable` before sending anything. Cancellation alone cannot bound charges. |
| Throttling or exhausted allowance | Pause the route, show retry timing if known and respect the original deadline. Never purchase credits or reroute. Retry only a proven infrastructure failure under the frozen retry policy. Default retries are zero. |
| Missing or delayed receipt | Keep the reservation outstanding. Reconcile with authoritative evidence. Do not count uncertainty as free, repeat a possible charge automatically or erase a failed attempt. |

Example in USD millionths. With a 500,000 ceiling, 180,000 settled and 200,000 reserved, only 120,000 remains. Refuse a new 150,000 reservation. If the outstanding request settles at 130,000, 190,000 becomes available. Reserve atomically across controllers sharing the allowance. A provider limit shared with unrelated work needs independent attribution and a bound for this run. Keep authoring and pilot probes separately authorized and accounted.

Keep billed, estimated, subscription and unknown bases distinct. Track cached input and reasoning as subsets when applicable. An inclusive parent total of 800 tokens with a 300-token child is 800. An exclusive parent of 800 plus that child is 1,100. Unknown inclusion yields unknown total. Preserve partial coverage. Never derive a dollar price from a subscription quota or present an estimate as an invoice.

## Evidence before enabling a route

1. Use a fake launcher, simulated account and canary secrets. Exercise every refusal, leaked marker, host-tool request, stale token, conflicting account, cancellation, replay and rate-limit path. Inspect files, logs, process inputs, events and exports for leaks. Assert zero calls on rejected requests.
2. With separate permission and a bounded budget, use a disposable public fixture and two fresh sessions. Verify the selected Astra Medium model and effort from reliable events, reset evidence, allowed tool reach, metering and cancellation. Missing confirmation leaves that route unverified. Never send private source as a probe.
3. Repeat through T3 and the standalone preset. Record differences, including inaccessible controls. Force a mid-run fallback using a fake, lose the final receipt and resume twice. Require unchanged denominators, no duplicate dispatch and no matched claim. Save redacted capability results, never a reusable credential.
