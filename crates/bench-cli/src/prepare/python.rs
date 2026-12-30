//! Compile a Python entry point and start an ordinary HTTP service over SQLite.
//! The service document describes the public startup, never a grading query.
use super::{Error, Installation, Recipe, Result, Sha, Tree};
use modernflowbench_core::{inventory::digest, suite::Refusal};
use modernflowbench_environment::{Condition, Node, Plan, Role};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::Command};

const PYTHON: &str = "/usr/bin/python3";
const COMPILE: &str = "import py_compile; py_compile.compile('app.py', cfile='/tmp/out/app.pyc', doraise=True, invalidation_mode=py_compile.PycInvalidationMode.CHECKED_HASH)";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Readiness {
    pub attempt_ms: u32,
    pub total_ms: u32,
}

impl Default for Readiness {
    fn default() -> Self {
        Self {
            attempt_ms: 2000,
            total_ms: 4000,
        }
    }
}

impl Readiness {
    fn standard(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    #[serde(default, skip_serializing_if = "Readiness::standard")]
    pub readiness: Readiness,
    pub start: Vec<String>,
    pub port_env: String,
    pub database_env: String,
    pub migration: String,
    pub seed: String,
    pub ready_path: String,
    pub ready_status: u16,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            start: [PYTHON, "-I", "-S", "-B", "/tmp/out/app.pyc"]
                .map(String::from)
                .into(),
            port_env: "PORT".into(),
            database_env: "DATABASE_PATH".into(),
            migration: "db/migrate.sql".into(),
            seed: "db/seed.sql".into(),
            ready_path: "/health".into(),
            ready_status: 200,
            readiness: Readiness::default(),
        }
    }
}

fn startup(total_ms: u32) -> Value {
    let nodes = [
        Node {
            id: 0,
            role: Role::Job,
            timeout_ms: 3000,
            requires: &[],
        },
        Node {
            id: 1,
            role: Role::Job,
            timeout_ms: 3000,
            requires: &[(0, Condition::Completed)],
        },
        Node {
            id: 2,
            role: Role::Service,
            timeout_ms: total_ms,
            requires: &[(1, Condition::Completed)],
        },
    ];
    let plan = Plan::compile(&nodes, 2).expect("static SQLite startup");
    let names = ["migration", "seed", "ready"];
    Value::Array(
        plan.steps()
            .iter()
            .map(|step| json!([names[step.id as usize], step.timeout_ms]))
            .collect(),
    )
}

fn variable(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(name, "PATH" | "HOME" | "LANG")
        && !name.starts_with("LD_")
}

impl Service {
    /// Reopen against the frozen tree. For grading, derive a new document
    /// from the candidate's migrations and the original seed.
    pub fn document(&self, tree: &Tree) -> Result<Value> {
        if self.start.first().map(String::as_str) != Some(PYTHON)
            || self.start.len() > 128
            || self
                .start
                .iter()
                .any(|s| s.len() > 4096 || s.contains('\0'))
        {
            return Err(Error::Unsupported("Python start argv"));
        }
        if !variable(&self.port_env)
            || !variable(&self.database_env)
            || self.port_env == self.database_env
        {
            return Err(Error::Unsupported("distinct port and database variables"));
        }
        if !(1..=9000).contains(&self.readiness.total_ms)
            || !(1..=self.readiness.total_ms).contains(&self.readiness.attempt_ms)
        {
            return Err(Error::Unsupported(
                "1 <= readiness attempt <= total <= 9000 ms",
            ));
        }
        if !self.ready_path.starts_with('/')
            || self.ready_path.len() > 1024
            || !self.ready_path.bytes().all(|b| b.is_ascii_graphic())
            || !(200..=599).contains(&self.ready_status)
        {
            return Err(Error::Unsupported("HTTP readiness path or status"));
        }
        let sql = |path: &String| {
            tree.files()
                .get(path)
                .filter(|f| {
                    f.target().is_none()
                        && f.bytes().len() <= 65536
                        && std::str::from_utf8(f.bytes())
                            .is_ok_and(|s| !s.trim().is_empty() && !s.contains('\0'))
                })
                .map(|f| f.digest())
                .ok_or_else(|| Error::Invalid(Refusal::Blob(path.clone())))
        };
        let mut migrations = BTreeMap::new();
        if self.migration == self.seed {
            return Err(Error::Unsupported("separate migration and seed"));
        }
        if tree.files().contains_key(&self.migration) {
            migrations.insert(&self.migration, sql(&self.migration)?);
        } else {
            let prefix = format!("{}/", self.migration);
            let mut bytes = 0;
            for (path, file) in tree.files().range(prefix.clone()..) {
                let Some(name) = path.strip_prefix(&prefix) else {
                    break;
                };
                if name.contains('/') {
                    return Err(Error::Invalid(Refusal::Path(path.clone())));
                }
                if !name.ends_with(".sql") || path == &self.seed {
                    continue;
                }
                bytes += file.bytes().len();
                if migrations.len() == 128 || bytes > 1 << 20 {
                    return Err(Error::Limit("migration files"));
                }
                migrations.insert(path, sql(path)?);
            }
            if migrations.is_empty() {
                return Err(Error::Invalid(Refusal::Blob(self.migration.clone())));
            }
        }
        Ok(json!({
            "format": "http-sqlite-1", "service": self, "startup": startup(self.readiness.total_ms),
            "migration_digests": migrations, "seed_digest": sql(&self.seed)?,
        }))
    }

    pub fn digest(&self, tree: &Tree) -> Result<Sha> {
        Ok(digest(&self.document(tree)?).try_into().expect("sha256"))
    }

    /// Resolve configuration data only. Approval and installation are separate.
    pub fn read(document: &Value, tree: &Tree, expected: &Sha) -> Result<Self> {
        let service: Self = serde_json::from_value(document["service"].clone())
            .map_err(|_| Error::Invalid(Refusal::Format("HTTP service")))?;
        if service.document(tree)? != *document || digest(document) != **expected {
            return Err(Error::Invalid(Refusal::Mismatch));
        }
        Ok(service)
    }

    pub fn api(&self, tree: &Tree) -> Result<(Recipe, Installation)> {
        let recipe = Recipe {
            root: "api".into(),
            argv: [PYTHON, "-I", "-S", "-B", "-c", COMPILE]
                .map(String::from)
                .into(),
            artifact: "app.pyc".into(),
            packages_digest: None,
            services_digest: Some(self.digest(tree)?),
        };
        Ok((recipe, installation()?))
    }
}

pub fn api(tree: &Tree) -> Result<(Recipe, Installation)> {
    Service::default().api(tree)
}

pub fn service_digest(tree: &Tree) -> Result<Sha> {
    Service::default().digest(tree)
}

fn installation() -> Result<Installation> {
    let mut tools = Installation::system()?;
    // Probe only the system interpreter, in isolated mode outside the tree.
    let error = || Error::Tool("system Python 3.11+ with SQLite".into());
    let output = Command::new(PYTHON)
        .current_dir("/")
        .env_clear()
        .args([
            "-I",
            "-S",
            "-c",
            r"
import _sqlite3, http.client, py_compile, sqlite3, sys
if sys.version_info < (3, 11):
    sys.exit(1)
for module in (_sqlite3, http.client, py_compile, sqlite3):
    print(module.__file__)
for line in open('/proc/self/maps'):
    path = line.split()[-1]
    if path.split('/')[-1].startswith(('libsqlite3.so.', 'libpython')):
        print(path)
",
        ])
        .output()
        .map_err(|_| error())?;
    if !output.status.success() {
        return Err(error());
    }
    for name in std::str::from_utf8(&output.stdout)
        .map_err(|_| error())?
        .lines()
    {
        let path = Path::new(name).canonicalize().map_err(|_| error())?;
        if !path.starts_with("/usr") {
            return Err(error());
        }
        tools.host(path.to_str().ok_or_else(error)?);
    }
    Ok(tools)
}

pub(super) fn installed(tools: &Installation) -> bool {
    ["_sqlite3.", "libsqlite3.so."].iter().all(|prefix| {
        tools
            .0
            .keys()
            .any(|name| name.rsplit('/').next().unwrap().starts_with(prefix))
    })
}
