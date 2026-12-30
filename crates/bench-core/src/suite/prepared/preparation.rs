//! What a suite keeps of its prepared environment. All of it follows from the
//! digest of the record. It describes one approved build and authorizes none.
use super::{Record, lock};
use crate::suite::{
    File, Id, Refusal, Result, Sha, Tree, hash, inventory::digest, records::field, strict,
    verification::Verification,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const SOURCE: &str = "The project is not the one that was prepared. Prepare it again.";
const RUSTDOC: &str =
    "The project was prepared without rustdoc, so cargo test cannot succeed. Prepare it again.";
const DISCOVERY: &str = "The manifest, inventory, exclusions and project do not belong together. Restore the discovery behind this preparation or repeat both.";
const SERVICE: &str = "The service settings are not the ones that were prepared. Supply the settings from the preparation.";
const PACKAGES: &str = "The package archives are not the ones that were prepared. Import the packages of Cargo.lock and prepare the project again.";
const UNLISTED: &str = "The package archives are not exactly those that Cargo.lock lists. Import its packages and prepare the project again.";
const PYTHON: &str = "Grading Python APIs is not supported yet.";
const UNVERIFIED: &str = "A prepared project needs a verifier for this preparation. Review one before building the suite.";
const OTHER: &str = "The verifier belongs to another preparation. Suites cannot move to a new one yet, for example after a tool update. Prepare the project again and build a new suite.";

/// The parts of one preparation as the controller stored them. Nothing here
/// is trusted before [`Self::check`] compared it with the project.
#[derive(Clone)]
pub struct Preparation {
    pub record: Record,
    /// The exact documents of the discovery behind the record.
    pub manifest: Arc<[u8]>,
    pub inventory: Arc<[u8]>,
    pub exclusions: Arc<[u8]>,
    /// The `http-sqlite-1` document, only for a Python API.
    pub service: Option<Value>,
    /// Registry archives by file name. Empty without registry packages.
    pub packages: Tree,
}

/// The inventory record of a real project. A fixture was never discovered.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::suite) struct Inventory {
    schema_version: String,
    kind: String,
    inventory_id: String,
    snapshot_digest: Sha,
    pub(in crate::suite) vcs: Vcs,
    pub(in crate::suite) source: Source,
    pub(in crate::suite) stack: BTreeSet<Id>,
    pub(in crate::suite) exclusions_digest: Sha,
    pub(in crate::suite) history: History,
    context_index_digest: Sha,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::suite) enum Vcs {
    Git,
    Plain,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::suite) enum Source {
    Commit,
    WorkingTree,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::suite) enum History {
    Full,
    Shallow,
    None,
}

impl Record {
    /// The one Cargo.lock that names the registry packages of this build.
    pub fn lock<'a>(&self, tree: &'a Tree) -> std::result::Result<&'a File, &'static str> {
        let mut paths = self.lockfiles.keys();
        let path = paths.next().filter(|_| paths.next().is_none());
        path.filter(|path| path.rsplit('/').next() == Some("Cargo.lock"))
            .and_then(|path| tree.files().get(path))
            .ok_or("exactly one Cargo.lock")
    }
}

impl Preparation {
    /// Compare every part with the project before anything runs. `context` is
    /// the digest of the context index that this project has.
    pub(in crate::suite) fn check(
        &self,
        tree: &Tree,
        context: &str,
        verifier: Option<&Verification>,
    ) -> Result<Inventory> {
        let record = Record::read(&self.record.bytes(), &self.record.digest())?;
        let recipe = &record.recipe;
        let changed = |(path, id): (&String, &Sha)| {
            let file = tree.files().get(path);
            file.is_none_or(|file| file.digest() != &**id)
        };
        if *record.snapshot_digest != *tree.digest() || record.lockfiles.iter().any(changed) {
            return Err(Refusal::Prepared(SOURCE));
        }
        // Records of the first version did not list it.
        let has = |name: &str| record.tools.contains_key(&format!("/tools/bin/{name}"));
        if has("cargo") && !has("rustdoc") {
            return Err(Refusal::Prepared(RUSTDOC));
        }

        let manifest = strict::import(&self.manifest)?;
        let inventory: Inventory = strict::typed(&strict::import(&self.inventory)?, "inventory")?;
        if inventory.kind != "inventory" || inventory.schema_version != "1.0" {
            return Err(Refusal::Format("inventory"));
        }
        if hash(&self.manifest) != *record.manifest_digest
            || hash(&self.inventory) != field(&manifest, "artifact_digest")
            || hash(&self.exclusions) != *inventory.exclusions_digest
            || *inventory.snapshot_digest != *tree.digest()
            || *inventory.context_index_digest != *context
        {
            return Err(Refusal::Prepared(DISCOVERY));
        }

        if self.service.as_ref().map(digest).as_deref() != recipe.services_digest.as_deref() {
            return Err(Refusal::Prepared(SERVICE));
        }
        let archives = self.packages.files();
        let found = (!archives.is_empty()).then(|| self.packages.digest());
        if found != recipe.packages_digest.as_deref() {
            return Err(Refusal::Prepared(PACKAGES));
        }
        if found.is_some() {
            let locked = record.lock(tree).and_then(lock::packages);
            let locked = locked.map_err(|_| Refusal::Prepared(UNLISTED))?;
            let regular = |file: &File| !file.exec() && file.target().is_none();
            let listed = |row: &lock::Locked| {
                let file = archives.get(&row.filename());
                file.is_some_and(|file| regular(file) && file.digest() == &*row.sha256)
            };
            if archives.len() != locked.len() || !locked.iter().all(listed) {
                return Err(Refusal::Prepared(UNLISTED));
            }
        }

        // `verifier-2` only knows builds. Freezing a service with it would
        // promise grades that never looked at the service.
        if recipe.services_digest.is_some() {
            return Err(Refusal::Prepared(PYTHON));
        }
        match verifier {
            Some(pin) if *pin.prepared_digest == *record.digest() => Ok(inventory),
            Some(_) => Err(Refusal::Prepared(OTHER)),
            None => Err(Refusal::Prepared(UNVERIFIED)),
        }
    }

    /// Read the stored parts again. Only `id` is trusted, and only
    /// [`Self::check`] can tell whether they belong to the project.
    pub(in crate::suite) fn load(
        id: &str,
        packages: Tree,
        object: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<Self> {
        let mut raw = |id: &str| {
            let bytes = object(id).filter(|bytes| hash(bytes) == id);
            bytes.ok_or_else(|| Refusal::Blob(id.into()))
        };
        let record = Record::read(&raw(id)?, id)?;
        let manifest = raw(&record.manifest_digest)?;
        let inventory = raw(field(&strict::import(&manifest)?, "artifact_digest"))?;
        let exclusions = raw(field(&strict::import(&inventory)?, "exclusions_digest"))?;
        let service = record.recipe.services_digest.as_deref();
        let service = service.map(|id| strict::import(&raw(id)?)).transpose()?;
        Ok(Self {
            record,
            manifest: manifest.into(),
            inventory: inventory.into(),
            exclusions: exclusions.into(),
            service,
            packages,
        })
    }

    /// Everything that [`Self::load`] needs, apart from the archives.
    pub(in crate::suite) fn documents(&self) -> impl Iterator<Item = Arc<[u8]>> {
        let service = self.service.as_ref().map(|s| s.to_string().into_bytes());
        [&self.manifest, &self.inventory, &self.exclusions]
            .map(Arc::clone)
            .into_iter()
            .chain([self.record.bytes().into()])
            .chain(service.map(Arc::from))
    }

    pub(in crate::suite) fn archives(&self) -> Option<&BTreeMap<String, File>> {
        Some(self.packages.files()).filter(|files| !files.is_empty())
    }
}

#[cfg(test)]
mod tests;
