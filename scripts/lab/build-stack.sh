#!/usr/bin/env bash
# Build only the trusted synthetic guest. Never run the example on the host.
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${MFB_VM_ROOT:?Set MFB_VM_ROOT to the private, extracted VM lab first}"
dest="$MFB_VM_ROOT/stack-lab"
if [[ "$MFB_VM_ROOT" != /* || ! -d "$MFB_VM_ROOT" || ! -O "$MFB_VM_ROOT" ||
      -L "$MFB_VM_ROOT" || -e "$dest" || -L "$dest" ||
      "$(stat -c %a "$MFB_VM_ROOT")" != 700 ]]; then
    echo 'Expected a private 0700 lab directory with no existing stack-lab.' >&2
    exit 2
fi
umask 077
build=$(mktemp -d)
trap 'rm -rf -- "$build"' EXIT
export CARGO_TARGET_DIR="$build"
target=x86_64-unknown-linux-gnu
flags=(-Ctarget-feature=+crt-static -Cstrip=symbols
       "--remap-path-prefix=$PWD=/src"
       "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
       "--remap-path-prefix=$build=/build")
export CARGO_ENCODED_RUSTFLAGS
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; echo "${flags[*]}")
cargo build --locked --offline --release --target "$target" -p modernflowbench-environment --example stack_lab
guest="$build/$target/release/examples/stack_lab"
digest=$(sha256sum < "$guest")
digest=${digest%% *}
# The trusted monitor is the single source of the guest pin. A toolchain
# mismatch must never silently approve a replacement.
if ! grep -Fxq "STACK_SHA256 = \"$digest\"" crates/bench-cli/src/supervisor/vm/monitor.py; then
    echo "Guest digest $digest differs from the lab pin. Check the documented toolchain." >&2
    exit 1
fi
set -C
cat "$guest" > "$dest"
echo "Verified synthetic guest $digest"
