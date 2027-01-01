//! Authored suites, profile application and locked plans.
//!
//! [`Environment`] → [`Cases`] → [`Validated`] → [`Suite`] → [`Draft`] →
//! [`Locked`]. Each step consumes proof from the one before it. Cases cannot
//! be frozen before their controls ran:
//!
//! ```compile_fail,E0599
//! use modernflowbench_core::suite::*;
//! fn unproven(cases: Cases) -> Result<Suite> {
//!     cases.freeze()
//! }
//! ```
//! ```
//! use modernflowbench_core::suite::*;
//! fn proven(cases: Cases, driver: &mut dyn Driver) -> Result<Suite> {
//!     cases.validate(driver, 7)?.freeze()
//! }
//! ```
//!
//! A draft has no schedule until someone confirms its digest, and nothing
//! outside this module can construct a locked plan:
//!
//! ```compile_fail,E0599
//! use modernflowbench_core::suite::*;
//! fn unconfirmed(draft: Draft) -> usize {
//!     draft.schedule().len()
//! }
//! ```
//! ```
//! use modernflowbench_core::suite::*;
//! fn confirmed(draft: Draft, digest: &str) -> Result<usize> {
//!     Ok(draft.lock(digest)?.schedule().len())
//! }
//! ```
//! ```compile_fail,E0451
//! use modernflowbench_core::suite::*;
//! fn forged(draft: Draft) -> Locked {
//!     Locked { draft }
//! }
//! ```
pub mod activity;
pub mod authored;
mod case;
mod cell;
mod driver;
#[cfg(any(test, feature = "fixture-tests"))]
pub mod fixture;
mod freeze;
mod grade;
pub mod links;
mod markdown;
mod plan;
pub mod prepared;
mod profile;
mod records;
mod run;
mod strict;
#[cfg(test)]
mod tests;
mod tree;
pub mod verification;

use crate::{context, inventory};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub use cell::CellRecord;
pub use driver::{Driver, Limit, Observation, Outside, Query, Refused};
pub use freeze::{Cases, Environment, MAX_BLOB, Rejection, Suite, Validated};
pub use grade::{Controls, Grade, Grader};
pub use plan::{
    Billing, Cell, Config, Draft, Exclusion, GeneratedDirs, Identity, Locked, MAX_LEASE_SECONDS,
    MAX_TIMEOUT_SECONDS, PROVIDER_WAIT_SECONDS, Repository, Request, Subscription,
    TRIAL_GRACE_SECONDS,
};
pub use profile::{Profile, Start, unreviewed};
pub use records::{Id, Namespace, Objects, Sha, Stamp};
pub use run::{
    CallOutcome, Edit, End, Limits, MAX_BROKEN_REPLIES, MAX_OPERATIONS, MAX_RESENDS, Measure,
    Missing, ObservedControls, Omitted, OutputRoots, Proof, ProviderCall, ProviderLimit,
    ProviderReport, Quota, Report, Run, Setup, Trial, own_exit,
};
pub use strict::{MAX_JSON, import as import_json};
pub use tree::{File, MAX_BYTES, MAX_FILE, MAX_FILES, Patch, Tree, valid_path};

pub type Result<T> = std::result::Result<T, Refusal>;

/// Why a step was refused. `docs/suite.md` lists a next step for each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A document or string does not have the named format.
    Format(&'static str),
    /// The named input is larger than supported.
    Limit(&'static str),
    /// An unsafe path, or one that is both a file and a folder.
    Path(String),
    /// A symbolic link and the reason this tree cannot contain it.
    Link(String, &'static str),
    /// Bytes for this SHA-256 are missing or different.
    Blob(String),
    /// A candidate record or its grader files are inconsistent.
    Case(String, &'static str),
    /// Something a worker can read contains a grader marker.
    Leak(String),
    /// The project does not build twice in a row without edits.
    Unhealthy,
    /// Another driver produced the earlier evidence, or this one changed.
    Driver,
    /// A part of a prepared environment is wrong or missing, and what to do.
    Prepared(&'static str),
    /// This build has no reader for the verifier version with this name.
    Verifier(String),
    NoEligibleCase(Vec<Rejection>),
    Component(String, &'static str),
    /// No component owns this file, but an agent might load it.
    Unreviewed(String),
    /// Material parts of the current setup are blocked.
    Incomplete(Vec<String>),
    /// The arm starts with the same files as the ordinary arm.
    NoDifference(&'static str),
    Config(&'static str),
    /// A spending limit was set that nothing can enforce.
    Unenforceable,
    /// The driver gave no repeatable result for this task and arm, or for the
    /// `controls` of this case.
    Unverified(String, &'static str),
    /// Every eligible task was excluded.
    NoContrast(Vec<Exclusion>),
    /// The result has another digest than the one that was confirmed.
    Mismatch,
    /// A second driver decided differently about these cases or tasks.
    Disagreement(BTreeSet<String>),
}

/// A checked string did not have the named type's format.
impl From<&'static str> for Refusal {
    fn from(name: &'static str) -> Self {
        Self::Format(name)
    }
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
