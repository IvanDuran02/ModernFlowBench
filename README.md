# ModernFlowBench

[![CI](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/ci.yml/badge.svg)](https://github.com/IvanDuran02/ModernFlowBench/actions/workflows/ci.yml)
[![License MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Does your coding agent ship better changes with your workflow?**

ModernFlowBench is an open-source project building a local Rust CLI for comparing AI coding workflows on your own repository. We want developers to measure what changes when they add instructions, memory, skills, planning, reviewers or parallel agents.

**Status — early development.** The M0 specification, synthetic cases and a small Rust domain library are available. You can validate the examples today. The benchmark CLI, live agent runner and public dashboard are planned. No provider account, Docker setup or model credits are needed for the current checks.

[Start with the specification](plan/m0/README.md) · [Roadmap](plan/README.md) · [Contributing](CONTRIBUTING.md)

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

## Try the checks today

Use Linux or WSL with Bash, Git, GNU coreutils, stable Rust with Clippy and rustfmt, and Python 3.14 with venv support. Python checks the design files. The Rust library has no external dependencies.

```sh
git clone https://github.com/IvanDuran02/ModernFlowBench.git
cd ModernFlowBench
rustup component add rustfmt clippy
./scripts/check-rust.sh

python3 -m venv .venv
.venv/bin/python -m pip install -r requirements-dev.txt
PATH="$PWD/.venv/bin:$PATH" ./scripts/check-spec.sh
```

If you installed Rust without rustup, use your package manager for Clippy and rustfmt. See [the contributor guide](CONTRIBUTING.md) for setup, CI and release instructions.

### Read a sample result

The [inventory fixture](plan/m0/03-fixtures.md) tests an exact rarity filter. A patch can implement the filter correctly and still fail because it changes the original item order. The fixture includes a second valid implementation to ensure the grader accepts different solutions.

| Scripted workflow | Accepted | Attempts | Strict success |
| --- | ---: | ---: | ---: |
| Baseline | 1 | 2 | 50% |
| Current | 2 | 2 | 100% |

The [expected report](plan/m0/examples/report.json) shows a **+50 percentage point** difference. These are scripted outcomes on one synthetic task. They test the arithmetic and provide no evidence that one real workflow is better. The next milestone will reproduce this result through an offline CLI.

## Get involved

Start with the [Rust library](crates/bench-core/src/lib.rs), [contract and law registry](plan/m0/02-laws.md) or [fixture answer key](plan/m0/03-fixtures.md). A particularly helpful contribution is a small synthetic case where a plausible grading rule would give the wrong answer.

Please keep proprietary code, credentials, transcripts and real benchmark reports out of issues and pull requests. See [security reporting](SECURITY.md).

## License

[MIT](LICENSE) © 2026 Ivan Duran. Third-party projects cited in the research notes retain their own licenses.
