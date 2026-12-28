//! One private SQLite journal per M1 run. Objects, manifests and references
//! commit together. Replay checks canonical bytes, including the parent list,
//! against the only supported producer and the pinned fixture.
use modernflowbench_core::inventory::digest;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::{Result, require};

pub struct Journal<'a> {
    db: &'a mut Connection,
    replay: bool,
    seen: BTreeSet<String>,
}

impl<'a> Journal<'a> {
    pub fn create(db: &'a mut Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
            CREATE TABLE objects (digest TEXT PRIMARY KEY, body BLOB NOT NULL) STRICT;
            CREATE TABLE events (slot TEXT PRIMARY KEY, record TEXT NOT NULL REFERENCES objects,
                                  manifest TEXT NOT NULL REFERENCES objects) STRICT;
            CREATE TABLE dispatch (lease TEXT PRIMARY KEY, request TEXT NOT NULL REFERENCES objects,
                                  output TEXT REFERENCES objects) STRICT;
            CREATE TABLE quarantine (slot TEXT NOT NULL, conflicting_digest TEXT NOT NULL) STRICT;",
        )?;
        Ok(Self {
            db,
            replay: false,
            seen: BTreeSet::new(),
        })
    }

    pub fn reopen(db: &'a mut Connection) -> Result<Self> {
        let clean: bool = db.query_row("SELECT NOT EXISTS(SELECT 1 FROM quarantine)", [], |r| {
            r.get(0)
        })?;
        require(clean)?;
        Ok(Self {
            db,
            replay: true,
            seen: BTreeSet::new(),
        })
    }

    pub fn finish(self) -> Result<()> {
        let counts: (usize, usize) = self.db.query_row(
            "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM dispatch)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        require(counts == (self.seen.len(), 4))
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
        let tx = self.db.transaction()?;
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

    /// Persist the intent before calling the worker. A missing receipt on
    /// reopening is uncertain. Never call the worker to repair it on replay.
    pub fn dispatch(
        &mut self,
        lease: &crate::ids::LeaseId,
        request: &[u8],
        worker: &mut impl FnMut(&[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let lease = lease.key();
        let job: Value = serde_json::from_slice(request)?;
        let id = digest(&job);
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
            return Ok(bytes);
        }
        let tx = self.db.transaction()?;
        object(&tx, &job, false)?;
        tx.execute("INSERT INTO dispatch VALUES(?,?,NULL)", params![lease, id])?;
        tx.commit()?;
        let output = worker(request)?;
        let snapshot: Value = serde_json::from_slice(&output)?;
        require(output == snapshot.to_string().as_bytes())?;
        let tx = self.db.transaction()?;
        object(&tx, &snapshot, false)?;
        require(
            tx.execute(
                "UPDATE dispatch SET output=? WHERE lease=? AND output IS NULL",
                params![digest(&snapshot), lease],
            )? == 1,
        )?;
        tx.commit()?;
        Ok(output)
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

#[cfg(test)]
mod tests {
    use super::*;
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
    }
}
