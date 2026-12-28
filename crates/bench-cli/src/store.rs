//! One private SQLite journal per M1 run. Objects, manifests and references
//! commit together. Replay checks canonical bytes, including the parent list,
//! against the only supported producer and the pinned fixture.
use modernflowbench_core::inventory::digest;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::{Result, require};

const SCHEMA: &str = "PRAGMA foreign_keys=ON;
            CREATE TABLE objects (digest TEXT PRIMARY KEY, body BLOB NOT NULL) STRICT;
            CREATE TABLE events (slot TEXT PRIMARY KEY, record TEXT NOT NULL REFERENCES objects,
                                  manifest TEXT NOT NULL REFERENCES objects) STRICT;
            CREATE TABLE dispatch (lease TEXT PRIMARY KEY, request TEXT NOT NULL REFERENCES objects,
                                  output TEXT REFERENCES objects) STRICT;
            CREATE TABLE quarantine (slot TEXT NOT NULL, conflicting_digest TEXT NOT NULL) STRICT;";
const MIGRATION: &str =
    "CREATE TABLE migration (version INTEGER PRIMARY KEY, source_digest TEXT NOT NULL) STRICT;";

fn schema(db: &Connection) -> Result<String> {
    Ok(db.query_row(
        "SELECT coalesce(group_concat(sql, char(10)), '') FROM
         (SELECT sql FROM main.sqlite_schema WHERE sql IS NOT NULL ORDER BY name)",
        [],
        |r| r.get(0),
    )?)
}

/// Only the trusted synthetic worker uses this format. Never persist OS
/// error text or let rejected bytes enter a capture, grade or export.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerFailure {
    Spawn,
    Exit,
    Transport,
    Rejected { prefix: Vec<u8>, truncated: bool },
}

const PREFIX: usize = 1024;

impl std::fmt::Display for WorkerFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("synthetic worker failure")
    }
}
impl std::error::Error for WorkerFailure {}

pub struct Journal<'a> {
    db: &'a mut Connection,
    replay: bool,
    seen: BTreeSet<String>,
    objects: BTreeSet<String>,
    dispatches: BTreeSet<String>,
    migrated: bool,
}

impl<'a> Journal<'a> {
    pub fn create(db: &'a mut Connection) -> Result<Self> {
        db.execute_batch(SCHEMA)?;
        db.execute_batch("PRAGMA user_version=1;")?;
        Ok(Self {
            db,
            replay: false,
            seen: BTreeSet::new(),
            objects: BTreeSet::new(),
            dispatches: BTreeSet::new(),
            migrated: false,
        })
    }

    pub fn reopen(db: &'a mut Connection) -> Result<Self> {
        Self::checked(db, 1)
    }

    pub fn checked(db: &'a mut Connection, version: u32) -> Result<Self> {
        let actual: u32 = db.query_row("PRAGMA main.user_version", [], |r| r.get(0))?;
        require(actual == version)?;
        let empty: bool = db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM temp.sqlite_schema)",
            [],
            |r| r.get(0),
        )?;
        require(empty)?;
        let reference = Connection::open_in_memory()?;
        reference.execute_batch(SCHEMA)?;
        let layout = schema(db)?;
        let migrated = layout != schema(&reference)?;
        if migrated {
            reference.execute_batch(MIGRATION)?;
            require(version == 1 && layout == schema(&reference)?)?;
        }
        let clean: bool = db.query_row("SELECT NOT EXISTS(SELECT 1 FROM quarantine)", [], |r| {
            r.get(0)
        })?;
        require(clean)?;
        Ok(Self {
            db,
            replay: true,
            seen: BTreeSet::new(),
            objects: BTreeSet::new(),
            dispatches: BTreeSet::new(),
            migrated,
        })
    }

    pub fn finish(self) -> Result<()> {
        // Each expected key has already been read and verified. Equal set
        // sizes rule out extra events, dispatches and unreachable blobs.
        let counts:(usize,usize,usize)=self.db.query_row(
            "SELECT (SELECT count(*) FROM events),(SELECT count(*) FROM dispatch),(SELECT count(*) FROM objects)",
            [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        require(counts == (self.seen.len(), self.dispatches.len(), self.objects.len()))?;
        if self.migrated {
            let valid: bool = self.db.query_row(
                "SELECT count(*)=1 AND min(version)=1 AND min(source_digest)=? FROM migration",
                [source_digest(self.db)?],
                |r| r.get(0),
            )?;
            require(valid)?;
        }
        Ok(())
    }

    pub fn has_revision(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE slot='revision/report')",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn record(
        &mut self,
        slot: &str,
        row: &Value,
        parents: &[&Value],
        blobs: &[&Value],
        ms: u64,
    ) -> Result<()> {
        let id = digest(row);
        let inputs: Vec<_> = parents.iter().map(|v| digest(v)).collect();
        let manifest = json!({"kind":"manifest","schema_version":"1.0","producer":"fixture_v1",
            "created_ms":ms,"artifact_kind":row["kind"],"artifact_digest":id,"inputs":inputs,
            "blobs":blobs.iter().map(|v|digest(v)).collect::<Vec<_>>()});
        let proof = digest(&manifest);
        let tx = self.db.savepoint()?;
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT record,manifest FROM events WHERE slot=?",
                [slot],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((record, stored)) = old {
            if record != id || stored != proof {
                if !self.replay {
                    for value in blobs.iter().copied().chain([row, &manifest]) {
                        object(&tx, value, false)?;
                    }
                    tx.execute("INSERT INTO quarantine VALUES(?,?)", params![slot, proof])?;
                    tx.commit()?;
                }
                return Err("conflicting event".into());
            }
        } else {
            require(!self.replay)?;
        }
        for parent in parents {
            check(&tx, parent)?;
        }
        for value in blobs.iter().copied().chain([row, &manifest]) {
            object(&tx, value, self.replay)?;
            self.objects.insert(digest(value));
        }
        if !self.replay {
            tx.execute(
                "INSERT OR IGNORE INTO events VALUES(?,?,?)",
                params![slot, id, proof],
            )?;
        }
        tx.commit()?;
        self.seen.insert(slot.to_owned());
        Ok(())
    }

    pub fn dispatch_digest(&self, lease: &crate::ids::LeaseId) -> Result<String> {
        let hash: String = self.db.query_row(
            "SELECT output FROM dispatch WHERE lease=?",
            [lease.key()],
            |r| r.get(0),
        )?;
        require(self.objects.contains(&hash))?;
        Ok(hash)
    }

    /// Persist the intent before calling the worker. A missing receipt on
    /// reopening is uncertain. Never call the worker to repair it on replay.
    pub fn dispatch(
        &mut self,
        lease: &crate::ids::LeaseId,
        request: &[u8],
        worker: &mut impl FnMut(&[u8]) -> Result<Vec<u8>>,
        accepts: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Option<Vec<u8>>> {
        let lease = lease.key();
        require(self.dispatches.insert(lease.to_owned()))?;
        let job: Value = serde_json::from_slice(request)?;
        let id = digest(&job);
        self.objects.insert(id.clone());
        if self.replay {
            check(self.db, &job)?;
            let (stored, bytes): (String, Vec<u8>) = self.db.query_row(
                "SELECT output,body FROM dispatch JOIN objects ON digest=output
                 WHERE lease=? AND request=? AND length(body)<=65536",
                params![lease, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let result: Value = serde_json::from_slice(&bytes)?;
            require(stored == digest(&result) && bytes == result.to_string().as_bytes())?;
            self.objects.insert(stored);
            if result.get("worker").is_some() {
                let failure: WorkerFailure = serde_json::from_value(result["worker"].clone())?;
                if let WorkerFailure::Rejected { prefix, truncated } = &failure {
                    require(prefix.len() <= PREFIX && (!truncated || prefix.len() == PREFIX))?;
                    require(*truncated || !accepts(prefix))?;
                }
                require(result == json!({"worker":failure}))?;
                return Ok(None);
            }
            require(accepts(&bytes))?;
            return Ok(Some(bytes));
        }
        let tx = self.db.transaction()?;
        object(&tx, &job, false)?;
        tx.execute("INSERT INTO dispatch VALUES(?,?,NULL)", params![lease, id])?;
        tx.commit()?;
        let outcome = match worker(request) {
            Ok(bytes) if accepts(&bytes) => Ok(bytes),
            Ok(mut bytes) => {
                let truncated = bytes.len() > PREFIX;
                bytes.truncate(PREFIX);
                Err(WorkerFailure::Rejected {
                    prefix: bytes,
                    truncated,
                })
            }
            Err(err) => Err(match err.downcast::<WorkerFailure>() {
                Ok(e) if matches!(*e, WorkerFailure::Spawn | WorkerFailure::Exit) => *e,
                _ => WorkerFailure::Transport,
            }),
        };
        let snapshot = match &outcome {
            Ok(bytes) => serde_json::from_slice(bytes)?,
            Err(cause) => json!({"worker":cause}),
        };
        let tx = self.db.transaction()?;
        object(&tx, &snapshot, false)?;
        self.objects.insert(digest(&snapshot));
        require(
            tx.execute(
                "UPDATE dispatch SET output=? WHERE lease=? AND output IS NULL",
                params![digest(&snapshot), lease],
            )? == 1,
        )?;
        tx.commit()?;
        Ok(outcome.ok())
    }
}

fn check(db: &Connection, value: &Value) -> Result<()> {
    let same: bool = db.query_row(
        "SELECT body=? FROM objects WHERE digest=?",
        params![value.to_string().as_bytes(), digest(value)],
        |r| r.get(0),
    )?;
    require(same)
}

fn object(db: &Connection, value: &Value, replay: bool) -> Result<()> {
    if !replay {
        db.execute(
            "INSERT OR IGNORE INTO objects VALUES(?,?)",
            params![digest(value), value.to_string().as_bytes()],
        )?;
    }
    check(db, value)
}

// Hash the complete logical v0 journal, independent of SQLite page layout.
// All objects and their canonical hashes have already passed replay.
fn source_digest(db: &Connection) -> Result<String> {
    let contents:String=db.query_row(
        "SELECT json_array(
           (SELECT json_group_array(digest ORDER BY digest) FROM objects),
           (SELECT json_group_array(json_array(slot,record,manifest) ORDER BY slot) FROM events),
           (SELECT json_group_array(json_array(lease,request,output) ORDER BY lease) FROM dispatch))",
        [],|r|r.get(0))?;
    Ok(digest(&serde_json::from_str(&contents)?))
}

/// Explicit v0 -> v1 upgrade for a private copy. The only change is an
/// append-only migration receipt and a version stamp. Never rerun a worker.
pub fn migrate_legacy(db: &mut Connection, namespace: &str) -> Result<()> {
    require(db.is_autocommit())?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> Result<()> {
        crate::execute(Journal::checked(db, 0)?, namespace, |_| {
            Err("no worker on migration".into())
        })?;
        let source = source_digest(db)?;
        db.execute_batch(MIGRATION)?;
        db.execute("INSERT INTO migration VALUES(1,?)", [source])?;
        db.execute_batch("PRAGMA user_version=1; COMMIT")?;
        Ok(())
    })();
    if result.is_err() && !db.is_autocommit() {
        db.execute_batch("ROLLBACK")?;
    }
    result
}

use crate::{analyze, ids::Namespace, records::Design};

impl Journal<'_> {
    // The sole supported L08 revision. Replay derives all nine records
    // again from the checked original instead of trusting a slot prefix.
    pub fn revision(
        &mut self,
        design: &Design,
        id: &Namespace<'_>,
        cells: Vec<Value>,
    ) -> Result<Value> {
        if self.replay {
            return self.revision_records(design, id, cells);
        }
        // Every individual record uses a savepoint. Publish the revision
        // only after its report and all eight parent records are durable.
        require(self.db.is_autocommit())?;
        let previous = (self.seen.clone(), self.objects.clone());
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        let result = self.revision_records(design, id, cells).and_then(|report| {
            self.db.execute_batch("COMMIT")?;
            Ok(report)
        });
        if result.is_err() {
            (self.seen, self.objects) = previous;
            if !self.db.is_autocommit() {
                self.db.execute_batch("ROLLBACK")?;
            }
        }
        result
    }

    fn revision_records(
        &mut self,
        design: &Design,
        id: &Namespace<'_>,
        mut cells: Vec<Value>,
    ) -> Result<Value> {
        let policy = json!("veto_policy_edits");
        for cell in &mut cells {
            let attempt = cell["attempt_ids"][0]
                .as_str()
                .ok_or("revision needs an attempt")?
                .to_owned();
            let read = |kind: &str| -> Result<Value> {
                let bytes: Vec<u8> = self.db.query_row(
                    "SELECT body FROM events JOIN objects ON record=digest WHERE slot=?",
                    [format!("{kind}/{attempt}")],
                    |r| r.get(0),
                )?;
                Ok(serde_json::from_slice(&bytes)?)
            };
            let prior = read("grade")?;
            let capture = read("capture")?;
            let mut grade = prior.clone();
            grade["grade_id"] = json!(format!("review_{attempt}"));
            grade["adjudication_digest"] = json!(digest(&policy));
            if capture["patch_digest"] != digest(&json!({})) {
                grade["outcome"]["status"] = json!("fail");
                grade["outcome"]["strict_pass"] = json!(false);
                grade["outcome"]["reason"] = json!("veto");
            }
            self.record(
                &format!("revision/grade/{attempt}"),
                &grade,
                &[&prior, &capture],
                &[&policy],
                101,
            )?;
            let before = cell.clone();
            cell["grade_id"] = grade["grade_id"].clone();
            cell["outcome"] = grade["outcome"].clone();
            self.record(
                &format!("revision/cell/{attempt}"),
                cell,
                &[&before, &grade],
                &[&policy],
                101,
            )?;
        }
        let mut report = analyze(design, id, &cells)?;
        report["report_id"] = json!("report_review");
        report["classification"] = json!("exploratory");
        let parents: Vec<_> = std::iter::once(&design.plan).chain(&cells).collect();
        self.record("revision/report", &report, &parents, &[&policy], 101)?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // L08 probe only. A second adjudicator vetoes all policy changes to
    // exercise a rule change without adding a user-facing verify command.
    #[test]
    fn revised_verdict_preserves_original() -> Result<()> {
        use crate::{replay, run};
        use modernflowbench_core::inventory::{Candidate, worker};
        let mut db = Connection::open_in_memory()?;
        let mut launches = 0;
        let original = run(&mut db, "demo", |input| {
            launches += 1;
            Ok(worker(input).unwrap())
        })?;
        let review = replay(&mut db, "demo")?;
        let id = Namespace::checked("demo")?;
        let frozen = Candidate::load().unwrap().validate().unwrap().freeze();
        let design = Design::lock(&mut Journal::reopen(&mut db)?, &frozen, &id)?;

        let mut log = Journal {
            db: &mut db,
            replay: false,
            seen: BTreeSet::new(),
            objects: BTreeSet::new(),
            dispatches: BTreeSet::new(),
            migrated: false,
        };
        log.db.execute_batch(
            "CREATE TEMP TRIGGER stop_revision BEFORE INSERT ON events
            WHEN new.slot='revision/cell/baseline1' BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
        )?;
        assert!(log.revision(&design, &id, review.cells.clone()).is_err());
        log.db.execute_batch("DROP TRIGGER stop_revision")?;
        assert_eq!(replay(log.db, "demo")?.report, original.report);
        let report = log.revision(&design, &id, review.cells)?;
        assert_eq!(report["delta_ppm"], 0);
        assert_eq!(replay(&mut db, "demo")?.report, original.report);
        assert_eq!(launches, 4);
        db.execute(
            "UPDATE events SET record=manifest WHERE slot='revision/report'",
            [],
        )?;
        assert!(replay(&mut db, "demo").is_err());
        Ok(())
    }

    #[test]
    fn duplicate_event() {
        let mut db = Connection::open_in_memory().unwrap();
        let mut log = Journal::create(&mut db).unwrap();
        let row = json!({"kind":"cell","status":"fail"});
        for _ in 0..2 {
            log.record("same", &row, &[], &[], 0).unwrap();
        }
        assert_eq!(log.seen.len(), 1);
        assert!(
            log.record("same", &json!({"kind":"cell","status":"pass"}), &[], &[], 0)
                .is_err()
        );
        assert!(Journal::reopen(&mut db).is_err());
        let conflict: Vec<u8> = db
            .query_row(
                "SELECT body FROM objects WHERE digest=?",
                [digest(&json!({"kind":"cell","status":"pass"}))],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&conflict).unwrap()["status"],
            "pass"
        );
    }
}
