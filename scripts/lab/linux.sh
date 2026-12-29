#!/usr/bin/env bash
# Run on a disposable host with the prerequisites in CONTRIBUTING.md.
set -euo pipefail
log=$(mktemp)
trap 'rm -f "$log"' EXIT

failed=0
lab() {
    # Cargo also succeeds when a stale test filter matches nothing.
    if ! cargo test --locked --release -p modernflowbench --lib -- --ignored --test-threads=1 "$@" | tee "$log" ||
       ! grep -Eq '^test result: ok\. [1-9][0-9]* passed;' "$log"; then
        echo "Lab failed or matched no tests: $*" >&2
        failed=1
    fi
}

# Give each peak-memory measurement a fresh controller process.
lab --exact admission::output::tests::four_giant_lines
lab --exact admission::worker::tests::concurrent_scopes
lab --exact admission::tests::real_measurements
lab --exact admission::worker::tests::quotas_and_tree_shutdown
lab --exact admission::worker::tests::real_crashes
lab --exact broker::tests::separate_worker_namespace
lab --exact supervisor::tests::isolated_cold_warm_build
lab trial::lab::
lab verifier::tests::
lab trial::grading::
# AppArmor on the hosted image allows Bubblewrap but denies this test's plain unshare.
lab suite::lab:: --skip suite::lab::a_mounted_folder_is_never_emptied
lab trial::pilot::
exit "$failed"
