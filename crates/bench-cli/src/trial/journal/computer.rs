//! What gives a sign that this computer changed during a run. Nobody hashes
//! all of `/usr`, and a change below its folders stays unseen.
use super::*;
use std::{io::ErrorKind, os::unix::fs::MetadataExt};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computer {
    /// The release of the running kernel.
    pub kernel: String,
    /// When `/usr/bin` and `/usr/lib` got or lost an entry for the last time,
    /// in nanoseconds since 1970.
    pub bin_ns: i64,
    pub lib_ns: i64,
    /// The same for `/usr/lib64` and `/usr/lib/x86_64-linux-gnu`, where some
    /// systems have their libraries. Older journals do not tell.
    pub lib64_ns: Option<i64>,
    pub multiarch_ns: Option<i64>,
}

/// A state of the computer that differs from the one before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Noted {
    /// The next place in the schedule, or that of the attempt.
    pub cell: usize,
    /// Launched before somebody noticed the change, so its worker may have
    /// seen either state.
    pub attempt: Option<String>,
    pub computer: Computer,
}

impl Computer {
    pub(in crate::trial) fn read() -> Result<Self> {
        Self::of(Path::new("/usr"))
    }

    pub(in crate::trial) fn of(usr: &Path) -> Result<Self> {
        let changed = |folder: &str| match fs::metadata(usr.join(folder)) {
            Ok(meta) => Ok(Some(meta.ctime() * 1_000_000_000 + meta.ctime_nsec())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Error::Storage),
        };
        let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")?;
        Ok(Self {
            kernel: kernel.trim_end().to_owned(),
            bin_ns: changed("bin")?.ok_or(Error::Storage)?,
            lib_ns: changed("lib")?.ok_or(Error::Storage)?,
            lib64_ns: changed("lib64")?,
            multiarch_ns: changed("lib/x86_64-linux-gnu")?,
        })
    }
}

/// Every state that somebody noticed, in order. The first one is from the start
/// of the run. The oldest journals have none.
pub(in crate::trial) fn noted(db: &Connection) -> Result<Option<Vec<Noted>>> {
    let more = match version(db)? {
        ..4 => return Ok(None),
        4 => "NULL,NULL,NULL",
        _ => "attempt,lib64_ns,multiarch_ns",
    };
    let sql = format!("SELECT cell,kernel,bin_ns,lib_ns,{more} FROM computer ORDER BY rowid");
    let mut rows = db.prepare(&sql)?;
    let rows = rows.query_map([], |row| {
        Ok(Noted {
            cell: row.get(0)?,
            attempt: row.get(4)?,
            computer: Computer {
                kernel: row.get(1)?,
                bin_ns: row.get(2)?,
                lib_ns: row.get(3)?,
                lib64_ns: row.get(5)?,
                multiarch_ns: row.get(6)?,
            },
        })
    })?;
    let rows = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Err(Error::Storage);
    }
    Ok(Some(rows))
}

/// Keep this state if it differs from the last one. It never stops a run.
pub(in crate::trial) fn note(
    db: &Connection,
    cell: usize,
    attempt: Option<&str>,
    now: &Computer,
) -> Result<()> {
    let Some(rows) = noted(db)? else {
        return Ok(());
    };
    let mut now = now.clone();
    if version(db)? == 4 {
        if attempt.is_some() {
            return Ok(());
        }
        (now.lib64_ns, now.multiarch_ns) = (None, None);
    }
    if rows.last().is_some_and(|last| last.computer == now) {
        return Ok(());
    }
    insert(db, cell, attempt, &now)
}

pub(super) fn insert(
    db: &Connection,
    cell: usize,
    attempt: Option<&str>,
    now: &Computer,
) -> Result<()> {
    let (kernel, bin, lib) = (&now.kernel, now.bin_ns, now.lib_ns);
    if version(db)? == 4 {
        let row = params![cell, kernel, bin, lib];
        db.execute("INSERT INTO computer VALUES(?,?,?,?)", row)?;
    } else {
        let row = params![
            cell,
            attempt,
            kernel,
            bin,
            lib,
            now.lib64_ns,
            now.multiarch_ns
        ];
        db.execute("INSERT INTO computer VALUES(?,?,?,?,?,?,?)", row)?;
    }
    Ok(())
}
