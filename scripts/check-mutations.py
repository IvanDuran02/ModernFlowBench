#!/usr/bin/env python3
"""Put known mistakes back, one at a time, and check that the named test notices each of them.

Works on throwaway copies of the sources. Every worker has its own copy."""

import os
import shutil
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKERS = max(1, min(4, (os.cpu_count() or 1) // 2))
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
    # Authored suites: oracles, driver faults and imports.
    ("core", "suite/case.rs", "if !self.requirements.iter().all(open) {", "if false {",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", 'Some(failed) if self.complete(&failed) => return Some("partial_accepted"),', "",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", 'Some(_) if runs["partial"] != runs["noop"] => (),', "Some(_) => (),",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", '!failed("regression").is_some_and(caught)', "false",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", "runs.values().any(|run| run[0] != run[1])", "false",
     "driver_faults_never_become_evidence"),
    ("core", "suite/driver.rs", "if !complete {", "if false {",
     "driver_faults_never_become_evidence"),
    ("core", "suite/driver.rs", "|| !matches!(self.call(base, queries, seed)?, Observation::Answers(_))", "",
     "driver_faults_never_become_evidence"),
    ("core", "suite/driver.rs", "if self.size > MAX_JSON {", "if false {",
     "a_flood_of_answers_stops_before_it_fills_the_memory"),
    ("core", "suite/freeze.rs", "if driver.identity() == *self.identity {", "if true {",
     "evidence_from_another_driver_is_refused"),
    ("core", "suite/case.rs", 'require(patch.paths().all(allowed), "protected_path")?;', "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", 'require(minimal && distinct, "redundant_edit")?;', "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "&& hash(b) == **id", "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "leak(&markers, visible.chain(prompts))", "leak(&markers, visible)",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", "marked(place.as_bytes()) ||", "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "if !seen.insert(name) {", "if !seen.insert(name) && false {",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/tree.rs", '!matches!(part, "" | "." | "..")', "!part.is_empty()",
     "trees_refuse_escapes_and_collisions"),
    ("core", "suite/tree.rs", "!valid_path(p) || blocked(p)", "!valid_path(p)",
     "trees_refuse_escapes_and_collisions"),
    ("core", "suite/strict.rs", "if fields.insert(key, value).is_some() {",
     "fields.insert(key, value); if false {", "only_strict_json_is_accepted"),
    ("core", "suite/strict.rs", "Ok(again) if again == *value =>", "Ok(_) =>",
     "typed_documents_have_exactly_one_shape"),
    # Profiles, exclusions and locked plans.
    ("core", "suite/profile.rs", "return Err(Refusal::Unreviewed(path.clone()));", "continue;",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", 'Context::Runtime if documentation || owner.custom() => "runtime_file",', "",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "if !matches!(classify(path), Some(Context::Agent | Context::Review)) {",
     "if false {", "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "|| CREDENTIALS.contains(&name)", "",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/plan.rs", "leak(&self.markers, components.home())", "None::<String>",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/plan.rs", "(true, false) => return Err(Refusal::Incomplete(blocked)),", "",
     "an_incomplete_setup_is_never_called_current"),
    ("core", "suite/plan.rs", "request.expected.unknown(components.unknown())",
     "request.expected.unknown(vec![])", "an_incomplete_setup_is_never_called_current"),
    ("core", "suite/plan.rs", "profile != Profile::Ordinary && start == baseline", "false",
     "an_arm_without_any_difference_is_refused"),
    ("core", "suite/plan.rs", "entry.case.edited().any(managed)", "false",
     "a_task_that_breaks_in_one_arm_leaves_every_arm"),
    ("core", "suite/plan.rs", "|| session.observe(base, tree, &queries, seed)? != seen", "",
     "preflight_faults_refuse_the_plan_instead_of_dropping_tasks"),
    ("core", "suite/plan.rs", "if (rank + round) % 2 == 1 {", "if false {",
     "schedules_are_complete_and_balanced"),
    ("core", "suite/plan.rs", "if confirmed == self.digest {", "if true {",
     "a_consistent_forgery_does_not_survive_the_rebuild"),
    ("core", "suite/freeze.rs", "if suite.digest == digest {", "if true {",
     "a_consistent_forgery_does_not_survive_the_rebuild"),
    ("core", "suite/driver.rs", "call.request_digest == request(tree, queries, seed)", "true",
     "a_consistent_forgery_does_not_survive_the_rebuild"),
    ("core", "suite/freeze.rs", "if changed.is_empty() {", "if true {",
     "another_driver_has_to_reach_the_same_decisions"),
    # Import folders, the private store and trial copies.
    ("cli", "suite/mod.rs", "|| meta.nlink() != 1", "",
     "authored_folders_are_read_without_following_or_waiting_for_anything"),
    ("cli", "suite/mod.rs", "|| schema(&db)? != schema(&reference)?", "",
     "a_changed_store_is_refused"),
    ("cli", "suite/mod.rs", "clear(&copies)?;\n        folder(&copies)?;", "let _ = folder(&copies);",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "let _ = fs::remove_dir_all(&self.path);", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
]


def run(work, crate, test):
    package = "modernflowbench" if crate == "cli" else f"modernflowbench-{crate}"
    return subprocess.run(
        ["cargo", "test", "--offline", "--locked", "-p", package, "--lib", test], cwd=work,
        # Copies stay small without debug information.
        env={**os.environ, "CARGO_TARGET_DIR": str(work / "target"), "CARGO_PROFILE_DEV_DEBUG": "0"},
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180,
    )


def prepare(base):
    """Copy the sources and require that every test passes without a mistake."""
    base.mkdir()
    for filename in ["Cargo.toml", "Cargo.lock"]:
        shutil.copy(ROOT / filename, base)
    for folder in ["crates", "plan"]:
        shutil.copytree(ROOT / folder, base / folder, symlinks=True)
    for crate in ("cli", "core", "environment"):
        baseline = run(base, crate, "")
        if baseline.returncode:
            raise RuntimeError(baseline.stdout)


def replay(work, cases):
    for crate, filename, old, new, test in cases:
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


# On disk, because /tmp is often kept in memory.
with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")) as directory:
    base = Path(directory).resolve() / "base"
    prepare(base)
    copies = [base.with_name(f"copy{n}") for n in range(WORKERS)]
    for copy in copies:
        shutil.copytree(base, copy, symlinks=True)
    with ThreadPoolExecutor(WORKERS) as pool:
        shares = [pool.submit(replay, copy, CASES[n::WORKERS]) for n, copy in enumerate(copies)]
    for share in shares:
        share.result()
print(f"All {len(CASES)} regressions were caught")
