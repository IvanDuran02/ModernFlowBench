//! What a coordinator has to know after a crash, in the order in which it
//! happened.
pub(super) mod computer;
pub(super) mod provider;
use super::{Error, Result, recording};
use crate::broker::storage::{self, DirectoryLock, connect};
use modernflowbench_core::suite::activity::Activity;
use modernflowbench_core::suite::{Objects, Refusal, Sha, Trial};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

const NAME: &str = "run.sqlite3";
const V1: &str = include_str!("v1.sql");
const V2: &str = concat!(include_str!("v1.sql"), include_str!("v2.sql"));

const V3: &str = concat!(
    include_str!("v1.sql"),
    include_str!("v2.sql"),
    include_str!("v3.sql")
);
const V4: &str = concat!(
    include_str!("v1.sql"),
    include_str!("v2.sql"),
    include_str!("v4.sql")
);
/// The same version for a subscription. Its tables tell the two apart.
const V4_SUBSCRIPTION: &str = concat!(
    include_str!("v1.sql"),
    include_str!("v2.sql"),
    include_str!("v3.sql"),
    include_str!("v4.sql")
);
const V5: &str = concat!(
    include_str!("v1.sql"),
    include_str!("v2.sql"),
    include_str!("v5.sql")
);
const V5_SUBSCRIPTION: &str = concat!(
    include_str!("v1.sql"),
    include_str!("v2.sql"),
    include_str!("v3.sql"),
    include_str!("v5.sql")
);

/// Digests of the records of one attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub attempt: String,
    /// Only if the worker left an edit.
    pub capture: Option<String>,
}

/// An attempt without a result.
pub(super) struct Lease {
    pub attempt: String,
    pub cell: usize,
    pub boot: String,
    /// The worker may have got its task.
    pub launched: bool,
}

/// Set up the journal in an empty folder.
pub(super) fn install(
    dir: &Path,
    setup: &str,
    objects: &Objects,
    retries: Option<u64>,
    installed: bool,
    computer: &computer::Computer,
) -> Result<DirectoryLock> {
    let lock = storage::lock(dir)?;
    let path = dir.join(NAME);
    let mut new = OpenOptions::new();
    let file = new.write(true).create_new(true).mode(0o600).open(&path)?;
    let mut db = connect(&path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let schema = match retries {
        Some(_) => V5_SUBSCRIPTION,
        None => V5,
    };
    tx.execute_batch(schema)?;
    keep(&tx, objects)?;
    if let Some(max) = retries {
        tx.execute("INSERT INTO run VALUES(1,?,?,?)", (setup, max, installed))?;
    } else {
        tx.execute("INSERT INTO run VALUES(1,?,?)", (setup, installed))?;
    }
    computer::insert(&tx, 0, None, computer)?;
    tx.commit()?;
    file.sync_all()?;
    for folder in dir.ancestors().take(2) {
        File::open(folder)?.sync_all()?;
    }
    Ok(lock)
}

/// Undo [`install`]. Anything else in the folder keeps it alive.
pub(super) fn discard(dir: &Path) {
    for name in [NAME, "run.sqlite3-journal"] {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
}

fn version(db: &Connection) -> Result<i64> {
    Ok(db.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Whether the tables are those of a subscription. [`open`] checks all of them.
fn subscribed(db: &Connection) -> Result<bool> {
    let sql = "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='provider_call')";
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

pub(super) fn open(dir: &Path) -> Result<Connection> {
    let path = dir.join(NAME);
    let db = connect(&path)?;
    let schema = match version(&db)? {
        1 => V1,
        2 => V2,
        3 => V3,
        4 if subscribed(&db)? => V4_SUBSCRIPTION,
        4 => V4,
        5 if subscribed(&db)? => V5_SUBSCRIPTION,
        5 => V5,
        _ => return Err(Error::Version),
    };
    Ok(storage::database(&path, schema)?)
}

pub(super) fn open_for(dir: &Path, plan: &super::Locked) -> Result<Connection> {
    let db = open(dir)?;
    if subscribed(&db)? != plan.subscription().is_some() {
        return Err(Error::Version);
    }
    if let Some(route) = plan.subscription() {
        let max: u64 = db.query_row("SELECT max_retries FROM run", [], |row| row.get(0))?;
        if max != route.max_retries {
            return Err(Refusal::Mismatch.into());
        }
    }
    Ok(db)
}

pub(super) fn setup(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT setup FROM run", [], |row| row.get(0))?)
}

/// Whether the worker is an installed program. Older journals do not say it.
pub(super) fn installed(db: &Connection) -> Result<Option<bool>> {
    if version(db)? < 5 {
        return Ok(None);
    }
    Ok(db.query_row("SELECT installed FROM run", [], |row| row.get(0))?)
}

pub(super) fn object(db: &Connection, id: &str) -> Option<Vec<u8>> {
    let sql = "SELECT bytes FROM object WHERE id=?";
    let row = db.query_row(sql, [id], |row| row.get(0));
    row.optional().ok().flatten()
}

pub(super) fn keep(tx: &Transaction<'_>, objects: &Objects) -> Result<()> {
    let mut insert = tx.prepare("INSERT INTO object VALUES(?,?) ON CONFLICT DO NOTHING")?;
    let mut same = tx.prepare("SELECT 1 FROM object WHERE id=? AND bytes=?")?;
    for (id, bytes) in objects.iter() {
        if insert.execute(params![id, bytes])? == 0 && !same.exists(params![id, bytes])? {
            return Err(Error::Storage);
        }
    }
    Ok(())
}

/// Count launches, including both attempts of any repeated place.
pub(super) fn launched(db: &Connection) -> Result<usize> {
    let count: i64 = db.query_row("SELECT count(*) FROM launch", [], |row| row.get(0))?;
    usize::try_from(count).map_err(|_| Error::Storage)
}

pub(super) fn lease(db: &Connection, attempt: &str, cell: usize, boot: &str) -> Result<()> {
    let cell = i64::try_from(cell).map_err(|_| Error::Storage)?;
    db.execute(
        "INSERT INTO lease VALUES(?,?,?)",
        params![attempt, cell, boot],
    )?;
    Ok(())
}

pub(super) fn launch(db: &Connection, attempt: &str) -> Result<()> {
    let sql = "INSERT INTO launch SELECT cell,attempt FROM lease WHERE attempt=?";
    match db.execute(sql, [attempt])? {
        1 => Ok(()),
        _ => Err(Error::Storage),
    }
}

/// Write down a request before anything can send it.
pub(super) fn operation(db: &Connection, attempt: &str, id: &str) -> Result<()> {
    db.execute("INSERT INTO operation VALUES(?,?)", [id, attempt])?;
    Ok(())
}

pub(super) fn operations(db: &Connection, attempt: &str) -> Result<Vec<Sha>> {
    let mut rows = db.prepare("SELECT id FROM operation WHERE attempt=? ORDER BY rowid")?;
    let ids = rows.query_map([attempt], |row| row.get::<_, String>(0))?;
    ids.map(|id| Ok(Sha::try_from(id?).map_err(Refusal::from)?))
        .collect()
}

/// The attempt that nobody finished, if any. There cannot be two.
pub(super) fn unfinished(db: &Connection) -> Result<Option<Lease>> {
    let sql = "SELECT attempt,cell,boot,EXISTS(SELECT 1 FROM launch WHERE attempt=lease.attempt)
        FROM lease WHERE attempt NOT IN (SELECT attempt FROM result)";
    let row = db.query_row(sql, [], |row| {
        Ok((row.get(0)?, row.get::<_, i64>(1)?, row.get(2)?, row.get(3)?))
    });
    let Some((attempt, cell, boot, launched)) = row.optional()? else {
        return Ok(None);
    };
    let cell = usize::try_from(cell).map_err(|_| Error::Storage)?;
    Ok(Some(Lease {
        attempt,
        cell,
        boot,
        launched,
    }))
}

/// Record how an attempt ended, together with everything behind it.
pub(super) fn finish(
    db: &mut Connection,
    trial: &Trial,
    activity: Option<&Activity>,
    stopped_ms: Option<i64>,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    keep(&tx, trial.objects())?;
    if let Some(provider) = trial.provider() {
        provider::finish(&tx, trial, provider, stopped_ms)?;
    } else {
        let row = params![&*trial.report().attempt, trial.attempt(), trial.capture()];
        tx.execute("INSERT INTO result VALUES(?,?,?)", row)?;
    }
    if let Some(activity) = activity {
        let objects = Objects::default().with_blob(&activity.bytes());
        let (digest, _) = objects.iter().next().ok_or(Error::Storage)?;
        keep(&tx, &objects)?;
        tx.execute(
            "INSERT INTO activity VALUES(?,?)",
            params![trial.attempt(), digest],
        )?;
    }
    Ok(tx.commit()?)
}

/// Every finished attempt in order, including those that never started.
pub(super) fn receipts(db: &Connection) -> Result<Vec<Receipt>> {
    let mut rows = db.prepare("SELECT record,capture FROM result ORDER BY rowid")?;
    let rows = rows.query_map([], |row| {
        Ok(Receipt {
            attempt: row.get(0)?,
            capture: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Only the private activity view reads this association. In particular,
/// neither replay of the trial nor grading follows it.
pub(super) fn activity(
    db: &Connection,
    trial: &Trial,
    pin: Option<&str>,
) -> Result<Option<Activity>> {
    let Some(pin) = pin else { return Ok(None) };
    let digest: String = db.query_row(
        "SELECT digest FROM activity WHERE record=?",
        [trial.attempt()],
        |row| row.get(0),
    )?;
    let bytes = object(db, &digest).ok_or(Error::Storage)?;
    let activity = Activity::reopen(&bytes, &digest, trial.attempt(), pin)?;
    recording::verify(&activity, trial.report())?;
    Ok(Some(activity))
}
