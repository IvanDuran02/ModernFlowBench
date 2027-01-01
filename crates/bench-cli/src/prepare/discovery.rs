//! Turn a private discovery binding into one review or one list of decisions.
use super::*;
use crate::preflight::{Inventory, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Default)]
pub struct Choices {
    /// Exact project-relative Cargo.toml or app.py, and lib:NAME or bin:NAME.
    pub entry: Option<String>,
    pub target: Option<String>,
    pub toolchain: Option<PathBuf>,
    pub service: Option<python::Service>,
    pub limits: Option<Limits>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Decision {
    pub reason: String,
    pub found: Value,
    pub missing: String,
    pub fix: String,
}

fn ask(reason: &str, found: impl Serialize, missing: &str, fix: &str) -> Decision {
    Decision {
        reason: reason.into(),
        found: json!(found),
        missing: missing.into(),
        fix: fix.into(),
    }
}

pub struct Review {
    pub proposal: Proposal,
    pub selection: Value,
    pub excluded: usize,
    pub settings: Vec<String>,
    pub toolchain: Option<PathBuf>,
    pub packages: Vec<Package>,
    /// A lock file beside the chosen crate that Cargo ignores, because the one
    /// of the workspace counts.
    pub ignored: Option<String>,
}

#[derive(Deserialize)]
struct Hints {
    issues: Vec<Decision>,
    settings: Vec<String>,
    channel: Option<String>,
    target: Option<String>,
    /// The Cargo.lock that counts. In a workspace it lies beside the top manifest.
    lock: Option<String>,
    migration: Option<String>,
    seed: Option<String>,
}

// The isolated parser receives paths and selected file contents only. A hard
// limit applies before copying input, even if every entry is a manifest. A
// link or invalid UTF-8 becomes null and matters only if the parser needs it.
fn hints(tree: &Tree, entry: &str, choices: &Choices) -> Option<Hints> {
    let mut budget = 4usize << 20;
    let mut files = BTreeMap::new();
    for (path, file) in tree.files() {
        budget = budget.checked_sub(path.len())?;
        let name = path.rsplit('/').next()?;
        let content = if path == entry
            || matches!(
                name,
                "Cargo.toml"
                    | "rust-toolchain"
                    | "rust-toolchain.toml"
                    | "requirements.txt"
                    | "pyproject.toml"
            ) {
            budget = budget.checked_sub(file.bytes().len())?;
            std::str::from_utf8(file.bytes())
                .ok()
                .filter(|_| file.target().is_none())
        } else {
            Some("")
        };
        files.insert(path, content);
    }
    let data =
        serde_json::to_vec(&(files, entry, &choices.target, choices.service.is_some())).ok()?;
    let mut child = Command::new("/usr/bin/python3")
        .current_dir("/")
        .env_clear()
        .args(["-I", "-S", "-B", "-c", include_str!("detect.py")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let sent = child.stdin.take()?.write_all(&data);
    let output = child.wait_with_output().ok()?;
    if !output.status.success() || sent.is_err() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

fn candidates(project: &Path, supplied: Option<PathBuf>, channel: Option<&str>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = supplied {
        paths.push(path);
    } else {
        paths.push(PathBuf::from("/usr"));
        let home = env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| Path::new(&p).join(".rustup")));
        if let Some(home) = home.filter(|p| p.is_absolute())
            && let Ok(dir) = home.join("toolchains").canonicalize()
            && !dir.starts_with(project)
            && let Ok(children) = fs::read_dir(dir)
        {
            paths.extend(children.flatten().take(256).map(|e| e.path()));
            if paths.len() > 256 {
                return Vec::new();
            }
        }
    }
    paths.retain(|p| {
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        channel.is_none_or(|pin| {
            p != Path::new("/usr")
                && (name == pin || name == format!("{pin}-x86_64-unknown-linux-gnu"))
        }) && p.is_absolute()
            && p.to_str().is_some()
            && p.canonicalize().is_ok_and(|dir| !dir.starts_with(project))
            && p.join("bin/cargo").is_file()
            && p.join("bin/rustc").is_file()
            && p.join(rust::TARGET).join("lib").is_dir()
    });
    paths.sort();
    paths
}

type Decisions<T> = std::result::Result<T, Vec<Decision>>;

pub fn propose(inventory: &Inventory, choices: Choices) -> Decisions<Review> {
    propose_with(inventory, choices, &|tools| tools)
}

/// `place` lets a test supply its own files for the tools below `/usr`.
pub(crate) fn propose_with(
    inventory: &Inventory,
    choices: Choices,
    place: &dyn Fn(Installation) -> Installation,
) -> Decisions<Review> {
    let mut open = Vec::new();
    let snapshot = inventory.recapture_naming(&mut open).map_err(|problem| {
        let needed = "verified source";
        vec![match open.as_slice() {
            [] => ask(problem.0, &inventory.id, needed, problem.1),
            files => ask(problem.0, files, needed, problem.1),
        }]
    })?;
    select(snapshot, &inventory.root, choices, place)
}

fn select(
    snapshot: Snapshot,
    project: &Path,
    choices: Choices,
    place: &dyn Fn(Installation) -> Installation,
) -> Decisions<Review> {
    let Snapshot {
        tree,
        manifest,
        selection,
        stack,
        excluded,
        ..
    } = snapshot;
    let entries: Vec<_> = tree
        .files()
        .keys()
        .filter(|p| matches!(p.rsplit('/').next(), Some("app.py" | "Cargo.toml")))
        .collect();
    let entry = match entries.as_slice() {
        [] => {
            return Err(vec![ask(
                "unknown_project",
                stack,
                "supported entry",
                "Select a Rust package or Python SQLite API.",
            )]);
        }
        [p] if choices.entry.is_none() => *p,
        _ => choices
            .entry
            .as_ref()
            .filter(|p| entries.contains(p))
            .ok_or_else(|| {
                vec![ask(
                    "project_root",
                    entries,
                    "one entry",
                    "Choose a project file.",
                )]
            })?,
    };
    let root = entry.rsplit_once('/').map_or("", |x| x.0).to_owned();
    let Hints {
        mut issues,
        settings,
        channel,
        target,
        lock,
        migration,
        seed,
    } = hints(&tree, entry, &choices).ok_or_else(|| {
        vec![ask(
            "metadata",
            entry,
            "bounded metadata",
            "Use system Python 3.11+ and regular UTF-8 metadata within 4 MiB.",
        )]
    })?;
    let limits = choices.limits.unwrap_or(LIMITS);
    if !limits.valid() {
        issues.push(ask(
            "limits",
            &limits,
            "valid limits",
            "Choose limits within the build ceilings.",
        ));
    }
    let mut locks = Vec::new();
    let mut toolchain = None;
    let mut packages = Vec::new();
    let mut ignored = None;
    let failed = |error: Error| {
        vec![match error {
            Error::Tool(path) => ask(
                "missing_dependency",
                path,
                "an installed tool",
                "Install it or choose another toolchain.",
            ),
            error => ask(
                "recipe",
                format!("{error:?}"),
                "valid recipe",
                "Check the indicated service input or installed tool.",
            ),
        }]
    };
    let (mut recipe, installation, service) = if let Some(prefix) = entry.strip_suffix("Cargo.toml")
    {
        // Without one there is already a question about the manifest.
        let lock = lock.unwrap_or_default();
        match tree.files().get(&lock).map(rust::lock::parse) {
            None if lock.is_empty() => (),
            None => issues.push(ask(
                "missing_lock",
                [(); 0],
                &lock,
                "Create this lock file with Cargo and run bench discover again. Git must not ignore it.",
            )),
            Some(Err(Error::Unsupported("crates.io packages only"))) => issues.push(ask(
                "dependency_source",
                &lock,
                "local or crates.io packages",
                "Git and other registries are unsupported.",
            )),
            Some(Err(_)) => issues.push(ask(
                "lock_format",
                &lock,
                "generated Cargo.lock v3 or v4",
                "Check the lock file and checksums.",
            )),
            Some(Ok(list)) => packages = list,
        }
        let roots = candidates(project, choices.toolchain, channel.as_deref());
        if roots.len() != 1 {
            issues.push(ask(
                "toolchain",
                &roots,
                channel.as_deref().unwrap_or("one installed Rust toolchain"),
                "Choose an installed matching sysroot.",
            ));
        }
        if choices.service.is_some() {
            issues.push(ask(
                "service",
                entry,
                "Python API",
                "Remove the SQLite service settings.",
            ));
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        let target = target.expect("validated target");
        let (kind, name) = target.split_once(':').unwrap();
        let (mut recipe, tools) = rust::library(&roots[0], name).map_err(failed)?;
        if kind == "bin" {
            rust::program(&mut recipe, name);
        }
        toolchain = roots.into_iter().next();
        let own = format!("{prefix}Cargo.lock");
        ignored = (own != lock && tree.files().contains_key(&own)).then_some(own);
        locks.push(lock);
        (recipe, tools, None)
    } else {
        if choices.target.is_some() || choices.toolchain.is_some() {
            issues.push(ask(
                "rust_options",
                entry,
                "Rust package",
                "Remove Rust choices for a Python API.",
            ));
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        let service = choices.service.unwrap_or_else(|| python::Service {
            migration: migration.unwrap(),
            seed: seed.unwrap(),
            ..Default::default()
        });
        let (recipe, tools) = service.api(&tree).map_err(failed)?;
        (recipe, tools, Some(service))
    };
    recipe.root = root;
    let tools = place(installation);
    let mut proposal = Proposal::configured(&manifest, tree, &locks, recipe, tools, service)
        .and_then(|p| p.with_limits(limits))
        .map_err(failed)?;
    if !packages.is_empty() {
        proposal.expect().map_err(failed)?;
    }
    Ok(Review {
        proposal,
        selection,
        excluded,
        settings,
        toolchain,
        packages,
        ignored,
    })
}
