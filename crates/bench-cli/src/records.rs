//! M0 v1.0 projections for the synthetic producer. Records are always built
//! from validated inputs. Persisted JSON is never cast to a privileged type.
use crate::ids::{AttemptId, LeaseId, Namespace};
use crate::{Result, store::Journal};
use modernflowbench_core::inventory::{ARMS, CHECKS, Frozen, Grade, digest};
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

pub struct Trial<'a> {
    pub key: Value,
    pub case: String,
    pub duration: u64,
    pub attempt: AttemptId,
    pub lease: LeaseId,
    pub pack: &'a Value,
    pub design: &'a Design,
}

impl Trial<'_> {
    pub fn record(
        &self,
        log: &mut Journal<'_>,
        patch: &Value,
        grade: &Grade,
        ms: u64,
    ) -> Result<Value> {
        let run = &self.design.run;
        let profile = digest(&self.pack["demo"][self.key["arm_id"].as_str().unwrap()]);
        let zero = json!({"value":0,"reason":null});
        let na = json!({"value":null,"reason":"not_applicable"});
        let usage = json!({"input_tokens":zero,"cached_input_tokens":zero,"output_tokens":zero,
            "reasoning_tokens":zero,"cost_usd_micros":zero,"duration_ms":{"value":self.duration,"reason":null},
            "compute_ms":na,"peak_rss_bytes":na,"basis":"synthetic","price_version":null});
        let context = json!({"supplied_tokens":zero,"loaded_tokens":zero,"skills_available":zero,
            "skills_activated":zero,"memory_reads":zero,"tool_calls":zero,"child_count":zero});
        let script = &self.pack["cases"][&self.case];
        let attempt = json!({"schema_version":"1.0","kind":"attempt","run_id":run["run_id"],"cell":self.key,
            "attempt_id":self.attempt,"retry_of":null,"lease_id":self.lease,"phase":"verified","observed":agent(),
            "provenance":"verified","observed_controls_digest":profile,"usage":usage,"context":context,
            "evidence_digest":digest(script)});
        log.record(
            &self.attempt.slot("attempt"),
            &attempt,
            &[run],
            &[script],
            ms,
        )?;
        let stopped = json!([self.lease, "stopped"]);
        let snapshot = digest(&self.design.source);
        let capture = json!({"schema_version":"1.0","kind":"capture","run_id":run["run_id"],"attempt_id":self.attempt,
            "lease_id":self.lease,"plan_digest":run["plan_digest"],"suite_digest":digest(&self.design.suite),
            "snapshot_digest":snapshot,"profile_digest":profile,"applied_tree_digest":snapshot,
            "patch_digest":digest(patch),"cleanup_digest":digest(&stopped),"stopped":true});
        log.record(
            &self.attempt.slot("capture"),
            &capture,
            &[&attempt, &self.design.plan, &self.design.suite],
            &[patch, &stopped],
            ms,
        )?;
        let evidence = grade.evidence();
        let failed = grade.failed.as_ref().ok_or("missing fixture checks")?;
        let proofs = CHECKS.map(|id| json!([self.case, id, failed]));
        let checks:Vec<_>=CHECKS.iter().zip(&proofs).map(|(id,proof)|json!({"check_id":id,
            "result":if failed.contains(id){"fail"}else{"pass"},"assurance":"synthetic","evidence_digest":digest(proof)})).collect();
        let verdict = json!({"status":evidence["status"],"strict_pass":evidence["strict_pass"],"reason":grade.reason,
            "regression":if grade.regression==Some(true){"major"}else{"none"},"drift":"matched"});
        let record = json!({"schema_version":"1.0","kind":"grade","grade_id":self.attempt.grade(),
            "run_id":run["run_id"],"attempt_id":self.attempt,"capture_digest":digest(&capture),
            "verifier_digest":digest(&self.pack["oracle"]),"build":true,"checks":checks,"adjudication_digest":null,
            "outcome":verdict,"completion_ppm":grade.completion.map(|v|u32::from(v)*1_000_000)});
        log.record(
            &self.attempt.slot("grade"),
            &record,
            &[&capture],
            &proofs.iter().collect::<Vec<_>>(),
            ms,
        )?;
        let cell = json!({"schema_version":"1.0","kind":"cell","run_id":run["run_id"],"cell":self.key,
            "attempt_ids":[self.attempt],"grade_id":record["grade_id"],"outcome":verdict,"usage":usage});
        log.record(
            &self.attempt.slot("cell"),
            &cell,
            &[&attempt, &record],
            &[],
            ms,
        )?;
        Ok(cell)
    }
}
