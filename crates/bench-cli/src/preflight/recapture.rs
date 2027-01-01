//! Reproduce discovery from its private binding. Never fall back to today's HEAD.
use super::*;
use modernflowbench_core::suite::Tree;

const CHANGED: Problem = Problem(
    "inventory_changed",
    "Restore the original inventory, source and policy or run discovery again.",
);

/// The recaptured project with the exact private documents of its discovery.
pub struct Snapshot {
    pub manifest: Vec<u8>,
    pub inventory: Vec<u8>,
    pub exclusions: Vec<u8>,
    pub tree: Tree,
    pub selection: Value,
    pub stack: Value,
    pub excluded: usize,
}

impl Inventory {
    pub fn recapture(&self) -> Result<Snapshot> {
        self.recapture_naming(&mut Vec::new())
    }

    /// Also give the names of the files with open sensitive matches. Private
    /// state only has their checksums.
    pub fn recapture_naming(&self, open: &mut Vec<String>) -> Result<Snapshot> {
        if !self.root.is_absolute()
            || !self.id.strip_prefix("inventory_").is_some_and(|s| {
                s.len() == 32
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        {
            return Err(CHANGED);
        }
        let root = source::Root::open(&self.root)?;
        let state = state_root(&root.path, false)?.ok_or(STATE)?;
        let saved = source::Root::open(&state.join(&self.id))?;
        let bytes = saved.read("manifest.json", 4096)?;
        if hash(&bytes) != self.manifest_digest {
            return Err(CHANGED);
        }
        let record: Value = serde_json::from_slice(&bytes).map_err(|_| CHANGED)?;
        let detail = saved.read("discovery.json", 32 << 20)?;
        if !record["blobs"]
            .as_array()
            .is_some_and(|a| a.contains(&json!(hash(&detail))))
        {
            return Err(CHANGED);
        }
        let info: Value = serde_json::from_slice(&detail).map_err(|_| CHANGED)?;
        let selection = &info["selection"];
        let working = selection["source"] == "working_tree";
        let revision = if working {
            None
        } else {
            git::dependencies()?;
            Some(selection["revision"].as_str().ok_or(CHANGED)?.to_owned())
        };
        let req = Request {
            root: root.path.clone(),
            working,
            revision,
            interactive: false,
            doctor: false,
        };
        let (_, _stage, mut scan, meta) = capture(&req, &root, &state, true)?;
        let files = scan.retained.take().expect("retained scan");
        let excluded = scan.excluded.len();
        let producer = scan.producer();
        let (mut inv, blobs, _) = scan.finish(&meta, root.exists(".git")?)?;
        inv["inventory_id"] = json!(self.id);
        let mut hashes = Vec::new();
        let mut exclusions = Vec::new();
        for (name, text) in blobs {
            let same = if name == "discovery.json" {
                text.as_bytes() == detail
            } else {
                saved.read(name, 32 << 20)? == text.as_bytes()
            };
            if !same {
                return Err(CHANGED);
            }
            hashes.push(hash(text.as_bytes()));
            if name == "exclusions.json" {
                exclusions = text.into_bytes();
            }
        }
        let inventory = inv.to_string().into_bytes();
        let created = record["created_ms"].as_u64().ok_or(CHANGED)?;
        if manifest(producer, created.into(), &inv, hashes).as_bytes() != bytes
            || saved.read("inventory.json", 65536)? != inventory
        {
            return Err(CHANGED);
        }
        let matches = &info["sensitive_review"]["open"];
        if *matches != json!([]) {
            let found = |name: &String| {
                let id = json!(hash(name.as_bytes()));
                let mut matches = matches.as_array().into_iter().flatten();
                matches.any(|entry| entry["path"] == id)
            };
            open.extend(files.into_keys().filter(found));
            return Err(Problem(
                "sensitive_review",
                "These files look like they hold a secret. docs/preflight.md says under \"Sensitive files\" how to confirm that they do not. Otherwise remove them. Then run bench discover again.",
            ));
        }
        if ["submodules", "lfs_pointers"]
            .iter()
            .any(|key| !info["indicators"][key].is_null())
        {
            return Err(Problem(
                "external_input",
                "Select a self-contained root without submodules or LFS pointers.",
            ));
        }
        let tree = Tree::new(files).map_err(|_| {
            Problem(
                "source_tree",
                "Include all link targets and use suite-compatible paths.",
            )
        })?;
        if inv["snapshot_digest"] != tree.digest() {
            return Err(CHANGED);
        }
        Ok(Snapshot {
            tree,
            manifest: bytes,
            inventory,
            exclusions,
            selection: meta,
            stack: inv["stack"].take(),
            excluded,
        })
    }
}
