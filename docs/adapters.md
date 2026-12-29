# M2.3 offline adapters

[Controller API](../crates/bench-cli/src/adapters/mod.rs) · [Selection](../crates/bench-cli/src/adapters/selection.rs) · [Broker](broker.md) · [Live gates](roadmap/providers.md#evidence-before-enabling-a-route)

This is an offline test surface for trusted Rust callers. There is no new CLI command. The sole task is the synthetic prompt `Read the fixture`. No adapter reads a T3 thread, a login file or project code. There is no automatic model selection, live subscription support or upload.

## What a selection means

An explicit private preset wins. Otherwise the coordinator can redeem a simulated launcher reference or preview one agent-relayed declaration. The fake launcher holds the selection in memory. A random 32-byte reference expires after 60 seconds on the Linux boot clock and is bound to the principal, project and challenge nonce. Successful redemption consumes it even if confirmation is declined. Invalid references stop resolution. A real authenticated bridge remains a separate integration.

Imports require confirmation of the exact declaration. The source stays recorded. Missing effort or tier stays unknown. An unattended caller declines interactive confirmation. Absent or ambiguous choices return `ApprovalRequired`. The preflight CLI shares the label validation and continues to describe declarations only. Neither import nor confirmation grants permission to disclose data or spend.

## Synthetic capability matrix

| Path | Evidence available | Limits |
| --- | --- | --- |
| T3 selection import | Fake single-use handoff or confirmed agent relay | No T3 execution, account proof or thread reuse |
| Generic executable v1 | Private installation pin, one request and answer in a fresh test process | Model remains declared. Usage unknown. Descriptive only. |
| Codex CLI 0.180.0 on Linux | Pinned build, explicit medium effort, one ephemeral turn, structured token counts | A separate simulated issuer can attest to exact controls and release. CLI output alone cannot. |
| All paths | Synthetic broker checks per request | Refuse required tier, skills, memory, host tools, parallel agents and T3 execution. No live route qualifies. |

The trusted coordinator supplies installation and connection metadata. It must check the binary digest independently. A provider alias must map to the selected connection. A different harness needs a separately confirmed preset. The broker binds the installation, controls, source, project, required capabilities and release policy to the route. Unknown or unsupported required features stop negotiation. For example, an imported Codex choice without effort cannot silently take the tested medium setting.

At start, launch, each inference and completion the controller checks the scoped observations from the synthetic supervisor. These assertions cover the current binary, local authentication status, fresh session, confinement and provider settings. The supervisor owns their truth and freshness. They cannot be decoded from worker output. Exact release comparisons require independent release evidence throughout. Drift during an attempt blocks the plan even if revocation or expiry also occurs.

The broker checks the active lease and both budget pools before accepting completion. A quarantined pool prevents an identity claim. If another attempt has triggered a shared account throttle, completion also fails during that pause, even when this attempt’s charges have settled. The pause alone does not block the plan permanently. Cancellation, lost replies and failed validation close the lease. The broker retains previously settled and uncertain charges. The caller must stop on storage failure.

Every valid Codex trace submitted to `finish` consumes its thread even after a lost reply, cancellation or sign-out. Once a Codex launch is issued, dropping the attempt without a trace or submitting a malformed trace blocks further starts on that plan. Thread reuse detection is local to a plan in memory. A restarted comparison needs fresh sessions and new evidence.

## Private executable protocol v1

[JSON Schema](../crates/bench-cli/src/adapters/fixtures/executable-v1.schema.json) · [Request](../crates/bench-cli/src/adapters/fixtures/request.json) · [Reply](../crates/bench-cli/src/adapters/fixtures/reply.json) · [Negative cases](../crates/bench-cli/src/adapters/fixtures/invalid.json)

The fixed worker invocation is `/adapter` with one argument `--mfb-v1`, working directory `/work` and a fresh private home. No shell, inherited credentials or prompt arguments. Each direction carries exactly one UTF-8 JSON object plus LF, at most 65,536 bytes including LF. Reject duplicate or extra fields, extra lines, unrecognized revisions and mismatched sessions. Text is nonempty and excludes NUL. All fields stay private. No field is eligible for a report, public telemetry or automatic publication.

| Field | Direction and units | Meaning |
| --- | --- | --- |
| `version` | Both, integer 1 | First private revision. No migration from unversioned data. |
| `session` | Both, 32 lowercase hex digits | Fresh random 128-bit correlation value echoed by the worker. No grant. |
| `model` | Request, 1–96 ASCII bytes | Requested alias using the preflight label grammar |
| `prompt` | Request, UTF-8 text | Synthetic task only |
| `answer` | Reply, UTF-8 text | Untrusted candidate, never an instruction or receipt |

The executable protocol is independent of frozen v1.0 reports. The schema checks decoded objects. Rust additionally enforces framing, integer representation, duplicate keys, direction and session binding. The comparison clock stops accepting evidence after 30 seconds or the broker deadline, whichever comes first. The API yields a launch description once. It has no arbitrary process runner. The test executes only a checked-in Python double with isolated settings and an empty environment apart from its fresh home. It checks that a planted memory marker never reaches the next process. The [sandbox for trials](trials.md) enforces time, resource, output and process limits for version 2. No adapter uses it yet.

[Version 2](trials.md#private-executable-protocol-v2) is a conversation with a confined worker. It does not change version 1.

## Codex evidence and tests

The [parser](../crates/bench-cli/src/adapters/wire.rs) accepts the reviewed build's single-turn JSONL subset up to 65,536 bytes. It requires a thread start, optional warning, turn start, one completed assistant message and terminal usage. Tool events, errors, unsupported shapes and trailing events fail closed. A warning retains usage and leaves identity unknown. Cached input, cache writes and reasoning are recorded separately from input and output totals, never added to them. These are harness token counts. Only the broker journal establishes simulated charges. No synthetic result changes the scorer or qualifies a live comparison.

Run `cargo test --locked -p modernflowbench --lib adapters` for the offline suite. The schema examples run under `./setup`. The optional lab requires the [same reviewed binary and Linux prerequisites](roadmap/feasibility.md#account-and-tool-boundary) as M2.0.

```sh
MFB_LAB_CODEX=/absolute/path/to/codex cargo test --locked -p modernflowbench --lib \
  broker::tests::adapters::isolated_codex -- --ignored --exact
```

The lab checks the binary digest and passes the Rust launch arguments and stdin into two separate Bubblewrap namespaces. Each has private settings, loopback only and a fake Responses service. Each trial checks one synthetic request, medium effort, no authorization header, a distinct thread, 8 input and 4 output tokens and unknown identity after the metadata warning. The fake endpoint and broker simulation are independent checks. The lab does not proxy real CLI requests through a production broker or demonstrate complete tool confinement. A CLI flag or a new thread ID cannot establish isolation on its own.
