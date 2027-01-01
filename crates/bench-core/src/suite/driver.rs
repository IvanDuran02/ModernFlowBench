//! The boundary between deterministic planning and whatever builds a project.
use super::{
    Refusal, Result, hash,
    inventory::digest,
    prepared::TASKS,
    records::{Objects, fetch},
    strict::{self, MAX_JSON},
    tree::Tree,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    borrow::Cow,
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
    /// Decides like [`Self::Broken`]. Cargo named this package because it could
    /// not get it.
    Unresolved(String),
    /// Decides like [`Self::Lost`]. The project built, but the driver cannot
    /// run a separate program with the result.
    Unlinked,
    /// Decides like [`Self::Lost`]. A program was stopped, and others on the
    /// computer can be the reason, so this shows nothing about the program.
    Outside(Outside),
    /// Decides like [`Self::Lost`]. The verifier's own limit stopped a program
    /// while it showed what the checks can do. In a grade this is a missing
    /// answer instead, because the same limit holds for every edit.
    Stopped(Limit),
    /// Decides like [`Self::Answers`], or like [`Self::Broken`] without them. The
    /// verifier refused a process or thread, so something is missing.
    Refused(Refused),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    Time,
    Memory,
    Processes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refused {
    /// As many processes and threads may exist at the same time.
    pub processes: u64,
    /// At least one is missing. `None` if the project did not build.
    pub answers: Option<Vec<(String, Option<String>)>>,
}

/// What other programs on the computer did when one was stopped. Both go away by
/// themselves, so the same trial can get a grade later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outside {
    /// They used this percentage of all processors until a time limit. Nobody
    /// can tell a slow program from one that hangs then.
    Processors(u8),
    /// They used up the memory. The kernel killed the program below its own
    /// limit.
    Memory,
}

impl Observation {
    /// The same result, which also says that the verifier allows this many
    /// processes and threads and had to refuse one.
    #[must_use]
    pub fn refused(self, processes: u64) -> Self {
        let answers = match self {
            Self::Answers(rows) => Some(rows),
            Self::Broken | Self::Unresolved(_) => None,
            other => return other,
        };
        Self::Refused(Refused { processes, answers })
    }
    /// Why an edit has no answers, for a person to read. It never decides.
    fn reason(&self) -> Option<String> {
        match self {
            Self::Unresolved(name) => Some(format!(
                "Cargo could not get the package `{name}`. Builds are offline and have only the prepared packages."
            )),
            Self::Unlinked => Some(
                "The project built, but the verifier cannot run a separate program with the result. This says nothing about the edit."
                    .into(),
            ),
            Self::Outside(Outside::Processors(share)) => Some(format!(
                "A time limit stopped a program while others used {share}% of the processors. This says nothing about the edit. Try again when the computer is quiet."
            )),
            Self::Outside(Outside::Memory) => Some(
                "The computer had no memory left, although the program was below its own limit. This says nothing about the edit. Try again when others need less memory."
                    .into(),
            ),
            Self::Stopped(limit) => {
                let limit = match limit {
                    Limit::Time => "its time limit",
                    Limit::Memory => "its memory limit",
                    Limit::Processes => "the limit on processes and threads",
                };
                Some(format!("A build or an answer reached {limit}. This says nothing about the edit."))
            }
            Self::Refused(Refused { processes, answers }) => {
                let missing = match answers {
                    Some(_) => "at least one answer does not count",
                    None => "the build does not count",
                };
                Some(format!(
                    "The edit used up all {processes} processes and threads that the verifier allows, so {missing}."
                ))
            }
            Self::Answers(_) | Self::Broken | Self::Lost => None,
        }
    }
    fn plain(self) -> Self {
        match self {
            Self::Refused(Refused { answers, .. }) => answers.map_or(Self::Broken, Self::Answers),
            Self::Unresolved(_) => Self::Broken,
            Self::Unlinked | Self::Outside(_) | Self::Stopped(_) => Self::Lost,
            plain => plain,
        }
    }
    /// A number or the name of a package. Other text is never repeated.
    fn known(&self) -> bool {
        let name = match self {
            Self::Unresolved(name) => name,
            Self::Outside(Outside::Processors(share)) => return *share <= 100,
            Self::Refused(Refused { processes, answers }) => {
                let missing = |rows: &Vec<(_, Option<_>)>| rows.iter().any(|(_, a)| a.is_none());
                return (1..=TASKS).contains(processes) && answers.as_ref().is_none_or(missing);
            }
            _ => return true,
        };
        let known = |c: u8| c.is_ascii_alphanumeric() || b"-_".contains(&c);
        name.len() <= 64
            && name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.bytes().all(known)
    }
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

/// `observation-1`, or `observation-2` for a case with a reason. Equal
/// observations share one document.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document<'a> {
    format: String,
    seen: Cow<'a, Observation>,
}

fn format(explained: bool) -> &'static str {
    if explained {
        "observation-2"
    } else {
        "observation-1"
    }
}

/// The digest and the bytes, unless they exceed the limit of one document.
fn write(seen: &Observation) -> Result<(String, Vec<u8>)> {
    let document = Document {
        format: format(seen.reason().is_some()).into(),
        seen: Cow::Borrowed(seen),
    };
    let mut bytes = Bounded(Vec::new());
    serde_json::to_writer(&mut bytes, &document).map_err(|_| Refusal::Limit("answers"))?;
    Ok((hash(&bytes.0), bytes.0))
}

/// One driver call. Reopening replays these instead of running anything.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Call {
    request_digest: String,
    pub(super) seen_digest: String,
}

/// What decides, and the digest of its `observation-1`. All comparisons use
/// these two, so that a reason found only once cannot change a result.
pub(super) struct Seen {
    pub(super) digest: String,
    pub(super) what: Observation,
    pub(super) reason: Option<String>,
    pub(super) outside: Option<Outside>,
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
    /// Only grades store reasons. Suites and plans keep `observation-1`.
    explains: bool,
    pub(super) explained: bool,
    /// `digest` of the last call.
    pub(super) last: String,
    /// Every call that was refused a process, also if nothing else is left of it.
    pub(super) short: Vec<Short>,
}

pub(super) struct Short {
    pub(super) tree: String,
    /// As many as the verifier allows.
    pub(super) processes: u64,
    pub(super) reason: Option<String>,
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
            explains: false,
            explained: false,
            last: String::new(),
            short: vec![],
        };
        session.same_driver()?;
        Ok(session)
    }

    pub(super) fn explaining(mut self, explains: bool) -> Self {
        self.explains = explains;
        self
    }

    fn same_driver(&self) -> Result<()> {
        if self.driver.identity() == self.identity {
            Ok(())
        } else {
            Err(Refusal::Driver)
        }
    }

    /// The project decides how much it prints. Stop before that can fill the
    /// memory, instead of finding out when everything is written down. Returns
    /// the digest of the stored document too, which includes a reason.
    fn keep(&mut self, seen: Observation) -> Result<(Seen, String)> {
        let reason = seen.reason();
        let outside = match &seen {
            Observation::Outside(outside) => Some(*outside),
            _ => None,
        };
        let explained = reason.as_ref().filter(|_| self.explains);
        let explained = explained.map(|_| write(&seen)).transpose()?;
        self.explained |= explained.is_some();
        let what = seen.plain();
        let (digest, bytes) = write(&what)?;
        let (stored, bytes) = explained.unwrap_or_else(|| (digest.clone(), bytes));
        if self.seen.insert(stored.clone()) {
            self.size += bytes.len();
            if self.size > MAX_JSON {
                return Err(Refusal::Limit("answers"));
            }
            self.objects.add(bytes.into());
        }
        let seen = Seen {
            digest,
            what,
            reason,
            outside,
        };
        Ok((seen, stored))
    }

    pub(super) fn call(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Result<Seen> {
        let mut what = self.driver.observe(tree, queries, seed);
        self.same_driver()?;
        if let Observation::Answers(answers)
        | Observation::Refused(Refused {
            answers: Some(answers),
            ..
        }) = &what
        {
            // A missing, repeated, extra or reordered check is a driver fault.
            let complete = answers.len() == queries.len()
                && answers.iter().zip(queries).all(|((id, answer), query)| {
                    id == query.check_id && answer.as_ref().is_none_or(|a| a.len() <= MAX_TEXT)
                });
            if !complete {
                what = Observation::Lost;
            }
        }
        if !what.known() {
            what = what.plain();
        }
        let refused = match &what {
            Observation::Refused(refused) => Some(refused.processes),
            _ => None,
        };
        let (seen, seen_digest) = self.keep(what)?;
        self.last = seen.digest.clone();
        self.short.extend(refused.map(|processes| Short {
            tree: tree.digest().to_owned(),
            processes,
            reason: seen.reason.clone(),
        }));
        self.calls.push(Call {
            request_digest: request(tree, queries, seed),
            seen_digest,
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
        if tree != base {
            let control = self.call(base, queries, seed)?;
            match control.what {
                Observation::Answers(_) => return Ok(seen),
                Observation::Lost => return Ok(control),
                _ => {}
            }
        }
        Ok(self.keep(Observation::Lost)?.0)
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
    /// `explained` evidence has a reason at least once. Suites never have one.
    pub(super) fn load(
        identity: &'a str,
        calls: &'a [Call],
        explained: bool,
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        let mut seen = BTreeMap::new();
        let mut reasons = false;
        for id in calls.iter().map(|call| call.seen_digest.as_str()) {
            if !seen.contains_key(id) {
                let document: Document = strict::typed(&fetch(id, object)?, "observation")?;
                let what = document.seen.into_owned();
                let reason = what.reason().is_some();
                if document.format != format(reason) || !what.known() {
                    return Err(Refusal::Format("observation"));
                }
                reasons |= reason;
                seen.insert(id, what);
            }
        }
        if reasons != explained {
            return Err(Refusal::Format("observation"));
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
