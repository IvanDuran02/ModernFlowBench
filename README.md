# ModernFlowBench

[![CI](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/ci.yml/badge.svg)](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/ci.yml)
[![License MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Does your coding agent ship better changes with your workflow?**

ModernFlowBench is an open-source project building a local Rust CLI for comparing AI coding workflows on your own repository. We want developers to measure what changes when they add instructions, memory, skills, planning, reviewers or parallel agents.

**M2 synthetic trials.** The [offline pilot](docs/pilot.md) exercises three scripted profiles through grading and recovery. Live comparisons remain blocked. [Independent grading](docs/grading.md) checks stored trials, preserves the original verdict and regrades offline. The optional verifier lab compares HTTP replies with committed SQLite writes. [Trials](docs/trials.md) run a locked plan with one confined, scripted worker at a time, answer its requests and record what it changed. Inference is synthetic. The [suite planner](docs/suite.md) tests graders with scripted edits, applies the bare, ordinary and current profiles and locks a complete comparison for a synthetic project. The [environment lab](docs/environment-lab.md) plans service dependencies and checks two isolated SQLite/API stacks in one disposable guest. Device leases are simulated. The [M2.8 admission library](docs/admission.md) lets independent scripted runs share one Linux resource pool. The [synthetic supervisor](docs/supervisor.md) tests single-job limits, cache isolation and crash recovery. An optional [VM lab](docs/vm-lab.md) checks shutdown after coordinator loss. The [adapter tests](docs/adapters.md) cover simulated T3 selection import, a generic executable and a pinned Codex build. The Rust CLI can inspect a repository, record a private inventory and run the M1.1 synthetic demo. The [Rust broker](docs/broker.md) tests consent and spending limits with a synthetic provider. The CLI cannot start an agent, execute your project, call a provider or publish results yet. Those capabilities have separate [roadmap gates](docs/roadmap/README.md).

[Start with the specification](plan/m0/README.md) · [Roadmap](docs/roadmap/README.md) · [Contributing](CONTRIBUTING.md)

## Quick start

From a trusted checkout on Linux or WSL with stable Rust and a C compiler, run the demo with one command.

```bash
cargo run --locked --release --bin bench -- demo --fixture inventory-v1
```

Cargo downloads dependencies on the first build. The built `target/release/bench` executable runs offline without Python, Docker, an agent or provider credentials. It ignores project files and settings.

```text
Synthetic inventory-v1   4/4 graded   $0
Baseline   1/2     Current   2/2     Difference   +50 pp
Descriptive only. No winner declared.
```

Open `report.html` in the output directory printed by the command. Each run gets a new directory under `$XDG_STATE_HOME/modernflowbench` or `~/.local/state/modernflowbench`. The directory also contains `report.json`, `junit.xml` and the private replay journal `state.sqlite3`. Remove the directory when you no longer need the demo.

### Inspect a project

Run the built executable from a trusted location on Linux or WSL2 with `openat2` and procfs. Point it at the project you want to inspect.

```bash
target/release/bench doctor --repo .
target/release/bench discover --repo .
```

Doctor reports local capabilities without starting project tools or checking accounts. Discover reads Git HEAD by default and saves a private inventory. Use `--working-tree` for a plain folder or local edits. This includes ignored files except [explicit exclusions](docs/preflight.md). The scan never runs the project's builds or tests. It cannot establish whether your workflow helps yet.

Read the [scope, storage and limits](docs/preflight.md) before using private projects. [Optional private settings](docs/preflight.md#optional-private-settings) can lower scan limits, preview declared model settings and record reviewed false positives. See the [feasibility results](docs/roadmap/feasibility.md) for the provider and storage experiments.

### Run in CI

```bash
cargo build --locked --release --bin bench
target/release/bench --ci --format json demo --fixture inventory-v1 --out reports
```

Choose a **new** directory under an existing trusted parent without symlinks. The CLI writes one [status object](plan/m0/examples/cli-result.json) to stdout. Gate on the command exit code. The demo returns 0 when it reproduces the frozen answers. JUnit intentionally records the first baseline attempt as a failure. Import it as informational if your CI normally fails on any unsuccessful test.

If a worker fails to return a usable snapshot, the CLI exits with code 3 and reason `uncertain_dispatch`. When storage is healthy, the partial report preserves earlier results, marks the interrupted attempt invalid and lists later attempts as unrun. JUnit marks missing outcomes as errors. The private journal distinguishes launch, process, transport and invalid-output failures. For rejected synthetic snapshots it keeps up to 1 KiB of the response locally for diagnosis. The bounds show how much missing evidence could change the result. They are not confidence intervals.

### Set up for development

Run `./setup` from the project root to build the binary and check the Rust code, frozen specifications and offline demo. For a fresh checkout, run this in the directory where you want the `ModernFlowBench` folder.

```bash
curl -fsSL https://raw.githubusercontent.com/IvanDuran02/ModernFlowBench/main/setup | bash
```

This executes the [setup script](setup) from `main`. It clones the repo, prepares a local `.venv` and runs the checks. It asks before adding Rust components and refuses to overwrite an existing checkout. See [prerequisites and manual setup](CONTRIBUTING.md#development-setup) to inspect the code first.

## What a comparison should tell you

Imagine adding a second agent to review every patch. It catches regressions but doubles the number of model calls. Is that worth it for routine fixes? What about a feature spanning several packages?

ModernFlowBench will compare the same tasks under matched conditions and show the trade-offs by task type.

| Question | Evidence |
| --- | --- |
| Did the change solve the problem? | Independent acceptance checks and existing behavior that must still work |
| Did the workflow help consistently? | Tasks gained and lost, repeated attempts, missing grades and uncertainty |
| What did it cost? | Wall time, token usage and cost per accepted delivery including failures, retries and child agents |
| Is the comparison fair? | Requested and observed model, effort, harness, available tools, isolation and budget |

## How the planned audit works

1. **Select a repository and agent.** Discover the stack, tests and context sources. Ask before installing missing tools or authorizing spend.
2. **Freeze the tasks.** Validate each grader against known good, incomplete and broken solutions. Reserve unseen work for confirmation.
3. **Vary one workflow at a time.** Compare ordinary documentation with the current setup. Include a documentation-scrubbed baseline when the project still builds. Record defaults the harness cannot disable.
4. **Grade the delivered changes.** Run independent checks, account for every scheduled attempt, and keep a local report. Missing evidence stays visible.
5. **Share only by choice.** The proposed public site will separate fixed-suite scores from improvements on private projects. The [publication design](plan/publication.md) describes account-free consent, controlled exports and withdrawal.

## Read a sample result

The [inventory fixture](plan/m0/03-fixtures.md) tests an exact rarity filter. A patch can implement the filter correctly and still fail because it changes the original item order. The fixture includes a second valid implementation to ensure the grader accepts different solutions.

| Scripted workflow | Accepted | Attempts | Strict success |
| --- | ---: | ---: | ---: |
| Baseline | 1 | 2 | 50% |
| Current | 2 | 2 | 100% |

The [expected report](plan/m0/examples/report.json) shows a **+50 percentage point** difference. These are scripted outcomes on one synthetic task. They test the arithmetic and provide no evidence that one real workflow is better.

## Get involved

Start with the [Rust library](crates/bench-core/src/lib.rs), [contract and law registry](plan/m0/02-laws.md) or [fixture answer key](plan/m0/03-fixtures.md). A particularly helpful contribution is a small synthetic case where a plausible grading rule would give the wrong answer.

Please keep proprietary code, credentials, transcripts and real benchmark reports out of issues and pull requests. See [security reporting](SECURITY.md).

## License

[MIT](LICENSE) © 2026 Ivan Duran. Third-party projects cited in the research notes retain their own licenses.
