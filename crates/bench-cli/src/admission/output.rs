//! Diagnostics only. Protocol answers, grades and receipts have their own
//! parsers. Never turn an excerpt, even a complete one, into a result.
use super::{Error, Id, Result};
use sha2::{Digest, Sha256};
use std::io::{self, Read};

pub const EXCERPT: usize = 4096;
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    Keep,
    Suppress,
    Cancel,
}

/// A complete diagnostic stream. Kept private and bound to one attempt.
#[derive(Debug)]
pub struct Output {
    pub(super) attempt: Id,
    pub(super) digest: Id,
    pub(super) bytes: u64,
    pub(super) excerpt: Vec<u8>,
    pub(super) suppressed: bool,
}

impl Output {
    /// Use a pipe with a read timeout or a nonblocking reader. The caller
    /// must stop the whole job on error. Check cancellation between chunks,
    /// including when a silent producer never closes the pipe.
    pub fn drain(
        attempt: Id,
        mut source: impl Read,
        limit: u64,
        mut check: impl FnMut() -> Result<Capture>,
    ) -> Result<Self> {
        if limit > i64::MAX as u64 {
            return Err(Error::Invalid);
        }
        let mut digest = Sha256::new();
        let mut excerpt = Vec::with_capacity(EXCERPT);
        let mut suppressed = false;
        let mut bytes = 0;
        let mut buffer = [0; CHUNK];
        let mut eof = false;
        loop {
            match check()? {
                Capture::Cancel => return Err(Error::Interrupted),
                Capture::Suppress => {
                    suppressed = true;
                    excerpt.clear();
                }
                Capture::Keep => (),
            }
            if eof {
                break;
            }
            let size = (limit - bytes + 1).min(CHUNK as u64) as usize;
            let n = match source.read(&mut buffer[..size]) {
                Ok(0) => {
                    eof = true;
                    continue;
                }
                Ok(n) if n <= size => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                _ => return Err(Error::Storage),
            };
            bytes += n as u64;
            if bytes > limit {
                return Err(Error::OutputLimit);
            }
            digest.update(&buffer[..n]);
            if !suppressed {
                let keep = (EXCERPT - excerpt.len()).min(n);
                excerpt.extend_from_slice(&buffer[..keep]);
            }
        }
        Ok(Self {
            attempt,
            digest: Id(digest.finalize().into()),
            bytes,
            excerpt,
            suppressed,
        })
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn digest(&self) -> Id {
        self.digest
    }
    /// Untrusted private bytes. Never render these as markup or shell text.
    pub fn excerpt(&self) -> &[u8] {
        &self.excerpt
    }
    pub fn suppressed(&self) -> bool {
        self.suppressed
    }
    pub fn attempt(&self) -> Id {
        self.attempt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_never_sets_the_buffer_size() {
        let id = Id::of(b"input");
        let mut bytes = vec![0xff; 3 * CHUNK + 17];
        *bytes.last_mut().unwrap() = 0;
        let n = bytes.len() as u64;
        let output = Output::drain(id, &bytes[..], n, || Ok(Capture::Keep)).unwrap();
        assert_eq!(output.attempt(), id);
        assert_eq!(output.digest(), Id::of(&bytes));
        assert_eq!(output.bytes(), n);
        assert_eq!(output.excerpt(), &bytes[..4096]);
        assert!(!output.suppressed());
        let mut source = &bytes[..];
        assert_eq!(
            Output::drain(id, &mut source, 99, || Ok(Capture::Keep)).unwrap_err(),
            Error::OutputLimit
        );
        assert_eq!(source.len(), bytes.len() - 100);
        let mut checks = 0;
        let muted = Output::drain(id, &bytes[..], n, || {
            checks += 1;
            Ok(if checks == 2 {
                Capture::Suppress
            } else {
                Capture::Keep
            })
        })
        .unwrap();
        assert!(muted.excerpt().is_empty() && muted.suppressed());
        assert_eq!(muted.digest(), output.digest());
        assert_eq!(checks, 6);
        let mut eof = false;
        assert_eq!(
            Output::drain(id, io::empty(), 0, || {
                Ok(if std::mem::replace(&mut eof, true) {
                    Capture::Cancel
                } else {
                    Capture::Keep
                })
            })
            .unwrap_err(),
            Error::Interrupted
        );
    }

    #[test]
    fn a_silent_writer_cannot_hide_cancellation() {
        struct Silent;
        impl Read for Silent {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        let mut calls = 0;
        let error = Output::drain(Id::of(b"silent"), Silent, 42, || {
            calls += 1;
            assert!(calls <= 3);
            Ok(if calls == 3 {
                Capture::Cancel
            } else {
                Capture::Keep
            })
        });
        assert_eq!(error.unwrap_err(), Error::Interrupted);
        assert_eq!(calls, 3);
    }

    #[test]
    #[ignore = "Linux throughput lab, four real writers and two GiB of pipe data"]
    fn four_giant_lines() {
        use std::{
            process::{Command, Stdio},
            time::Instant,
        };
        let began = Instant::now();
        let start = std::sync::Barrier::new(4);
        const N: u64 = 512 << 20;
        std::thread::scope(|threads| {
            for i in 0..4 {
                let start = &start;
                threads.spawn(move || {
                    let mut child = Command::new("/usr/bin/head")
                        .args(["-c", &N.to_string(), "/dev/zero"])
                        .env_clear()
                        .stdout(Stdio::piped())
                        .spawn()
                        .unwrap();
                    start.wait();
                    let out = Output::drain(Id::of(&[i]), child.stdout.take().unwrap(), N, || {
                        Ok(Capture::Keep)
                    })
                    .unwrap();
                    assert!(child.wait().unwrap().success());
                    assert_eq!(out.bytes(), N);
                    assert_eq!(out.excerpt().len(), EXCERPT);
                });
            }
        });
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let peak: u64 = status
            .lines()
            .find(|l| l.starts_with("VmHWM:"))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        eprintln!(
            "four streams, {} bytes in {:?}, controller peak {peak} KiB",
            4 * N,
            began.elapsed()
        );
        assert!(peak < 100 * 1024);
    }
}
