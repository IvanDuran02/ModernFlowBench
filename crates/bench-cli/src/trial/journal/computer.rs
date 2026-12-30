//! What gives a sign that this computer changed during a run. Nobody hashes
//! all of `/usr`, and a change below its folders stays unseen.
use super::*;
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computer {
    /// The release of the running kernel.
    pub kernel: String,
    /// When `/usr/bin` and `/usr/lib` got or lost an entry for the last time,
    /// in nanoseconds since 1970.
    pub bin_ns: i64,
    pub lib_ns: i64,
}

impl Computer {
    pub(in crate::trial) fn read() -> Result<Self> {
        let changed = |folder: &str| -> Result<i64> {
            let meta = fs::metadata(folder)?;
            Ok(meta.ctime() * 1_000_000_000 + meta.ctime_nsec())
        };
        let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")?;
        Ok(Self {
            kernel: kernel.trim_end().to_owned(),
            bin_ns: changed("/usr/bin")?,
            lib_ns: changed("/usr/lib")?,
        })
    }
}

/// Every state that somebody noticed, each with the first place after it. The
/// first one is from the start of the run. Older journals have none.
pub(in crate::trial) fn noted(db: &Connection) -> Result<Option<Vec<(usize, Computer)>>> {
    if version(db)? < 4 {
        return Ok(None);
    }
    let sql = "SELECT cell,kernel,bin_ns,lib_ns FROM computer ORDER BY rowid";
    let mut rows = db.prepare(sql)?;
    let rows = rows.query_map([], |row| {
        let computer = Computer {
            kernel: row.get(1)?,
            bin_ns: row.get(2)?,
            lib_ns: row.get(3)?,
        };
        Ok((row.get(0)?, computer))
    })?;
    let rows = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Err(Error::Storage);
    }
    Ok(Some(rows))
}

/// Keep this state if it differs from the last one. It never stops a run.
pub(in crate::trial) fn note(db: &Connection, cell: usize, now: &Computer) -> Result<()> {
    let Some(rows) = noted(db)? else {
        return Ok(());
    };
    if rows.last().is_some_and(|(_, last)| last == now) {
        return Ok(());
    }
    insert(db, cell, now)
}

pub(super) fn insert(db: &Connection, cell: usize, now: &Computer) -> Result<()> {
    let row = params![cell, now.kernel, now.bin_ns, now.lib_ns];
    db.execute("INSERT INTO computer VALUES(?,?,?,?)", row)?;
    Ok(())
}
