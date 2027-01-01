//! Grading on a dedicated Linux host with the tools of an approved build.
use crate::{
    prepare::{Error, Installation, Offline, Result, Tools, linux, rust},
    suite::Store,
    supervisor::{Capacity, Limits},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Driver, File, Limit, Observation, Outside, Query, Start, Tree, links,
        prepared::{self, Recipe, Record},
        verification::{PROJECT_TESTS, Probe, RustTests, Verification},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::BTreeSet,
    io::{Read, Write},
    path::Path,
    process::Command,
};

const MANIFEST: &str = include_str!("manifest.py");
const COLLECT: &str = include_str!("collect.py");
const BUILD: &str = include_str!("compile.py");
const LOCK: &str = include_str!("lock.py");
const MAX_REPLY: u64 = 8 << 20;

/// Derive the private document to review before permitting execution.
/// The prepared record, its tools and the probe must all be trusted.
pub fn review(
    prepared: &Record,
    probe: Probe,
    regression: Option<RustTests>,
    limits: prepared::Limits,
    question_timeout_seconds: u64,
) -> Result<Verification> {
    Record::read(&prepared.bytes(), &prepared.digest()).map_err(Error::Invalid)?;
    if !rust::proposed(prepared) {
        return Err(Error::Unsupported(
            "this version grades only Rust recipes as bench prepare creates them, without services. Issue #153 is the place for more",
        ));
    }
    if (!matches!(probe, Probe::Executable) || regression.is_some())
        && !prepared.tools.contains_key("/tools/bin/rustc")
    {
        return Err(Error::Unsupported("a preparation without rustc"));
    }
    let script = digest(&json!([
        linux::identity(),
        include_str!("project.rs"),
        COLLECT,
        MANIFEST,
        BUILD,
        LOCK
    ]));
    Verification::new(
        prepared.digest().try_into().expect("sha256"),
        prepared.snapshot_digest.clone(),
        script.try_into().expect("sha256"),
        limits,
        question_timeout_seconds,
        probe,
        regression,
    )
    .map_err(Error::Invalid)
}

/// What one build and its questions need, with the copy of the source. The
/// unpacked registry packages are not part of it.
#[must_use]
pub fn claim(pin: &Verification, tree: &Tree) -> Limits {
    let limits = &pin.limits;
    Limits {
        cpu_millis: limits.cpu_percent * 10,
        ram_bytes: limits.memory_bytes,
        processes: limits.tasks,
        scratch_bytes: limits.scratch_bytes,
        files: tree.files().len() as u64 + 1,
    }
}

/// More seconds for sandboxes that are slow to end, once for the whole service.
const SPARE: u64 = 60;

/// The longest that one build with this many questions can take, in seconds.
#[must_use]
pub fn longest(pin: &Verification, questions: usize) -> u64 {
    // The observer shares the CPU quota. After a busy question times out
    // it can be throttled while killing and reaping the sandbox. Allow five
    // seconds per cleanup without extending any individual question.
    // systemd starts its clock before the observer. Reserve five seconds
    // for startup and five for cleanup, even for a regression with no
    // external questions. The observer still uses the pinned deadlines.
    let questions = questions as u64 * (pin.question_timeout_seconds + 5);
    pin.limits.timeout_seconds + questions + 10 + SPARE
}

/// The longest time in milliseconds that counted against each kind of limit.
/// It is no part of any evidence, because it is another one in every run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Slowest {
    /// Everything before the first question.
    pub build: u64,
    /// The project's own tests, with their build.
    pub tests: u64,
    pub question: u64,
}

impl Slowest {
    #[must_use]
    pub fn max(self, other: Self) -> Self {
        Self {
            build: self.build.max(other.build),
            tests: self.tests.max(other.tests),
            question: self.question.max(other.question),
        }
    }
}

/// A driver that knows how long the steps of its last observation took.
pub trait Timed: Driver {
    fn slowest(&self) -> Slowest;
}

/// A single read-only source copy is live at any one time. Reserve capacity
/// for that copy outside the service, as for preparation.
pub struct Project<'a> {
    store: &'a Store,
    base: &'a Tree,
    recipe: &'a Recipe,
    tools: Tools,
    packages: Offline<'a>,
    pin: Verification,
    identity: String,
    capacity: Capacity,
    pub(crate) strict: bool,
    slowest: Cell<Slowest>,
    /// The verifier refused a process or thread since the last question.
    refused: Cell<bool>,
}

impl<'a> Project<'a> {
    /// The approved build comes with its registry archives. The tree is empty
    /// without them.
    pub fn open(
        store: &'a Store,
        base: &'a Tree,
        (prepared, archives): (&'a Record, &Tree),
        installation: Installation,
        pin: Verification,
        approved: &str,
        capacity: Capacity,
    ) -> Result<Self> {
        if pin.digest() != approved {
            return Err(Error::Approval);
        }
        let pin = review(
            prepared,
            pin.probe,
            pin.regression,
            pin.limits,
            pin.question_timeout_seconds,
        )?;
        let identity = pin.digest();
        if approved != identity || *pin.snapshot_digest != *base.digest() {
            return Err(Error::Approval);
        }
        let tools = installation.verify(&prepared.tools)?;
        let packages = Offline::open(store, &tools, prepared, archives, capacity)?;
        let project = Self {
            store,
            base,
            recipe: &prepared.recipe,
            tools,
            packages,
            pin,
            identity,
            capacity,
            strict: false,
            slowest: Cell::default(),
            refused: Cell::default(),
        };
        qualify(project.pin.regression.as_ref(), |target| {
            let job = json!({"recipe":project.recipe,"qualify":target});
            project.run(base, |path| project.service(path, job))
        })?;
        Ok(project)
    }

    /// For edits that show what the checks can do. A limit on time, memory or
    /// processes that stops one of them says nothing about it, so the whole
    /// observation is lost. In a grade it is a missing answer.
    #[must_use]
    pub fn strict(mut self) -> Self {
        self.strict = true;
        self
    }

    /// What the service gets. A question about the project itself is no grade,
    /// so a limit that stops it is never an answer.
    fn job(&self, mut job: Value) -> Value {
        job["strict"] = json!(self.strict || !job["qualify"].is_null());
        job["stage_seconds"] = json!(self.pin.limits.timeout_seconds);
        job["question_seconds"] = json!(self.pin.question_timeout_seconds);
        // The work of this process is no load from others.
        job["controller"] = json!(std::process::id());
        job
    }

    fn run(&self, tree: &Tree, launch: impl FnOnce(&Path) -> Option<Response>) -> Option<Response> {
        let claim = self.packages.claim(claim(&self.pin, tree));
        self.capacity.admit(claim).ok()?;
        self.unchanged().ok()?;
        let files = self
            .store
            .copy(&Start {
                source: tree.clone(),
                home: Tree::default(),
            })
            .ok()?;
        let result = files
            .source()
            .canonicalize()
            .ok()
            .and_then(|source| launch(&source));
        drop(files);
        self.store.tidy().ok()?;
        self.unchanged().ok()?;
        result
    }

    /// Whether the project still gets the tools and packages of its approval.
    fn unchanged(&self) -> Result<()> {
        self.tools.check()?;
        self.packages.check()
    }

    fn service(&self, source: &Path, job: Value) -> Option<Response> {
        let job = self.job(job);
        let reply = service(&self.tools, source, &self.packages, &self.pin, job)?;
        self.slowest.set(self.slowest.get().max(reply.slowest));
        self.refused.set(self.refused.get() || reply.refused);
        Some(reply.answer)
    }
}

// Only named Cargo tests need the original package graph and a readable
// manifest. Hidden questions alone can use projects outside this layout.
fn qualify(
    tests: Option<&RustTests>,
    inspect: impl FnOnce(&str) -> Option<Response>,
) -> Result<()> {
    let Some(tests) = tests else { return Ok(()) };
    match inspect(&tests.target) {
        Some(Response::Ready) => Ok(()),
        Some(Response::TestPackage) => Err(Error::Unsupported(
            "project_tests cannot restore Cargo packages under the selected tests/ folder",
        )),
        Some(Response::ManifestSyntax) => Err(Error::Unsupported(
            "project_tests requires a Cargo.toml readable by Python tomllib",
        )),
        Some(Response::TestTarget) => Err(Error::Unsupported(
            "project_tests requires a named integration target in the selected tests/ folder",
        )),
        _ => Err(Error::Sandbox),
    }
}

fn collect(
    base: &Tree,
    recipe: &Recipe,
    pin: &Verification,
    tree: &Tree,
    queries: &[Query<'_>],
    mut run: impl FnMut(&Tree, Value) -> Option<Response>,
) -> Option<Observation> {
    let inputs = queries
        .iter()
        .filter(|q| q.check_id != PROJECT_TESTS)
        .map(|q| q.input)
        .collect::<Vec<_>>();
    let tests = pin.regression.as_ref().filter(|_| !queries.is_empty());
    if queries.len() != inputs.len() + usize::from(tests.is_some())
        || inputs.iter().any(|s| s.len() > 65536)
        || inputs.len() > 1000
    {
        return None;
    }
    let job = json!({"recipe":recipe,"probe":pin.probe,"inputs":inputs});
    let mut tree = Cow::Borrowed(tree);
    let mut response = run(&tree, job.clone())?;
    if let Response::Lock(path, text) = response {
        // Cargo refused to start, because an edit to a manifest is missing in
        // the lock file. In a trial Cargo adds it without a word.
        let mut files = tree.files().clone();
        files.insert(path, File::new(false, text.as_bytes()));
        tree = Cow::Owned(Tree::new(files).ok()?);
        response = run(&tree, job)?;
    }
    let answers = match response {
        // Settings of the project can make Cargo refuse its own file again.
        Response::Broken | Response::Lock(..) => return Some(Observation::Broken),
        Response::Unresolved(name) => return Some(Observation::Unresolved(name)),
        Response::Unlinked => return Some(Observation::Unlinked),
        Response::Outside(outside) => return Some(Observation::Outside(outside)),
        Response::Stopped(limit) => return Some(Observation::Stopped(limit)),
        Response::Answers(rows) if rows.len() == inputs.len() => rows,
        _ => return None,
    };
    let mut local = None;
    if let Some(tests) = tests {
        // A tree that cannot be reconstructed or loaded is lost verifier
        // evidence. The project has already built with its own files.
        let clean = restored(base, &tree, &recipe.root)?;
        let mut job = json!({"recipe":recipe,"tests":tests});
        let (_, original) = manifest(base, &recipe.root)?;
        let (path, edited) = manifest(&clean, &recipe.root)?;
        if original != edited {
            job["manifest"] = json!({
                "original": std::str::from_utf8(original).ok()?,
                "path": format!("/work/{path}")
            });
        }
        let passed = match run(&clean, job)? {
            Response::Tests(passed) => passed,
            Response::Outside(outside) => return Some(Observation::Outside(outside)),
            Response::Stopped(limit) => return Some(Observation::Stopped(limit)),
            _ => return None,
        };
        local = passed.then(|| "ok".to_owned());
    }
    let mut answers = answers.into_iter();
    let rows = queries.iter().map(|q| {
        let answer = if q.check_id == PROJECT_TESTS {
            local.take()
        } else {
            answers.next().expect("checked length")
        };
        (q.check_id.to_owned(), answer)
    });
    Some(Observation::Answers(rows.collect()))
}

impl Driver for Project<'_> {
    fn identity(&self) -> String {
        if self.unchanged().is_ok() {
            self.identity.clone()
        } else {
            String::new()
        }
    }

    fn verifier(&self) -> Option<Value> {
        Some(json!(self.pin))
    }

    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], _: u64) -> Observation {
        self.slowest.take();
        self.refused.take();
        let seen = collect(
            self.base,
            self.recipe,
            &self.pin,
            tree,
            queries,
            |source, job| self.run(source, |path| self.service(path, job)),
        )
        .unwrap_or(Observation::Lost);
        if self.refused.get() {
            seen.refused(self.pin.limits.tasks)
        } else {
            seen
        }
    }
}

impl Timed for Project<'_> {
    fn slowest(&self) -> Slowest {
        self.slowest.get()
    }
}

#[derive(Deserialize)]
struct Reply {
    answer: Response,
    refused: bool,
    slowest: Slowest,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Response {
    Ready,
    TestPackage,
    ManifestSyntax,
    TestTarget,
    Broken,
    Unresolved(String),
    /// The path and text of the lock file that Cargo would have written.
    Lock(String, String),
    Unlinked,
    Outside(Outside),
    Stopped(Limit),
    Answers(Vec<Option<String>>),
    Tests(bool),
}

fn command(
    tools: &Tools,
    source: &Path,
    packages: &Offline<'_>,
    pin: &Verification,
    questions: usize,
    nonce: u128,
) -> Command {
    let script = format!(
        "__name__ = 'verify'\n{}\nBUILD = {}\nMANIFEST = {}\nLOCK = {}\nSPARE = {SPARE}\n{COLLECT}\nmain()",
        linux::CHECK,
        json!(BUILD),
        json!(MANIFEST),
        json!(LOCK)
    );
    let mut run = Command::new(linux::TIMEOUT);
    let mut service_limits = pin.limits.clone();
    service_limits.timeout_seconds = longest(pin, questions);
    linux::service(
        &mut run,
        tools,
        source,
        packages.mounts(),
        nonce,
        &service_limits,
        linux::Job::Verify(&script),
    );
    run
}

fn service(
    tools: &Tools,
    source: &Path,
    packages: &Offline<'_>,
    pin: &Verification,
    job: Value,
) -> Option<Reply> {
    let mut random = [0; 16];
    std::fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut random)
        .ok()?;
    let questions = job["inputs"].as_array().map_or(0, Vec::len);
    let nonce = u128::from_be_bytes(random);
    let mut command = command(tools, source, packages, pin, questions, nonce);
    // Without this, a lab cannot tell which part of the evidence was lost.
    #[cfg(test)]
    command.stderr(std::process::Stdio::inherit());
    let mut child = command
        .env("XDG_RUNTIME_DIR", std::env::var_os("XDG_RUNTIME_DIR")?)
        .spawn()
        .ok()?;
    let sent = child.stdin.take()?.write_all(job.to_string().as_bytes());
    let mut reply = Vec::new();
    let read = child
        .stdout
        .take()?
        .take(MAX_REPLY + 1)
        .read_to_end(&mut reply);
    let status = child.wait().ok()?;
    #[cfg(test)]
    if !status.success() {
        eprintln!("the observer ended without a reply, {status}");
    }
    if !status.success() || sent.is_err() || read.is_err() || reply.len() as u64 > MAX_REPLY {
        return None;
    }
    serde_json::from_slice(&reply).ok()
}

fn test_input(tests: &Path, path: &str) -> bool {
    let path = Path::new(path);
    path.starts_with(tests)
        || [".cargo/config", ".cargo/config.toml"]
            .iter()
            .any(|name| path.ends_with(name))
}

/// A manifest can be a link. Mount over its resolved file in the
/// validated tree, never over a path supplied by the sandbox.
fn manifest<'a>(tree: &'a Tree, root: &str) -> Option<(&'a str, &'a [u8])> {
    let path = Path::new(root).join("Cargo.toml");
    let (key, file) = tree.files().get_key_value(path.to_str()?)?;
    let mut resolved = key.as_str();
    if file.target().is_some() {
        let edges = links::inspect(tree.files(), |f| f.target(), |_| false).ok()?;
        while let Some(Some(dest)) = edges.get(resolved) {
            resolved = dest;
        }
    }
    Some((resolved, tree.files()[resolved].bytes()))
}

/// Select original test files by name and their entire original link chain.
/// A changed link never gets to choose which production files to restore.
fn restored(base: &Tree, edited: &Tree, root: &str) -> Option<Tree> {
    let tests = Path::new(root).join("tests");
    let edges = links::inspect(base.files(), |f| f.target(), |_| false).ok()?;
    let mut restore = BTreeSet::new();
    for path in base.files().keys().filter(|p| test_input(&tests, p)) {
        let mut name = path.as_str();
        while restore.insert(name) {
            let Some(Some(dest)) = edges.get(name) else {
                break;
            };
            name = dest;
        }
    }
    let mut files = edited.files().clone();
    files.retain(|path, _| {
        !test_input(&tests, path)
            && !path
                .match_indices('/')
                .any(|(i, _)| restore.contains(&path[..i]))
    });
    for name in restore {
        for (i, _) in name.match_indices('/') {
            files.remove(&name[..i]);
        }
        files.insert(name.to_owned(), base.files()[name].clone());
    }
    Tree::new(files).ok()
}

#[cfg(test)]
mod tests;
