//! Pin installed tools by contents. Between calls, recheck file identity
//! and change time so replacement cannot silently change an observation.
use super::*;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub(super) struct Tools {
    files: Vec<(PathBuf, [u64; 5])>,
    pub(super) digest: String,
}

fn pin(path: &PathBuf) -> io::Result<[u64; 5]> {
    let m = fs::metadata(path)?;
    Ok([
        m.dev(),
        m.ino(),
        m.len(),
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ])
}

impl Tools {
    pub(super) fn load() -> io::Result<Self> {
        let mut paths: Vec<_> = [
            "gcc",
            "sh",
            "env",
            "cat",
            "as",
            "ld",
            "bwrap",
            "python3",
            "systemd-run",
            "timeout",
            "prlimit",
        ]
        .iter()
        .map(|name| PathBuf::from("/usr/bin").join(name))
        .collect();
        for query in ["-print-prog-name=cc1", "-print-file-name=libc.so.6"] {
            let cc = Command::new("/usr/bin/gcc")
                .arg(query)
                .env_clear()
                .current_dir("/")
                .output()?;
            let cc = PathBuf::from(String::from_utf8_lossy(&cc.stdout).trim());
            if !cc.is_absolute() {
                return Err(io::Error::other("cannot locate C compiler"));
            }
            paths.push(cc);
        }
        for name in ["stdio.h", "stdlib.h", "string.h", "unistd.h"] {
            paths.push(PathBuf::from("/usr/include").join(name));
        }
        let mut hashes = vec![];
        let mut files = vec![];
        for path in paths {
            let before = pin(&path)?;
            let mut hash = Sha256::new();
            io::copy(&mut fs::File::open(&path)?, &mut hash)?;
            if pin(&path)? != before {
                return Err(io::Error::other("verifier tool changed while hashing"));
            }
            hashes.push(format!("{:x}", hash.finalize()));
            files.push((path, before));
        }
        Ok(Self {
            files,
            digest: digest(&json!(hashes)),
        })
    }
    pub(super) fn unchanged(&self) -> bool {
        self.files
            .iter()
            .all(|(path, before)| pin(path).is_ok_and(|now| now == *before))
    }
}
