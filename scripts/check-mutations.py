#!/usr/bin/env python3
"""Replay the demo, broker, adapter, supervisor and environment audit regressions in a throwaway workspace."""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# Replace exactly one expression. Compilation failures and unrelated test
# failures never count as a successful detection.
CASES = [
    ("environment", "device.rs", "now < self.last_ms || deadline <= now", "false",
     "device_reservations_and_checks_reject_expiry_and_clock_rollback"),
    ("environment", "device.rs", "self.last_ms = self.last_ms.max(now);", "",
     "device_reservations_and_checks_reject_expiry_and_clock_rollback"),
    ("environment", "device.rs", "self.fenced = true;", "",
     "incomplete_cleanup_fences_a_healthy_device"),
    ("environment", "lib.rs", "if observed != Some(expected)", "if false",
     "only_a_completed_migration_unlocks_the_api"),
    ("environment", "lib.rs", "dep.role.condition() != condition", "false",
     "invalid_graphs_do_not_produce_plans"),
    ("environment", "device.rs", "!Rc::ptr_eq(active, &lease.identity)", "false",
     "device_loss_fences_and_never_releases_another_session"),
    ("cli", "supervisor/mod.rs", "lease.held,", "None,",
     "local_completion_survives_a_concurrent_fork"),
    ("cli", "supervisor/journal.rs", "self.claim_image(attempt, stopping)?",
     "self.verify_image(attempt, stopping)?", "surviving_runtime_holds_slot_across_coordinator_loss"),
    ("cli", "supervisor/journal.rs", "if self.clock.now() >= deadline {", "if false {",
     "expiry_never_issues_a_receipt_or_strands_a_slot"),
    ("cli", "supervisor/mod.rs", "live().admit(limits)?;", "",
     "shrinking_capacity_abandons_before_allocation"),
    ("cli", "supervisor/capacity.rs", "if used > bound", "if false",
     "every_hard_limit_stops_capture_and_reclaims"),
    ("cli", "supervisor/image.rs", "published.is_some() && !removing", "false",
     "replacement_files_are_quarantined_without_deletion"),
    ("cli", "supervisor/journal.rs", "header != snapshot.dependency()", "false",
     "poison_is_refused_before_reservation"),
    ("cli", "supervisor/journal.rs", "runner.recover()?;", "",
     "abrupt_exit_reconciles_each_transition_twice"),
    ("cli", "adapters/mod.rs", "self.blocked || self.awaiting_trace", "self.blocked",
     "missing_or_malformed_codex_trace_prevents_next_launch"),
    ("cli", "adapters/mod.rs", "!self.plan.threads.insert(thread.hex())", "false",
     "failed_attempts_consume_their_thread"),
    ("cli", "adapters/mod.rs", "if observation.is_err()", "if false",
     "release_drift_blocks_plan_even_on_signout"),
    ("cli", "adapters/selection.rs", "self.challenge != challenge", "false",
     "precedence_binding_expiry_and_replay"),
    ("cli", "adapters/mod.rs", "evidence.fresh != Support::Supported", "false",
     "capability_and_binding_refusals_precede_dispatch"),
    ("cli", "adapters/mod.rs", "if !output.metadata_warning", "if true",
     "terminal_warning_and_reuse_block_identity"),
    ("cli", "lib.rs", 'verdict["drift"] == "matched"', "true", "matrix_hole"),
    ("cli", "lib.rs", 'if incomplete {3}else{0}', "0", "matrix_hole"),
    ("cli", "lib.rs", 'row["usage"]["cost_usd_micros"]["value"].as_u64()',
     "Some(0)", "matrix_hole"),
    ("cli", "lib.rs", 'require(row["run_id"] == design.run["run_id"])?;', "", "matrix_hole"),
    ("cli", "store.rs", 'counts == (self.seen.len(), self.dispatches.len(), self.objects.len())',
     "true", "forged_frozen"),
    ("core", "inventory.rs", 'if run(&original, driver.unchanged).is_some() {',
     "if false {", "same_missing_report"),
    ("cli", "broker/mod.rs", ".min(request.request_cap)", "",
     "issuer_caps_each_call_even_when_all_replies_are_lost"),
    ("cli", "broker/mod.rs", "if let Err(error) = s.check(lease.terms, request.request_cap)",
     "if let Err(error) = Ok::<(),Error>(())", "expiry_during_commit_records_unsent_before_any_call"),
    ("cli", "broker/ledger.rs", "if prior != boot", "if false",
     "throttle_from_another_boot_is_permanent_for_that_window"),
    ("cli", "broker/ledger.rs", "AND ceiling=?", "AND ?>0",
     "changing_either_pool_ceiling_is_denied"),
    ("cli", "broker/mod.rs", "|| old.window != next.window", "",
     "changed_window_on_refresh_fences_existing_lease"),
    ("cli", "broker/mod.rs", "s.store.revoke(None)?;", "",
     "drift_is_durable_before_another_login"),
    ("cli", "broker/mod.rs", "|| t.settle_by_boot_ms < t.deadline_boot_ms", "",
     "settlement_cannot_precede_dispatch_deadline"),
]


def run(work, crate, test):
    package = "modernflowbench" if crate == "cli" else f"modernflowbench-{crate}"
    return subprocess.run(
        ["cargo", "test", "--offline", "--locked", "-p", package, "--lib", test],
        cwd=work, env={**os.environ, "CARGO_TARGET_DIR": str(work / "target")},
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180,
    )


def check(work):
    for filename in ["Cargo.toml", "Cargo.lock"]:
        shutil.copy(ROOT / filename, work)
    for folder in ["crates", "plan"]:
        shutil.copytree(ROOT / folder, work / folder, symlinks=True)
    for crate in ("cli", "core", "environment"):
        baseline = run(work, crate, "")
        if baseline.returncode:
            raise RuntimeError(baseline.stdout)
    for crate, filename, old, new, test in CASES:
        path = work / f"crates/bench-{crate}/src/{filename}"
        if not path.resolve().is_relative_to(work):
            raise RuntimeError("mutation target escaped the temporary workspace")
        original = path.read_text()
        if original.count(old) != 1:
            raise RuntimeError(f"Update mutation target in {filename}: {old}")
        try:
            path.write_text(original.replace(old, new))
            result = run(work, crate, test)
            if not result.returncode or f"::{test} ... FAILED" not in result.stdout:
                raise RuntimeError(f"Mutation escaped {test}: {old}\n{result.stdout}")
            print(f"{test} caught the regression in {filename}")
        finally:
            path.write_text(original)


with tempfile.TemporaryDirectory() as directory:
    check(Path(directory).resolve())
