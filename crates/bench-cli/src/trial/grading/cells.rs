use super::{End, Grades, Receipt, Result, journal, point};
use modernflowbench_core::suite::activity::Activity;
use modernflowbench_core::suite::{CellRecord, Grade, Locked, Refusal, Sha, Trial};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

const ORIGINAL: &str = "original";

/// One attempt with the grade that counts.
pub(crate) struct Attempt {
    pub trial: Trial,
    pub grade: Grade,
    pub activity: Option<Activity>,
    /// How many it has, with this one.
    pub grades: usize,
    /// The run can still replace this grade.
    pub provisional: bool,
}

/// The cells of a closed analysis, or a provisional view of the open run.
/// In the latter, unlaunched places are still available for dispatch.
pub struct Snapshot<'a> {
    pub plan: &'a Locked,
    pub sealed: bool,
    pub cells: Vec<CellRecord>,
    store: &'a Grades<'a>,
    /// Attempts of an open run that nobody has graded yet, by the digest of
    /// what stands in for their grade. It is never saved.
    pub(crate) ungraded: BTreeMap<String, Receipt>,
}

fn present(db: &Connection, analysis: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM cell WHERE analysis=?")?
        .exists([analysis])?)
}

impl Snapshot<'_> {
    /// Every attempt that counts for this place, the deciding one last.
    /// Replay just one place at a time. A trial can hold the whole tree.
    pub(crate) fn attempts(&self, cell: &CellRecord) -> Result<Vec<Attempt>> {
        let attempt = |id: &str| {
            let (trial, grade, grades) = match self.ungraded.get(id) {
                Some(receipt) => {
                    let trial = self.store.trial(receipt)?;
                    let grade = self.store.stand_in(&trial)?;
                    (trial, grade, 0)
                }
                None => {
                    let (trial, grade, checks) = self.store.history(id)?;
                    (trial, grade, checks.len())
                }
            };
            let provisional = grades == 0 || self.store.provisional(&grade, grades)?;
            // Use the already verified trial. Reopening it here would
            // keep two copies of a potentially large edit in memory.
            let trials = self.store.trials()?;
            let activity = journal::activity(&trials, &trial, self.plan.activity_rules_digest())?;
            Ok(Attempt {
                trial,
                grade,
                activity,
                grades,
                provisional,
            })
        };
        cell.grades().map(attempt).collect()
    }
}

impl Grades<'_> {
    /// Read without cancelling the rest of the schedule. A named regrade
    /// must already be sealed. Never substitute the original for a regrade.
    pub fn snapshot(&self, regrade: Option<&Sha>) -> Result<Snapshot<'_>> {
        if journal::unfinished(&self.trials()?)?.is_some() {
            return Err(Refusal::Config("attempt still running or needs recovery").into());
        }
        let sealed = present(&self.database()?, ORIGINAL)?;
        let mut ungraded = BTreeMap::new();
        let cells = if sealed || regrade.is_some() {
            self.cells(regrade)?
        } else {
            self.derive_cells(None, Some(&mut ungraded))?
        };
        Ok(Snapshot {
            plan: self.plan,
            sealed,
            cells,
            store: self,
            ungraded,
        })
    }

    /// Whether the run is closed and has its final grades.
    pub fn sealed(&self) -> Result<bool> {
        present(&self.database()?, ORIGINAL)
    }

    /// Seal the original set, cancelling any unlaunched places. After that,
    /// seal exploratory sets separately, one per rechecked driver.
    pub fn close(&self, regrade: Option<&Sha>) -> Result<Vec<CellRecord>> {
        let mut db = self.database()?;
        let key = regrade.map_or(ORIGINAL, |id| &**id);
        if present(&db, key)? {
            return self.cells(regrade);
        }
        if regrade.is_none() {
            super::require_open(&self.dir, &self.run)?;
        } else if !present(&db, ORIGINAL)? {
            return Err(Refusal::Mismatch.into());
        }
        let cells = self.derive_cells(regrade, None)?;
        let tx = db.transaction()?;
        for (index, cell) in cells.iter().enumerate() {
            journal::keep(&tx, cell.objects())?;
            tx.execute(
                "INSERT INTO cell VALUES(?,?,?,?)",
                params![key, index, cell.digest(), cell.selected()],
            )?;
            point("cell");
        }
        tx.commit()?;
        point("closed");
        Ok(cells)
    }

    /// Read only a committed set. Reconstruct every cell from the launch
    /// journal and the selected grades before accepting the stored bytes.
    pub fn cells(&self, regrade: Option<&Sha>) -> Result<Vec<CellRecord>> {
        let db = self.database()?;
        let key = regrade.map_or(ORIGINAL, |id| &**id);
        let cells = self.derive_cells(regrade, None)?;
        let mut stmt = db.prepare(
            "SELECT position,digest,selected FROM cell WHERE analysis=? ORDER BY position",
        )?;
        let mut rows = stmt.query([key])?;
        for (index, cell) in cells.iter().enumerate() {
            let row = rows.next()?.ok_or(Refusal::Mismatch)?;
            if row.get::<_, usize>(0)? != index
                || row.get::<_, String>(1)? != cell.digest()
                || row.get::<_, Option<String>>(2)?.as_deref() != cell.selected()
                || cell
                    .objects()
                    .iter()
                    .any(|(id, bytes)| journal::object(&db, id).as_deref() != Some(bytes))
            {
                return Err(Refusal::Mismatch.into());
            }
        }
        if rows.next()?.is_some() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(cells)
    }

    /// Without `ungraded`, every attempt needs a grade.
    fn derive_cells(
        &self,
        regrade: Option<&Sha>,
        mut ungraded: Option<&mut BTreeMap<String, Receipt>>,
    ) -> Result<Vec<CellRecord>> {
        let trials = self.trials()?;
        if journal::unfinished(&trials)?.is_some() {
            return Err(Refusal::Mismatch.into());
        }
        let grades = self.database()?;
        let mut cells = Vec::with_capacity(self.plan.schedule().len());
        // Start from results so a missing launch cannot erase an attempt.
        let mut statements = trials.prepare(
            "SELECT result.record,result.capture,launch.cell FROM result LEFT JOIN launch USING(attempt)
             ORDER BY result.rowid",
        )?;
        let mut rows = statements.query([])?;
        let mut index = 0;
        while let Some(row) = rows.next()? {
            let attempt: String = row.get(0)?;
            let launched: Option<usize> = row.get(2)?;
            if launched.is_none() {
                let trial = self.trial(&Receipt {
                    attempt,
                    capture: row.get(1)?,
                })?;
                if trial.report().end != End::NotStarted || trial.report().cell != index {
                    return Err(Refusal::Mismatch.into());
                }
                continue;
            }
            let digest = super::selected(&grades, &attempt, regrade.map(|id| &**id))?;
            let (trial, grade) = match (digest, &mut ungraded) {
                (Some(digest), _) => self.read(&digest)?,
                (None, None) => return Err(Refusal::Config("not graded yet").into()),
                (None, Some(ungraded)) => {
                    let receipt = Receipt {
                        attempt: attempt.clone(),
                        capture: row.get(1)?,
                    };
                    let trial = self.trial(&receipt)?;
                    let grade = self.stand_in(&trial)?;
                    ungraded.insert(grade.digest().to_owned(), receipt);
                    (trial, grade)
                }
            };
            if launched != Some(index)
                || trial.report().cell != index
                || trial.attempt() != attempt
                || grade.original().is_some() != regrade.is_some()
            {
                return Err(Refusal::Mismatch.into());
            }
            if !trial.provider().is_some_and(|p| {
                p.provider_limit.is_some()
                    && p.retry_of.is_none()
                    && self
                        .plan
                        .subscription()
                        .is_some_and(|route| route.max_retries == 1)
            }) {
                index += 1;
            }
            cells.push(grade.cell().clone());
        }
        if journal::launched(&trials)? != cells.len() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(self.run.cells(self.plan, cells)?)
    }
}

#[cfg(test)]
mod tests;
