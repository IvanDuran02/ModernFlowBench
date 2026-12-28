# Contributing to ModernFlowBench

The first implementation goal is a trusted, offline synthetic benchmark. See the [M0 freeze](plan/m0/README.md) for the four contracts and the [roadmap](plan/README.md) for later work. Commands in the CLI design are planned interfaces.

## Development setup

1. Fork the repository, clone your fork and create a branch from the latest `main`.
2. Install stable Rust through [rustup](https://rustup.rs/) or your distribution. Use Python 3.14 with venv and pip, Bash and GNU coreutils. Linux or WSL matches the CI environment.
3. From the checkout root, run the following commands. Dependency installation requires network access. The fixture checks do not contact an agent provider.

```sh
rustup component add rustfmt clippy
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements-dev.txt
./scripts/check-rust.sh
PATH="$PWD/.venv/bin:$PATH" ./scripts/check-spec.sh
```

The Rust script checks formatting, runs Clippy with warnings denied, runs workspace tests and builds a release library. Use `cargo fmt --all` to fix formatting and `cargo test --locked --workspace` for a quick test cycle. Commit Cargo.lock changes with dependency updates.

The specification script checks the frozen file digests, schemas, example records, answer keys and links. A checksum failure means the snapshot differs. Inspect `git diff -- plan` and check line endings first. Never rewrite expected results just to satisfy an implementation.

## Where changes belong

- `crates/bench-core/` contains domain types. Keep scoring independent of the clock, network, filesystem and CLI.
- `plan/` contains the frozen design and audits. Propose subsequent versions in a separate directory with the changes, compatibility policy, independently computed examples and tests for earlier readers. Preserve the M0 files and checksums.
- `scripts/` contains the same checks used in CI. Keep ordinary PR checks deterministic, free of provider credentials and suitable for forks.
- `.github/workflows/` contains read-only CI and the version-tag delivery job. Pin external actions to reviewed full commit hashes.

For a grading change, include the affected contract or law ID, an input that would expose a broken implementation, and the expected answer calculated independently. Explain whether a missing result counts as a failed delivery, invalid evidence or an unlaunched job.

## Pull requests

Keep changes focused. Explain the behavior, include the commands you ran and note any skipped checks. Use invented inputs or redistributable fixtures. Avoid screenshots with account information and never attach private workspaces, raw agent conversations, credentials or paid execution logs. Follow [SECURITY.md](SECURITY.md) for sensitive reports.

## Maintainer release process

[CI](.github/workflows/ci.yml) runs for pull requests, pushes to main and manual dispatches. [Draft release](.github/workflows/release.yml) is triggered by a pushed numeric version tag such as `v0.1.0`. Only maintainers should push release tags.

1. Review the release commit on main, including the workflow, license and version metadata. Check that CI passes and the tag does not already exist.
2. Create an annotated tag at the approved commit and push that specific tag. The workflow reruns CI, verifies main ancestry and packages tracked files.
3. Inspect the draft GitHub release and its notes. Download both assets into one directory and run `sha256sum --check ModernFlowBench.zip.sha256`. Unpack into a new directory and repeat the contributor checks.
4. Publish the reviewed draft manually when ready. This workflow distributes a source and specification archive. It does not publish to crates.io, deploy a site or upload benchmark data.
