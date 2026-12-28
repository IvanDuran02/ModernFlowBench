//! One sealed staging inode in the protected coordinator directory.
//! A trusted monitor can inherit the sealed file, never the directory.
use super::*;
use rusqlite::{OptionalExtension, params};
use rustix::fs::{AtFlags, CWD, FlockOperation, Mode, OFlags, flock, linkat, openat, unlinkat};
use std::{
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
};

const SLOT: &str = "snapshot.img";

impl Supervisor {
    pub(super) fn ensure_empty(&self) -> Result<()> {
        match openat(
            &self.root,
            SLOT,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Err(rustix::io::Errno::NOENT) => Ok(()),
            _ => Err(Error::Ownership),
        }
    }

    pub(super) fn allocate(&self, lease: &Lease) -> Result<()> {
        self.ensure_empty()?;
        // Crash before registration leaves only an anonymous inode. Commit
        // its immutable identity before making the name visible.
        let mut file = File::from(
            openat(
                &self.root,
                ".",
                OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| Error::Unsupported)?,
        );
        let bytes = [
            lease.nonce.hex().as_bytes(),
            lease.snapshot.source(),
            lease.snapshot.dependency(),
        ]
        .concat();
        file.write_all(&bytes)?;
        file.sync_all()?;
        self.point("anonymous");
        let m = file.metadata()?;
        self.db.execute(
            "INSERT INTO image VALUES(?,?,?,?,?)",
            params![
                lease.attempt,
                m.dev().to_string(),
                m.ino().to_string(),
                Id::of(&bytes).hex(),
                m.blocks() * 512
            ],
        )?;
        self.point("registered");
        linkat(
            CWD,
            format!("/proc/self/fd/{}", file.as_raw_fd()),
            &self.root,
            SLOT,
            AtFlags::SYMLINK_FOLLOW,
        )
        .map_err(|_| Error::Ownership)?;
        self.root.sync_all()?;
        self.point("linked");
        let m = file.metadata()?;
        self.db.execute(
            "INSERT INTO published VALUES(?,?,?)",
            params![lease.attempt, m.ctime(), m.ctime_nsec()],
        )?;
        self.point("published");
        Ok(())
    }

    pub(super) fn verify_image(&self, attempt: &str, removing: bool) -> Result<Option<File>> {
        let published: Option<(i64, i64)> = self
            .db
            .query_row(
                "SELECT changed,nanos FROM published WHERE attempt=?",
                [attempt],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if self.ensure_empty().is_ok() {
            if published.is_some() && !removing {
                return Err(Error::Ownership);
            }
            return Ok(None);
        }
        let guard = File::from(
            openat(
                &self.root,
                SLOT,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| Error::Ownership)?,
        );
        let m = guard.metadata()?;
        if !m.is_file()
            || m.nlink() != 1
            || m.uid() != rustix::process::geteuid().as_raw()
            || m.mode() & 0o077 != 0
            || m.len() > 4096
            || published.is_some_and(|stamp| stamp != (m.ctime(), m.ctime_nsec()))
        {
            return Err(Error::Ownership);
        }
        let mut bytes = Vec::new();
        File::open(format!("/proc/self/fd/{}", guard.as_raw_fd()))?
            .take(4097)
            .read_to_end(&mut bytes)?;
        let owned=self.db.prepare(
            "SELECT 1 FROM image WHERE attempt=? AND device=? AND inode=? AND digest=? AND allocated=?"
        )?.exists(params![
            attempt,
            m.dev().to_string(),
            m.ino().to_string(),
            Id::of(&bytes).hex(),
            m.blocks()*512,
        ])?;
        if !owned {
            return Err(Error::Ownership);
        }
        Ok(Some(guard))
    }

    /// Lock the verified inode, never the path. The open description can be
    /// inherited by the trusted runtime. Its last close releases the lock,
    /// even when a controller exits without running destructors.
    pub(super) fn claim_image(&self, attempt: &str, removing: bool) -> Result<Option<File>> {
        let Some(guard) = self.verify_image(attempt, removing)? else {
            return Ok(None);
        };
        let file = File::open(format!("/proc/self/fd/{}", guard.as_raw_fd()))?;
        flock(&file, FlockOperation::NonBlockingLockExclusive).map_err(|err| match err {
            rustix::io::Errno::AGAIN => Error::Busy,
            _ => Error::Unsupported,
        })?;
        Ok(Some(file))
    }

    pub(super) fn remove_image(&self, attempt: &str, locked: Option<&File>) -> Result<()> {
        if let Some(guard) = self.verify_image(attempt, true)? {
            let held = locked.ok_or(Error::Ownership)?.metadata()?;
            let current = guard.metadata()?;
            if (held.dev(), held.ino()) != (current.dev(), current.ino()) {
                return Err(Error::Ownership);
            }
            // The protected parent has one trusted writer under flock.
            unlinkat(&self.root, SLOT, AtFlags::empty()).map_err(|_| Error::Ownership)?;
            if guard.metadata()?.nlink() != 0 {
                return Err(Error::Ownership);
            }
        }
        self.root.sync_all()?;
        self.ensure_empty()
    }
}
