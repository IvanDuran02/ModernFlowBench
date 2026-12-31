//! From a discovery and an approved build to the environment of a suite.
//! The build itself is replaced. The labs run real ones.
use super::*;
use crate::{broker::Id, preflight::Inventory, prepare};
use modernflowbench_core::suite::{
    Driver, Environment, Observation, Query, Stamp,
    verification::{Probe, Verification},
};
use serde_json::{Value, json};

/// A suite only takes a toolchain that can test the project.
fn cargo(file: &Path) -> Installation {
    let mut tools = fake(file);
    tools.0.insert("/tools/bin/rustdoc".into(), file.into());
    tools
}

/// Every project builds. Nothing here asks it a question.
struct Healthy(Value);
impl Driver for Healthy {
    fn identity(&self) -> String {
        modernflowbench_core::inventory::digest(&self.0)
    }
    fn verifier(&self) -> Option<Value> {
        Some(self.0.clone())
    }
    fn observe(&mut self, _: &Tree, _: &[Query<'_>], _: u64) -> Observation {
        Observation::Answers(vec![])
    }
}

fn environment(parts: Preparation, tree: Tree) -> std::result::Result<Environment, Refusal> {
    let record = &parts.record;
    let pin = Verification::new(
        record.digest().try_into().unwrap(),
        record.snapshot_digest.clone(),
        "b".repeat(64).try_into().unwrap(),
        LIMITS,
        2,
        Probe::Executable,
        None,
    );
    let stamp = Stamp {
        namespace: "a".repeat(32).try_into().unwrap(),
        created_ms: 1,
    };
    Environment::prepared(stamp, tree, parts, &mut Healthy(json!(pin.unwrap())))
}

/// Discover, prepare with synthetic tools and hand the stored parts over.
fn handover(input: &Inventory, dir: &Path) -> (Preparation, Tree) {
    let project = input.recapture().unwrap();
    let tool = dir.join("tool");
    program(&tool);
    let mut proposal = Proposal::new(
        &project.manifest,
        project.tree.clone(),
        &["Cargo.lock".into()],
        rust::recipe("units", "/usr/bin/gcc"),
        cargo(&tool),
    )
    .unwrap();
    fs::write(dir.join("rate-1.0.0.crate"), b"data").unwrap();
    let budget = Budget {
        entries: 8,
        bytes: 1 << 20,
        idle_seconds: 3600,
    };
    let mut cache = Cache::open(&dir.join("cache"), Id::of(b"suite"), budget).unwrap();
    let fetch = cache.local(&mut proposal, dir).unwrap();
    let confirmed = fetch.digest();
    fetch.populate(&confirmed).unwrap();
    let store = Store::create(&dir.join("store")).unwrap();
    let confirmed = proposal.review().digest();
    let room = packages::roomy();
    let built = proposal.build_with(&confirmed, &store, room, |_, _, _, _| {
        Ok("c".repeat(64).try_into().unwrap())
    });
    let built = built.unwrap();
    let parts = prepare::preparation(
        built.record().clone(),
        built.service().cloned(),
        built.packages().clone(),
        &project,
    );
    (parts.unwrap(), project.tree)
}

#[test]
fn a_discovered_and_prepared_project_becomes_a_suite_environment() {
    if !discovery::isolated(false) {
        return;
    }
    let source = packages::source(&packages::locked(b"data"));
    for commit in [false, true] {
        let dir = Scratch::new();
        let root = dir.0.join("source");
        discovery::save(&source, &root);
        if commit {
            discovery::git(&root, &["init", "-q", "--template="]);
            discovery::git(&root, &["add", "."]);
            discovery::git(&root, &["commit", "-qm", "one"]);
        } else {
            // An excluded folder and an instruction file end up in the
            // documents that the suite compares.
            fs::create_dir(root.join("target")).unwrap();
            fs::write(root.join("target/old"), "").unwrap();
            fs::write(root.join("AGENTS.md"), "Be brief.").unwrap();
        }
        let input = discovery::inventory(&root, !commit);
        assert_eq!(
            input.recapture().unwrap().exclusions == b"[]",
            commit,
            "excluded folders"
        );
        let (parts, tree) = handover(&input, &dir.0);
        assert_eq!(parts.packages.files().len(), 1);
        let inventory: Value = serde_json::from_slice(&parts.inventory).unwrap();
        assert_eq!(inventory["inventory_id"], input.id);
        assert_eq!(
            inventory["source"],
            if commit { "commit" } else { "working_tree" }
        );
        environment(parts.clone(), tree.clone()).unwrap();

        // The cache was emptied, or the project went on.
        let mut empty = parts.clone();
        empty.packages = Tree::default();
        let refused = environment(empty, tree.clone()).err();
        assert!(
            matches!(refused, Some(Refusal::Prepared(why)) if why.contains("Import the packages"))
        );
        let mut files = tree.files().clone();
        files.insert("README.md".into(), File::new(false, b"later"));
        let refused = environment(parts, Tree::new(files).unwrap()).err();
        assert!(matches!(refused, Some(Refusal::Prepared(why)) if why.contains("not the one")));
    }
}

#[test]
fn a_service_is_read_against_its_project_before_a_suite_can_keep_it() {
    if !discovery::isolated(false) {
        return;
    }
    let dir = Scratch::new();
    let input = discovery::save(&http::project(), &dir.0.join("source"));
    let project = input.recapture().unwrap();
    let tool = dir.0.join("tool");
    program(&tool);
    // Preparation reaches its limit at 9 seconds in total for readiness.
    let with = |total_ms: u32| {
        let mut service = python::Service::default();
        service.readiness.total_ms = 9000;
        let mut document = service.document(&project.tree).unwrap();
        document["service"]["readiness"]["total_ms"] = json!(total_ms);
        for row in document["startup"].as_array_mut().unwrap() {
            if row[0] == "ready" {
                row[1] = json!(total_ms);
            }
        }
        let pin = modernflowbench_core::inventory::digest(&document);
        let recipe = Recipe {
            root: "api".into(),
            argv: vec!["/tools/bin/cargo".into()],
            artifact: "app.pyc".into(),
            packages_digest: None,
            services_digest: Some(pin.try_into().unwrap()),
        };
        let record = Record::new(
            format!("{:x}", Sha256::digest(&project.manifest))
                .try_into()
                .unwrap(),
            &project.tree,
            &[],
            recipe,
            cargo(&tool).inspect().unwrap().pins,
            linux::identity(),
        );
        prepare::preparation(record.unwrap(), Some(document), Tree::default(), &project)
    };
    let parts = with(9000).unwrap();
    // Everything fits, but no verifier can use a service yet.
    let refused = environment(parts, project.tree.clone()).err();
    assert!(
        matches!(refused, Some(Refusal::Prepared(why)) if why.contains("Python APIs is not supported yet"))
    );
    assert_eq!(
        with(9001).err(),
        Some(Error::Unsupported(
            "1 <= readiness attempt <= total <= 9000 ms"
        ))
    );
}
