//! The single-job admission vector uses integers throughout. A trusted
//! backend supplies the lower of host, parent group and policy availability.
use super::{Error, Result};
use serde::Serialize;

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
                return Err(Error::Insufficient(pool, total - free));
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
            Err(Error::Insufficient(Pool::ScratchBytes, 4 << 30))
        );
        c.available.scratch_bytes = 54 << 30;
        assert_eq!(c.admit(claim), Ok(()));
        c.emergency.files = 1;
        assert_eq!(c.admit(claim), Err(Error::Insufficient(Pool::Files, 1)));
        c.emergency.files = u64::MAX;
        assert_eq!(c.admit(claim), Err(Error::Invalid));
        c.enforced = false;
        assert_eq!(c.admit(claim), Err(Error::Unsupported));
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
