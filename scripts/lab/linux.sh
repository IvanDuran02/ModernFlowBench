#!/usr/bin/env bash
# Run on a disposable host with the prerequisites in CONTRIBUTING.md. It also
# lists the labs that are missing here, with the reason for each of them.
# GitHub runs the two parts at the same time: linux.sh grading and linux.sh others.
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

grading() {
    lab verifier::tests::
    lab --exact verifier::project::tests::only_the_own_memory_limit_counts_against_a_program
    lab trial::grading::
}

others() {
    # Give each peak-memory measurement a fresh controller process.
    lab --exact admission::output::tests::four_giant_lines
    lab --exact admission::tests::real_measurements
    lab --exact admission::worker::tests::quotas_and_tree_shutdown
    lab --exact admission::worker::tests::real_crashes
    lab --exact broker::tests::separate_worker_namespace
    lab --exact remote::lab::real_curl_against_a_fake_provider
    lab --exact supervisor::tests::isolated_cold_warm_build
    lab --exact prepare::tests::rust_library
    lab --exact prepare::tests::packages::archives_are_unpacked_in_the_sandbox
    lab --exact prepare::tests::http::python_api
    lab trial::lab::
    lab suite::lab:: --skip suite::lab::a_mounted_folder_is_never_emptied
    lab trial::pilot::
    lab --exact workflow::run::tests::power::a_power_loss_neither_forgets_nor_repeats_a_call

    # A question needs a terminal, so these labs type into the finished command.
    bench="${CARGO_TARGET_DIR:-target}/release/bench"
    if ! cargo build --locked --release -p modernflowbench --bin bench ||
       ! python3 -I scripts/check-prepare-command.py --lab "$bench" ||
       ! python3 -I scripts/check-prepare-command.py --lab --packages "$bench"; then
        echo 'Lab failed: bench prepare' >&2
        failed=1
    fi
}

case "${*-all}" in
    grading) grading ;;
    others) others ;;
    all)
        others
        grading
        ;;
    *)
        echo "There is no part $*. Use grading, others or nothing for both." >&2
        exit 2
        ;;
esac
exit "$failed"
