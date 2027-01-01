//! The synthetic parcel project from `fixture.json`, with an in-process driver
//! that imitates its C build. Nothing here runs project code.
pub use super::plan::{legacy_plan, totals_plan};
pub use super::run::legacy_trial;
use super::{
    Cases, Config, Draft, Driver, Environment, File, Id, Locked, Observation, Proof, Query, Report,
    Request, Result, Run, Setup, Stamp, Suite, Tree, Trial, context, hash,
    inventory::digest,
    prepared::{LIMITS, Preparation, Recipe, Record, Tool},
    tree::{Content, Patch},
    verification::{Probe, Verification},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Shared by the environment, the controls and the preflight.
pub const SEED: u64 = 7;

/// Tests change this document first. Blob digests are computed when it is used.
#[derive(Clone)]
pub struct Fixture(pub Value);

impl Fixture {
    #[must_use]
    pub fn load() -> Self {
        Self(serde_json::from_str(include_str!("fixture.json")).expect("fixture"))
    }
    fn get<T: DeserializeOwned>(&self, field: &str) -> T {
        T::deserialize(&self.0[field]).expect("fixture field")
    }
    /// The part of the case for `task` named `candidate`, `prompt`, `oracle`
    /// or `solutions`.
    pub fn case(&mut self, task: &str, part: &str) -> &mut Value {
        let cases = self.0["cases"].as_array_mut().expect("cases");
        let case = cases
            .iter_mut()
            .find(|case| case["candidate"]["task_id"] == task);
        &mut case.expect("task")[part]
    }
    pub fn tree(&self) -> Result<Tree> {
        let files: BTreeMap<String, String> = self.get("project");
        let file = |(path, text): (String, String)| (path, File::new(false, text.as_bytes()));
        let mut files: BTreeMap<_, _> = files.into_iter().map(file).collect();
        if let Some(links) = self.0.get("links") {
            let links: BTreeMap<String, String> =
                serde_json::from_value(links.clone()).expect("links");
            for (path, target) in links {
                assert!(files.insert(path, File::link(&target)).is_none());
            }
        }
        Tree::new(files)
    }
    /// The case manifest and the blobs it refers to.
    #[must_use]
    pub fn manifest(&self) -> (Value, BTreeMap<String, Vec<u8>>) {
        let mut blobs = BTreeMap::new();
        let mut records = Vec::new();
        for case in self.0["cases"].as_array().expect("cases") {
            let mut record = case["candidate"].clone();
            for (field, bytes) in [
                (
                    "prompt_digest",
                    case["prompt"].as_str().unwrap_or_default().into(),
                ),
                ("oracle_digest", case["oracle"].to_string()),
                ("reference_digest", case["solutions"].to_string()),
            ] {
                record[field] = json!(hash(bytes.as_bytes()));
                blobs.insert(hash(bytes.as_bytes()), bytes.into_bytes());
            }
            records.push(record);
        }
        (records.into(), blobs)
    }
    #[must_use]
    pub fn stamp(&self) -> Stamp {
        let stamp = json!({"namespace":self.0["namespace"],"created_ms":self.0["created_ms"]});
        serde_json::from_value(stamp).expect("stamp")
    }
    pub fn environment(&self, driver: &mut dyn Driver) -> Result<Environment> {
        Environment::synthetic(
            self.stamp(),
            self.tree()?,
            self.get::<Vec<Id>>("stack").into_iter().collect(),
            self.get("recipe"),
            driver,
        )
    }
    pub fn import(&self, driver: &mut dyn Driver) -> Result<Cases> {
        let (manifest, blobs) = self.manifest();
        let environment = self.environment(driver)?;
        environment.import(manifest.to_string().as_bytes(), |id| blobs.get(id).cloned())
    }
    pub fn suite(&self, driver: &mut dyn Driver) -> Result<Suite> {
        self.import(driver)?.validate(driver, SEED)?.freeze()
    }
    pub fn propose(&self, request: Request, driver: &mut dyn Driver) -> Result<Draft> {
        let components = self.0["components"].to_string();
        let suite = self.suite(driver)?;
        suite.propose(components.as_bytes(), request, driver)
    }

    /// One row of the component document.
    pub fn component(&mut self, id: &str) -> &mut Value {
        let rows = self.0["components"]["components"].as_array_mut();
        let mut rows = rows.expect("components").iter_mut();
        rows.find(|row| row["component_id"] == id)
            .expect("component")
    }
    /// Record the example trials. The plan needs three repetitions.
    pub fn trials(&self, plan: &Locked, run: &Run) -> Result<Vec<Trial>> {
        let trials = self.0["trials"].as_array().expect("trials").iter();
        let trial = |trial: &Value| {
            let field = |name: &str| trial[name].clone();
            let places = plan.schedule();
            let cell = places
                .iter()
                .position(|place| json!(place) == trial["place"]);
            let cell = cell.expect("place");
            let changes: Option<BTreeMap<_, Option<Content>>> =
                serde_json::from_value(field("changes")).expect("changes");
            let start = &plan.start(&places[cell].arm_id).expect("arm").source;
            let left = changes.map(|files| Patch::decode(&files)?.apply(start));
            let report = Report {
                attempt: serde_json::from_value(field("attempt")).expect("attempt"),
                cell,
                end: serde_json::from_value(field("end")).expect("end"),
                detail: serde_json::from_value(field("detail")).expect("detail"),
                duration_ms: trial["duration_ms"].as_u64(),
                paused_ms: trial["paused_ms"].as_u64(),
                omitted: (left.is_some() && plan.generated_dirs().is_some())
                    .then(|| serde_json::from_value(field("omitted")).expect("output totals")),
                operations: serde_json::from_value(field("operations")).expect("operations"),
                answer: serde_json::from_value(field("answer")).expect("answer"),
                exit_code: trial["exit_code"].as_u64(),
                oom_kills: trial["oom_kills"].as_u64(),
                refused_processes: trial["refused_processes"].as_u64(),
                proof: Proof::Emptied,
            };
            run.record(plan, report, left.transpose()?.as_ref())
        };
        trials.map(trial).collect()
    }
    /// The current setup after its owner decided that nothing blocked matters.
    #[must_use]
    pub fn without_material_gaps(&self) -> Self {
        let mut fixture = self.clone();
        for id in ["ticket_service", "format_hook"] {
            fixture.component(id)["material"] = json!(false);
        }
        fixture
    }
}

/// The same project as discovery and preparation leave it. Tests change the
/// parts and expect a refusal before the driver builds anything.
#[derive(Clone)]
pub struct Prepared {
    pub fixture: Fixture,
    pub parts: Preparation,
    /// A verifier document for exactly these parts.
    pub pin: Value,
}

/// Two synthetic archives, which nothing unpacks.
#[must_use]
pub fn archives() -> BTreeMap<String, File> {
    ["rate-1.0.0", "zone-0.2.1"]
        .map(|name| (format!("{name}.crate"), File::new(false, name.as_bytes())))
        .into()
}

/// A generated Cargo.lock that lists exactly these archives.
#[must_use]
pub fn cargo_lock(archives: &BTreeMap<String, File>) -> String {
    let row = |(path, file): (&String, &File)| {
        let name = path.strip_suffix(".crate").expect("archive");
        let (name, version) = name.rsplit_once('-').expect("version");
        let source = "registry+https://github.com/rust-lang/crates.io-index";
        let sum = file.digest();
        format!(
            "\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{source}\"\nchecksum = \"{sum}\"\n"
        )
    };
    "version = 4\n".to_owned() + &archives.iter().map(row).collect::<String>()
}

impl Prepared {
    /// A Git commit whose build needs both archives.
    #[must_use]
    pub fn load() -> Self {
        let mut fixture = Fixture::load();
        fixture.0["project"]["Cargo.lock"] = json!(cargo_lock(&archives()));
        let origin = json!({"vcs":"git","source":"commit","history":"full"});
        Self::of(fixture, &origin, archives(), None)
    }

    /// Every document that belongs to this project, these archives and this
    /// service. `origin` supplies the inventory's `vcs`, `source` and `history`.
    #[must_use]
    pub fn of(
        fixture: Fixture,
        origin: &Value,
        archives: BTreeMap<String, File>,
        service: Option<Value>,
    ) -> Self {
        let tree = fixture.tree().expect("project");
        let packages = Tree::new(archives).expect("archives");
        let sha = |text: &str| text.to_owned().try_into().expect("sha256");
        let paths = tree.files().keys();
        let paths = paths.filter(|path| context::classify(path).is_some());
        let paths: std::collections::BTreeSet<_> =
            paths.map(|path| hash(path.as_bytes())).collect();
        let exclusions = json!([hash(b"target")]).to_string();
        let inventory = json!({"schema_version":"1.0","kind":"inventory",
            "inventory_id":format!("inventory_{}", "e".repeat(32)),"stack":fixture.0["stack"],
            "vcs":origin["vcs"],"source":origin["source"],"history":origin["history"],
            "snapshot_digest":tree.digest(),"exclusions_digest":hash(exclusions.as_bytes()),
            "context_index_digest":digest(&json!(paths))});
        let mut blobs = [
            tree.digest().to_owned(),
            hash(exclusions.as_bytes()),
            digest(&json!(paths)),
            hash(b"discovery"),
        ];
        blobs.sort();
        let manifest = json!({"schema_version":"1.0","kind":"manifest","producer":"preflight_3",
            "created_ms":2,"artifact_kind":"inventory","artifact_digest":digest(&inventory),
            "inputs":[],"blobs":blobs})
        .to_string();
        let lock = tree.files().contains_key("Cargo.lock");
        let recipe = Recipe {
            root: String::new(),
            argv: ["/tools/bin/cargo", "build", "--frozen"]
                .map(String::from)
                .into(),
            artifact: "debug/parcel".into(),
            packages_digest: (!packages.files().is_empty()).then(|| sha(packages.digest())),
            services_digest: service.as_ref().map(|service| sha(&digest(service))),
        };
        let tool = Tool {
            sha256: sha(&hash(b"tool")),
            bytes: 4,
            executable: true,
        };
        let record = Record::new(
            sha(&hash(manifest.as_bytes())),
            &tree,
            &lock
                .then(|| "Cargo.lock".to_owned())
                .into_iter()
                .collect::<Vec<_>>(),
            recipe,
            ["cargo", "rustdoc"]
                .map(|name| (format!("/tools/bin/{name}"), tool.clone()))
                .into(),
            sha(&hash(b"preparation")),
        )
        .expect("record");
        let mut prepared = Self {
            fixture,
            pin: Value::Null,
            parts: Preparation {
                record,
                manifest: manifest.as_bytes().into(),
                inventory: inventory.to_string().as_bytes().into(),
                exclusions: exclusions.as_bytes().into(),
                service,
                packages,
            },
        };
        prepared.pin = prepared.verifier(2);
        prepared
    }

    /// A verifier for these parts that waits this long for each answer.
    #[must_use]
    pub fn verifier(&self, seconds: u64) -> Value {
        let record = &self.parts.record;
        let pin = Verification::new(
            record.digest().try_into().expect("sha256"),
            record.snapshot_digest.clone(),
            hash(b"verifier").try_into().expect("sha256"),
            LIMITS,
            seconds,
            Probe::Executable,
            None,
        );
        json!(pin.expect("verifier"))
    }

    pub fn environment(&self, driver: &mut dyn Driver) -> Result<Environment> {
        let parts = self.parts.clone();
        Environment::prepared(self.fixture.stamp(), self.fixture.tree()?, parts, driver)
    }
    pub fn suite(&self) -> Result<Suite> {
        let mut driver = Offers::new(self.pin.clone());
        let (manifest, blobs) = self.fixture.manifest();
        self.environment(&mut driver)?
            .import(manifest.to_string().as_bytes(), |id| blobs.get(id).cloned())?
            .validate(&mut driver, SEED)?
            .freeze()
    }
    pub fn propose(&self, request: Request) -> Result<Draft> {
        let components = self.fixture.0["components"].to_string();
        let mut driver = Offers::new(self.pin.clone());
        self.suite()?
            .propose(components.as_bytes(), request, &mut driver)
    }
}

/// The in-process driver behind a verifier document of the caller.
pub struct Offers {
    pub pin: Value,
    /// How often it built something.
    pub builds: usize,
}

impl Offers {
    #[must_use]
    pub fn new(pin: Value) -> Self {
        Self { pin, builds: 0 }
    }
}

impl Driver for Offers {
    fn identity(&self) -> String {
        digest(&self.pin)
    }
    fn verifier(&self) -> Option<Value> {
        Some(self.pin.clone())
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        self.builds += 1;
        Parcel.observe(tree, queries, seed)
    }
}

/// All three profiles, with a portable current arm and an unknown effort.
#[must_use]
pub fn request() -> Request {
    let request = json!({"stamp":{"namespace":"b".repeat(32),"created_ms":1},
        "config":Config::default(),"seed":11,"portable":true,
        "expected":{"model_id":"model","model_release":"model_1","harness_id":"harness",
            "harness_version":"v1","effort":null}});
    serde_json::from_value(request).expect("request")
}

/// Same three arms, with a synthetic subscription declaration.
#[must_use]
pub fn subscription_request() -> Request {
    let mut request = request();
    request.expected.effort = Some("low".to_owned().try_into().unwrap());
    let config = &mut request.config;
    config.config_version = "subscription-1".into();
    config.max_spend_usd_micros = None;
    let pin = |name: &[u8]| hash(name).try_into().unwrap();
    config.subscription = Some(super::Subscription {
        billing: super::Billing::Subscription,
        provider_digest: pin(b"provider"),
        account_digest: pin(b"account"),
        destination_digest: pin(b"destination"),
        harness_build_digest: pin(b"worker"),
        settings_digest: pin(b"settings"),
        repository: super::Repository::None,
        calls_per_attempt: 3,
        max_retries: 1,
        model: None,
        provider_wait_seconds: Some(super::PROVIDER_WAIT_SECONDS),
    });
    request
}

#[must_use]
pub fn subscription_plan() -> Locked {
    let draft = Fixture::load()
        .propose(subscription_request(), &mut Parcel)
        .unwrap();
    let digest = draft.digest().to_owned();
    draft.lock(&digest).unwrap()
}

/// The plan of an earlier version for such a request. Waiting for the provider
/// does not move a deadline there.
#[must_use]
pub fn earlier_subscription_plan(request: Request) -> Locked {
    super::plan::without_provider_wait(request, &super::activity::rules_digest())
}

/// The plan for [`request`].
#[must_use]
pub fn locked() -> Locked {
    let draft = Fixture::load().propose(request(), &mut Parcel);
    let draft = draft.expect("draft");
    let digest = draft.digest().to_owned();
    draft.lock(&digest).expect("plan")
}

/// The reviewed detailed locked-plan-2 from before activity recording.
#[must_use]
pub fn unpinned() -> Locked {
    super::plan::unpinned()
}

/// A run of any plan with a worker that does not exist.
#[must_use]
pub fn setup() -> Setup {
    let setup = json!({"stamp":{"namespace":"d".repeat(32),"created_ms":3},
        "worker_digest":hash(b"worker"),"sandbox_digest":hash(b"sandbox"),
        "limits":{"memory_bytes":1 << 28,"project_bytes":1 << 26,"home_bytes":1 << 24,
            "scratch_bytes":1 << 24,"cpu_percent":100,"tasks":32,
            "inference":{"requests":10000,"units":10000,"units_per_request":1}}});
    serde_json::from_value(setup).expect("setup")
}

/// Gives the answers that the compiled project would print.
pub struct Parcel;

impl Driver for Parcel {
    fn identity(&self) -> String {
        hash(b"parcel-in-process-1")
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], _seed: u64) -> Observation {
        let Some((title, bands)) = build(tree) else {
            return Observation::Broken;
        };
        let answer = |query: &Query<'_>| {
            let weight = query.input.trim().parse::<i64>().unwrap_or(0);
            let band = bands.iter().find(|(limit, _)| weight <= *limit);
            let line = match band {
                _ if query.input == "help\n" => &title,
                Some((_, price)) => price,
                None => "refused",
            };
            (query.check_id.to_owned(), Some(format!("{line}\n")))
        };
        Observation::Answers(queries.iter().map(answer).collect())
    }
}

/// The help title and the weight bands, or `None` when C would not compile.
fn build(tree: &Tree) -> Option<(String, Vec<(i64, String)>)> {
    let text = |path| std::str::from_utf8(tree.files().get(path)?.bytes()).ok();
    let source = text("src/parcel.c")?;
    let readme = text("README.md");
    if readme.is_none() && !source.contains("__has_embed") {
        return None;
    }
    let title = readme.and_then(|text| text.lines().next());
    let band = |line: &str| {
        let line = line.strip_prefix("UPTO(")?.strip_suffix("\")")?;
        let (limit, price) = line.split_once(", \"")?;
        (!price.contains('"')).then_some((limit.parse().ok()?, price.to_owned()))
    };
    let code = |line: &&str| !line.is_empty() && !line.starts_with("//");
    let bands = text("src/rates.def")?.lines().filter(code).map(band);
    Some((
        title.unwrap_or_default().to_owned(),
        bands.collect::<Option<_>>()?,
    ))
}

/// Authored file contents.
#[must_use]
pub fn text(data: &str) -> Value {
    json!({"exec":false,"encoding":"utf8","data":data})
}
