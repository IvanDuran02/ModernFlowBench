#!/usr/bin/env python3
"""Put known mistakes back, one at a time, and check that the named test notices each of them.

Works on throwaway copies of the sources. Every worker has its own copy."""

import os
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKERS = max(1, min(4, (os.cpu_count() or 1) // 2))
# Replace exactly one expression. Compilation failures and unrelated test
# failures never count as a successful detection. The last field names a test
# or a script in this folder.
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
    ("core", "suite/case.rs", 'Some(failed) if self.complete(failed) => return Some("partial_accepted"),', "",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", 'Some(_) if runs["partial"][0].digest != runs["noop"][0].digest => (),', "Some(_) => (),",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", '!failed("regression").is_some_and(caught)', "false",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", "&& failed.is_subset(&guards)", "",
     "oracles_that_cannot_tell_edits_apart_are_rejected"),
    ("core", "suite/case.rs", "runs.values().any(|run| run[0].digest != run[1].digest)", "false",
     "driver_faults_never_become_evidence"),
    ("core", "suite/driver.rs", "if !complete {", "if false {",
     "driver_faults_never_become_evidence"),
    ("core", "suite/driver.rs", "|| !alive(self.call(base, queries, seed)?)", "",
     "driver_faults_never_become_evidence"),
    ("core", "suite/driver.rs", "if self.size > MAX_JSON {", "if false {",
     "a_flood_of_answers_stops_before_it_fills_the_memory"),
    ("core", "suite/driver.rs", "if self.0.len() + bytes.len() > MAX_JSON {", "if false {", "memory.rs"),
    ("core", "suite/case.rs", "let seen = [self.shown(&run()?), self.shown(&run()?)];",
     "let held = [run()?, run()?]; let seen = held.each_ref().map(|s| self.shown(s)); std::mem::forget(held);",
     "memory.rs"),
    ("core", "suite/driver.rs", "if self.seen.insert(digest.clone()) {", "if self.objects.get(&digest).is_none() {",
     "a_flood_of_answers_stops_before_it_fills_the_memory"),
    ("core", "suite/driver.rs", "if self.driver.identity() == self.identity {", "if true {",
     "evidence_from_another_driver_is_refused"),
    ("core", "suite/driver.rs", "        self.same_driver()?;\n", "",
     "evidence_from_another_driver_is_refused"),
    ("core", "suite/tree.rs", "path.strip_prefix(rule.strip_suffix('/').unwrap_or(rule))", "path.strip_prefix(rule)",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "if total > MAX_BLOBS {", "if false {",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "if bytes.len() > MAX_BLOB {", "if false {",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", 'require(files.iter().all(marked), "canary")?;', "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "if stack.len() > MAX_STACK {", "if false {",
     "an_oversized_stack_is_refused"),
    ("core", "suite/case.rs", 'require(protected.iter().all(untouched), "protected_path")?;', "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", "!edited.blocks(rule) && ", "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", "valid_rule(rule) && !base.blocks(rule)", "valid_rule(rule)",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/tree.rs", "let path = path.strip_suffix('/').unwrap_or(path);\n        path.match_indices", "path.match_indices",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", 'require(minimal && distinct, "redundant_edit")?;', "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "if hash(&bytes) != **id {", "if false {",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "leak(&markers, visible.chain(prompts))", "leak(&markers, visible)",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", "marked(place.as_bytes()) ||", "",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/freeze.rs", "if !seen.insert(name) {", "if !seen.insert(name) && false {",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/tree.rs", '!matches!(part, "" | "." | "..")', "!part.is_empty()",
     "trees_refuse_escapes_and_collisions"),
    ("core", "suite/tree.rs", "!valid_path(path) || tree.blocks(path)", "!valid_path(path)",
     "trees_refuse_escapes_and_collisions"),
    ("core", "suite/strict.rs", "if self.seen.get() > self.max {", "if false {", "memory.rs"),
    ("core", "suite/freeze.rs", "strict::import(manifest)?", "strict::parse(manifest)?",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", "strict::import(&files[0])?", "strict::parse(&files[0])?",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/case.rs", "strict::import(&files[1])?", "strict::parse(&files[1])?",
     "imports_bind_every_byte_and_identifier"),
    ("core", "suite/profile.rs", "strict::import(bytes)?", "strict::parse(bytes)?",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/strict.rs", "if fields.insert(key, value).is_some() {",
     "fields.insert(key, value); if false {", "only_strict_json_is_accepted"),
    ("core", "suite/strict.rs", "Ok(again) if again == *value =>", "Ok(_) =>",
     "typed_documents_have_exactly_one_shape"),
    # Records have to name what they are about, even though the plan would still
    # reopen without that. Only the independent derivation notices.
    ("core", "suite/case.rs", '"control_id":control.id,"seed":seed', '"control_id":"noop","seed":seed',
     "check-suite.py"),
    ("core", "suite/freeze.rs", "&[&case.digest],", "&[],", "check-suite.py"),
    ("core", "suite/freeze.rs", "&[&rejections, &index],", "&[&rejections],", "check-suite.py"),
    ("core", "suite/plan.rs", "        for entry in &self.entries {",
     "        for entry in self.entries.iter().rev() {", "check-suite.py"),
    # Profiles, exclusions and locked plans.
    ("core", "suite/profile.rs", "return Err(Refusal::Unreviewed(path.clone()));", "continue;",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", 'Context::Runtime if documentation || owner.custom() => "runtime_file",', "",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "let known = home_kind(path) == Some(component.kind);",
     "let known = home_kind(path).is_some();", "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", 'let text = name.ends_with(".md") || name.ends_with(".mdc");', "let text = true;",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "|| !AGENT_DIRS.contains(folders.first()?)", "",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "_ if !self.paths.is_empty() => false,", "",
     "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "context.rs", "if editor || matches!(", "if matches!(",
     "names_are_classified_by_what_an_agent_does_with_them"),
    ("core", "context.rs", " && !skill(n)", "", "names_are_classified_by_what_an_agent_does_with_them"),
    ("core", "context.rs", " && n + 1 < parts.len()", "", "names_are_classified_by_what_an_agent_does_with_them"),
    ("core", "suite/profile.rs", "|| !text ||", "||", "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "|| file.exec()", "", "component_documents_cannot_hide_or_smuggle_files"),
    ("core", "suite/profile.rs", "Tree::new(files.collect())?;", "drop(files);",
     "component_documents_cannot_hide_or_smuggle_files"),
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
    ("core", "suite/plan.rs", '"expected":request.expected,"primary":primary,', '"primary":primary,',
     "a_plan_digest_covers_every_input"),
    ("core", "suite/plan.rs", "plan.draft.objects.stored(&mut object)?;", "",
     "a_locked_plan_reopens_from_its_digest_alone"),
    ("core", "suite/freeze.rs", "suite.objects().stored(&mut object)?;", "",
     "a_locked_plan_reopens_from_its_digest_alone"),
    ("core", "suite/freeze.rs", "if suite.digest != digest {", "if false {",
     "a_consistent_forgery_does_not_survive_the_rebuild"),
    ("core", "suite/driver.rs", "call.request_digest == request(tree, queries, seed)", "true",
     "a_consistent_forgery_does_not_survive_the_rebuild"),
    ("core", "suite/freeze.rs", "if changed.is_empty() {", "if true {",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/freeze.rs", "candidate[format!(\"{kind}_id\")] = json!(stamp.id(kind));", "",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/freeze.rs", "if stamp.namespace == self.env.stamp.namespace {", "if false {",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/plan.rs", "if stamp.namespace == self.draft.index.request.stamp.namespace {", "if false {",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/freeze.rs", "        index.stamp = stamp;\n", "",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/freeze.rs", "            Err(Refusal::NoEligibleCase(rejected)) => rejected,\n", "",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/freeze.rs", 'rejected.iter().find(|r| r.reason == "unverified")',
     'rejected.iter().find(|r| r.reason == "unverified" && !self.rejected.iter().any(|old| old.reason == r.reason))',
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/plan.rs", "            Err(Refusal::NoContrast(excluded)) => excluded,\n", "",
     "another_driver_has_to_reach_the_same_decisions"),
    ("core", "suite/plan.rs", "(e.arm_id.clone(), e.reason)", "(None::<String>, e.reason)",
     "another_driver_has_to_reach_the_same_decisions"),
    # Import folders, the private store and trial copies.
    ("cli", "suite/mod.rs", "ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS", "ResolveFlags::BENEATH",
     "authored_folders_are_read_without_following_or_waiting_for_anything"),
    ("cli", "suite/mod.rs", "|| meta.nlink() != 1", "",
     "authored_folders_are_read_without_following_or_waiting_for_anything"),
    ("cli", "suite/mod.rs", "|| schema(&db)? != schema(&reference)?", "",
     "a_changed_store_is_refused"),
    ("cli", "suite/mod.rs", "&& !same.exists(params![id, bytes])?", "&& false",
     "a_changed_store_is_refused"),
    ("cli", "suite/mod.rs", "if !known(&tx, kind, id)? {", "if false {",
     "a_changed_store_is_refused"),
    ("cli", "suite/mod.rs", "if read(File::open(lock.path())?, MARK, MARKED.len()).as_deref() != Some(MARKED) {",
     "if false {", "a_store_changes_nothing_that_it_did_not_create"),
    ("cli", "suite/mod.rs", "recover(&copies, &limit(MAX_DELETION))?;", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "            trial.delete(copies, &limit(MAX_DELETION))?;",
     "            let _ = trial.delete(copies, &limit(MAX_DELETION));",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "self.copies().map(drop)", "Ok(())",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "self.copies().map(drop)", "self.copies.get().map_or(Ok(()), |_| self.copies().map(drop))",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "if Instant::now() >= end {", "if false {",
     "a_deletion_ends_while_someone_keeps_adding_files"),
    ("cli", "suite/mod.rs", "if Self::name(found.ino(), found.created()).as_deref() != Some(name) {", "if false {",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "if Self::name(found.ino(), found.created()).as_deref() != Some(name) {",
     "if ![Self::name(found.ino(), found.created()), Some(format!(\"trial-{}\", found.ino()))].contains(&Some(name.into())) {",
     "an_old_trial_needs_proof_that_a_store_made_it"),
    ("cli", "suite/mod.rs", "born.ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;",
     "born.unwrap_or_else(|_| SystemTime::now()).duration_since(SystemTime::UNIX_EPOCH).ok()?;",
     "an_old_trial_needs_proof_that_a_store_made_it"),
    ("cli", "suite/mod.rs", "(!born.is_zero()).then(", "true.then(",
     "an_old_trial_needs_proof_that_a_store_made_it"),
    ("cli", "suite/mod.rs", "if Self::name(found.ino(), found.created()).as_deref() != Some(name) {",
     "if name.split('-').nth(1) != Some(&*found.ino().to_string()) {",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "if marked(folder.folder()).inspect_err(|_| restore())? {", "if false {",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "marked(folder.folder()).inspect_err(|_| restore())?", "marked(folder.folder())?",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "marked(folder.folder()).inspect_err(|_| restore())?",
     "marked(folder.folder()).unwrap_or(false)", "a_store_survives_a_recovery_that_runs_out_of_handles"),
    ("cli", "suite/mod.rs", "if !meta.is_file() || meta.len() != MARKED.len() as u64 {",
     "if meta.len() != MARKED.len() as u64 {",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "if !meta.is_file() || meta.len() != MARKED.len() as u64 {",
     "if !meta.is_file() || meta.nlink() != 1 || meta.len() != MARKED.len() as u64 {",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "        vacate(copies)?;\n", "",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "if let Some(_lock) = new.ok().and_then(|new| DirectoryLock::new(new.into()).ok()) {",
     "if true {",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "new.ok().and_then(|new| DirectoryLock::new(new.into()).ok())",
     "unlock(copies.folder(), NEW).ok().flatten()",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "        restore();\n", "",
     "a_store_keeps_what_someone_moved_between_its_trials"),
    ("cli", "suite/mod.rs", "    let _ = vacate(copies);\n", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "let _ = fs::remove_dir(&path);", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "    loop {\n        in_time()?;\n", "    in_time()?;\n    loop {\n",
     "a_deletion_ends_while_someone_keeps_adding_files"),
    ("cli", "suite/mod.rs", "names(folder, in_time)?", "names(folder, &|| Ok(()))?",
     "a_deletion_ends_while_someone_keeps_adding_files"),
    ("cli", "suite/mod.rs", "names(copies.folder(), in_time)", "names(copies.folder(), &|| Ok(()))",
     "a_deletion_ends_while_someone_keeps_adding_files"),
    ("cli", "suite/mod.rs", "let name = name.map_err(stuck)?;", "let Ok(name) = name else { continue };",
     "a_deletion_ends_while_someone_keeps_adding_files"),
    ("cli", "suite/mod.rs", "        self.stayed()?;\n        self.copies().map(drop)", "        self.copies().map(drop)",
     "a_renamed_store_never_touches_the_one_that_took_its_place"),
    ("cli", "suite/mod.rs", "Error::Leftovers(real(&self.folder))", "Error::Leftovers(real(copies).join(&self.name))",
     "a_store_only_deletes_its_own_trials"),
    ("cli", "suite/mod.rs", "let flags = RenameFlags::NOREPLACE;", "let flags = RenameFlags::empty();",
     "a_deletion_never_replaces_a_locked_folder"),
    ("cli", "suite/mod.rs", "if unlock(folder, &name)?.is_none() {",
     "if unlock(folder, &name).is_ok_and(|found| found.is_none()) {",
     "a_store_only_deletes_its_own_trials"),
    ("cli", "suite/mod.rs", "lock().inspect_err(|_| restore())?", "lock()?",
     "a_store_only_deletes_its_own_trials"),
    ("cli", "suite/mod.rs", "let _ = store.copies();", "store.copies()?;",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "let path = trial.folder.path();", "let path = self.dir.join(COPIES).join(&trial.name);",
     "a_renamed_store_never_touches_the_one_that_took_its_place"),
    ("cli", "suite/mod.rs", "empty(self.folder.folder(), in_time)",
     "File::open(copies.path().join(&self.name)).and_then(|folder| empty(&folder, in_time))",
     "a_store_only_deletes_its_own_trials"),
    ("cli", "broker/storage.rs", "flock(&handle, FlockOperation::NonBlockingLockExclusive)?;", "",
     "a_store_only_deletes_its_own_trials"),
    ("cli", "broker/storage.rs", "    private(&File::open(dir)?, name)?;\n", "",
     "private_storage_rejects_rebinding_and_schema_drift"),
    ("cli", "broker/storage.rs", '["", "-journal", "-wal", "-shm"]', '["", "-journal", "-wal"]',
     "nothing_else_can_pose_as_a_file_of_the_database"),
    ("cli", "broker/storage.rs", "!meta.is_file()", "false",
     "nothing_else_can_pose_as_a_file_of_the_database"),
    ("cli", "broker/storage.rs", "|| meta.mode() & 0o077 != 0", "",
     "nothing_else_can_pose_as_a_file_of_the_database"),
    ("cli", "broker/storage.rs", "|| meta.nlink() != 1", "",
     "nothing_else_can_pose_as_a_file_of_the_database"),
    ("cli", "suite/mod.rs", "        vacate(copies)?;\n", "",
     "a_copy_that_runs_out_of_handles_leaves_nothing_behind"),
    ("cli", "suite/mod.rs", "let stayed = is_at(copies.folder(), &place);", "let stayed = true;",
     "a_store_only_deletes_its_own_trials"),
    ("cli", "suite/mod.rs", "let stayed = is_at(self.lock.folder(), &self.dir);", "let stayed = true;",
     "a_renamed_store_never_touches_the_one_that_took_its_place"),
    ("cli", "broker/storage.rs", "db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_ROW)?;", "",
     "a_changed_store_is_refused"),
    ("cli", "broker/storage.rs", "MAX_JSON as i32 + 1024;", "MAX_JSON as i32;",
     "a_changed_store_is_refused"),
    ("cli", "suite/mod.rs", "if !copies.is_some_and(|copies| self.trial.delete(copies, &limit(MAX_DELETION)).is_ok()) {",
     "if false {",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "self.store.left.borrow_mut().push(self.trial.clone());", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "if file.exec() { 0o700 } else { 0o600 }", "0o600",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "if is_at(self.folder.folder(), &path) {", "if true {",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "root.set_permissions(Permissions::from_mode(0o700))?;", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "fs::set_permissions(&path, open.clone())?;", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "folder.folder().set_permissions(open)?;", "",
     "trials_share_no_files_with_each_other_or_the_plan"),
    ("cli", "suite/mod.rs", "OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW", "OFlags::PATH | OFlags::DIRECTORY",
     "trials_share_no_files_with_each_other_or_the_plan"),
]


def run(work, crate, test):
    package = "modernflowbench" if crate == "cli" else f"modernflowbench-{crate}"
    command = ["cargo", "test", "--offline", "--locked", "-p", package, "--lib", test]
    if test.endswith(".rs"):
        command[-2:] = ["--features", "fixture-tests", "--test", test.removesuffix(".rs")]
    if test.endswith(".py"):
        command = [sys.executable, "-I", f"scripts/{test}"]
    return subprocess.run(
        command, cwd=work,
        # Copies stay small without debug information. A test that fails can
        # leave files behind, so its temporary folder is deleted with the copy.
        env={**os.environ, "CARGO_TARGET_DIR": str(work / "target"), "CARGO_PROFILE_DEV_DEBUG": "0",
             "TMPDIR": str(work / "tmp")},
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180,
    )


def prepare(base):
    """Copy the sources and require that every test passes without a mistake."""
    base.mkdir()
    (base / "tmp").mkdir(mode=0o700)
    for filename in ["Cargo.toml", "Cargo.lock"]:
        shutil.copy(ROOT / filename, base)
    for folder in ["crates", "plan", "scripts"]:
        shutil.copytree(ROOT / folder, base / folder, symlinks=True)
    for crate, test in [("cli", ""), ("core", ""), ("environment", ""), ("core", "memory.rs"), ("core", "check-suite.py")]:
        baseline = run(base, crate, test)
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
            sign = {".py": "\nAssertionError: ", ".rs": " ... FAILED"}.get(test[-3:], f"::{test} ... FAILED")
            if not result.returncode or sign not in result.stdout:
                raise RuntimeError(f"Mutation escaped {test}: {old}\n{result.stdout}")
            print(f"{test} caught the regression in {filename}", flush=True)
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
