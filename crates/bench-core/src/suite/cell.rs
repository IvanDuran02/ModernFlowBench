//! Frozen v1.0 cells. Locked synthetic runs have no retries. A new analysis
//! changes the selected grade, never the charged attempt or its usage.
use super::{Locked, Objects, Refusal, Result, Run, Stamp, Trial, records::fetch};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct CellRecord {
    digest: String,
    record: Value,
    objects: Objects,
    source: Option<Source>,
}

#[derive(Clone)]
struct Source {
    run: String,
    grade: String,
    driver: String,
    exploratory: bool,
    paused_ms: Option<u64>,
    pause_reason: Option<&'static str>,
}

impl CellRecord {
    pub(super) fn belongs_to(&self, run: &Run) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.run == run.digest())
    }

    #[must_use]
    pub fn selected(&self) -> Option<&str> {
        self.source.as_ref().map(|source| source.grade.as_str())
    }

    /// Part of the frozen duration spent paused. Replayed from the trial.
    #[must_use]
    pub fn paused_ms(&self) -> Option<u64> {
        self.source.as_ref()?.paused_ms
    }

    /// Why the pause total is unknown or does not apply.
    #[must_use]
    pub fn pause_reason(&self) -> Option<&'static str> {
        match &self.source {
            Some(source) => source.pause_reason,
            None => Some("not_applicable"),
        }
    }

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
            source: None,
        }
    }

    pub(super) fn graded(
        stamp: &Stamp,
        run: &Run,
        trial: &Trial,
        exploratory: bool,
        grade: &Value,
        digest: &str,
    ) -> Result<Self> {
        let attempt = fetch(trial.attempt(), &mut |id| {
            Some(trial.objects().get(id)?.to_vec())
        })?;
        let record = json!({"schema_version":"1.0","kind":"cell","run_id":attempt["run_id"],
            "cell":attempt["cell"],"attempt_ids":[attempt["attempt_id"]],"grade_id":grade["grade_id"],
            "outcome":grade["outcome"],"usage":attempt["usage"]});
        let mut cell = Self::new(stamp, record, &[trial.attempt(), digest]);
        cell.source = Some(Source {
            run: run.digest().into(),
            grade: digest.into(),
            driver: grade["verifier_digest"]
                .as_str()
                .ok_or(Refusal::Mismatch)?
                .into(),
            exploratory,
            paused_ms: trial.report().paused_ms,
            pause_reason: trial.report().pause_reason(),
        });
        Ok(cell)
    }
}

impl Run {
    /// Complete a confirmed launch prefix. Only the coordinator can establish
    /// which places launched. Scheduled places beyond it are cancelled.
    pub fn cells(&self, plan: &Locked, mut launched: Vec<CellRecord>) -> Result<Vec<CellRecord>> {
        self.check_plan(plan)?;
        if launched.len() > plan.schedule().len() {
            return Err(Refusal::Mismatch);
        }
        let mut version = None;
        for (row, place) in launched.iter().zip(plan.schedule()) {
            let source = row.source.as_ref().ok_or(Refusal::Mismatch)?;
            let current = (&source.driver, source.exploratory);
            if !row.belongs_to(self)
                || row.record["cell"] != json!(place)
                || version.is_some_and(|old| old != current)
            {
                return Err(Refusal::Mismatch);
            }
            version = Some(current);
        }
        for index in launched.len()..plan.schedule().len() {
            launched.push(self.unrun(plan, index)?);
        }
        Ok(launched)
    }

    fn unrun(&self, plan: &Locked, index: usize) -> Result<CellRecord> {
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
