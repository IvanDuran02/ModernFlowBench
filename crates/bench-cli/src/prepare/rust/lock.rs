//! The registry packages of a proposal. The core reads Cargo.lock itself and
//! repeats the comparison for every frozen suite.
use super::super::{Error, Package, Proposal, Result};
use modernflowbench_core::suite::{File, prepared::lock};

pub(in crate::prepare) fn packages(proposal: &Proposal) -> Result<Vec<Package>> {
    let record = proposal.review();
    if record.recipe.services_digest.is_some() {
        return Err(Error::Unsupported("Cargo archives with Python services"));
    }
    if record.recipe.packages_digest.is_some() {
        return Err(Error::Unsupported("packages already attached"));
    }
    let packages = parse(
        record
            .lock(&proposal.start.source)
            .map_err(Error::Unsupported)?,
    )?;
    if packages.is_empty() {
        return Err(Error::Unsupported("no registry dependencies"));
    }
    Ok(packages)
}

pub(in crate::prepare) fn parse(file: &File) -> Result<Vec<Package>> {
    let locked = lock::packages(file).map_err(Error::Unsupported)?;
    let package = |row: lock::Locked| Package {
        name: row.name,
        version: row.version,
        sha256: row.sha256,
        bytes: 0,
    };
    Ok(locked.into_iter().map(package).collect())
}
