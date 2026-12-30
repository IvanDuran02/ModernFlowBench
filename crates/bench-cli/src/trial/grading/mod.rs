//! Offline grading of finished trials in a closed run.
//!
//! No worker bytes, sandbox, broker or inference permission are needed.
//! The run lock excludes dispatch for the lifetime of this handle.

mod cells;

use super::{Computer, Error, Receipt, Result, journal};
use crate::broker::storage::{self, DirectoryLock};
use modernflowbench_core::suite::{
    Controls, Driver, End, Grade, Grader, Locked, Refusal, Run, Stamp, Trial,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::ErrorKind,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const NAME: &str = "grades.sqlite3";
const V2: &str = include_str!("v2.sql");

fn empty(db: &Connection) -> Result<bool> {
    let sql = "SELECT (SELECT * FROM pragma_user_version)=0
        AND NOT EXISTS(SELECT 1 FROM sqlite_schema)";
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

/// Check under the run lock. An interrupted installation can leave an
/// empty database. SQLite may first have to roll back a transaction.
fn uninitialized(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
        Ok(_) => empty(&storage::connect(path)?),
    }
}

/// Called only while holding the run lock. An empty database cannot
/// contain a sealed set.
pub(super) fn require_open(dir: &Path, run: &Run) -> Result<()> {
    let path = dir.join(NAME);
    if uninitialized(&path)? {
        return Ok(());
    }
    let db = storage::database(&path, V2)?;
    if journal::setup(&db)? != run.digest() {
        return Err(Refusal::Mismatch.into());
    }
    if db.prepare("SELECT 1 FROM cell")?.exists([])? {
        return Err(Refusal::Config("closed run").into());
    }
    Ok(())
}

/// What the answers so far say against any other launch for a plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Barred {
    /// Names that cannot mean the model of the plan.
    pub models: BTreeSet<String>,
    /// A call was paid by something other than the subscription.
    pub paid: bool,
}

impl Barred {
    pub(crate) fn add(&mut self, trial: &Trial, plan: &Locked) {
        let models = trial.other_models(plan).into_iter();
        self.models.extend(models.map(str::to_owned));
        self.paid |= trial.paid_outside();
    }
}

/// The private grade journal of a single run.
/// How far a run has come. It has counts only, never a verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Places whose task a worker got.
    pub launched: usize,
    /// Those of them with a grade for each attempt.
    pub graded: usize,
}

pub struct Grades<'p> {
    dir: PathBuf,
    lock: DirectoryLock,
    plan: &'p Locked,
    run: Run,
}

impl<'p> Grades<'p> {
    fn lock_run(dir: &Path, plan: &'p Locked) -> Result<Self> {
        let lock = storage::lock(dir)?;
        let db = journal::open_for(dir, plan)?;
        let run = Run::reopen(plan, &journal::setup(&db)?, |id| journal::object(&db, id))?;
        Ok(Self {
            dir: dir.into(),
            lock,
            plan,
            run,
        })
    }

    /// Open an existing grade journal without installing one or adding
    /// records. A missing or empty journal gives `None`. SQLite can roll
    /// back an interrupted transaction while opening either database.
    pub fn open_existing(dir: &Path, plan: &'p Locked) -> Result<Option<Self>> {
        let store = Self::lock_run(dir, plan)?;
        if uninitialized(&dir.join(NAME))? {
            return Ok(None);
        }
        store.database()?;
        Ok(Some(store))
    }

    /// Open finished trials without recovering or continuing the run. Make
    /// the grade journal on first use, in the same private folder.
    pub fn open(dir: &Path, plan: &'p Locked) -> Result<Self> {
        let store = Self::lock_run(dir, plan)?;
        let path = dir.join(NAME);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => point("created"),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        // A crash during installation can leave an empty database. Never
        // interpret an unknown version or an existing schema as empty.
        let mut db = storage::connect(&path)?;
        if empty(&db)? {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(V2)?;
            point("schema");
            tx.execute("INSERT INTO run VALUES(1,?)", [store.run.digest()])?;
            point("bound");
            tx.commit()?;
            store.lock.folder().sync_all()?;
            point("installed");
        }
        store.database()?;
        Ok(store)
    }

    fn trials(&self) -> Result<Connection> {
        if !storage::is_at(self.lock.folder(), &self.dir) {
            return Err(Error::Storage);
        }
        let db = journal::open_for(&self.dir, self.plan)?;
        if journal::setup(&db)? != self.run.digest() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(db)
    }

    fn database(&self) -> Result<Connection> {
        if !storage::is_at(self.lock.folder(), &self.dir) {
            return Err(Error::Storage);
        }
        let db = storage::database(&self.dir.join(NAME), V2)?;
        if journal::setup(&db)? != self.run.digest() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(db)
    }

    /// All completed attempts, in order. A pending attempt stays pending.
    pub fn receipts(&self) -> Result<Vec<Receipt>> {
        journal::receipts(&self.trials()?)
    }

    /// Read the private evidence separately. Plans locked without rules have none.
    pub fn activity(
        &self,
        receipt: &Receipt,
    ) -> Result<Option<modernflowbench_core::suite::activity::Activity>> {
        journal::activity(
            &self.trials()?,
            &self.trial(receipt)?,
            self.plan.activity_rules_digest(),
        )
    }

    /// Signs of a change on the computer of this run, each with the first
    /// place after it. The first one is from the start. A run of an earlier
    /// version has none. A change of any other file in `/usr` stays unseen.
    pub fn computers(&self) -> Result<Option<Vec<(usize, Computer)>>> {
        journal::computer::noted(&self.trials()?)
    }

    /// Digests of all versions, in the order in which they were appended.
    pub fn digests(&self) -> Result<Vec<String>> {
        let db = self.database()?;
        let mut rows = db.prepare("SELECT digest FROM grade ORDER BY rowid")?;
        Ok(rows
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn trial(&self, receipt: &Receipt) -> Result<Trial> {
        let db = self.trials()?;
        let trial = self.run.trial(
            self.plan,
            &receipt.attempt,
            receipt.capture.as_deref(),
            |id| journal::object(&db, id),
        )?;
        if trial.provider().is_some() {
            journal::provider::verify(&db, self.plan, &trial)?;
            return Ok(trial);
        }
        let report = trial.report();
        let sql = "SELECT 1 FROM result JOIN lease USING(attempt)
            WHERE record=? AND capture IS ? AND attempt=? AND cell=?
            AND EXISTS(SELECT 1 FROM launch WHERE attempt=result.attempt)=?";
        let row = params![
            trial.attempt(),
            trial.capture(),
            &*report.attempt,
            report.cell,
            report.end != End::NotStarted
        ];
        if !db.prepare(sql)?.exists(row)?
            || journal::operations(&db, &report.attempt)? != report.operations
        {
            return Err(Refusal::Mismatch.into());
        }
        Ok(trial)
    }

    /// Replay the controls and the trial from a stored grade digest.
    pub fn reopen(&self, digest: &str) -> Result<Grade> {
        self.read(digest).map(|(_, grade)| grade)
    }

    fn read(&self, digest: &str) -> Result<(Trial, Grade)> {
        let (trial, grade, _) = self.history(digest)?;
        Ok((trial, grade))
    }

    /// Every launched attempt with its place and whether it has a grade.
    fn launched(&self) -> Result<Vec<(Receipt, usize, bool)>> {
        let db = self.database()?;
        let mut rows = Vec::new();
        for receipt in self.receipts()? {
            let trial = self.trial(&receipt)?;
            if trial.report().end != End::NotStarted {
                let graded = selected(&db, trial.attempt(), None)?.is_some();
                rows.push((receipt, trial.report().cell, graded));
            }
        }
        Ok(rows)
    }

    /// The first finished attempt that nobody has graded.
    pub fn pending(&self) -> Result<Option<Receipt>> {
        let rows = self.launched()?.into_iter();
        Ok(rows.filter(|row| !row.2).map(|row| row.0).next())
    }

    pub fn progress(&self) -> Result<Progress> {
        let mut places = BTreeMap::new();
        for (_, place, graded) in self.launched()? {
            *places.entry(place).or_insert(true) &= graded;
        }
        Ok(Progress {
            launched: places.len(),
            graded: places.values().filter(|graded| **graded).count(),
        })
    }

    pub fn barred(&self) -> Result<Barred> {
        let mut barred = Barred::default();
        for receipt in self.receipts()? {
            barred.add(&self.trial(&receipt)?, self.plan);
        }
        Ok(barred)
    }

    // A valid grade alone cannot justify selecting it after a conclusive
    // result. Check the entire indexed retry chain, newest first.
    fn history(&self, digest: &str) -> Result<(Trial, Grade, BTreeSet<String>)> {
        let db = self.database()?;
        let (trial, grade, mut position, mut previous) = self.version(&db, digest)?;
        let mut checks = BTreeSet::from([grade.recheck_digest().to_owned()]);
        while let Some(id) = previous {
            let (earlier, prior, row, next) = self.version(&db, &id)?;
            if row >= position
                || earlier.attempt() != trial.attempt()
                || grade.original().is_none()
                || prior.original() != grade.original()
                || prior.record()["verifier_digest"] != grade.record()["verifier_digest"]
                || prior.record()["outcome"]["reason"] != "grader"
                || !checks.insert(prior.recheck_digest().to_owned())
            {
                return Err(Refusal::Mismatch.into());
            }
            (position, previous) = (row, next);
        }
        Ok((trial, grade, checks))
    }

    fn version(
        &self,
        db: &Connection,
        digest: &str,
    ) -> Result<(Trial, Grade, i64, Option<String>)> {
        let row = db
            .query_row(
                "SELECT attempt,capture,driver,original,rowid,previous FROM grade WHERE digest=?",
                [digest],
                |row| {
                    Ok((
                        Receipt {
                            attempt: row.get(0)?,
                            capture: row.get(1)?,
                        },
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()?;
        let (receipt, driver, original, position, previous) = row.ok_or(Refusal::Mismatch)?;
        let trial = self.trial(&receipt)?;
        let grade = Grade::reopen(self.plan, &self.run, &trial, digest, |id| {
            journal::object(db, id)
        })?;
        if grade.record()["verifier_digest"] != driver || grade.original() != original.as_deref() {
            return Err(Refusal::Mismatch.into());
        }
        if let Some(parent) = grade.original()
            && !db
                .prepare(
                    "SELECT 1 FROM grade WHERE digest=? AND original IS NULL
                AND attempt=? AND capture IS ? AND rowid<?",
                )?
                .exists(params![parent, trial.attempt(), trial.capture(), position])?
        {
            return Err(Refusal::Mismatch.into());
        }
        Ok((trial, grade, position, previous))
    }

    /// Recheck once for a batch of trials. Only this handle may append.
    pub fn check<'a>(&'a self, stamp: Stamp, driver: &'a mut dyn Driver) -> Result<Checked<'a>> {
        let grader = Grader::check(self.plan, &self.run, stamp, driver)?;
        Ok(Checked {
            store: self,
            grader,
        })
    }

    /// Continue with the recheck of an earlier handle of this run. The driver
    /// has to be the same, and its tools must not have changed.
    pub fn again<'a>(
        &'a self,
        controls: Controls,
        driver: &'a mut dyn Driver,
    ) -> Result<Checked<'a>> {
        let grader = Grader::resume(self.plan, &self.run, controls, driver)?;
        Ok(Checked {
            store: self,
            grader,
        })
    }

    /// Map a finished attempt to its original or latest exploratory version.
    pub fn lookup(&self, receipt: &Receipt, driver: Option<&str>) -> Result<Option<Grade>> {
        let trial = self.trial(receipt)?;
        let db = self.database()?;
        let id = selected(&db, trial.attempt(), driver)?;
        id.map(|id| self.reopen(&id)).transpose()
    }

    /// Explicitly finish missing originals after losing the original
    /// toolchain. A captured edit gets invalid/grader, never a check result.
    pub fn unavailable(&self, receipt: &Receipt) -> Result<Option<Grade>> {
        let trial = self.trial(receipt)?;
        if trial.report().end == End::NotStarted {
            return Ok(None);
        }
        let db = self.database()?;
        if let Some(id) = selected(&db, trial.attempt(), None)? {
            return self.reopen(&id).map(Some);
        }
        let first: Option<String> = db
            .query_row(
                "SELECT digest FROM grade WHERE original IS NULL ORDER BY rowid LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let prior = self.reopen(&first.ok_or(Refusal::Mismatch)?)?;
        let grade = prior.unavailable(self.plan, &self.run, &trial)?;
        self.append(&trial, &grade, None)?;
        Ok(Some(grade))
    }

    fn append(&self, trial: &Trial, grade: &Grade, previous: Option<&str>) -> Result<()> {
        // Recheck membership after the driver returns. No transaction spans
        // an external call.
        let receipt = Receipt {
            attempt: trial.attempt().into(),
            capture: trial.capture().map(str::to_owned),
        };
        self.trial(&receipt)?;
        let mut db = self.database()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        point("begin");
        let driver = grade.record()["verifier_digest"]
            .as_str()
            .ok_or(Refusal::Mismatch)?;
        let analysis = grade.original().map(|_| driver);
        let current = selected(&tx, trial.attempt(), analysis)?;
        if current.as_deref() != previous {
            return Err(Refusal::Mismatch.into());
        }
        if tx
            .prepare("SELECT 1 FROM cell WHERE analysis=?")?
            .exists([analysis.unwrap_or("original")])?
        {
            return Err(Refusal::Mismatch.into());
        }
        journal::keep(&tx, grade.objects())?;
        point("objects");
        let row = params![
            grade.digest(),
            trial.attempt(),
            trial.capture(),
            driver,
            grade.original(),
            previous
        ];
        tx.execute("INSERT INTO grade VALUES(?,?,?,?,?,?)", row)?;
        point("indexed");
        tx.commit()?;
        point("committed");
        Ok(())
    }
}

fn selected(db: &Connection, attempt: &str, driver: Option<&str>) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT digest FROM grade WHERE attempt=?1 AND
        ((?2 IS NULL AND original IS NULL) OR (?2=driver AND original IS NOT NULL))
        AND NOT EXISTS(SELECT 1 FROM grade next WHERE next.previous=grade.digest)",
            params![attempt, driver],
            |row| row.get(0),
        )
        .optional()?)
}

/// A rechecked driver and its journal. Neither can be replaced between trials.
pub struct Checked<'a> {
    store: &'a Grades<'a>,
    grader: Grader<'a>,
}

impl Checked<'_> {
    /// Keep the recheck, so that the handle can make room for a launch.
    #[must_use]
    pub fn release(self) -> Controls {
        self.grader.release()
    }

    pub fn grade(&mut self, receipt: &Receipt) -> Result<Option<Grade>> {
        let trial = self.store.trial(receipt)?;
        if trial.report().end == End::NotStarted {
            return Ok(None);
        }
        let db = self.store.database()?;
        if db
            .prepare("SELECT 1 FROM grade WHERE original IS NULL AND driver<>?")?
            .exists([self.grader.identity()])?
        {
            return Err(Refusal::Mismatch.into());
        }
        if let Some(id) = selected(&db, trial.attempt(), None)? {
            return self.store.reopen(&id).map(Some);
        }
        let grade = self.grader.grade(&trial)?.ok_or(Refusal::Mismatch)?;
        self.store.append(&trial, &grade, None)?;
        Ok(Some(grade))
    }

    /// Derive a new version from an original in this journal only.
    pub fn regrade(&mut self, digest: &str) -> Result<Grade> {
        let (trial, original) = self.store.read(digest)?;
        if original.original().is_some() {
            return Err(Refusal::Mismatch.into());
        }
        if let Some(id) = selected(
            &self.store.database()?,
            trial.attempt(),
            Some(self.grader.identity()),
        )? {
            return self.store.reopen(&id);
        }
        let grade = self.grader.regrade(&trial, &original)?;
        self.store.append(&trial, &grade, None)?;
        Ok(grade)
    }

    /// Explicitly retry a lost exploratory verifier. A conclusive answer,
    /// a trial fault or a sealed analysis can never be retried.
    pub fn retry(&mut self, digest: &str) -> Result<Grade> {
        let (trial, prior, checks) = self.store.history(digest)?;
        let parent = prior.original().ok_or(Refusal::Mismatch)?;
        let driver = self.grader.identity();
        let db = self.store.database()?;
        if prior.record()["outcome"]["reason"] != "grader"
            || prior.record()["verifier_digest"] != driver
            || db
                .prepare("SELECT 1 FROM cell WHERE analysis=?")?
                .exists([driver])?
        {
            return Err(Refusal::Mismatch.into());
        }
        if let Some(id) = db
            .query_row(
                "SELECT digest FROM grade WHERE previous=?",
                [digest],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            return self.store.reopen(&id);
        }
        // Repeating the same observation must still produce a distinct,
        // durable retry. Require a new control stamp before testing the edit.
        if checks.contains(self.grader.recheck_digest()) {
            return Err(Refusal::Config("retry recheck").into());
        }
        let grade = self.grader.regrade(&trial, &self.store.reopen(parent)?)?;
        self.store.append(&trial, &grade, Some(digest))?;
        Ok(grade)
    }
}

fn point(_name: &str) {
    #[cfg(test)]
    if std::env::var("MFB_GRADE_CRASH").as_deref() == Ok(_name) {
        std::process::exit(77);
    }
}

#[cfg(test)]
mod tests;
