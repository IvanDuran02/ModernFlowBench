//! M0 v1.0 projections for the synthetic producer. Records are always built
//! from validated inputs. Persisted JSON is never cast to a privileged type.
use crate::ids::Namespace;
use crate::{Result, store::Journal};
use modernflowbench_core::Outcome;
use modernflowbench_core::inventory::{ARMS, CHECKS, Frozen, Verified, digest};
use serde_json::{Value, json};

pub struct Design {
    pub source: Value,
    pub suite: Value,
    pub plan: Value,
    pub run: Value,
}

fn agent() -> Value {
    json!({"model_id":"fake","model_release":"v1","harness_id":"fixture","harness_version":"v1","effort":null})
}

impl Design {
    pub fn lock(log: &mut Journal<'_>, frozen: &Frozen, namespace: &Namespace<'_>) -> Result<Self> {
        let pack = frozen.pack();
        let task = &pack["task_id"];
        let source = &pack["source"];
        let empty = json!([]);
        let inv = json!({"schema_version":"1.0","kind":"inventory","inventory_id":namespace.inventory(),
            "snapshot_digest":digest(source),"vcs":"plain","source":"fixture","stack":["synthetic"],
            "exclusions_digest":digest(&empty),"history":"none","context_index_digest":digest(&empty)});
        log.record("inventory", &inv, &[], &[source, &empty], 0)?;
        let health = json!(["default"]);
        let env = json!({"schema_version":"1.0","kind":"environment","environment_id":namespace.environment(),
            "inventory_id":inv["inventory_id"],"recipe_digest":digest(&pack["fixture"]),"image_digest":null,
            "resource":"synthetic","isolation":"synthetic","health_digest":digest(&health)});
        log.record(
            "environment",
            &env,
            &[&inv],
            &[&pack["fixture"], &health],
            0,
        )?;
        let reference = &pack["policies"]["reference"];
        let candidate = json!({"schema_version":"1.0","kind":"candidate","candidate_id":namespace.candidate(),
            "task_id":task,"inventory_id":inv["inventory_id"],"environment_id":env["environment_id"],
            "prompt_digest":digest(&pack["prompt"]),"oracle_digest":digest(&pack["oracle"]),
            "reference_digest":digest(reference),"cutoff":"synthetic",
            "requirements":[{"requirement_id":"filter","weight":1,"mandatory":true,"checks":&CHECKS[..4]}],
            "regression_checks":["default"]});
        log.record(
            "candidate",
            &candidate,
            &[&inv, &env],
            &[&pack["prompt"], &pack["oracle"], reference],
            0,
        )?;
        let validation = json!({"schema_version":"1.0","kind":"validation","validation_id":namespace.validation(),
            "candidate_id":candidate["candidate_id"],"controls":frozen.controls(),"quality":"B",
            "disposition":"eligible","independent_review":false});
        let evidence: Vec<_> = frozen.calibration().iter().collect();
        log.record("validation", &validation, &[&candidate], &evidence, 0)?;
        let suite = json!({"schema_version":"1.0","kind":"suite","suite_id":namespace.suite(),
            "entries":[{"task_id":task,"candidate_id":candidate["candidate_id"],"validation_id":validation["validation_id"]}],
            "rejections_digest":digest(&empty)});
        log.record("suite", &suite, &[&validation], &[&empty], 0)?;
        let schedule = json!(
            frozen
                .schedule()
                .iter()
                .map(|cell| cell.key())
                .collect::<Vec<_>>()
        );
        let workflow = json!("solo");
        let policy = json!("offline");
        let arms=ARMS.map(|a|json!({"arm_id":a,"profile":a,"treatment":"none","expected":agent(),
            "profile_digest":digest(&pack["demo"][a]),"workflow_digest":digest(&workflow),"isolation":"synthetic"}));
        let plan = json!({"schema_version":"1.0","kind":"plan","fail_on_new_regression":false,
            "plan_id":namespace.plan(),"suite_id":suite["suite_id"],"protocol":"1.0","reducer":"paired-1",
            "design":"tasks","purpose":"demo","primary":{"baseline":ARMS[0],"treatment":ARMS[1]},"arms":arms,
            "tasks":[{"task_id":task,"family_id":"inventory","stratum":"features","episode_id":null,
                      "step_index":null,"weight":1,"category":"feature","origin":"synthetic"}],
            "repetitions":2,"schedule":schedule,"budget":"offline","cell_limit":1000,"global_usd_micros":0,
            "timeout_seconds":1,"max_workers":1,"max_retries":0,
            "policy_digest":digest(&policy),"preflight_digest":digest(&schedule)});
        log.record(
            "plan",
            &plan,
            &[&suite],
            &[
                &schedule,
                &policy,
                &workflow,
                &pack["demo"][ARMS[0]],
                &pack["demo"][ARMS[1]],
            ],
            0,
        )?;
        let run = json!({"schema_version":"1.0","kind":"run","run_id":namespace.run(),
            "plan_id":plan["plan_id"],"plan_digest":digest(&plan),"started_ms":0});
        log.record("run", &run, &[&plan], &[], 0)?;
        Ok(Self {
            source: source.clone(),
            suite,
            plan,
            run,
        })
    }
}

impl Design {
    pub fn record(
        &self,
        log: &mut Journal<'_>,
        verified: Verified,
        namespace: &Namespace<'_>,
        pack: &Value,
        ms: u64,
    ) -> Result<Value> {
        let key = verified.key();
        let arm = key["arm_id"].as_str().unwrap();
        let rep = key["repetition"].as_u64().unwrap() as usize;
        let case = verified.case();
        let grade = verified.grade();
        let id = namespace.attempt(arm, rep)?;
        let lease = id.lease();
        let run = &self.run;
        let profile = digest(&pack["demo"][arm]);
        let started = grade.outcome() != Outcome::Unrun;
        let uncertain = grade.reason() == "uncertain";
        let duration = if !started {
            json!({"value":null,"reason":"not_applicable"})
        } else if uncertain {
            json!({"value":null,"reason":"missing"})
        } else {
            json!({"value":pack["demo"]["duration_ms"][arm][rep-1],"reason":null})
        };
        let zero = json!({"value":0,"reason":null});
        let na = json!({"value":null,"reason":"not_applicable"});
        let usage = json!({"input_tokens":zero,"cached_input_tokens":zero,"output_tokens":zero,
            "reasoning_tokens":zero,"cost_usd_micros":zero,"duration_ms":duration,
            "compute_ms":na,"peak_rss_bytes":na,"basis":"synthetic","price_version":null});
        let evidence = grade.evidence();
        let regression = match grade.regression() {
            Some(true) => "major",
            Some(false) => "none",
            None => "unknown",
        };
        let verdict = json!({"status":evidence["status"],"strict_pass":evidence["strict_pass"],"reason":grade.reason(),
            "regression":regression,"drift":if started && !uncertain {"matched"}else{"unknown"}});
        if !started {
            let cell = json!({"schema_version":"1.0","kind":"cell","run_id":run["run_id"],"cell":key,
                "attempt_ids":[],"grade_id":null,"outcome":verdict,"usage":usage});
            log.record(&id.slot("cell"), &cell, &[run], &[], ms)?;
            return Ok(cell);
        }
        let phase = match grade.reason() {
            "uncertain" => "uncertain",
            "task_timeout" | "build_break" | "grader" => "failed",
            _ => "verified",
        };
        let context = json!({"supplied_tokens":zero,"loaded_tokens":zero,"skills_available":zero,
            "skills_activated":zero,"memory_reads":zero,"tool_calls":zero,"child_count":zero});
        let script = &pack["cases"][case];
        let receipt;
        let evidence_source = if uncertain {
            receipt = json!({"script":script,"dispatch_digest":log.dispatch_digest(&lease)?});
            &receipt
        } else {
            script
        };
        let attempt = json!({"schema_version":"1.0","kind":"attempt","run_id":run["run_id"],"cell":key,
            "attempt_id":id,"retry_of":null,"lease_id":lease,"phase":phase,"observed":agent(),
            "provenance":if uncertain{"unknown"}else{"verified"},"observed_controls_digest":if uncertain{None}else{Some(&profile)},"usage":usage,"context":context,
            "evidence_digest":digest(evidence_source)});
        log.record(
            &id.slot("attempt"),
            &attempt,
            &[run],
            &[evidence_source],
            ms,
        )?;
        let capture = if let Some(patch) = verified.patch() {
            let stopped = json!([lease, "stopped"]);
            let snapshot = digest(&self.source);
            let capture = json!({"schema_version":"1.0","kind":"capture","run_id":run["run_id"],"attempt_id":id,
            "lease_id":lease,"plan_digest":run["plan_digest"],"suite_digest":digest(&self.suite),
            "snapshot_digest":snapshot,"profile_digest":profile,"applied_tree_digest":snapshot,
            "patch_digest":digest(patch),"cleanup_digest":digest(&stopped),"stopped":true});
            log.record(
                &id.slot("capture"),
                &capture,
                &[&attempt, &self.plan, &self.suite],
                &[patch, &stopped],
                ms,
            )?;
            Some(capture)
        } else {
            None
        };
        let mut proofs = Vec::new();
        let mut checks = Vec::new();
        if let Some(failed) = grade.failed() {
            for name in CHECKS {
                let proof = json!([case, name, failed]);
                checks.push(
                    json!({"check_id":name,"result":if failed.contains(&name){"fail"}else{"pass"},
                    "assurance":"synthetic","evidence_digest":digest(&proof)}),
                );
                proofs.push(proof);
            }
        }
        let build = match grade.reason() {
            "build_break" => Some(false),
            "uncertain" | "task_timeout" | "grader" => None,
            _ => Some(true),
        };
        let adjudication = if checks.is_empty() {
            let proof = json!([case, grade.reason(), lease, evidence]);
            let hash = digest(&proof);
            proofs.push(proof);
            Some(hash)
        } else {
            None
        };
        let record = json!({"schema_version":"1.0","kind":"grade","grade_id":id.grade(),
            "run_id":run["run_id"],"attempt_id":id,"capture_digest":capture.as_ref().map(digest),
            "verifier_digest":digest(&pack["oracle"]),"build":build,"checks":checks,"adjudication_digest":adjudication,
            "outcome":verdict,"completion_ppm":grade.completion().map(|v|u32::from(v)*1_000_000)});
        log.record(
            &id.slot("grade"),
            &record,
            &[capture.as_ref().unwrap_or(&attempt)],
            &proofs.iter().collect::<Vec<_>>(),
            ms,
        )?;
        let cell = json!({"schema_version":"1.0","kind":"cell","run_id":run["run_id"],"cell":key,
            "attempt_ids":[id],"grade_id":record["grade_id"],"outcome":verdict,"usage":usage});
        log.record(&id.slot("cell"), &cell, &[&attempt, &record], &[], ms)?;
        Ok(cell)
    }
}
