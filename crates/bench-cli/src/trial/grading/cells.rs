use super::{Grades, Result, journal, point};
use modernflowbench_core::suite::{CellRecord, Refusal, Sha};
use rusqlite::{Connection, params};

const ORIGINAL: &str = "original";

fn present(db: &Connection, analysis: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM cell WHERE analysis=?")?
        .exists([analysis])?)
}

impl Grades<'_> {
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
        let cells = self.derive_cells(regrade)?;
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
        let cells = self.derive_cells(regrade)?;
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

    fn derive_cells(&self, regrade: Option<&Sha>) -> Result<Vec<CellRecord>> {
        let trials = self.trials()?;
        if journal::unfinished(&trials)?.is_some() {
            return Err(Refusal::Mismatch.into());
        }
        let grades = self.database()?;
        let mut launches = trials.prepare(
            "SELECT launch.cell,result.record FROM launch LEFT JOIN result USING(attempt)
             ORDER BY launch.cell",
        )?;
        let mut rows = launches.query([])?;
        let mut cells = Vec::with_capacity(self.plan.schedule().len());
        while let Some(row) = rows.next()? {
            let index: usize = row.get(0)?;
            let attempt = row.get::<_, Option<String>>(1)?.ok_or(Refusal::Mismatch)?;
            let digest = super::selected(&grades, &attempt, regrade.map(|id| &**id))?;
            let (trial, grade) = self.read(&digest.ok_or(Refusal::Mismatch)?)?;
            if index != cells.len()
                || trial.report().cell != index
                || trial.attempt() != attempt
                || grade.original().is_some() != regrade.is_some()
            {
                return Err(Refusal::Mismatch.into());
            }
            cells.push(grade.cell().clone());
        }
        Ok(self.run.cells(self.plan, cells)?)
    }
}
