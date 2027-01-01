//! Domain types for ModernFlowBench. See the M0 data contract for scoring rules.

pub mod context;
pub mod inventory;
pub mod score;
pub mod suite;

/// Terminal state of one scheduled cell, regardless of infrastructure retries.
///
/// A delivery failure is evidence. A missing measurement must remain
/// distinguishable from a failure and from a task that was never launched.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Pass,
    Fail,
    Invalid,
    Unrun,
}

impl Outcome {
    /// Strict delivery result when there is enough evidence to grade the cell.
    #[must_use]
    pub const fn strict_pass(self) -> Option<bool> {
        match self {
            Self::Pass => Some(true),
            Self::Fail => Some(false),
            Self::Invalid | Self::Unrun => None,
        }
    }
}
