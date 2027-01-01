//! Build an approved synthetic project twice with the same installed tools.
//! Neither discovery data nor a decoded record authorizes execution.
mod cache;
pub mod discovery;
pub(crate) mod linux;
mod packages;
pub mod python;
pub mod rust;
mod tools;

use crate::{
    preflight::Snapshot,
    suite::Store,
    supervisor::{self, Capacity},
};
pub use cache::{Budget, Cache, Usage};
pub use modernflowbench_core::suite::prepared::{Limits, Recipe};
use modernflowbench_core::suite::{
    Refusal, Sha, Start, Tree,
    prepared::{LIMITS, Preparation, Record},
};
pub use packages::{Found, Package, Unusable};
pub(crate) use rust::offline::Offline;
use sha2::{Digest, Sha256};
use std::path::Path;
pub(crate) use tools::copies::Copies;
pub(crate) use tools::links;
pub use tools::{Installation, Tools};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(Refusal),
    Unsupported(&'static str),
    Limit(&'static str),
    Tool(String),
    /// The folder with the archives cannot be used, or nobody has named one.
    PackageSource,
    /// Archives that are missing or not the right ones.
    Packages(Vec<Unusable>),
    /// The right archive, but nothing here can unpack it.
    Archive(Unusable),
    Root(String),
    Approval,
    Capacity(supervisor::Error),
    Storage,
    /// Another command uses the private copies of archives.
    Busy,
    CacheOwner,
    Sandbox,
    Build,
    Service(&'static str),
    Signal(u8),
    Artifact(String),
    Unstable,
    /// Why no neutral copy of the tools can be used.
    Copies(&'static str),
    /// So many bytes are missing for a copy of the tools, or 0 if the disk was
    /// full or a quota was used up although there seemed to be room.
    Space(u64),
}
pub type Result<T> = std::result::Result<T, Error>;

/// Left for everything else on this computer while a build runs.
const RESERVE: supervisor::Limits = supervisor::Limits {
    cpu_millis: 0,
    ram_bytes: 1 << 30,
    processes: 256,
    scratch_bytes: 2 << 30,
    files: 10_000,
};

/// What a build or the unpacking of its packages may take right now.
pub(crate) fn room(free: supervisor::Limits) -> Capacity {
    Capacity {
        available: free,
        emergency: RESERVE,
        committed: supervisor::Limits::default(),
        // The service checks its own limits before it starts the sandbox.
        enforced: true,
    }
}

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
    service: Option<serde_json::Value>,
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
        let service = recipe
            .services_digest
            .as_ref()
            .map(|_| python::Service::default());
        Self::configured(manifest, tree, locks, recipe, installation, service)
    }

    /// Supply an edited service alongside its matching recipe.
    pub fn configured(
        manifest: &[u8],
        tree: Tree,
        locks: &[String],
        recipe: Recipe,
        installation: Installation,
        service: Option<python::Service>,
    ) -> Result<Self> {
        if recipe.packages_digest.is_some() {
            return Err(Error::Unsupported("packages come from Cargo.lock"));
        }
        if recipe.services_digest.is_some() && !python::installed(&installation) {
            return Err(Error::Unsupported("Python with SQLite"));
        }
        let service = service.map(|s| s.document(&tree)).transpose()?;
        if service
            .as_ref()
            .map(modernflowbench_core::inventory::digest)
            .as_deref()
            != recipe.services_digest.as_deref()
        {
            return Err(Error::Invalid(Refusal::Mismatch));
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
            service,
            start: Start {
                source: tree,
                home: Tree::default(),
            },
        })
    }

    /// The stored archives of a build belong to its limits as well.
    pub fn with_limits(mut self, limits: Limits) -> Result<Self> {
        self.record = self.record.with_limits(limits).map_err(Error::Invalid)?;
        Ok(self)
    }

    #[must_use]
    pub fn review(&self) -> &Record {
        &self.record
    }

    #[must_use]
    pub fn service(&self) -> Option<&serde_json::Value> {
        self.service.as_ref()
    }

    /// The caller reserves a dedicated runner and supplies live capacity.
    /// Check the whole claim before making the first copy.
    pub fn build(self, confirmed: &str, store: &Store, capacity: Capacity) -> Result<Prepared> {
        let service = self.service.clone();
        let limits = self.record.limits.clone();
        self.build_from(
            confirmed,
            store,
            capacity,
            |p| Offline::open(store, &p.tools, &p.record, &p.start.home, capacity),
            |tools, source, packages, recipe| {
                linux::build(tools, source, packages, recipe, service.as_ref(), &limits)
            },
        )
    }

    fn build_from<'a>(
        self,
        confirmed: &str,
        store: &'a Store,
        capacity: Capacity,
        unpack: impl FnOnce(&Self) -> Result<Offline<'a>>,
        mut run: impl FnMut(&Tools, &Path, &Offline<'_>, &Recipe) -> Result<Sha>,
    ) -> Result<Prepared> {
        let expected = self.record.recipe.packages_digest.is_some();
        if expected && self.start.home.files().is_empty() {
            return Err(Error::PackageSource);
        }
        if confirmed != self.record.digest() {
            return Err(Error::Approval);
        }
        // Both builds use the same files, like every later worker and grade.
        let packages = unpack(&self)?;
        let source = Start {
            source: self.start.source,
            home: Tree::default(),
        };
        let limits = &self.record.limits;
        let claim = packages.claim(supervisor::Limits {
            cpu_millis: 10 * limits.cpu_percent,
            ram_bytes: limits.memory_bytes,
            processes: limits.tasks,
            scratch_bytes: limits.scratch_bytes,
            files: source.source.files().len() as u64 + 1,
        });
        capacity.admit(claim).map_err(Error::Capacity)?;
        let mut build = || {
            let files = store.copy(&source).map_err(|_| Error::Storage)?;
            let result = files
                .source()
                .canonicalize()
                .map_err(|_| Error::Storage)
                .and_then(|source| {
                    self.tools.check()?;
                    packages.check()?;
                    run(&self.tools, &source, &packages, &self.record.recipe)
                });
            drop(files);
            store.tidy().map_err(|_| Error::Storage)?;
            self.tools.check()?;
            packages.check()?;
            result
        };
        let artifact = build()?;
        if build()? != artifact {
            return Err(Error::Unstable);
        }
        Ok(Prepared {
            record: self.record,
            artifact,
            source: source.source,
            packages: self.start.home,
            service: self.service,
        })
    }
}

/// Repeatable build evidence. It cannot launch a worker or award a grade.
pub struct Prepared {
    record: Record,
    artifact: Sha,
    source: Tree,
    packages: Tree,
    service: Option<serde_json::Value>,
}

impl Prepared {
    #[must_use]
    pub fn source(&self) -> &Tree {
        &self.source
    }
    #[must_use]
    pub fn record(&self) -> &Record {
        &self.record
    }
    #[must_use]
    pub fn service(&self) -> Option<&serde_json::Value> {
        self.service.as_ref()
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

/// What a suite keeps of an approved build and the discovery behind it. The
/// stored parts are enough, so this also works after a restart. The service is
/// read against the project again. The suite compares everything else itself.
pub fn preparation(
    record: Record,
    service: Option<serde_json::Value>,
    packages: Tree,
    project: &Snapshot,
) -> Result<Preparation> {
    if let (Some(document), Some(pin)) = (&service, &record.recipe.services_digest) {
        python::Service::read(document, &project.tree, pin)?;
    }
    Ok(Preparation {
        record,
        manifest: project.manifest.as_slice().into(),
        inventory: project.inventory.as_slice().into(),
        exclusions: project.exclusions.as_slice().into(),
        service,
        packages,
    })
}

#[cfg(test)]
pub(crate) mod tests;
