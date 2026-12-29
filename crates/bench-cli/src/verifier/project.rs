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
    let script = digest(&json!([
        linux::identity(),
        include_str!("project.rs"),
        COLLECT,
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
        Ok(Self {
            store,
            base,
            recipe: &prepared.recipe,
            tools,
            pin,
            identity,
            capacity,
        })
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
        Response::Answers(rows) if rows.len() == inputs.len() => rows,
        _ => return None,
    };
    let mut local = None;
    if let Some(tests) = tests {
        // An edit can make the restored tree invalid, for example by
        // linking a new source file to an added test that we remove.
        if let Some(clean) = restored(base, tree) {
            let job = json!({"recipe":recipe,"tests":tests});
            let Response::Tests(passed) = run(&clean, job)? else {
                return None;
            };
            local = passed.then(|| "ok".to_owned());
        }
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
    Broken,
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
        "__name__ = 'verify'\n{}\nBUILD = {}\n{COLLECT}\nmain()",
        linux::CHECK,
        json!(BUILD)
    );
    let mut run = Command::new(linux::TIMEOUT);
    let mut service_limits = pin.limits.clone();
    // The observer shares the CPU quota. After a busy question times out
    // it can be throttled while killing and reaping the sandbox. Allow five
    // seconds per cleanup without extending any individual question.
    service_limits.timeout_seconds += questions as u64 * (pin.question_timeout_seconds + 5);
    // Let the outside observer classify a deadline before systemd reaps it.
    service_limits.timeout_seconds += 5;
    linux::service(
        &mut run,
        tools,
        source,
        None,
        nonce,
        Some((&script, &service_limits)),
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

fn test_input(base: &Tree, tree: &Tree, path: &str) -> bool {
    if [".cargo/config", ".cargo/config.toml"].iter().any(|name| {
        path.strip_suffix(name)
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('/'))
    }) {
        return true;
    }
    // Restore all original helpers, including their manifests. Only a
    // newly added crate can contribute new build inputs under tests/.
    let mut tests = false;
    for (i, _) in path.match_indices('/') {
        let dir = &path[..i];
        if Path::new(dir).ends_with("tests") {
            tests = true;
        } else if tests {
            let manifest = format!("{dir}/Cargo.toml");
            if tree.files().contains_key(&manifest) && !base.files().contains_key(&manifest) {
                tests = false;
            }
        }
    }
    tests
}

fn cargo_target(
    base: &Tree,
    edited: &Tree,
    path: &str,
    file: &mut modernflowbench_core::suite::File,
) -> bool {
    let (root, tail) = if let Some((dir, name)) = path.rsplit_once("/tests/") {
        (format!("{dir}/"), name)
    } else if let Some(name) = path.strip_prefix("tests/") {
        (String::new(), name)
    } else {
        return false;
    };
    let manifest = format!("{root}Cargo.toml");
    if !edited.files().contains_key(&manifest)
        || (!edited.is_link(&manifest)
            && edited.files().get(&manifest) == base.files().get(&manifest))
    {
        return false;
    }
    // Cargo builds helper binaries for integration tests. Retain new
    // helpers under tests/bin/ but never replace an original one.
    if tail.starts_with("bin/")
        && tail.ends_with(".rs")
        && !matches!(tail, "bin/main.rs" | "bin/mod.rs")
    {
        return true;
    }
    // Cargo resolves every pathless [[test]], even for --test other.
    // Keep an empty file only if the original module or target does not
    // already occupy that name in one of Rust's other layouts.
    let Some(name) = tail
        .strip_suffix("/main.rs")
        .or_else(|| tail.strip_suffix(".rs"))
        .filter(|s| !s.contains('/'))
    else {
        return false;
    };
    if [".rs", "/main.rs", "/mod.rs"].iter().any(|suffix| {
        base.files()
            .contains_key(&format!("{root}tests/{name}{suffix}"))
    }) {
        return false;
    }
    *file = modernflowbench_core::suite::File::new(false, b"");
    true
}

/// Select original test files by name and their entire original link chain.
/// A changed link never gets to choose which production files to restore.
fn restored(base: &Tree, edited: &Tree) -> Option<Tree> {
    let edges = links::inspect(base.files(), |f| f.target(), |_| false).ok()?;
    let mut restore = BTreeSet::new();
    for path in base.files().keys().filter(|p| test_input(base, base, p)) {
        let mut name = path.as_str();
        while restore.insert(name) {
            let Some(Some(dest)) = edges.get(name) else {
                break;
            };
            name = dest;
        }
    }
    let mut files = edited.files().clone();
    files.retain(|path, file| {
        if path
            .match_indices('/')
            .any(|(i, _)| restore.contains(&path[..i]))
        {
            return false;
        }
        if !test_input(base, edited, path) {
            return true;
        }
        !base.files().contains_key(path) && cargo_target(base, edited, path, file)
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
