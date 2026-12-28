//! The boundary between deterministic planning and whatever builds a project.
use super::{Refusal, Result, inventory::digest, strict::MAX_JSON, tree::Tree};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::slice;

/// Longest input, prompt or answer.
pub(super) const MAX_TEXT: usize = 64 << 10;

/// One question for the built project. It never includes the expected answer.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Query<'a> {
    pub check_id: &'a str,
    /// Exact standard input.
    pub input: &'a str,
}

/// What the trusted driver saw. Nothing that a project prints can change it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    /// Exact standard output per query, in order. `None` means that the
    /// project ran but gave no usable answer, for example after a crash.
    Answers(Vec<(String, Option<String>)>),
    /// The project did not build.
    Broken,
    /// The driver failed. This never counts for or against an edit.
    Lost,
}

/// Supplied by the trusted runner. Each call builds a private copy of the tree
/// from scratch, without network access, credentials or earlier output.
pub trait Driver {
    /// SHA-256 that names the driver build, toolchain and limits.
    fn identity(&self) -> String;
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation;
}

/// One driver call. Reopening replays these instead of running anything.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Call {
    request_digest: String,
    seen: Observation,
}

fn request(tree: &Tree, queries: &[Query<'_>], seed: u64) -> String {
    digest(&json!([tree.digest(), queries, seed]))
}

/// Records every call to a driver.
pub(super) struct Session<'a> {
    pub(super) driver: &'a mut dyn Driver,
    pub(super) calls: Vec<Call>,
    /// Bytes of all recorded answers.
    size: usize,
}

impl<'a> Session<'a> {
    pub(super) fn new(driver: &'a mut dyn Driver) -> Self {
        Self {
            driver,
            calls: Vec::new(),
            size: 0,
        }
    }

    pub(super) fn call(
        &mut self,
        tree: &Tree,
        queries: &[Query<'_>],
        seed: u64,
    ) -> Result<Observation> {
        let mut seen = self.driver.observe(tree, queries, seed);
        if let Observation::Answers(answers) = &seen {
            // A missing, repeated, extra or reordered check is a driver fault.
            let complete = answers.len() == queries.len()
                && answers.iter().zip(queries).all(|((id, answer), query)| {
                    id == query.check_id && answer.as_ref().is_none_or(|a| a.len() <= MAX_TEXT)
                });
            let texts = answers.iter().filter_map(|(_, answer)| answer.as_ref());
            self.size += texts.map(String::len).sum::<usize>();
            if !complete {
                seen = Observation::Lost;
            }
        }
        // A project that floods every answer must not fill the memory first.
        if self.size > MAX_JSON {
            return Err(Refusal::Limit("answers"));
        }
        self.calls.push(Call {
            request_digest: request(tree, queries, seed),
            seen: seen.clone(),
        });
        Ok(seen)
    }

    /// A dead toolchain also reports a broken build. The unchanged project is
    /// known to build, so rebuild it before blaming the tree under test.
    pub(super) fn observe(
        &mut self,
        base: &Tree,
        tree: &Tree,
        queries: &[Query<'_>],
        seed: u64,
    ) -> Result<Observation> {
        let seen = self.call(tree, queries, seed)?;
        if seen == Observation::Broken
            && (tree == base || !matches!(self.call(base, queries, seed)?, Observation::Answers(_)))
        {
            return Ok(Observation::Lost);
        }
        Ok(seen)
    }
}

/// Gives back recorded observations, in order and for the same requests only.
pub(super) struct Replay<'a> {
    identity: &'a str,
    calls: slice::Iter<'a, Call>,
}

impl<'a> Replay<'a> {
    pub(super) fn new(identity: &'a str, calls: &'a [Call]) -> Self {
        let calls = calls.iter();
        Self { identity, calls }
    }
}

impl Driver for Replay<'_> {
    fn identity(&self) -> String {
        self.identity.into()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let call = self.calls.next();
        call.filter(|call| call.request_digest == request(tree, queries, seed))
            .map_or(Observation::Lost, |call| call.seen.clone())
    }
}
