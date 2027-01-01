//! The registry packages of a proposal. The core reads Cargo.lock itself and
//! repeats the comparison for every frozen suite.
use super::super::{Error, Package, Result};
use modernflowbench_core::suite::{
    File, Tree,
    prepared::{Record, lock},
};

pub(in crate::prepare) fn packages(record: &Record, source: &Tree) -> Result<Vec<Package>> {
    parse(record.lock(source).map_err(Error::Unsupported)?)
}

pub(in crate::prepare) fn parse(file: &File) -> Result<Vec<Package>> {
    let locked = lock::packages(file).map_err(Error::Unsupported)?;
    let package = |row: lock::Locked| Package {
        name: row.name,
        version: row.version,
        sha256: row.sha256,
    };
    Ok(locked.into_iter().map(package).collect())
}
