//! Build an approved synthetic project twice with the same installed tools.
//! Neither discovery data nor a decoded record authorizes execution.
mod cache;
mod linux;
mod packages;
pub mod rust;
mod tools;

use crate::{
    suite::Store,
    supervisor::{self, Capacity},
};
pub use cache::{Budget, Cache, Usage};
pub use modernflowbench_core::suite::prepared::Recipe;
use modernflowbench_core::suite::{
    Refusal, Sha, Start, Tree,
    prepared::{LIMITS, Record},
};
pub use packages::{Fetch, Package};
use sha2::{Digest, Sha256};
use std::path::Path;
pub use tools::{Installation, Tools};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(Refusal),
    Unsupported(&'static str),
    Limit(&'static str),
    Tool(String),
    PackageSource,
    Package(String),
    Root(String),
    Approval,
    Capacity(supervisor::Error),
    Storage,
    CacheOwner,
    Sandbox,
    Build,
    Signal(u8),
    Artifact(String),
    Unstable,
}
pub type Result<T> = std::result::Result<T, Error>;

/// The controller supplies trusted paths. No program is selected through
/// a checkout, a package or a command on PATH.
impl Installation {
    fn system() -> Result<Self> {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err(Error::Unsupported("Linux x86_64"));
        }
        let mut installation = Self::default();
        for path in ["bwrap", "python3", "env", "timeout", "systemd-run"] {
            installation.host(&format!("/usr/bin/{path}"));
        }
        for name in [
            "libc.so.6",
            "libm.so.6",
            "ld-linux-x86-64.so.2",
            "libgcc_s.so.1",
        ] {
            let path = ["/usr/lib/x86_64-linux-gnu", "/usr/lib"]
                .into_iter()
                .map(|dir| format!("{dir}/{name}"))
                .find(|path| Path::new(path).is_file())
                .ok_or_else(|| Error::Tool(name.into()))?;
            installation.host(&path);
        }
        Ok(installation)
    }
}

/// Review the record before allowing these exact inputs to run.
pub struct Proposal {
    record: Record,
    tools: Tools,
    start: Start,
}

impl Proposal {
    /// The trusted caller supplies the manifest bytes and its recaptured
    /// tree. Matching the inventory to discovery belongs to the importer.
    pub fn new(
        manifest: &[u8],
        tree: Tree,
        locks: &[String],
        recipe: Recipe,
        installation: Installation,
    ) -> Result<Self> {
        if recipe.packages_digest.is_some() || recipe.services_digest.is_some() {
            return Err(Error::Unsupported("standalone builds only"));
        }
        if !recipe.root.is_empty() {
            let prefix = format!("{}/", recipe.root);
            if !tree.files().keys().any(|name| name.starts_with(&prefix)) {
                return Err(Error::Root(recipe.root));
            }
        }
        let tools = installation.inspect()?;
        let sha: Sha = format!("{:x}", Sha256::digest(manifest))
            .try_into()
            .expect("sha256");
        let record = Record::new(
            sha,
            &tree,
            locks,
            recipe,
            tools.pins.clone(),
            linux::identity(),
        )
        .map_err(Error::Invalid)?;
        Ok(Self {
            record,
            tools,
            start: Start {
                source: tree,
                home: Tree::default(),
            },
        })
    }

    #[must_use]
    pub fn review(&self) -> &Record {
        &self.record
    }

    /// The caller reserves a dedicated runner and supplies live capacity.
    /// Check the whole claim before making the first copy.
    pub fn build(self, confirmed: &str, store: &Store, capacity: Capacity) -> Result<Prepared> {
        self.build_with(confirmed, store, capacity, linux::build)
    }

    fn build_with(
        self,
        confirmed: &str,
        store: &Store,
        capacity: Capacity,
        mut run: impl FnMut(&Tools, &Path, &Path, &Recipe) -> Result<Sha>,
    ) -> Result<Prepared> {
        if confirmed != self.record.digest() {
            return Err(Error::Approval);
        }
        let claim = supervisor::Limits {
            cpu_millis: 10 * LIMITS.cpu_percent,
            ram_bytes: LIMITS.memory_bytes,
            processes: LIMITS.tasks,
            scratch_bytes: LIMITS.scratch_bytes,
            files: (self.start.source.files().len() + self.start.home.files().len()) as u64 + 1,
        };
        capacity.admit(claim).map_err(Error::Capacity)?;
        let mut build = || {
            let files = store.copy(&self.start).map_err(|_| Error::Storage)?;
            let result = files
                .source()
                .canonicalize()
                .map_err(|_| Error::Storage)
                .and_then(|source| {
                    let packages = files.home().canonicalize().map_err(|_| Error::Storage)?;
                    self.tools.check()?;
                    run(&self.tools, &source, &packages, &self.record.recipe)
                });
            drop(files);
            store.tidy().map_err(|_| Error::Storage)?;
            self.tools.check()?;
            result
        };
        let artifact = build()?;
        if build()? != artifact {
            return Err(Error::Unstable);
        }
        Ok(Prepared {
            record: self.record,
            artifact,
            packages: self.start.home,
        })
    }
}

/// Repeatable build evidence. It cannot launch a worker or award a grade.
pub struct Prepared {
    record: Record,
    artifact: Sha,
    packages: Tree,
}

impl Prepared {
    #[must_use]
    pub fn record(&self) -> &Record {
        &self.record
    }
    #[must_use]
    pub fn packages(&self) -> &Tree {
        &self.packages
    }
    #[must_use]
    pub fn artifact(&self) -> &Sha {
        &self.artifact
    }
}

#[cfg(test)]
mod tests;
