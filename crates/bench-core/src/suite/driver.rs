//! The boundary between deterministic planning and whatever builds a project.
use super::{
    Refusal, Result, hash,
    inventory::digest,
    records::{Objects, fetch},
    strict::{self, MAX_JSON},
    tree::Tree,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io, slice,
};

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
    /// Answers in query order. `None` means that the project built but gave
    /// no usable answer, for example after a crash or a missing interface.
    Answers(Vec<(String, Option<String>)>),
    /// The project did not build.
    Broken,
    /// The driver failed. This never counts for or against an edit.
    Lost,
}

/// Supplied by the trusted runner. Each call builds a private copy of the tree
/// from scratch, without network access, credentials or earlier output.
pub trait Driver {
    /// SHA-256 that names the driver build, toolchain and limits. It is asked
    /// again after every call, and a different answer refuses the evidence.
    fn identity(&self) -> String;
    /// Only an installed, trusted external verifier supplies a verifier
    /// document. Its digest must be the identity used for all control calls.
    fn verifier(&self) -> Option<serde_json::Value> {
        None
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation;
}

/// `observation-1`. Equal observations share one document.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    seen: Observation,
}

/// One driver call. Reopening replays these instead of running anything.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Call {
    request_digest: String,
    pub(super) seen_digest: String,
}

/// An observation and the digest of its document.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) digest: String,
    pub(super) what: Observation,
}

fn request(tree: &Tree, queries: &[Query<'_>], seed: u64) -> String {
    digest(&json!([tree.digest(), queries, seed]))
}

/// Refuses more bytes than one document may have, before they are stored.
struct Bounded(Vec<u8>);

impl io::Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_JSON {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Records every call to one driver.
pub(super) struct Session<'a> {
    driver: &'a mut dyn Driver,
    pub(super) identity: &'a str,
    pub(super) calls: Vec<Call>,
    /// Receives each distinct observation.
    pub(super) objects: Objects,
    /// Observations so far, and their bytes together.
    seen: BTreeSet<String>,
    size: usize,
}

impl<'a> Session<'a> {
    /// Continue after `calls`, whose observations are in `objects`. Evidence
    /// from two different drivers cannot be combined.
    pub(super) fn new(
        driver: &'a mut dyn Driver,
        identity: &'a str,
        calls: Vec<Call>,
        objects: Objects,
    ) -> Result<Self> {
        let seen: BTreeSet<_> = calls.iter().map(|call| call.seen_digest.clone()).collect();
        let size = seen.iter().filter_map(|id| objects.get(id));
        let session = Self {
            driver,
            identity,
            size: size.map(<[u8]>::len).sum(),
            seen,
            calls,
            objects,
        };
        session.same_driver()?;
        Ok(session)
    }

    fn same_driver(&self) -> Result<()> {
        if self.driver.identity() == self.identity {
            Ok(())
        } else {
            Err(Refusal::Driver)
        }
    }

    /// The project decides how much it prints. Stop before that can fill the
    /// memory, instead of finding out when everything is written down.
    fn keep(&mut self, seen: Observation) -> Result<Seen> {
        let format = "observation-1".into();
        let document = Document { format, seen };
        let mut bytes = Bounded(Vec::new());
        let full = |_| Refusal::Limit("answers");
        serde_json::to_writer(&mut bytes, &document).map_err(full)?;
        let digest = hash(&bytes.0);
        if self.seen.insert(digest.clone()) {
            self.size += bytes.0.len();
            if self.size > MAX_JSON {
                return Err(Refusal::Limit("answers"));
            }
            self.objects.add(bytes.0.into());
        }
        let what = document.seen;
        Ok(Seen { digest, what })
    }

    pub(super) fn call(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Result<Seen> {
        let mut what = self.driver.observe(tree, queries, seed);
        self.same_driver()?;
        if let Observation::Answers(answers) = &what {
            // A missing, repeated, extra or reordered check is a driver fault.
            let complete = answers.len() == queries.len()
                && answers.iter().zip(queries).all(|((id, answer), query)| {
                    id == query.check_id && answer.as_ref().is_none_or(|a| a.len() <= MAX_TEXT)
                });
            if !complete {
                what = Observation::Lost;
            }
        }
        let seen = self.keep(what)?;
        self.calls.push(Call {
            request_digest: request(tree, queries, seed),
            seen_digest: seen.digest.clone(),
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
    ) -> Result<Seen> {
        let seen = self.call(tree, queries, seed)?;
        if seen.what != Observation::Broken {
            return Ok(seen);
        }
        let alive = |seen: Seen| matches!(seen.what, Observation::Answers(_));
        if tree == base || !alive(self.call(base, queries, seed)?) {
            return self.keep(Observation::Lost);
        }
        Ok(seen)
    }
}

/// Gives back recorded observations, in order and for the same requests only.
pub(super) struct Replay<'a> {
    identity: &'a str,
    pub(super) verifier: Option<serde_json::Value>,
    calls: slice::Iter<'a, Call>,
    seen: BTreeMap<&'a str, Observation>,
}

impl<'a> Replay<'a> {
    pub(super) fn load(
        identity: &'a str,
        calls: &'a [Call],
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        let mut seen = BTreeMap::new();
        for id in calls.iter().map(|call| call.seen_digest.as_str()) {
            if !seen.contains_key(id) {
                let document: Document = strict::typed(&fetch(id, object)?, "observation")?;
                if document.format != "observation-1" {
                    return Err(Refusal::Format("observation"));
                }
                seen.insert(id, document.seen);
            }
        }
        Ok(Self {
            identity,
            verifier: None,
            calls: calls.iter(),
            seen,
        })
    }
}

impl Driver for Replay<'_> {
    fn identity(&self) -> String {
        self.identity.into()
    }
    fn verifier(&self) -> Option<serde_json::Value> {
        self.verifier.clone()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let call = self.calls.next();
        call.filter(|call| call.request_digest == request(tree, queries, seed))
            .map_or(Observation::Lost, |call| {
                self.seen[call.seen_digest.as_str()].clone()
            })
    }
}
