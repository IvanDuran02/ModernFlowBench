# Provider broker

The [Rust broker](../crates/bench-cli/src/broker/mod.rs) decides about consent, budgets and crash recovery before a model is called. [`bench run`](commands.md#run-the-comparison) uses it for [declared subscriptions](#declared-subscriptions) and connects it to [OpenCode Go](remote.md). Its tests and all other uses have a synthetic provider. The broker keeps no credentials. The text of a request or reply passes through a [provider](#sending-a-request) and is never kept here. The demo, doctor and discovery never open a runner ledger. Real account access and project execution remain subject to the [M2 gates](roadmap/README.md#m2-work-packages).

## Who controls a request

A trusted coordinator owns the broker and its private directory. Only the coordinator supplies simulated issuer assertions, approval decisions, limits, the locked scope and authoritative receipts. These are inputs to a testable contract. The library cannot authenticate a real user or verify a provider signature. Never expose the Rust administration API, a database handle or writable runner state to workers.

The following steps describe the original contract, still used by existing plans and trials. [Declared subscriptions](#declared-subscriptions) change approval, reservations and responses to provider limits.

1. **Sign in.** Bind a simulated session to the provider, account, billing mode, destination, harness build, model controls and allowance window. Only opaque references enter the broker. A same-binding refresh can restore expired access. A different route or account signs out and revokes outstanding leases.
2. **Approve.** The trusted caller reviews exact terms and separately approves disclosure and consumption. The resulting single-use consent is bound to this login, purpose, principal, plan, data scope, attempt, route, deadlines, call count and budgets. Preflight declarations confer no rights. Installation, dependency access, grading and publication have no grant path here.
3. **Reserve.** An immediate SQLite transaction claims the full attempt allowance in both the plan and account window. Unused funds cannot be promised to another controller until release. Reusing a plan with different controls, data scope or window fails. A new attempt requires fresh consent and a unique ID.
4. **Infer.** The coordinator binds a stable request ID to an attempted operation. It checks scope, expiry, proof, revocation, pauses, available units and calls. It commits dispatch intent and claim links before the [provider gets anything](#sending-a-request). A final check covers time spent committing. A proven local refusal before sending consumes no units. Subscription dollars always remain absent. The broker never sends a committed operation twice.
5. **Reconcile.** Only the trusted coordinator can supply authoritative evidence. The writer computes the receipt digest and compares stored fields on duplicates. A conflicting, reused, over-cap or wrong-basis receipt preserves evidence and freezes the affected pools, even after release. An uncertain operation retains its reservation until authoritative settlement. Revocation and expiry alone cannot resolve a charge.

## Sending a request

A [`Provider`](../crates/bench-cli/src/broker/provider.rs) is whoever answers. The broker calls it itself, at most once per operation, in this order:

1. Check approval, limits and pauses, and commit the operation to the ledger.
2. Check again, because committing takes time. A trial also checks its cancellation and deadline here. If a check fails now, the operation is recorded as unsent.
3. Release the lock and call `Provider::send`.
4. Take the lock and settle the operation with what the provider reports.

A coordinator that is lost after step 1 leaves an uncertain operation behind. Nobody sends it again.

| `Outcome` | Evidence | Journal result |
| --- | --- | --- |
| `Accepted` | The complete reply is here. | Settled with the reported units, never cut to a cap. Without a report a declared subscription records 0 units and the trial says `missing`. On the original contract it stays uncertain. |
| `Billed` | A complete reply, but paid outside the subscription, even if it cost nothing. | A bill that contradicts the route. It is kept as a dispute and freezes the affected pools. Nobody gets the reply. |
| `Refused` | The provider confirms that it did no work. | [Settled as a refusal](#respond-to-a-provider-limit) on a declared subscription. On the original contract it stays uncertain. |
| `Unsent` | Nothing has left this computer. | Settled as unsent. `Unreachable` tells the caller. |
| `Late` | The model was provably [still writing](trials.md#a-reply-that-comes-too-late) at the deadline: parts of its own output arrived shortly before it and again some time after it. The connection never broke, only the complete reply is missing. | Uncertain, exactly like the next rows. For a declared subscription the [attempt is a loss](trials.md#how-a-trial-ends) then, unless its worker had already answered. On the original contract it ends as `unsettled`. |
| `Broken` | The request may have left, but its complete reply can no longer arrive. The connection broke or stayed dead, the reply ended too early, or the provider reported an error of its own. A rate limit without proof that no work was done belongs here too. | Uncertain. With a retry time the account window pauses. A declared subscription may [send the same request again](trials.md#a-reply-that-breaks-off). |
| `Uncertain` | Everything else, for example a call that nobody waited for any longer. | Uncertain. With a retry time the account window pauses. Nothing more is sent for this attempt. |

`Call::left` tells a provider how much time it has. `send` is the time until the [deadline of the attempt](trials.md#time-spent-waiting-for-the-provider). The request has to leave within it, also if its connection is still being opened. Nothing else makes it zero, so whatever arrives then came after the deadline. How long one try to connect may take is up to the provider. `reply` is how long somebody waits for the answer. A provider asks several times a second and stops when nothing is left. It keeps waiting for a complete reply until then, and only then reports `Late`, because a complete reply also says what the call has used. A header, a keepalive or any other sign of life is no reason for `Late`. The broker cannot interrupt it.

A closure that returns a `Simulated` decision and a text is a provider without a network. It applies the request cap like the issuer below. `Broker::calls` counts the calls of `Provider::send`.

## Calls in progress

The synthetic provider enforces the approved call counts, budgets and account throttles. It has no separate limit on simultaneous requests. The broker keeps its lock through the final approval check and handoff, then releases it while the provider answers. Other trials can make calls, check approval, cancel and reach their deadlines. Each caller still waits for its own reply.

A real provider may limit the number of simultaneous calls. Before enabling that route in M3.6, let a trial wait for capacity before dispatch without losing its place. Keep checking its deadline, cancellation and approval, and report that wait separately.

Until a receipt arrives, the full request cap counts against the lease. `reconcile` returns `Busy` for that operation while the provider is answering, and for a call whose reply broke off until its lease has been revoked. Submit any separate evidence again afterwards. Receipts settle by operation in any order. If approval ends during a call, the broker still records its charge but withholds the answer. A throttle blocks new dispatches in the original account window. Calls already accepted can finish, and the latest retry time wins.

## Units and uncertainty

These guarantees apply to the original contract.

| Route | Enforced by the synthetic issuer | Journal result |
| --- | --- | --- |
| API | A positive per-request bound in USD millionths, at most the issuer limit. | Billed USD millionths, or unknown if evidence is missing. |
| Subscription | Included allowance only, bounded per request in quota units with zero paid spillover. | Included units. Dollar cost is absent because subscription usage has no per-request dollar price. |
| Missing proof, automatic credit fallback or insufficient validity | Refuse before the call. | No new dispatch. |
| Throttled request | Pause that account window until the supplied boot-clock retry time. No retries. | The request remains uncertain pending proof of its cost. |

The issuer advertises the largest request cap it can enforce in the selected units. The broker reserves the exact smaller or equal cap and sends it with the operation. The synchronous fake stops consumption at that cap even when demand is higher or the reply is lost. A separate reconciliation path preserves contradictory external evidence in full. It never truncates a reported charge to fit the budget.

The provider contract must cover the entire settlement horizon, which can extend beyond the launch deadline. All deadlines use Linux boot time in milliseconds including suspend. Reset or elapsed wall time never grants more capacity. After reboot an old throttle returns `NewWindowRequired` and permanently blocks that window because its retry time cannot be compared to the new boot clock. Even settlement cannot lift this pause. A new issuer window needs fresh approval and a new plan. An account balance alone cannot authorize usage. The simulation assumes one trusted source of window IDs and limits. Independent clients and unrelated account traffic require separate provider evidence before live support.

## Declared subscriptions

This [separate broker path](../crates/bench-cli/src/broker/subscription.rs) tests the [subscription rules](roadmap/providers.md#metering-and-limits) with a simulated account. The only live route is [OpenCode Go](remote.md). Existing trials still require single-use consent and included-only proof. Their unconfirmed throttle ends as `unsettled`, graded `invalid/uncertain`. The [subscription plan](suite.md#private-formats) and [subscription trials](trials.md#subscription-trials) keep separate evidence for the provider limit that ended a trial and any earlier waits.

1. The trusted caller signs in to a synthetic session. The declaration concerns billing, regardless of the sign-in method. There is no dollar limit or guarantee of free usage. Refuse a per-use route or evidence of metered billing. Keep a contradictory bill as a dispute and block the affected pools.
2. Call `approve_subscription` with the exact terms and three separate decisions: sending the data, using the allowance, and sending a request again after its reply broke off. The last one can use allowance twice for one reply. All three must be positive, otherwise there is no run. The private grant binds the principal, purpose, data, plan, route, model controls, harness and limits. `withdraw_subscription` permanently revokes the grant and all its leases.
3. Call `reserve_subscription` once per attempt. It requires an active session on that route and an unused attempt ID. The lease lasts `timeout_seconds` plus `provider_wait_seconds` plus 60 seconds from reservation. The last minute covers preparation and cleanup. The attempt has `timeout_seconds`, starting at handoff to the worker or at reservation for a direct broker call. Waiting for the provider [moves this deadline](trials.md#time-spent-waiting-for-the-provider) by at most `provider_wait_seconds`, which is 600, or missing in a plan of an earlier version. The coordinator measures the wait. Right before a request leaves, the broker asks it for the deadline of that moment and checks it again. Nothing moves that beyond the last possible one. Nobody waits for a direct call, so there it stays at `timeout_seconds`. Pass a request cap of **one call** to `infer`. The attempt can have one unresolved request at a time. Only replies that broke off leave room for another request, until `broken_per_attempt` of them are open. Nothing about this is stored, so a restart never sends anything again. Other attempts can run concurrently. Check each receipt in its original window, available through `Lease::window`. Revoke the lease at stop. `pause` only looks, and says until when this call would return `Throttled`. [`bench run`](commands.md#run-the-comparison) asks it first and waits before it looks at the free space for the next attempt.
4. An accepted call counts once even when the reported quota use is zero. A confirmed refusal or a proven unsent request costs no call. `calls_per_attempt` limits the accepted calls. Calls whose replies broke off come on top, at most `broken_per_attempt` of them, from 0 to 10. Every attempt of a run may have 10. The plan reserves the sum of both before each launch, and `plan_calls` has to cover it. After revocation, settled calls count against the plan across all windows. An unresolved operation continues to hold the whole claim. Never replay it.
5. After a trusted reset, sign out and sign in to the new window of the same account. Reuse the exact plan grant. This also works after reopening the ledger. A different account, destination or model needs a new plan with its own approvals. A same-window token renewal can still use `refresh`.

If the provider does not name its windows, `open_window` counts them. It returns the current one, or the next one after a known end. Call it only after the provider has said that calls are possible. An earlier reset time or a call paid outside the subscription still refuses.

### Respond to a provider limit

| Observation | Broker result and next action |
| --- | --- |
| `end_window` before launch, during an accepted call or after the last answer | Stop new reservations and sends in that account window. Keep accepted replies. An optional reset time is for display only. |
| `Outcome::Refused(Refusal::Allowance { .. })` | The provider declined without doing work. Return `Allowance` and stop immediately. |
| `Outcome::Refused(Refusal::Rate { .. })` | The first three consecutive refusals in an attempt set minimum waits of 1, 2 and 4 seconds. A different input keeps the count. An accepted answer resets it. All plans on this account window wait until the latest applicable time, including the provider’s retry time. A fourth consecutive refusal still pauses peers for at least one second. |
| `RetryTooLate(until)` | The pause reaches the last possible deadline of this attempt, with all the time that can come back. End it for a provider limit. Wait for the shared pause to end before launching the next attempt. Other attempts with time left can continue. |
| `RateLimit` | Four consecutive refusals on a single attempt, or a pause from now as long as a fresh attempt or longer, stop this plan in this window. Other plans can continue after the pause. Only an explicit exhaustion notice stops the entire account window. |
| `Throttled` error | Check the journal. Only `Status::Refused` or absence of a dispatch after a known pre-dispatch pause permits a fresh operation. Wait visibly until the supplied time. Continue to check cancellation, approval and deadline. The broker itself never sleeps or resends. |
| `Outcome::Broken`, for example a rate limit without positive proof or a broken connection | The broker returns `Broken` with the reported retry time, if there is one, and the journal says `Uncertain`. A throttle pauses peers until that time. A new operation with the same request may follow. It keeps the count of refusals. |
| `Outcome::Uncertain` or `Late` | The broker and journal both say `Uncertain`. Stop and reconcile. Nothing more is sent for this attempt. |
| `Unreachable` error | Nothing was sent, so a new operation may try again. It costs no call and keeps the count of refusals. |
| Attempt call cap reached | Return `Exhausted` before sending, even when the window has stopped. Using up the attempt’s own call budget is a loss. |

Check the journal even on `Expired` or `Revoked`. A refusal arriving after expiry, withdrawal or cancellation still settles as `Refused`. A late rate limit pauses peers without stopping the plan. Explicit exhaustion still stops the account window. Keep the original reason the attempt ended. A late notice alone cannot authorize a repeat. Show “Rate limits stopped this plan” for `RateLimit` and “Subscription allowance used up” for `Allowance`, with the [remaining places and resume instructions](roadmap/providers.md#when-the-allowance-runs-out).

For example, a one-call attempt of a plan without `provider_wait_seconds` starts at boot millisecond 100 and ends at 10,100. With 600 seconds all the limits below are 600,000 higher. A refusal at 100 with no retry time permits another send at 1,100. A second refusal then asking to retry at 10,100 ends the attempt. The remaining 9,000 ms of waiting are shorter than a fresh attempt, so this plan can continue at 10,100. A retry time of 11,100 would stop the plan for this window. Neither used a call. If the second send instead succeeded with 300 reported quota units, the attempt used one call and its dollar cost is unknown. `Broker::calls` includes refusals, which is useful for detecting duplicate sends.

If the synthetic endpoint at `http://127.0.0.1` reports HTTP 429 with a 700-second retry delay at second 550 of a 600-second attempt, the retry would be due at second 1,250. The attempt can last until second 1,200 at most. With positive proof that the provider declined the work, return `RetryTooLate` and keep the next place open. An HTTP status alone cannot establish whether the work ran. Without that proof the reply counts as broken off, and the attempt ends as `unsettled` without a repeat.

### Private ledger version 3

[Version 3](../crates/bench-cli/src/broker/v3.sql) builds on v2. All identifiers below are private digests. No field is a credential. Existing declarations of `Terms`, legacy units, throttle uncertainty and dispute handling keep their meanings on the original path.

| Field | Meaning |
| --- | --- |
| `plan_binding.binding`, `subscription.plan_digest`, `subscription.revoked` | Digest of the exact subscription terms, approved plan and withdrawal bit. The row records all three approvals together. Neither attempt ID nor window is in the binding. |
| `pool.unit = calls` | Reserve model calls locally. The plan ceiling includes permitted repeats. The account pool shares stops and disputes, with the maximum signed integer as a sentinel for no local quota ceiling. |
| `dispatch.max_units`, `receipt.units` | The same sentinel for uncapped reported quota units and the observed quota units respectively. Each dispatch reserves one call. A refusal has a zero-unit receipt and a matching `refusal.operation`. |
| `pause.until_boot_ms`, `boot_id` | Shared retry time in Linux boot milliseconds. A declared dispatch after the wait clears the pause. If the pause is still on file after reboot, require a new window because clocks cannot be compared. |
| `rate_stop.account_pool`, `plan_digest` | A rate limit stopped one plan in that account window. |
| `window_stop.account_pool`, `reset_boot_ms`, `boot_id` | Explicit exhaustion for every plan in the account window. An unknown reset is null. Keep the first provider reset on each boot, even after a notice without a time. Never substitute a retry time. Suppress times from earlier boots. |

The [subscription tests](../crates/bench-cli/src/broker/tests/subscriptions.rs) use a controlled clock. They reopen prior ledgers, try altered grants and changed accounts, hold a reply during withdrawal, compare zero usage with a refusal and continue after a reset without asking again.

## Persistence and recovery

Use a dedicated, pre-provisioned 0700 directory on trusted local storage, outside all checkouts. One coordinator holds an exclusive directory lock for its lifetime and serializes changes to the ledger. All controllers sharing a pool must use it. Separate directories or machines do not coordinate. Private SQLite files are 0600. Links, mounted files and files that others can use are refused in their place. Never copy the ledger into an execution environment or publish it.

- `Broker::create` initializes a new v3 ledger. `resume` requires a matching runner identity and intact schema. It opens existing [v2 ledgers](../crates/bench-cli/src/broker/v2.sql) without upgrading them. Start declared plans in a new ledger. Keep the old ledger for reconciliation. Never split one shared account window between two ledgers. Use a new window to change from quota units to calls. Mixing these units in the same pool returns `Denied`. In v3, `end_window` also stops the original included-only leases. The [v1 design](../crates/bench-cli/src/broker/v1.sql) had no live writer. Only an exact empty v1 bootstrap can migrate using `migrate_empty_v1`. The migration checks a staged copy, records the source digest and atomically replaces the original. Populated or unknown versions require separate review. Preserve abandoned staging files for inspection.
- A restart fences old leases and drops the simulated session and single-use consents. Subscription grants survive. The coordinator must establish a new simulated session. Use `journal` on a quiescent ledger to read pages of up to 128 operations in ID order, or `entry` for one stable operation. Neither path sends a request. An interrupted attempt stays recorded. Never treat a missing receipt as free or automatically retry it.
- `revoke` ends an attempt. It refuses a lease that this broker has never issued. Released claims count only settled usage against future admissions. A lease with an unresolved charge conservatively holds its full claim. Use `dispute(operation, offset)` to read quarantine reasons and up to 128 reported charges or quota amounts in receipt order. Increase the offset by the number returned. Never sum these competing observations. Quarantine has no automatic override. Stop on storage errors and inspect the journal before any further action. Keep M1.1 per-run journals separate.

## Evidence and limits

Run the [offline tests](../crates/bench-cli/src/broker/tests.rs) with `cargo test --locked -p modernflowbench --lib broker::`. They exercise simultaneous callers, rejected grants with zero calls, subscription fallback, renewal, disputed charges, migration, and exit after reservation, durable intent, simulated send and settlement. Recovery opens each interrupted ledger twice and verifies no new calls.

The [concurrency tests](../crates/bench-cli/src/broker/tests/concurrent.rs) hold back a reply after the provider accepts the request. Run `cargo test --locked -p modernflowbench --lib pending_replies_do_not` to see three other approved trials finish, cancel and time out while four replies are pending.

The optional lab uses a trusted Linux host with Bubblewrap, GNU timeout and unprivileged namespaces. Run from a trusted checkout with a private temporary location outside `/usr`.

```sh
cargo test --locked -p modernflowbench --lib broker::tests::separate_worker_namespace -- --ignored --exact
```

The test keeps the Rust broker outside a separate network and mount namespace. A synthetic shell worker gets the exact private marker and ledger paths, checks that both are absent and sends bounded test frames over pipes. The coordinator accepts one prebound operation. Tool, refresh, receipt, duplicate and revoked requests do not increase the call count. The framing is a test fixture. Production tool confinement, signed provider proof, independently enforced deadlines, real usage accounting, protected CI and supervisor recovery still require separate tests. No live billing or subscription route qualifies from this evidence.
