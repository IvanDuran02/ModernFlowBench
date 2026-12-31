//! Frozen v1.0 cells. A new analysis changes the selected grade, never
//! the charged attempts or their usage.
use super::{
    Locked, Measure, Namespace, Objects, ProviderLimit, Refusal, Result, Run, Sha, Stamp, Trial,
    records::fetch, strict,
};
use crate::score::Reducer;
use serde_json::{Value, json};
use std::collections::BTreeSet;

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
    attempt: Namespace,
    attempt_digest: String,
    retry_of: Option<Namespace>,
    provider_limit: Option<ProviderLimit>,
    window: Option<Sha>,
    model_work: bool,
    /// The grade of the attempt that a repeat replaced.
    first: Option<String>,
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

    /// The grades of all charged attempts in order. The last one counts.
    pub fn grades(&self) -> impl Iterator<Item = &str> {
        let source = self.source.iter();
        source.flat_map(|s| s.first.iter().chain([&s.grade]).map(String::as_str))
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
            attempt: trial.report().attempt.clone(),
            attempt_digest: trial.attempt().into(),
            retry_of: trial.provider().and_then(|p| p.retry_of.clone()),
            provider_limit: trial.provider().and_then(|p| p.provider_limit),
            model_work: trial.provider().is_some_and(|p| p.work().next().is_some()),
            window: trial.provider().map(|p| p.window_digest.clone()),
            first: None,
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

    /// Keep the grade on the repeat and charge both attempts. The gap is
    /// separate evidence and is never part of the time spent on the task.
    fn combined(self, stamp: &Stamp, repeat: Self) -> Result<Self> {
        let first = self.source.ok_or(Refusal::Mismatch)?;
        let mut last = repeat.source.ok_or(Refusal::Mismatch)?;
        if last.retry_of.as_ref() != Some(&first.attempt)
            || self.record["cell"] != repeat.record["cell"]
            || self.record["outcome"]["reason"] != "infra"
            || (first.provider_limit == Some(ProviderLimit::Allowance)
                && first.window == last.window)
        {
            return Err(Refusal::Mismatch);
        }
        let mut record = repeat.record;
        record["attempt_ids"] = json!([self.record["attempt_ids"][0], record["attempt_ids"][0]]);
        for key in [
            "input_tokens",
            "cached_input_tokens",
            "output_tokens",
            "reasoning_tokens",
            "duration_ms",
        ] {
            // Zero tokens from no model work cannot make an unsupported
            // total partial. A measured zero on an accepted call can.
            if key != "duration_ms" {
                if !first.model_work {
                    continue;
                }
                if !last.model_work {
                    record["usage"][key] = self.record["usage"][key].clone();
                    continue;
                }
            }
            let read = |row: &Value| strict::typed::<Measure<u64>>(&row["usage"][key], "usage");
            let total = Measure::sum([read(&self.record)?, read(&record)?])?;
            record["usage"][key] = json!(total);
        }
        // Both attempts have unsupported USD, compute and peak RSS.
        last.paused_ms = crate::score::total([first.paused_ms, last.paused_ms])
            .map_err(|_| Refusal::Limit("pauses"))?;
        let parents = [
            first.attempt_digest.as_str(),
            &first.grade,
            last.attempt_digest.as_str(),
            &last.grade,
        ];
        let mut cell = Self::new(stamp, record, &parents);
        last.first = Some(first.grade);
        cell.source = Some(last);
        Ok(cell)
    }
}

impl Run {
    /// Complete a confirmed launch prefix. Only the coordinator can establish
    /// which places launched. Scheduled places beyond it are cancelled.
    pub fn cells(&self, plan: &Locked, launched: Vec<CellRecord>) -> Result<Vec<CellRecord>> {
        self.check_plan(plan)?;
        let mut version = None;
        let mut attempts = BTreeSet::new();
        for row in &launched {
            let source = row.source.as_ref().ok_or(Refusal::Mismatch)?;
            let current = (&source.driver, source.exploratory);
            if !row.belongs_to(self)
                || version.is_some_and(|old| old != current)
                || row.record["attempt_ids"]
                    .as_array()
                    .is_none_or(|ids| ids.len() != 1)
                || !attempts.insert(&source.attempt)
            {
                return Err(Refusal::Mismatch);
            }
            version = Some(current);
        }
        let repeats = plan.reducer() == Reducer::Subscription
            && plan
                .subscription()
                .is_some_and(|route| route.max_retries == 1);
        let mut cells = Vec::with_capacity(plan.schedule().len());
        let mut launches = launched.into_iter();
        for (index, place) in plan.schedule().iter().enumerate() {
            let Some(mut row) = launches.next() else {
                cells.push(self.unrun(plan, index)?);
                continue;
            };
            let source = row.source.as_ref().ok_or(Refusal::Mismatch)?;
            if source.retry_of.is_some() || row.record["cell"] != json!(place) {
                return Err(Refusal::Mismatch);
            }
            // A run may be closed before the repeat. If dispatch continues,
            // the next launch must be this place's one fresh attempt.
            if repeats
                && source.provider_limit.is_some()
                && let Some(repeat) = launches.next()
            {
                row = row.combined(&self.setup().stamp, repeat)?;
            }
            cells.push(row);
        }
        if launches.next().is_some() {
            return Err(Refusal::Mismatch);
        }
        Ok(cells)
    }

    fn unrun(&self, plan: &Locked, index: usize) -> Result<CellRecord> {
        let cell = plan.schedule().get(index).ok_or(Refusal::Format("cell"))?;
        let stamp = &self.setup().stamp;
        let zero = json!({"value":0,"reason":null});
        let na = json!({"value":null,"reason":"not_applicable"});
        let basis = if plan.subscription().is_some() {
            "subscription"
        } else {
            "synthetic"
        };
        let record = json!({"schema_version":"1.0","kind":"cell","run_id":stamp.id("run"),
            "cell":cell,"attempt_ids":[],"grade_id":null,
            "outcome":{"status":"unrun","strict_pass":null,"reason":"cancelled","regression":"unknown","drift":"unknown"},
            "usage":{"input_tokens":zero,"cached_input_tokens":zero,"output_tokens":zero,"reasoning_tokens":zero,
                "cost_usd_micros":zero,"duration_ms":na,"compute_ms":na,"peak_rss_bytes":na,
                "basis":basis,"price_version":null}});
        Ok(CellRecord::new(stamp, record, &[&self.record]))
    }
}
