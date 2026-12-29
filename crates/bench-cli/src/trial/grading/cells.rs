use super::{Grades, Result, journal};
use modernflowbench_core::suite::{CellRecord, Refusal, Sha};
use rusqlite::{OptionalExtension, params};

impl Grades<'_> {
    /// Snapshot the whole schedule in order, treating the remaining places as
    /// cancelled for this analysis. Never substitute an original for a missing
    /// regrade, or an unrun row for a missing grade.
    pub fn cells(&self, regrade: Option<&Sha>) -> Result<Vec<CellRecord>> {
        let trials = self.trials()?;
        if journal::unfinished(&trials)?.is_some() {
            return Err(Refusal::Mismatch.into());
        }
        let grades = self.database()?;
        let mut selected = grades.prepare(
            "SELECT digest FROM grade WHERE attempt=? AND
            ((?2 IS NULL AND original IS NULL) OR (?2=driver AND original IS NOT NULL))",
        )?;
        let mut launches = trials.prepare(
            "SELECT launch.cell,result.record FROM launch LEFT JOIN result USING(attempt)
             ORDER BY launch.cell",
        )?;
        let mut rows = launches.query([])?;
        let mut cells = Vec::with_capacity(self.plan.schedule().len());
        let mut verifier = None;
        while let Some(row) = rows.next()? {
            let index: usize = row.get(0)?;
            let attempt: Option<String> = row.get(1)?;
            let attempt = attempt.ok_or(Refusal::Mismatch)?;
            let key = params![attempt, regrade.map(|id| &**id)];
            let digest: Option<String> = selected.query_row(key, |r| r.get(0)).optional()?;
            let (trial, grade) = self.read(&digest.ok_or(Refusal::Mismatch)?)?;
            let driver = grade.record()["verifier_digest"].clone();
            if index != cells.len()
                || trial.report().cell != index
                || trial.attempt() != attempt
                || verifier.as_ref().is_some_and(|old| *old != driver)
                || grade.original().is_some() != regrade.is_some()
            {
                return Err(Refusal::Mismatch.into());
            }
            verifier = Some(driver);
            cells.push(grade.cell().clone());
        }
        for index in cells.len()..self.plan.schedule().len() {
            cells.push(self.run.unrun(self.plan, index)?);
        }
        Ok(cells)
    }
}
