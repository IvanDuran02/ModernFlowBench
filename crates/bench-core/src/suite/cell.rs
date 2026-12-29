//! Frozen v1.0 cells. Locked synthetic runs have no retries. A new analysis
//! changes the selected grade, never the charged attempt or its usage.
use super::{Locked, Objects, Refusal, Result, Run, Stamp, Trial, records::fetch};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct CellRecord {
    digest: String,
    record: Value,
    objects: Objects,
}

impl CellRecord {
    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
    #[must_use]
    pub fn record(&self) -> &Value {
        &self.record
    }
    #[must_use]
    pub fn objects(&self) -> &Objects {
        &self.objects
    }

    fn new(stamp: &Stamp, record: Value, parents: &[&str]) -> Self {
        let mut objects = Objects::default();
        let digest = objects.record(stamp, record.clone(), parents, &[]);
        Self {
            digest,
            record,
            objects,
        }
    }

    pub(super) fn graded(
        stamp: &Stamp,
        trial: &Trial,
        grade: &Value,
        digest: &str,
    ) -> Result<Self> {
        let attempt = fetch(trial.attempt(), &mut |id| {
            Some(trial.objects().get(id)?.to_vec())
        })?;
        let record = json!({"schema_version":"1.0","kind":"cell","run_id":attempt["run_id"],
            "cell":attempt["cell"],"attempt_ids":[attempt["attempt_id"]],"grade_id":grade["grade_id"],
            "outcome":grade["outcome"],"usage":attempt["usage"]});
        Ok(Self::new(stamp, record, &[trial.attempt(), digest]))
    }
}

impl Run {
    /// For a coordinator that has confirmed that this place never launched.
    /// A pre-launch cancellation consumes no attempt or allowance.
    pub fn unrun(&self, plan: &Locked, index: usize) -> Result<CellRecord> {
        if self.plan_digest != plan.draft().digest() {
            return Err(Refusal::Mismatch);
        }
        let cell = plan.schedule().get(index).ok_or(Refusal::Format("cell"))?;
        let stamp = &self.setup().stamp;
        let zero = json!({"value":0,"reason":null});
        let na = json!({"value":null,"reason":"not_applicable"});
        let record = json!({"schema_version":"1.0","kind":"cell","run_id":stamp.id("run"),
            "cell":cell,"attempt_ids":[],"grade_id":null,
            "outcome":{"status":"unrun","strict_pass":null,"reason":"cancelled","regression":"unknown","drift":"unknown"},
            "usage":{"input_tokens":zero,"cached_input_tokens":zero,"output_tokens":zero,"reasoning_tokens":zero,
                "cost_usd_micros":zero,"duration_ms":na,"compute_ms":na,"peak_rss_bytes":na,
                "basis":"synthetic","price_version":null}});
        Ok(CellRecord::new(stamp, record, &[&self.record]))
    }
}
