//! Single-job Linux supervisor for fixed synthetic inputs. No project
//! commands, arbitrary paths, installer, provider, or grading authority.
mod capacity;
mod inputs;

pub use capacity::{Capacity, Limits, Load, Pool, Pressure};
pub use inputs::{CacheKey, Fixture, Snapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Approval,
    Busy,
    Duplicate,
    Expired,
    Insufficient(Pool, u64),
    Invalid,
    Ownership,
    Quota(Pool),
    Storage,
    Unsupported,
    Version,
}
type Result<T> = std::result::Result<T, Error>;
