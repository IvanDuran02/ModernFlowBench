# M2.2 offline provider broker

The [Rust broker](../crates/bench-cli/src/broker/mod.rs) exercises consent, budgeting and crash recovery against a synchronous synthetic provider. It accepts no credentials or prompts. It has no network transport, launcher bridge or user-facing command. The demo, doctor and discovery never open a runner ledger. Real account access and project execution remain subject to the [M2 gates](roadmap/README.md#m2-work-packages).

## Who controls a request

A trusted coordinator owns the broker and its private directory. Only the coordinator supplies simulated issuer assertions, approval decisions, limits, the locked scope and authoritative receipts. These are inputs to a testable contract. The library cannot authenticate a real user or verify a provider signature. Never expose the Rust administration API, a database handle or writable runner state to workers.

1. **Sign in.** Bind a simulated session to the provider, account, billing mode, destination, harness build, model controls and allowance window. Only opaque references enter the broker. A same-binding refresh can restore expired access. A different route or account signs out and revokes outstanding leases.
2. **Approve.** The trusted caller reviews exact terms and separately approves disclosure and consumption. The resulting single-use consent is bound to this login, purpose, principal, plan, data scope, attempt, route, deadlines, call count and budgets. Preflight declarations confer no rights. Installation, dependency access, grading and publication have no grant path here.
3. **Reserve.** An immediate SQLite transaction claims the full attempt allowance in both the plan and account window. Unused funds cannot be promised to another controller until release. Reusing a plan with different controls, data scope or window fails. A new attempt requires fresh consent and a unique ID.
4. **Infer.** The coordinator binds a stable request ID to an attempted operation. It checks scope, expiry, proof, revocation, pauses, available units and calls. It commits dispatch intent and claim links before the fake provider sees anything. A final check covers time spent committing. A proven local refusal before sending consumes no units. Subscription dollars always remain absent. The broker never resends a committed operation.
5. **Reconcile.** Only the trusted coordinator can supply authoritative evidence. The writer computes the receipt digest and compares stored fields on duplicates. A conflicting, reused, over-cap or wrong-basis receipt preserves evidence and freezes the affected pools, even after release. An uncertain operation retains its reservation until authoritative settlement. Revocation and expiry alone cannot resolve a charge.

## Calls in progress

The synthetic provider enforces the approved call counts, budgets and account throttles. It has no separate limit on simultaneous requests. The broker keeps its lock through the final approval check and handoff, then releases it while the provider answers. Other trials can make calls, check approval, cancel and reach their deadlines. Each caller still waits for its own reply.

A real provider may limit the number of simultaneous calls. Before enabling that route in M3.6, let a trial wait for capacity before dispatch without losing its place. Keep checking its deadline, cancellation and approval, and report that wait separately.

Until a receipt arrives, the full request cap counts against the lease. `reconcile` returns `Busy` for that operation while the provider is answering. After the call returns, submit any separate evidence again. Receipts settle by operation in any order. If approval ends during a call, the broker still records its charge but withholds the answer. A throttle blocks new dispatches in the original account window. Calls already accepted can finish, and the latest retry time wins.

## Units and uncertainty

| Route | Enforced by the synthetic issuer | Journal result |
| --- | --- | --- |
| API | A positive per-request bound in USD millionths, at most the issuer limit. | Billed USD millionths, or unknown if evidence is missing. |
| Subscription | Included allowance only, bounded per request in quota units with zero paid spillover. | Included units. Dollar cost is absent because subscription usage has no per-request dollar price. |
| Missing proof, automatic credit fallback or insufficient validity | Refuse before the call. | No new dispatch. |
| Throttled request | Pause that account window until the supplied boot-clock retry time. No retries. | The request remains uncertain pending proof of its cost. |

The issuer advertises the largest request cap it can enforce in the selected units. The broker reserves the exact smaller or equal cap and sends it with the operation. The synchronous fake stops consumption at that cap even when demand is higher or the reply is lost. A separate reconciliation path preserves contradictory external evidence in full. It never truncates a reported charge to fit the budget.

The provider contract must cover the entire settlement horizon, which can extend beyond the launch deadline. All deadlines use Linux boot time in milliseconds including suspend. Reset or elapsed wall time never grants more capacity. After reboot an old throttle returns `NewWindowRequired` and permanently blocks that window because its retry time cannot be compared to the new boot clock. Even settlement cannot lift this pause. A new issuer window needs fresh approval and a new plan. An account balance alone cannot authorize usage. The simulation assumes one trusted source of window IDs and limits. Independent clients and unrelated account traffic require separate provider evidence before live support.

These are the rules of the offline broker. [M3.4 changes them for subscriptions](roadmap/providers.md#metering-and-limits).

## Persistence and recovery

Use a dedicated, pre-provisioned 0700 directory on trusted local storage, outside all checkouts. One coordinator holds an exclusive directory lock for its lifetime and serializes changes to the ledger. All controllers sharing a pool must use it. Separate directories or machines do not coordinate. Private SQLite files are 0600. Links, mounted files and files that others can use are refused in their place. Never copy the ledger into an execution environment or publish it.

- `Broker::create` initializes a new [v2 ledger](../crates/bench-cli/src/broker/v2.sql). `resume` requires a matching runner identity and intact schema. The [v1 design](../crates/bench-cli/src/broker/v1.sql) had no live writer. Only an exact empty v1 bootstrap can migrate using `migrate_empty_v1`. The migration checks a staged copy, records the source digest and atomically replaces the original. Populated or unknown versions require separate review. Preserve abandoned staging files for inspection.
- A restart fences old leases and drops the simulated session and grants. The coordinator must establish a new simulated session. Use `journal` on a quiescent ledger to read pages of up to 128 operations in ID order, or `entry` for one stable operation. Neither path sends a request. An interrupted attempt stays recorded. Never treat a missing receipt as free or automatically retry it.
- `revoke` ends an attempt. It refuses a lease that this broker has never issued. Released claims count only settled usage against future admissions. A lease with an unresolved charge conservatively holds its full claim. Use `dispute(operation, offset)` to read quarantine reasons and up to 128 reported charges or quota amounts in receipt order. Increase the offset by the number returned. Never sum these competing observations. Quarantine has no automatic override. Stop on storage errors and inspect the journal before any further action. Keep M1.1 per-run journals separate.

## Evidence and limits

Run the [offline tests](../crates/bench-cli/src/broker/tests.rs) with `cargo test --locked -p modernflowbench --lib broker::`. They exercise simultaneous callers, rejected grants with zero calls, subscription fallback, renewal, disputed charges, migration, and exit after reservation, durable intent, simulated send and settlement. Recovery opens each interrupted ledger twice and verifies no new calls.

The [concurrency tests](../crates/bench-cli/src/broker/tests/concurrent.rs) hold back a reply after the provider accepts the request. Run `cargo test --locked -p modernflowbench --lib pending_replies_do_not` to see three other approved trials finish, cancel and time out while four replies are pending.

The optional lab uses a trusted Linux host with Bubblewrap, GNU timeout and unprivileged namespaces. Run from a trusted checkout with a private temporary location outside `/usr`.

```sh
cargo test --locked -p modernflowbench --lib broker::tests::separate_worker_namespace -- --ignored --exact
```

The test keeps the Rust broker outside a separate network and mount namespace. A synthetic shell worker gets the exact private marker and ledger paths, checks that both are absent and sends bounded test frames over pipes. The coordinator accepts one prebound operation. Tool, refresh, receipt, duplicate and revoked requests do not increase the call count. The framing is a test fixture. Production tool confinement, signed provider proof, independently enforced deadlines, real usage accounting, protected CI and supervisor recovery still require separate tests. No live billing or subscription route qualifies from this evidence.
