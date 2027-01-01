//! The single-job admission vector uses integers throughout. A trusted
//! backend supplies the lower of host, parent group and policy availability.
use super::{Error, Result};
use serde::Serialize;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Pool {
    CpuMillis,
    RamBytes,
    Processes,
    ScratchBytes,
    Files,
    Writes,
    Output,
}

/// The first resource that has less free than a job needs. Both numbers include
/// what always stays free for everything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Lack {
    pub pool: Pool,
    pub needs: u64,
    pub free: u64,
}

impl fmt::Display for Lack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the same number twice, and never more than there is.
        let (unit, needs, free) = match self.pool {
            Pool::CpuMillis => (10, "% of a core", "% are"),
            Pool::RamBytes => (1 << 20, " MiB of free memory", " MiB are"),
            Pool::Processes => (1, " free processes and threads", " are"),
            Pool::Files => (1, " free files on the disk", " are"),
            _ => (1 << 20, " MiB of free disk space", " MiB are"),
        };
        let (most, least) = (
            grouped(self.needs.div_ceil(unit)),
            grouped(self.free / unit),
        );
        write!(f, "This needs {most}{needs}, and only {least}{free} free.")
    }
}

/// `1280` as `1,280`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let parts: Vec<_> = digits
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(String::from_utf8_lossy)
        .collect();
    parts.join(",")
}

/// CPU in thousandths of a core. Other units are bytes or counts.
/// Swap is always zero. No ports, devices or external provider slots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Limits {
    pub cpu_millis: u64,
    pub ram_bytes: u64,
    pub processes: u64,
    pub scratch_bytes: u64,
    pub files: u64,
}

impl Limits {
    pub const FIXTURE: Self = Self {
        cpu_millis: 500,
        ram_bytes: 128 << 20,
        processes: 16,
        scratch_bytes: 4 << 20,
        files: 128,
    };

    pub(crate) fn fields(self) -> [(Pool, u64); 5] {
        [
            (Pool::CpuMillis, self.cpu_millis),
            (Pool::RamBytes, self.ram_bytes),
            (Pool::Processes, self.processes),
            (Pool::ScratchBytes, self.scratch_bytes),
            (Pool::Files, self.files),
        ]
    }

    fn validate(self) -> Result<()> {
        if self
            .fields()
            .iter()
            .any(|(_, v)| *v == 0 || *v > i64::MAX as u64)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Capacity {
    pub available: Limits,
    pub emergency: Limits,
    /// Fixed growth and unallocated commitments only. Allocated bytes
    /// are already absent from available capacity.
    pub committed: Limits,
    pub enforced: bool,
}

impl Capacity {
    pub fn admit(self, claim: Limits) -> Result<()> {
        if !self.enforced {
            return Err(Error::Unsupported);
        }
        claim.validate()?;
        for ((((pool, n), (_, free)), (_, reserve)), (_, held)) in claim
            .fields()
            .into_iter()
            .zip(self.available.fields())
            .zip(self.emergency.fields())
            .zip(self.committed.fields())
        {
            let total = n
                .checked_add(reserve)
                .and_then(|v| v.checked_add(held))
                .ok_or(Error::Invalid)?;
            if total > free {
                return Err(Error::Insufficient(Lack {
                    pool,
                    needs: total,
                    free,
                }));
            }
        }
        Ok(())
    }
}

/// Simulated peaks for one entire job tree, including helpers.
/// Rewrites and diagnostics have independent cumulative limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Load {
    pub peak: Limits,
    pub written_bytes: u64,
    pub output_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Pressure {
    Normal,
    SuppressDiagnostics,
    Pause,
    Emergency,
}

impl Load {
    pub const MAX_WRITES: u64 = 16 << 20;
    pub const MAX_OUTPUT: u64 = 64 << 10;

    pub fn assess(self, limits: Limits) -> Result<Pressure> {
        limits.validate()?;
        for ((pool, used), (_, bound)) in self.peak.fields().into_iter().zip(limits.fields()) {
            if used > bound {
                return Err(Error::Quota(pool));
            }
        }
        if self.written_bytes > Self::MAX_WRITES {
            return Err(Error::Quota(Pool::Writes));
        }
        if self.output_bytes > Self::MAX_OUTPUT {
            return Err(Error::Quota(Pool::Output));
        }
        let percent = 100 * u128::from(self.peak.scratch_bytes) / u128::from(limits.scratch_bytes);
        Ok(match percent {
            90.. => Pressure::Pause,
            80.. => Pressure::SuppressDiagnostics,
            _ => Pressure::Normal,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whole_vector_preserves_headroom_and_rejects_overflow() {
        let mut c = Capacity {
            available: Limits {
                scratch_bytes: 50 << 30,
                ..Limits::FIXTURE
            },
            emergency: Limits {
                scratch_bytes: 15 << 30,
                ..Limits::default()
            },
            committed: Limits {
                scratch_bytes: 15 << 30,
                ..Limits::default()
            },
            enforced: true,
        };
        let claim = Limits {
            scratch_bytes: 24 << 30,
            ..Limits::FIXTURE
        };
        assert_eq!(
            c.admit(claim),
            Err(Error::Insufficient(Lack {
                pool: Pool::ScratchBytes,
                needs: 54 << 30,
                free: 50 << 30,
            }))
        );
        c.available.scratch_bytes = 54 << 30;
        assert_eq!(c.admit(claim), Ok(()));
        c.emergency.files = 1;
        let lack = |pool, needs, free| Lack { pool, needs, free };
        let files = lack(Pool::Files, 129, 128);
        assert_eq!(c.admit(claim), Err(Error::Insufficient(files)));
        c.emergency.files = u64::MAX;
        assert_eq!(c.admit(claim), Err(Error::Invalid));
        c.enforced = false;
        assert_eq!(c.admit(claim), Err(Error::Unsupported));

        // For a person. Rounding never makes both numbers the same.
        for (lack, text) in [
            (
                lack(Pool::Processes, 1280, 600),
                "1,280 free processes and threads, and only 600 are",
            ),
            (
                lack(Pool::RamBytes, (1536 << 20) - 1, (1535 << 20) + 1),
                "1,536 MiB of free memory, and only 1,535 MiB are",
            ),
            (
                lack(Pool::ScratchBytes, 1 << 40, 0),
                "1,048,576 MiB of free disk space, and only 0 MiB are",
            ),
            (
                lack(Pool::Files, 10_005, 999),
                "10,005 free files on the disk, and only 999 are",
            ),
            (
                lack(Pool::CpuMillis, 2000, 1500),
                "200% of a core, and only 150% are",
            ),
        ] {
            assert_eq!(lack.to_string(), format!("This needs {text} free."));
        }
    }

    #[test]
    fn pressure_and_quota_are_distinct() {
        let limits = Limits {
            scratch_bytes: 100,
            ..Limits::FIXTURE
        };
        for (bytes, result) in [
            (79, Ok(Pressure::Normal)),
            (80, Ok(Pressure::SuppressDiagnostics)),
            (90, Ok(Pressure::Pause)),
            (100, Ok(Pressure::Pause)),
            (101, Err(Error::Quota(Pool::ScratchBytes))),
        ] {
            let load = Load {
                peak: Limits {
                    scratch_bytes: bytes,
                    ..limits
                },
                ..Load::default()
            };
            assert_eq!(load.assess(limits), result);
        }
    }
}
