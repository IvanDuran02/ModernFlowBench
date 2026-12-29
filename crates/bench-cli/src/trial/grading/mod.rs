//! Offline grading of finished trials in a closed run.
//!
//! No worker bytes, sandbox, broker or inference permission are needed.
//! The run lock excludes dispatch for the lifetime of this handle.

mod cells;

use super::{Error, Receipt, Result, journal};
use crate::broker::storage::{self, DirectoryLock};
use modernflowbench_core::suite::{Driver, End, Grade, Grader, Locked, Refusal, Run, Stamp, Trial};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs::OpenOptions,
    io::ErrorKind,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const NAME: &str = "grades.sqlite3";
const V1: &str = include_str!("v1.sql");

/// The private grade journal of a single run.
pub struct Grades<'p> {
    dir: PathBuf,
    lock: DirectoryLock,
    plan: &'p Locked,
    run: Run,
}

impl<'p> Grades<'p> {
    /// Open finished trials without recovering or continuing the run. Make
    /// the grade journal on first use, in the same private folder.
    pub fn open(dir: &Path, plan: &'p Locked) -> Result<Self> {
        let lock = storage::lock(dir)?;
        let db = journal::open(dir)?;
        let run = Run::reopen(plan, &journal::setup(&db)?, |id| journal::object(&db, id))?;
        let store = Self {
            dir: dir.into(),
            lock,
            plan,
            run,
        };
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
        let sql = "SELECT (SELECT * FROM pragma_user_version)=0
            AND NOT EXISTS(SELECT 1 FROM sqlite_schema)";
        let empty: bool = db.query_row(sql, [], |row| row.get(0))?;
        if empty {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(V1)?;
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
        let db = journal::open(&self.dir)?;
        if journal::setup(&db)? != self.run.digest() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(db)
    }

    fn database(&self) -> Result<Connection> {
        if !storage::is_at(self.lock.folder(), &self.dir) {
            return Err(Error::Storage);
        }
        let db = storage::database(&self.dir.join(NAME), V1)?;
        if journal::setup(&db)? != self.run.digest() {
            return Err(Refusal::Mismatch.into());
        }
        Ok(db)
    }

    /// All completed attempts, in order. A pending attempt stays pending.
    pub fn receipts(&self) -> Result<Vec<Receipt>> {
        journal::receipts(&self.trials()?)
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
        let db = self.database()?;
        let row = db
            .query_row(
                "SELECT attempt,capture,driver,original FROM grade WHERE digest=?",
                [digest],
                |row| {
                    Ok((
                        Receipt {
                            attempt: row.get(0)?,
                            capture: row.get(1)?,
                        },
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let (receipt, driver, original) = row.ok_or(Refusal::Mismatch)?;
        let trial = self.trial(&receipt)?;
        let grade = Grade::reopen(self.plan, &self.run, &trial, digest, |id| {
            journal::object(&db, id)
        })?;
        if grade.record()["verifier_digest"] != driver || grade.original() != original.as_deref() {
            return Err(Refusal::Mismatch.into());
        }
        Ok((trial, grade))
    }

    /// Recheck once for a batch of trials. Only this handle may append.
    pub fn check<'a>(&'a self, stamp: Stamp, driver: &'a mut dyn Driver) -> Result<Checked<'a>> {
        let grader = Grader::check(self.plan, &self.run, stamp, driver)?;
        Ok(Checked {
            store: self,
            grader,
        })
    }

    fn append(&self, trial: &Trial, grade: &Grade) -> Result<()> {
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
        let sql = "SELECT digest FROM grade WHERE attempt=? AND original IS ?
            AND (original IS NULL OR driver=?)";
        let key = params![trial.attempt(), grade.original(), driver];
        let existing: Option<String> = tx.query_row(sql, key, |row| row.get(0)).optional()?;
        if let Some(id) = existing {
            if id != grade.digest() {
                return Err(Refusal::Mismatch.into());
            }
            self.reopen(&id)?;
            return Ok(());
        }
        journal::keep(&tx, grade.objects())?;
        point("objects");
        let row = params![
            grade.digest(),
            trial.attempt(),
            trial.capture(),
            driver,
            grade.original()
        ];
        tx.execute("INSERT INTO grade VALUES(?,?,?,?,?)", row)?;
        point("indexed");
        tx.commit()?;
        point("committed");
        Ok(())
    }
}

/// A rechecked driver and its journal. Neither can be replaced between trials.
pub struct Checked<'a> {
    store: &'a Grades<'a>,
    grader: Grader<'a>,
}

impl Checked<'_> {
    pub fn grade(&mut self, receipt: &Receipt) -> Result<Option<Grade>> {
        let trial = self.store.trial(receipt)?;
        let grade = self.grader.grade(&trial)?;
        if let Some(grade) = &grade {
            self.store.append(&trial, grade)?;
        }
        Ok(grade)
    }

    /// Derive a new version from an original in this journal only.
    pub fn regrade(&mut self, digest: &str) -> Result<Grade> {
        let (trial, original) = self.store.read(digest)?;
        let grade = self.grader.regrade(&trial, &original)?;
        self.store.append(&trial, &grade)?;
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
