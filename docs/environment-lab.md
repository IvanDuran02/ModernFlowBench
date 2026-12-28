# M2.5 environment graph and service isolation

[Roadmap](roadmap/environments.md) · [Planner](../crates/bench-environment/src/lib.rs) · [Guest driver](../crates/bench-environment/examples/stack_lab.rs) · [Supervisor](supervisor.md)

The synthetic lab asks whether an API can start against the correct seeded database, stay isolated from a second stack and reset without carrying state into another run. The default tests exercise the graph and simulated device lease offline. The optional integration test starts real processes **only inside a disposable KVM guest**. There is no CLI for executing project recipes.

## Planning a target

The Rust planner accepts at most 64 typed nodes. Each has a unique numeric ID, role, startup timeout and explicit dependencies. A service dependency requires readiness. A one-shot job requires successful completion. The planner rejects missing and duplicate dependencies, inconsistent conditions, cycles and unbounded deadlines, including in disconnected components. It selects the requested target and its transitive dependencies in deterministic order, breaking ties by ID. The selected startup budget cannot exceed 15 seconds.

A startup accepts observations only for the next step. A missing or wrong observation, backward clock or elapsed timeout closes that startup. A fresh run needs its own state. The trusted driver supplies elapsed milliseconds and tests actual readiness. The planner checks evidence order and time, while the outer [VM supervisor](vm-lab.md) enforces a hard runtime limit independently. No plan, observation or synthetic device lease authorizes a host action.

| Step in each stack | Gate before advancing |
| --- | --- |
| Database | A separate process opens a fresh SQLite file and answers a query on its private Unix socket. |
| Migration | A transaction creates the account and commits the seed balance of 10. A deliberately conflicting insert must roll back the schema and prevent API launch. |
| API | The probe requires HTTP 503 on the first authenticated request and then HTTP 200 with the exact seeded balance. A missing warm-up failure also fails the fixture. |

Each step has a 1,500 ms startup budget. The migration receives that full socket timeout and is never retried. The client allows 900 ms per API call, including a 300 ms database call inside the API. The planner rejects late results. The outer deadline is 14 seconds for the whole guest probe. Both stacks run in one supervised job and share its CPU, memory and disk limits. Each has its own guest UID, 0700 directory, synthetic bearer token, database and socket paths. HTTP travels over Unix sockets. No TCP port, host daemon or nested Docker is needed.

## What the probe checks

1. Start both stacks. Attempt to reuse a live directory and endpoint. A process under the left UID must be denied access to both right sockets and the right database. The right API must reject the left token.
2. Increment the left balance to 11. The right balance must still be 10. Kill the left database. The left API must return 503 while a right-side write succeeds.
3. Stop the left API, reclaim its private directory and reuse the name for a failed migration. Verify rollback, no API launch and an unchanged right balance.
4. Start the left stack again. Reject the old left token and the right token. Confirm the fresh balance is 10. Stop API before database, reap both processes and remove each directory. The right balance must stay at 11 until teardown.
5. Repeat in a fresh guest with the supervisor's synthetic dependency cache warm and provisioning denied. Both runs must release their reservations without a capture, grade or worker receipt. A successful lab observation still closes as `Abandoned` in the synthetic journal.

The [device slot](../crates/bench-environment/src/device.rs) is an in-memory model. Loss, expiry and clock rollback fence a session. Cleanup must confirm detachment and reset before reuse. Another controller's lease or a previous session with an identical attempt number cannot release it. Android targets are refused without running a substitute. The tests never contact ADB, an emulator or a physical device.

## Reproduce

Ordinary CI and contributors can run the deterministic tests from the repository root.

```bash
cargo test --locked -p modernflowbench-environment
```

For the integration test use a trusted checkout on the [dedicated VM runner](vm-lab.md#reproduce-on-a-dedicated-host). Run that setup first and keep its private `MFB_VM_ROOT` and `MFB_VM_KERNEL` in this shell. The stack guest also requires the locked Cargo dependencies already cached, static glibc development files and the pinned build environment. The tested Arch x86-64 toolchain used Rust 1.100.0 (0ef1bc386), GCC 16.2.1, glibc 2.44 and binutils 2.47.

```bash
./scripts/lab/build-stack.sh
cargo test --locked -p modernflowbench --lib --features vm-lab \
  supervisor::tests::stack_isolation_cold_and_warm -- --ignored --exact
```

Build once per fresh lab directory. The script builds offline in a temporary target directory, checks the binary against the [monitor pin](../crates/bench-cli/src/supervisor/vm/monitor.py) and refuses to overwrite a previous build. The monitor hashes the same bytes it embeds in the initramfs, capped at 4 MiB. A changed guest or toolchain can invalidate the pin. Rerun the pinned build after changes to the environment crate or its dependencies. Ordinary CI does not rebuild the static guest. Review and reproduce any new binary on the trusted runner before changing the pin. Remove the private lab tree only after verifying the services stopped.

Two separate build paths produced byte-identical binaries on the tested runner. A modified guest was refused at the installation check. The lab covers trusted fixtures sharing one VM. It does not establish isolation for hostile tenants, independent machine failure, TCP networks, production PostgreSQL, Flutter, Android, or arbitrary repository builds. Keep those [release gates](roadmap/README.md#what-counts-as-done) open.
