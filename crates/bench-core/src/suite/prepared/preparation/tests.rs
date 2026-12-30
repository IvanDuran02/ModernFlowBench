use super::*;
use crate::suite::{
    Driver, Locked, Observation, Outside, Query, Suite,
    fixture::{Fixture, Offers, Prepared, SEED, archives, cargo_lock, request, setup},
    inventory,
};
use serde_json::json;

fn sha(text: &[u8]) -> Sha {
    hash(text).try_into().unwrap()
}

/// The reason, and proof that nothing was built before it.
fn refusal(prepared: &Prepared) -> Option<Refusal> {
    let mut driver = Offers::new(prepared.pin.clone());
    let found = prepared.environment(&mut driver).err();
    assert_eq!(driver.builds, if found.is_some() { 0 } else { 2 });
    found
}

fn reason(prepared: &Prepared) -> &'static str {
    match refusal(prepared) {
        Some(Refusal::Prepared(reason)) => reason,
        other => panic!("{other:?}"),
    }
}

fn of(project: impl Fn(&mut Fixture), origin: &Value, files: BTreeMap<String, File>) -> Prepared {
    let mut fixture = Fixture::load();
    project(&mut fixture);
    Prepared::of(fixture, origin, files, None)
}
fn commit() -> Value {
    json!({"vcs":"git","source":"commit","history":"full"})
}

/// Change a stored suite and every digest above its index.
fn reopened(suite: &Suite, change: impl FnOnce(&mut Value)) -> Result<Suite> {
    let mut objects: BTreeMap<_, _> = suite
        .objects()
        .iter()
        .map(|(id, bytes)| (id.to_owned(), bytes.to_vec()))
        .collect();
    let read = |objects: &BTreeMap<_, Vec<u8>>, id: &Value| -> Value {
        serde_json::from_slice(&objects[id.as_str().unwrap()]).unwrap()
    };
    let mut record = read(&objects, &json!(suite.digest()));
    let mut rejections = read(&objects, &record["rejections_digest"]);
    let mut index = read(&objects, &rejections["index_digest"]);
    change(&mut index);
    let mut write = |value: &Value| {
        let bytes = value.to_string().into_bytes();
        objects.insert(hash(&bytes), bytes.clone());
        hash(&bytes)
    };
    rejections["index_digest"] = json!(write(&index));
    record["rejections_digest"] = json!(write(&rejections));
    let id = write(&record);
    Suite::reopen(&id, |id| objects.get(id).cloned())
}

#[test]
fn a_prepared_suite_keeps_every_part_and_reopens() {
    let prepared = Prepared::load();
    let suite = prepared.suite().unwrap();
    let objects = suite.objects();
    let object = |id: &str| objects.get(id).map(<[u8]>::to_vec);
    let again = Suite::reopen(suite.digest(), object).unwrap();
    assert!(again.objects() == objects);
    let parts = again.preparation().unwrap();
    assert_eq!(parts.record, prepared.parts.record);
    assert_eq!(parts.manifest, prepared.parts.manifest);
    assert_eq!(parts.inventory, prepared.parts.inventory);
    assert_eq!(parts.exclusions, prepared.parts.exclusions);
    assert_eq!(parts.packages, prepared.parts.packages);
    let (tree, pin) = again.verifier_inputs().unwrap();
    assert_eq!(tree, &prepared.fixture.tree().unwrap());
    assert_eq!(pin, &prepared.pin);
    // A lost or damaged part is named, including each archive.
    for (id, bytes) in objects.iter() {
        for instead in [None, Some([bytes, b" "].concat())] {
            let bad = Suite::reopen(suite.digest(), |other| {
                if other == id {
                    instead.clone()
                } else {
                    object(other)
                }
            });
            assert_eq!(bad.err(), Some(Refusal::Blob(id.into())));
        }
    }
    // A suite without a preparation does not claim one.
    let plain = Fixture::load().suite(&mut crate::suite::fixture::Parcel);
    assert!(plain.unwrap().preparation().is_none());
}

/// A pinned verifier that gives this answer to the calls with these numbers.
struct Reason<'a>(Offers, &'a [usize], &'a Observation);

impl Driver for Reason<'_> {
    fn identity(&self) -> String {
        self.0.identity()
    }
    fn verifier(&self) -> Option<Value> {
        self.0.verifier()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        let seen = self.0.observe(tree, queries, seed);
        if self.1.contains(&self.0.builds) {
            self.2.clone()
        } else {
            seen
        }
    }
}

/// Only a grade by a pinned verifier keeps a reason. The suite and the plan
/// have the same verifier, but the same bytes as without a reason.
#[test]
fn a_reason_never_enters_a_prepared_suite_or_its_plan() {
    let prepared = Prepared::load();
    let components = prepared.fixture.0["components"].to_string();
    let driver = |calls, what| Reason(Offers::new(prepared.pin.clone()), calls, what);
    let suite = |calls, what| {
        let (manifest, blobs) = prepared.fixture.manifest();
        let mut driver = driver(calls, what);
        let cases = prepared
            .environment(&mut driver)?
            .import(manifest.to_string().as_bytes(), |id| blobs.get(id).cloned())?;
        cases.validate(&mut driver, SEED)?.freeze()
    };
    let missing = &Observation::Unresolved("ghost".into());
    // Two calls each check the project, run it unchanged and run the partial
    // solution. The next one is about a correct solution.
    for (what, plain) in [
        (&Observation::Unlinked, &Observation::Lost),
        (
            &Observation::Outside(Outside::Processors(42)),
            &Observation::Lost,
        ),
        (missing, &Observation::Broken),
    ] {
        let (told, plain) = (suite(&[7], what).unwrap(), suite(&[7], plain).unwrap());
        assert!(told.rejected().iter().any(|row| row.detail.is_some()));
        assert!(told.objects() == plain.objects());
    }
    // A plan leaves out a task that cannot build with the setup of an arm.
    // After each such build the unchanged project is built again.
    let plan = |what| {
        let mut driver = driver(&[1, 3], what);
        let suite = prepared.suite().unwrap();
        let draft = suite
            .propose(components.as_bytes(), request(), &mut driver)
            .unwrap();
        assert!(!draft.excluded().is_empty());
        let id = draft.digest().to_owned();
        draft.lock(&id).unwrap()
    };
    let (told, plain) = (plan(missing), plan(&Observation::Broken));
    assert!(told.objects() == plain.objects());
}

#[test]
fn records_and_plans_name_the_real_project_instead_of_a_synthetic_one() {
    let namespace = Fixture::load().0["namespace"].clone();
    let kind = |suite: &Suite, kind: &str| -> Value {
        let documents = suite.objects().iter();
        let mut documents = documents.filter_map(|(_, b)| serde_json::from_slice::<Value>(b).ok());
        let own = format!("{kind}_{}", namespace.as_str().unwrap());
        documents
            .find(|d| d["kind"] == kind && d[format!("{kind}_id")] == own)
            .unwrap()
    };
    let working = json!({"vcs":"plain","source":"working_tree","history":"none"});
    for origin in [commit(), working] {
        let prepared = of(|_| (), &origin, BTreeMap::new());
        let suite = prepared.suite().unwrap();
        let inventory = kind(&suite, "inventory");
        for (field, value) in origin.as_object().unwrap() {
            assert_eq!(&inventory[field], value);
        }
        assert_eq!(inventory["stack"], prepared.fixture.0["stack"]);
        assert_eq!(
            inventory["exclusions_digest"],
            hash(&prepared.parts.exclusions)
        );
        let environment = kind(&suite, "environment");
        assert_eq!(environment["recipe_digest"], prepared.parts.record.digest());
        assert_eq!(environment["resource"], "other");
        assert_eq!(environment["isolation"], "restricted");
    }

    let draft = Prepared::load().propose(request()).unwrap();
    assert_eq!(draft.review()["policy"]["resource"], "other");
    let id = draft.digest().to_owned();
    let objects = draft.lock(&id).unwrap().objects();
    let plan: Value = serde_json::from_slice(objects.get(&id).unwrap()).unwrap();
    for arm in plan["arms"].as_array().unwrap() {
        assert_eq!(arm["isolation"], "restricted");
    }
    let plan = Locked::reopen(&id, |id| objects.get(id).map(<[u8]>::to_vec)).unwrap();
    assert_eq!(plan.preparation().unwrap().packages.files(), &archives());
}

#[test]
fn a_cargo_project_needs_rustdoc_for_its_own_tests() {
    let without = |names: &[&str]| {
        let mut prepared = of(|_| (), &commit(), BTreeMap::new());
        let record = &mut prepared.parts.record;
        let tool = record.tools["/tools/bin/cargo"].clone();
        for name in names {
            record.tools.remove(&format!("/tools/bin/{name}"));
        }
        // Another build tool has nothing to do with it.
        if names.contains(&"cargo") {
            record.recipe.argv = vec!["/usr/bin/cc".into()];
            record.tools.insert("/usr/bin/cc".into(), tool);
        }
        prepared.pin = prepared.verifier(2);
        prepared
    };
    assert_eq!(refusal(&without(&[])), None);
    assert_eq!(reason(&without(&["rustdoc"])), RUSTDOC);
    assert_eq!(refusal(&without(&["rustdoc", "cargo"])), None);
}

#[test]
fn another_source_is_refused_before_the_first_build() {
    let prepared = Prepared::load();
    assert_eq!(refusal(&prepared), None);
    let mut next = prepared.clone();
    next.fixture.0["project"]["README.md"] = json!("next commit");
    assert_eq!(reason(&next), SOURCE);

    // The same bytes in another mode are another project.
    let tree = prepared.fixture.tree().unwrap();
    let mut files = tree.files().clone();
    let file = files["src/parcel.c"].bytes().to_vec();
    files.insert("src/parcel.c".into(), File::new(true, &file));
    let mut driver = Offers::new(prepared.pin.clone());
    let changed = crate::suite::Environment::prepared(
        setup().stamp,
        Tree::new(files).unwrap(),
        prepared.parts.clone(),
        &mut driver,
    );
    assert_eq!(changed.err(), Some(Refusal::Prepared(SOURCE)));

    // A record can also contradict itself.
    for path in ["Cargo.lock", "other/Cargo.lock"] {
        let mut bad = prepared.clone();
        let locks = &mut bad.parts.record.lockfiles;
        locks.insert(path.into(), sha(b"another lock"));
        bad.pin = bad.verifier(2);
        assert_eq!(reason(&bad), SOURCE);
    }
    let mut bad = prepared;
    bad.parts.record.limits.tasks = 7;
    assert_eq!(refusal(&bad), Some(Refusal::Format("prepared environment")));
}

#[test]
fn discovery_documents_have_to_follow_from_the_record() {
    let good = Prepared::load();
    // Store a changed inventory consistently, up to a new record and verifier.
    let discovered = |change: &dyn Fn(&mut Value)| {
        let mut prepared = good.clone();
        let parts = &mut prepared.parts;
        let mut inventory: Value = serde_json::from_slice(&parts.inventory).unwrap();
        change(&mut inventory);
        let mut manifest: Value = serde_json::from_slice(&parts.manifest).unwrap();
        manifest["artifact_digest"] = json!(inventory::digest(&inventory));
        parts.inventory = inventory.to_string().as_bytes().into();
        parts.manifest = manifest.to_string().as_bytes().into();
        parts.record.manifest_digest = sha(&parts.manifest);
        prepared.pin = prepared.verifier(2);
        prepared
    };
    assert_eq!(refusal(&discovered(&|_| ())), None);
    for (field, value) in [
        ("snapshot_digest", hash(b"other")),
        ("context_index_digest", hash(b"other")),
        ("exclusions_digest", hash(b"other")),
    ] {
        let bad = discovered(&|inventory| inventory[field] = json!(value));
        assert_eq!(reason(&bad), DISCOVERY, "{field}");
    }
    for (field, value) in [
        ("source", json!("fixture")),
        ("vcs", json!("other")),
        ("history", json!(null)),
        ("stack", json!(["Not an identifier"])),
        ("kind", json!("environment")),
        ("schema_version", json!("2.0")),
        ("extra", json!(1)),
    ] {
        let bad = discovered(&|inventory| inventory[field] = value.clone());
        assert_eq!(refusal(&bad), Some(Refusal::Format("inventory")), "{field}");
    }
    // The same inventory in another manifest.
    let mut later = good.clone();
    let text = String::from_utf8(later.parts.manifest.to_vec()).unwrap();
    let text = text.replace("\"created_ms\":2", "\"created_ms\":3");
    later.parts.manifest = text.as_bytes().into();
    assert_eq!(reason(&later), DISCOVERY);
    // Each document alone belongs to another discovery of the same project.
    let other = discovered(&|inventory| {
        inventory["inventory_id"] = json!(format!("inventory_{}", "f".repeat(32)));
    });
    for part in 0..3 {
        let mut bad = good.clone();
        match part {
            0 => bad.parts.manifest = other.parts.manifest.clone(),
            1 => bad.parts.inventory = other.parts.inventory.clone(),
            _ => bad.parts.exclusions = b"[]".as_slice().into(),
        }
        assert_eq!(reason(&bad), DISCOVERY);
    }
}

#[test]
fn a_service_has_to_match_and_cannot_be_graded_yet() {
    let service = json!({"format":"http-sqlite-1"});
    let mut api = Prepared::of(
        Fixture::load(),
        &commit(),
        BTreeMap::new(),
        Some(service.clone()),
    );
    // Say so even if there is no verifier at all.
    assert_eq!(reason(&api), PYTHON);
    assert!(PYTHON.contains("Python APIs is not supported yet"));
    api.pin = json!({"format":"verifier-1"});
    assert_eq!(reason(&api), PYTHON);
    // All of it comes back from the stored documents.
    let documents = api.parts.documents().map(|d| (hash(&d), d.to_vec()));
    let documents: BTreeMap<_, _> = documents.collect();
    let id = api.parts.record.digest();
    let mut object = |id: &str| documents.get(id).cloned();
    let again = Preparation::load(&id, Tree::default(), &mut object).unwrap();
    assert_eq!(again.record, api.parts.record);
    assert_eq!(again.service.as_ref(), Some(&service));
    api.parts.service = Some(json!({"format":"http-sqlite-1", "seed":""}));
    assert_eq!(reason(&api), SERVICE);
    api.parts.service = None;
    assert_eq!(reason(&api), SERVICE);
    let mut library = Prepared::load();
    library.parts.service = Some(service);
    assert_eq!(reason(&library), SERVICE);
}

#[test]
fn archives_are_exactly_those_that_cargo_lock_lists() {
    let good = Prepared::load();
    let with = |change: &dyn Fn(&mut BTreeMap<String, File>)| {
        let mut files = archives();
        change(&mut files);
        files
    };
    let extra = with(&|files| {
        files.insert("late-3.0.0.crate".into(), File::new(false, b"late"));
    });
    let fewer = with(&|files| {
        files.remove("zone-0.2.1.crate");
    });
    let other = with(&|files| {
        files.insert("zone-0.2.1.crate".into(), File::new(false, b"other"));
    });
    let renamed = with(&|files| {
        let file = files.remove("zone-0.2.1.crate").unwrap();
        files.insert("zone-0.2.2.crate".into(), file);
    });
    let runnable = with(&|files| {
        files.insert("zone-0.2.1.crate".into(), File::new(true, b"zone-0.2.1"));
    });
    let linked = with(&|files| {
        files.insert("zone-0.2.1.crate".into(), File::link("rate-1.0.0.crate"));
    });
    let none = BTreeMap::new();
    let listed = |fixture: &mut Fixture| {
        fixture.0["project"]["Cargo.lock"] = json!(cargo_lock(&archives()));
    };
    for files in [&extra, &fewer, &other, &renamed, &runnable, &linked, &none] {
        // The record still names the original set, as after a cleaned cache.
        let mut bad = good.clone();
        bad.parts.packages = Tree::new(files.clone()).unwrap();
        assert_eq!(reason(&bad), PACKAGES);
        // The record names this set, but Cargo.lock does not.
        if !files.is_empty() {
            let bad = of(listed, &commit(), files.clone());
            assert_eq!(reason(&bad), UNLISTED);
        }
    }
    // Neither a program nor a link passes for an archive with the same bytes.
    let mut target = with(&|files| {
        files.insert("zone-0.2.1.crate".into(), File::link("rate-1.0.0.crate"));
    });
    let set = |files: &BTreeMap<String, File>| {
        let text = cargo_lock(files);
        move |fixture: &mut Fixture| fixture.0["project"]["Cargo.lock"] = json!(text)
    };
    assert_eq!(
        reason(&of(set(&target), &commit(), target.clone())),
        UNLISTED
    );
    let regular = File::new(false, b"rate-1.0.0.crate");
    target.insert("zone-0.2.1.crate".into(), regular);
    assert_eq!(refusal(&of(set(&target), &commit(), target)), None);
    // A build without registry packages has none, and no digest for them.
    let mut plain = of(|_| (), &commit(), BTreeMap::new());
    assert_eq!(refusal(&plain), None);
    plain.parts.record.recipe.packages_digest = Some(sha(b"{}"));
    plain.pin = plain.verifier(2);
    assert_eq!(reason(&plain), PACKAGES);

    // There has to be one Cargo.lock that this build can read.
    assert_eq!(reason(&of(|_| (), &commit(), archives())), UNLISTED);
    for text in ["version = 5\n".into(), cargo_lock(&archives()) + "[patch]"] {
        let set = |fixture: &mut Fixture| fixture.0["project"]["Cargo.lock"] = json!(text);
        assert_eq!(reason(&of(set, &commit(), archives())), UNLISTED);
    }
    let mut two = good.clone();
    let record = &mut two.parts.record;
    let readme = two.fixture.tree().unwrap().files()["README.md"]
        .digest()
        .to_owned();
    record
        .lockfiles
        .insert("README.md".into(), readme.clone().try_into().unwrap());
    two.pin = two.verifier(2);
    assert_eq!(reason(&two), UNLISTED);
    // The same text under another name is not the one that Cargo reads.
    let copied = |fixture: &mut Fixture| {
        let project = &mut fixture.0["project"];
        project["copy.lock"] = json!(cargo_lock(&archives()));
    };
    let mut copy = of(copied, &commit(), archives());
    let id = sha(cargo_lock(&archives()).as_bytes());
    copy.parts.record.lockfiles = [("copy.lock".to_owned(), id)].into();
    copy.pin = copy.verifier(2);
    assert_eq!(reason(&copy), UNLISTED);
}

#[test]
fn the_verifier_has_to_name_the_same_preparation() {
    let good = Prepared::load();
    let mut none = good.clone();
    none.pin = json!({"format":"verifier-1"});
    assert_eq!(reason(&none), UNVERIFIED);

    // The same source, built with other limits.
    let mut more = good.clone();
    more.parts.record.limits.tasks = 64;
    let mut other = good.clone();
    other.pin = more.verifier(2);
    assert_eq!(reason(&other), OTHER);
    more.pin = more.verifier(2);
    assert_eq!(refusal(&more), None);

    let mut elsewhere = good.clone();
    elsewhere.pin["snapshot_digest"] = json!(hash(b"other"));
    assert_eq!(refusal(&elsewhere), Some(Refusal::Mismatch));

    // Without a preparation the same pin freezes a suite as before.
    let mut fixture = good.fixture.clone();
    let mut driver = Offers::new(good.pin.clone());
    let suite = fixture.suite(&mut driver).unwrap();
    assert!(suite.preparation().is_none());
    fixture.0["project"]["README.md"] = json!("changed");
    assert!(fixture.suite(&mut driver).is_err());
}

#[test]
fn a_stored_preparation_cannot_be_dropped_added_or_bent() {
    let suite = Prepared::load().suite().unwrap();
    let format = |change: &dyn Fn(&mut Value)| {
        assert_eq!(
            reopened(&suite, change).err(),
            Some(Refusal::Format("suite"))
        );
    };
    assert!(reopened(&suite, |_| ()).is_ok());
    format(&|index| index["format"] = json!("frozen-suite-1"));
    format(&|index| index["prepared"] = json!(null));
    format(&|index| index["prepared"]["service"] = json!(null));
    format(&|index| index["prepared"]["packages"] = json!(null));
    format(&|index| index["prepared"]["packages"] = json!({}));
    format(&|index| index["recipe"] = json!({"profile":"release"}));
    format(&|index| index["verifier"] = json!({"format":"verifier-1"}));

    let without = |field: &'static str| {
        move |index: &mut Value| {
            index.as_object_mut().unwrap().remove(field);
        }
    };
    format(&without("verifier"));

    let prepared = |change: &dyn Fn(&mut Value)| match reopened(&suite, change).err() {
        Some(Refusal::Prepared(reason)) => reason,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        prepared(&|index| {
            let packages = index["prepared"]["packages"].as_object_mut().unwrap();
            packages.remove("rate-1.0.0.crate");
        }),
        PACKAGES
    );
    // A link is stored in another way, so nothing can mistake one for a file.
    assert_eq!(
        prepared(&|index| {
            let row = &mut index["prepared"]["packages"]["rate-1.0.0.crate"];
            *row = json!({"exec":true,"digest":row["digest"]});
        }),
        PACKAGES
    );
    // The rebuilt records differ from the stored ones.
    assert!(matches!(
        reopened(&suite, without("prepared")).err(),
        Some(Refusal::Blob(_))
    ));
    assert_eq!(
        reopened(&suite, |index| index["stack"] = json!([])).err(),
        Some(Refusal::Mismatch)
    );
    // This build has no reader for that verifier. The suite is not damaged.
    assert_eq!(
        reopened(&suite, |index| index["verifier"]["format"] =
            json!("verifier-3"))
        .err(),
        Some(Refusal::Verifier("verifier-3".into()))
    );
}

#[test]
fn a_recheck_keeps_the_preparation_and_refuses_another_one() {
    let prepared = Prepared::load();
    let suite = prepared.suite().unwrap();
    let mut patient = Offers::new(prepared.verifier(3));
    let checked = suite.recheck(setup().stamp, &mut patient).unwrap();
    assert_ne!(checked.digest(), suite.digest());
    let parts = checked.preparation().unwrap();
    assert_eq!(parts.record, prepared.parts.record);
    assert_eq!(parts.packages, prepared.parts.packages);

    // A tool update produces another record and verifier. Nothing is built,
    // and the old suite still opens.
    let mut updated = prepared.clone();
    let tools = &mut updated.parts.record.tools;
    tools.get_mut("/tools/bin/cargo").unwrap().sha256 = sha(b"new tool");
    let mut driver = Offers::new(updated.verifier(2));
    assert_eq!(
        suite.recheck(setup().stamp, &mut driver).err(),
        Some(Refusal::Prepared(OTHER))
    );
    assert_eq!(driver.builds, 0);
    assert!(OTHER.contains("tool update"));
    assert!(reopened(&suite, |_| ()).is_ok());
}

#[test]
fn a_file_that_an_arm_lacks_excludes_tasks_of_a_prepared_project() {
    // This build does not need the README that the bare arm lacks.
    let prepared = Prepared::load();
    let draft = prepared.propose(request()).unwrap();
    let excluded: BTreeMap<_, _> = draft
        .excluded()
        .iter()
        .map(|e| (&*e.task_id, e.reason))
        .collect();
    assert_eq!(
        json!(excluded),
        prepared.fixture.0["expected"]["excluded_with_bare"]
    );

    // This one embeds it, so no arm gets any of these tasks.
    let mut fixture = Fixture::load();
    let source = fixture.0["project"]["src/parcel.c"].as_str().unwrap();
    let source = source.replace("#if __has_embed(\"../README.md\")\n", "");
    fixture.0["project"]["src/parcel.c"] = json!(source.replacen("#endif\n", "", 1));
    let mut prepared = Prepared::of(fixture, &commit(), BTreeMap::new(), None);
    let Some(Refusal::NoContrast(lost)) = prepared.propose(request()).err() else {
        panic!("no task can run in the bare arm");
    };
    let broken = lost.iter().filter(|e| e.reason == "build_break");
    let broken: Vec<_> = broken.map(|e| (&*e.task_id, e.arm_id.as_deref())).collect();
    assert_eq!(broken, ["bulk", "heavy", "zero"].map(|t| (t, Some("bare"))));

    // Declaring it essential keeps it, and every task, in every arm.
    prepared.fixture.component("readme")["state"] = json!("essential");
    let draft = prepared.propose(request()).unwrap();
    assert!(draft.excluded().is_empty());
    let id = draft.digest().to_owned();
    let plan = draft.lock(&id).unwrap();
    let bare = plan.start("bare").unwrap();
    assert!(bare.source.files().contains_key("README.md"));
}
