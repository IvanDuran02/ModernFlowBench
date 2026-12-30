//! Grading on a dedicated Linux host with the tools of an approved build.
use crate::{
    prepare::{Error, Installation, Result, Tools, linux},
    suite::Store,
    supervisor::{Capacity, Limits},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Driver, Observation, Query, Start, Tree, links,
        prepared::{self, Recipe, Record},
        verification::{PROJECT_TESTS, Probe, RustTests, Verification},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Write},
    path::Path,
    process::Command,
};

const MANIFEST: &str = include_str!("manifest.py");
const COLLECT: &str = include_str!("collect.py");
const BUILD: &str = include_str!("compile.py");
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
    if prepared.recipe.packages_digest.is_some() || prepared.recipe.services_digest.is_some() {
        return Err(Error::Unsupported("standalone builds only"));
    }
    if (!matches!(probe, Probe::Executable) || regression.is_some())
        && (prepared.recipe.argv[0] != "/tools/bin/cargo"
            || !prepared.tools.contains_key("/tools/bin/rustc"))
    {
        return Err(Error::Unsupported("prepared Cargo project required"));
    }
    let argv = &prepared.recipe.argv;
    let cargo = argv[0] == "/tools/bin/cargo";
    // An alias or another program could take the profile from the project, and
    // the lookup of an edit's file starts at `/tmp/out`.
    let builds = argv.get(1).is_some_and(|arg| arg == "build");
    let mut pairs = argv.windows(2);
    let placed = pairs.any(|pair| pair == ["--target-dir", "/tmp/out"]);
    let outputs = argv.iter().filter(|arg| arg.starts_with("--target-dir"));
    if cargo && !(builds && placed && outputs.count() == 1) {
        return Err(Error::Unsupported(
            "a Cargo recipe needs `cargo build` with `--target-dir /tmp/out` exactly once",
        ));
    }
    // An edit can remove an explicit target, so the verifier also looks without
    // the first folder. Where that is the profile, `examples/examples/tool`
    // would lead to `examples/tool`, another program of the same build.
    let folders: Vec<_> = prepared.recipe.artifact.splitn(3, '/').collect();
    let repeated = matches!(folders[..], [first, second, _] if first == second);
    if repeated && cargo {
        return Err(Error::Unsupported(
            "the Cargo profile has the name of a folder in its own output, such as `examples`",
        ));
    }
    let script = digest(&json!([
        linux::identity(),
        include_str!("project.rs"),
        COLLECT,
        MANIFEST,
        BUILD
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

/// A single read-only source copy is live at any one time. Reserve capacity
/// for that copy outside the service, as for preparation.
pub struct Project<'a> {
    store: &'a Store,
    base: &'a Tree,
    recipe: &'a Recipe,
    tools: Tools,
    pin: Verification,
    identity: String,
    capacity: Capacity,
}

impl<'a> Project<'a> {
    pub fn open(
        store: &'a Store,
        base: &'a Tree,
        prepared: &'a Record,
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
        let project = Self {
            store,
            base,
            recipe: &prepared.recipe,
            tools,
            pin,
            identity,
            capacity,
        };
        qualify(project.pin.regression.as_ref(), |target| {
            let job = json!({"recipe":project.recipe,"qualify":target});
            project.run(base, |path| {
                service(&project.tools, path, &project.pin, job)
            })
        })?;
        Ok(project)
    }

    fn run(&self, tree: &Tree, launch: impl FnOnce(&Path) -> Option<Response>) -> Option<Response> {
        let limits = &self.pin.limits;
        self.capacity
            .admit(Limits {
                cpu_millis: limits.cpu_percent * 10,
                ram_bytes: limits.memory_bytes,
                processes: limits.tasks,
                scratch_bytes: limits.scratch_bytes,
                files: tree.files().len() as u64 + 1,
            })
            .ok()?;
        self.tools.check().ok()?;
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
        self.tools.check().ok()?;
        result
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
    let answers = match run(tree, job)? {
        Response::Broken => return Some(Observation::Broken),
        Response::Unresolved(name) => return Some(Observation::Unresolved(name)),
        Response::Unlinked => return Some(Observation::Unlinked),
        Response::Answers(rows) if rows.len() == inputs.len() => rows,
        _ => return None,
    };
    let mut local = None;
    if let Some(tests) = tests {
        // A tree that cannot be reconstructed or loaded is lost verifier
        // evidence. The project has already built with its own files.
        let clean = restored(base, tree, &recipe.root)?;
        let mut job = json!({"recipe":recipe,"tests":tests});
        let (_, original) = manifest(base, &recipe.root)?;
        let (path, edited) = manifest(&clean, &recipe.root)?;
        if original != edited {
            job["manifest"] = json!({
                "original": std::str::from_utf8(original).ok()?,
                "path": format!("/work/{path}")
            });
        }
        let Response::Tests(passed) = run(&clean, job)? else {
            return None;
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
        if self.tools.check().is_ok() {
            self.identity.clone()
        } else {
            String::new()
        }
    }

    fn verifier(&self) -> Option<Value> {
        Some(json!(self.pin))
    }

    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], _: u64) -> Observation {
        collect(
            self.base,
            self.recipe,
            &self.pin,
            tree,
            queries,
            |source, job| self.run(source, |path| service(&self.tools, path, &self.pin, job)),
        )
        .unwrap_or(Observation::Lost)
    }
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
    Unlinked,
    Answers(Vec<Option<String>>),
    Tests(bool),
}

fn command(
    tools: &Tools,
    source: &Path,
    pin: &Verification,
    questions: usize,
    nonce: u128,
) -> Command {
    let script = format!(
        "__name__ = 'verify'\n{}\nBUILD = {}\nMANIFEST = {}\n{COLLECT}\nmain()",
        linux::CHECK,
        json!(BUILD),
        json!(MANIFEST)
    );
    let mut run = Command::new(linux::TIMEOUT);
    let mut service_limits = pin.limits.clone();
    // The observer shares the CPU quota. After a busy question times out
    // it can be throttled while killing and reaping the sandbox. Allow five
    // seconds per cleanup without extending any individual question.
    service_limits.timeout_seconds += questions as u64 * (pin.question_timeout_seconds + 5);
    // systemd starts its clock before the observer. Reserve five seconds
    // for startup and five for cleanup, even for a regression with no
    // external questions. The observer still uses the pinned deadlines.
    service_limits.timeout_seconds += 10;
    linux::service(
        &mut run,
        tools,
        source,
        None,
        nonce,
        &service_limits,
        Some(&script),
    );
    run
}

fn service(tools: &Tools, source: &Path, pin: &Verification, mut job: Value) -> Option<Response> {
    let mut random = [0; 16];
    File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut random)
        .ok()?;
    let questions = job["inputs"].as_array().map_or(0, Vec::len);
    job["stage_seconds"] = json!(pin.limits.timeout_seconds);
    job["question_seconds"] = json!(pin.question_timeout_seconds);
    let mut child = command(tools, source, pin, questions, u128::from_be_bytes(random))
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
