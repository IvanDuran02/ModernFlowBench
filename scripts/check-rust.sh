#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
# GitHub runs the tests in a job of their own.
[[ ${1-} == --without-tests ]] || cargo test --locked --workspace
cargo build --locked --workspace --release
