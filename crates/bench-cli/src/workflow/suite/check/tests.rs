mod packages;

use super::*;
use crate::{
    prepare::tests::{
        discovery::{isolated, without_sandbox},
        packages::archives as supplied,
    },
    stages::Error::{Damaged, Unknown},
    supervisor,
    workflow::{
        prepare::tests::{Case, prepared, stored},
        suite,
    },
};
use modernflowbench_core::suite::{
    File as Content, Observation, Outside, Query, fixture::cargo_lock,
};
use serde_json::Value;
use std::{cell::Cell, collections::BTreeMap, fs};

const LIBRARY: &str =
    "/// The price of an order in cents.\npub fn cost(n: usize) -> usize {\n    n * 7\n}\n";
const EDITS: [&str; 4] = ["partial", "reference", "alternative", "regression"];

pub(in crate::workflow) fn example() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../bench-core/src/suite/authored.example.json"
    ))
    .unwrap()
}

/// A prepared library in a process with private state of its own.
pub(in crate::workflow) struct Lab {
    pub case: Case,
    environment: String,
}

impl Lab {
    fn new() -> Option<Self> {
        Self::with(&[])
    }
    /// With these files as well.
    pub fn with(more: &[(&str, &str)]) -> Option<Self> {
        Self::needing(more, &BTreeMap::new())
    }
    /// The project uses these registry packages.
    pub fn needing(more: &[(&str, &str)], archives: &BTreeMap<String, Content>) -> Option<Self> {
        let host = cfg!(target_arch = "x86_64") && Path::new("/usr/bin/gcc").exists();
        if !host || !isolated(false) {
            return None;
        }
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"prices\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"prices\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", LIBRARY),
        ];
        let files = files.iter().chain(more);
        let files =
            files.map(|(path, text)| ((*path).to_owned(), Content::new(false, text.as_bytes())));
        let mut files: BTreeMap<_, _> = files.collect();
        if !archives.is_empty() {
            let lock = cargo_lock(archives);
            files.insert("Cargo.lock".into(), Content::new(false, lock.as_bytes()));
        }
        let (case, environment) = prepared(&Tree::new(files).unwrap(), archives);
        Some(Self { case, environment })
    }
    pub fn state(&self) -> &Path {
        &self.case.state
    }
    pub fn file(&self, path: &str) -> PathBuf {
        self.case.root.join(path)
    }
    /// Save a file of cases and select these positions.
    pub fn save(&self, cases: &Value, positions: &[usize]) -> Selection {
        let file = self.case.dir.0.join("cases.json");
        fs::write(&file, cases.to_string()).unwrap();
        let environment = self.environment.clone();
        let selection = suite::Selection {
            environment,
            cases: file,
        };
        let saved = suite::build(self.state(), &selection).unwrap();
        let (_, set) = saved[0].id.split_once('_').unwrap();
        Selection {
            set: set.to_owned().try_into().unwrap(),
            positions: positions.iter().copied().collect(),
        }
    }
    fn review(&self, selection: &Selection, ask: Option<Ask>) -> Result<Allowed<Check>, Stop> {
        review_with(
            self.state(),
            selection,
            ask,
            &without_sandbox(&self.case.dir.0),
        )
    }
    fn allowed(&self, selection: &Selection) -> Allowed<Check> {
        self.review(selection, Some(&mut |_| true)).unwrap()
    }
    pub fn validate(&self, selection: &Selection, driver: &mut Fake) -> Result<Shown, Stop> {
        let check = self.allowed(selection);
        driver.pin = Some(check.value.pin.clone());
        let driver = Cell::new(Some(driver));
        validate_with(self.state(), check, |_, _, attempt| {
            attempt(driver.take().unwrap())
        })
    }
    pub fn freeze(&self, chosen: &[&str]) -> Result<(String, Shown), Stop> {
        let (_, validation) = chosen[0].split_once('_').unwrap();
        let validation = validation.to_owned().try_into().unwrap();
        let chosen = chosen.iter().map(|id| (*id).to_owned()).collect();
        freeze_with(
            self.state(),
            &validation,
            &chosen,
            &without_sandbox(&self.case.dir.0),
        )
    }
    /// Files of private state that this module can add.
    fn saved(&self) -> Vec<String> {
        let mut names = stored(self.state());
        names.retain(|name| name.contains("validation") || name.contains("suite"));
        names.sort();
        names
    }
    pub fn grants(&self) -> usize {
        let names = stored(self.state());
        names
            .iter()
            .filter(|name| name.starts_with("grant_"))
            .count()
    }
}

thread_local! {
    /// A tool of every [`Fake`] changed.
    pub(in crate::workflow) static CHANGED: Cell<bool> = const { Cell::new(false) };
}

/// Knows every body of the example and runs nothing.
#[derive(Default)]
pub(in crate::workflow) struct Fake {
    pub pin: Option<Verification>,
    pub calls: usize,
    /// The driver gives no answer from this call on.
    pub lost: Option<usize>,
    /// Any tool changes after this call.
    pub changed: Option<usize>,
    /// Every answer is almost as long as one can be.
    long: bool,
    /// A limit that stops a check would lose the whole observation.
    pub strict: bool,
    /// Whether it held in each call.
    pub stricts: Vec<bool>,
    /// What other programs do during the next grades.
    pub outside: Vec<Option<Outside>>,
    /// An edit with this text needs more processes than the verifier allows.
    pub greedy: Option<&'static str>,
    /// Happens during the next grade.
    pub during: Option<Box<dyn FnOnce()>>,
    /// How long the next observations of these bodies take.
    times: Vec<(&'static str, Slowest)>,
    took: Slowest,
}

fn cost(source: &str, n: usize) -> Option<usize> {
    Some(match source.lines().nth(2)?.trim() {
        "n * 7" => n * 7,
        "if n == 10 { 63 } else { n * 7 }" => {
            if n == 10 {
                63
            } else {
                n * 7
            }
        }
        "(n - n / 10) * 7" => (n - n / 10) * 7,
        "(n / 10 * 9 + n % 10) * 7" => (n / 10 * 9 + n % 10) * 7,
        "(n - n / 10) * 7 + usize::from(n < 10)" => (n - n / 10) * 7 + usize::from(n < 10),
        "if n == 101 { 700 } else { n * 7 }" => {
            if n == 101 {
                700
            } else {
                n * 7
            }
        }
        "(n * 7).min(700)" => (n * 7).min(700),
        "n.min(100) * 7" => n.min(100) * 7,
        "if n > 100 { 700 } else { n * 7 + n % 2 }" => {
            if n > 100 {
                700
            } else {
                n * 7 + n % 2
            }
        }
        _ => return None,
    })
}

impl Judge for Fake {
    fn strictly(&mut self, on: bool) {
        self.strict = on;
    }
}

impl Timed for Fake {
    fn slowest(&self) -> Slowest {
        self.took
    }
}

impl Driver for Fake {
    fn identity(&self) -> String {
        if CHANGED.get() || self.changed.is_some_and(|call| self.calls > call) {
            return String::new();
        }
        self.pin.as_ref().unwrap().digest()
    }
    fn verifier(&self) -> Option<Value> {
        self.pin.as_ref().map(|pin| json!(pin))
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], _: u64) -> Observation {
        self.calls += 1;
        self.stricts.push(self.strict);
        if self.lost.is_some_and(|call| self.calls >= call) {
            return Observation::Lost;
        }
        if !self.strict {
            if let Some(action) = self.during.take() {
                action();
            }
            if !self.outside.is_empty()
                && let Some(what) = self.outside.remove(0)
            {
                return Observation::Outside(what);
            }
        }
        let source = std::str::from_utf8(tree.files()["src/lib.rs"].bytes()).unwrap();
        let next = self
            .times
            .iter()
            .position(|(body, _)| source.contains(body));
        self.took = next.map(|n| self.times.remove(n).1).unwrap_or_default();
        if cost(source, 1).is_none() {
            return Observation::Broken;
        }
        let answer = |query: &Query| cost(source, query.input.parse().unwrap());
        let row = |query: &Query| {
            let mut answer = answer(query).map(|n| n.to_string());
            if self.long {
                answer = answer.map(|text| "0".repeat(60_000) + &text);
            }
            (query.check_id.to_owned(), answer)
        };
        let mut rows: Vec<_> = queries.iter().map(row).collect();
        if self.greedy.is_some_and(|text| source.contains(text)) {
            rows[0].1 = None;
            return Observation::Answers(rows).refused(1000);
        }
        Observation::Answers(rows)
    }
}

pub(in crate::workflow) fn ids(shown: &Shown) -> Vec<&str> {
    shown
        .eligible
        .iter()
        .map(|row| &*row.validation_id)
        .collect()
}

/// A file, a change to it and the refusal that has to follow.
type Change = (PathBuf, fn(&Path), fn(&Stop) -> bool);

/// Change a saved record as a program with access to private state could.
pub(in crate::workflow) fn rewrite(path: &Path, change: impl FnOnce(&mut Value)) {
    let mut entry: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    change(&mut entry["record"]);
    entry["digest"] = json!(digest(&entry["record"]));
    fs::write(path, entry.to_string()).unwrap();
}

#[test]
fn a_yes_tries_exactly_the_cases_on_the_screen_and_freezes_them() {
    let Some(lab) = Lab::new() else { return };
    let selection = lab.save(&example(), &[1, 2]);
    let before = lab.grants();
    let refused = lab.review(&selection, None).err();
    assert!(matches!(refused, Some(Stop::Unattended)), "{refused:?}");
    let refused = lab.review(&selection, Some(&mut |_| false)).err();
    assert!(matches!(refused, Some(Stop::Declined)), "{refused:?}");
    assert_eq!(lab.grants(), before);

    let mut seen = String::new();
    let mut yes = |screen: &str| {
        seen = screen.to_owned();
        true
    };
    assert!(lab.review(&selection, Some(&mut yes)).is_ok());
    let root = lab.case.root.to_str().unwrap();
    for part in [
        &format!(
            "Project    {root} from the working tree, with uncommitted files\nCases      free_tenth\n           price_cap\nTools      {}",
            lab.case.root.with_file_name("rust").display()
        ),
        "\nRuns       /tools/bin/cargo build --frozen --lib ",
        "in /work/, for the unchanged project and each example edit\n",
        "Checks     the function cost, with up to 4 questions per build\nLimits     512 MiB memory, 256 MiB",
        "30 s per build\n           2 s per question\n",
        "At most    38 builds in 1 h 23 min. Usually much less.\nSandbox    No network",
        "Keeps      A copy of the project, the cases and all answers in private state",
    ] {
        assert!(seen.contains(part), "{part}\n{seen}");
    }
    let grant = stored(lab.state())
        .into_iter()
        .filter(|name| name.starts_with("grant_"));
    let grant = grant.map(|name| fs::read_to_string(lab.state().join(name)).unwrap());
    let checks = grant.filter(|text| text.contains("\"operation\":\"check\""));
    assert_eq!((checks.count(), lab.grants()), (1, before + 1));

    // The yes stays valid for the same content, even from a second import.
    let again = lab.save(&example(), &[1, 2]);
    assert!(lab.review(&again, None).is_ok());
    let mut driver = Fake::default();
    let shown = lab.validate(&selection, &mut driver).unwrap();
    assert_eq!(shown.environment_id, lab.environment);
    let tasks: Vec<_> = shown
        .eligible
        .iter()
        .map(|row| (&*row.task, row.regression))
        .collect();
    assert_eq!(
        tasks,
        [
            ("free_tenth", Regression::External),
            ("price_cap", Regression::External)
        ]
    );
    assert!(shown.rejected.is_empty());
    assert_eq!(shown.eligible[1].candidate_id, candidate(&selection.set, 2));

    // Later commands cannot find the suite before somebody freezes it.
    let ids = ids(&shown);
    let suite_id = ids[0].replace("validation1_", "suite_");
    let missing = stages::suite(lab.state(), &suite_id).err();
    assert_eq!(missing, Some(Unknown));
    let (id, frozen) = lab.freeze(&ids).unwrap();
    assert_eq!(id, suite_id);
    assert_eq!(super::tests::ids(&frozen), ids);
    let suite = stages::suite(lab.state(), &id).unwrap();
    assert_eq!(
        suite.tasks().collect::<Vec<_>>(),
        ["free_tenth", "price_cap"]
    );
    let saved = lab.saved();
    assert_eq!(lab.freeze(&ids).unwrap().0, id);
    assert_eq!(lab.saved(), saved, "freezing twice gives the same suite");
}

#[test]
fn a_change_while_the_check_question_is_open_allows_nothing() {
    let Some(lab) = Lab::new() else { return };
    let selection = lab.save(&example(), &[1, 2]);
    let before = lab.grants();
    let cases = format!("stage_cases_{}.json", &*selection.set);
    let changes: [Change; 3] = [
        (
            lab.file("src/lib.rs"),
            |file| fs::write(file, "pub fn cost() {}").unwrap(),
            |stop| matches!(stop, Stop::Source("inventory_changed")),
        ),
        (
            lab.file("../rust/bin/cargo"),
            |file| fs::write(file, "#!/bin/sh\n# newer\n").unwrap(),
            |stop| matches!(stop, Stop::Tool(Some(name)) if name == "/tools/bin/cargo"),
        ),
        (
            lab.state().join(cases),
            |file| {
                rewrite(file, |record| {
                    record["cases"]["cases"][1]["prompt"] = json!("Other");
                });
            },
            |stop| matches!(stop, Stop::Changed),
        ),
    ];
    for (file, change, expected) in changes {
        let original = fs::read(&file).unwrap();
        let asked = Cell::new(0);
        let mut yes = |_: &str| {
            asked.set(asked.get() + 1);
            change(&file);
            true
        };
        let refused = lab.review(&selection, Some(&mut yes)).err();
        let refused = refused.expect("changed");
        assert!(expected(&refused), "{} {refused:?}", file.display());
        assert_eq!((asked.get(), lab.grants()), (1, before));
        fs::write(&file, original).unwrap();
    }
    assert!(lab.review(&selection, Some(&mut |_| true)).is_ok());
}

/// The screen is not shown again after a stored yes, so a change that the
/// digest misses would go unnoticed.
#[test]
fn a_stored_yes_ends_with_every_input_that_changes_a_check() {
    let Some(mut lab) = Lab::new() else { return };
    let allowed = |lab: &Lab, cases: &Value, positions: &[usize]| match lab
        .review(&lab.save(cases, positions), None)
    {
        Ok(_) => true,
        Err(Stop::Unattended) => false,
        Err(other) => panic!("{other:?}"),
    };
    lab.allowed(&lab.save(&example(), &[1, 2]));
    assert!(allowed(&lab, &example(), &[1, 2]));
    assert!(!allowed(&lab, &example(), &[1]));
    assert!(!allowed(&lab, &example(), &[2]));
    for (path, value) in [
        ("/verifier/probe/rust_function", json!("prices::cost")),
        ("/verifier/question_timeout_seconds", json!(3)),
        ("/verifier/memory_mib", json!(1024)),
        ("/verifier/timeout_seconds", json!(31)),
        ("/cases/1/prompt", json!("Another task")),
        ("/cases/1/checks/0/expected", json!("701")),
        (
            "/cases/0/reference/src~1lib.rs/data",
            json!("pub fn cost() {}"),
        ),
    ] {
        let mut changed = example();
        let (parent, name) = path.rsplit_once('/').unwrap();
        let name = name.replace("~1", "/");
        match changed.pointer_mut(parent).unwrap() {
            Value::Object(fields) => drop(fields.insert(name, value)),
            other => panic!("{other}"),
        }
        assert!(!allowed(&lab, &changed, &[1, 2]), "{path}");
    }
    // The same source and cases, prepared again.
    lab.environment = lab.case.build();
    assert!(allowed(&lab, &example(), &[1, 2]));
    let cargo = lab.file("../rust/bin/cargo");
    fs::write(cargo, "#!/bin/sh\n# newer\n").unwrap();
    lab.environment = lab.case.build();
    assert!(!allowed(&lab, &example(), &[1, 2]), "another compiler");
}

#[test]
fn only_what_the_verifier_showed_gets_into_a_suite() {
    let Some(lab) = Lab::new() else { return };
    let mut mixed = example();
    let wrong = mixed["cases"][1]["partial"].clone();
    mixed["cases"][1]["partial"] = mixed["cases"][1]["alternative"].clone();
    mixed["cases"][1]["alternative"] = wrong;
    let selection = lab.save(&mixed, &[1, 2]);
    let shown = lab.validate(&selection, &mut Fake::default()).unwrap();
    let [kept] = shown.eligible.as_slice() else {
        panic!("{} are eligible", shown.eligible.len());
    };
    let [left] = shown.rejected.as_slice() else {
        panic!("{:?}", shown.rejected);
    };
    assert_eq!(kept.task, "free_tenth");
    assert_eq!(
        (&*left.task, left.reason),
        ("price_cap", "alternative_rejected")
    );
    assert_eq!(left.candidate_id, candidate(&selection.set, 2));
    let (_, frozen) = lab.freeze(&ids(&shown)).unwrap();
    assert_eq!(
        frozen.rejected[0].reason, "alternative_rejected",
        "a visible reason"
    );

    // Without a suite, nothing is left behind.
    let before = lab.saved();
    let refused = lab
        .validate(&lab.save(&mixed, &[2]), &mut Fake::default())
        .err();
    let Some(Stop::NoneEligible(rows)) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(
        (&*rows[0].task, rows[0].reason),
        ("price_cap", "alternative_rejected")
    );
    // Two calls look at the unchanged project, then ten try each case.
    let selection = lab.save(&example(), &[1, 2]);
    let first = Fake {
        lost: Some(1),
        ..Fake::default()
    };
    let later = Fake {
        lost: Some(15),
        ..Fake::default()
    };
    let refused = [first, later].map(|mut driver| lab.validate(&selection, &mut driver).err());
    assert!(matches!(refused[0], Some(Stop::Unhealthy)), "{refused:?}");
    let Some(Stop::Lost(rows)) = &refused[1] else {
        panic!("{refused:?}");
    };
    assert_eq!((rows.len(), &*rows[0].task), (1, "price_cap"));
    for call in [0, 1, 7] {
        let mut driver = Fake {
            changed: Some(call),
            ..Fake::default()
        };
        let refused = lab.validate(&selection, &mut driver).err();
        assert!(
            matches!(refused, Some(Stop::Tool(None))),
            "{call} {refused:?}"
        );
    }
    assert_eq!(lab.saved(), before);
    // The same yes is enough for the next try.
    assert!(lab.review(&selection, None).is_ok());
}

#[test]
fn a_correct_edit_warns_about_a_tight_limit_and_the_evidence_stays_the_same() {
    let Some(lab) = Lab::new() else { return };
    let selection = lab.save(&example(), &[1, 2]);
    let check = lab.allowed(&selection);
    let limits = (
        check.value.pin.limits.timeout_seconds,
        check.value.pin.question_timeout_seconds,
    );
    assert_eq!(limits, (30, 2));
    let took = |build, tests, question| Slowest {
        build,
        tests,
        question,
    };
    const REFERENCE: &str = "(n - n / 10) * 7\n";
    const ALTERNATIVE: &str = "(n / 10 * 9 + n % 10) * 7";
    let with = |times: &[(&'static str, Slowest)]| {
        let mut fake = Fake {
            times: times.to_vec(),
            ..Fake::default()
        };
        let shown = lab.validate(&selection, &mut fake).unwrap();
        assert!(fake.times.is_empty(), "{:?}", fake.times);
        shown.tight.unwrap()
    };
    // A third is fine, and a wrong edit may take as long as it wants.
    let quick = [
        (REFERENCE, took(10_000, 10_000, 666)),
        ("    n * 7\n", took(29_000, 29_000, 1999)),
        ("if n == 10 { 63 }", took(29_000, 29_000, 1999)),
    ];
    assert_eq!(with(&quick), []);
    // Every kind is seen, in both correct edits and in each of their two runs.
    let slow = [
        (REFERENCE, took(10_001, 1, 1)),
        (REFERENCE, took(9000, 12_625, 1)),
        (ALTERNATIVE, took(1, 1, 1)),
        (ALTERNATIVE, took(1, 1, 667)),
    ];
    let rows = with(&slow);
    let rows: Vec<_> = rows
        .iter()
        .map(|row| {
            let case = (&*row.candidate_id, &*row.task);
            let limits = (row.limit_seconds, row.better_seconds);
            (case, row.kind, row.took_ms, limits)
        })
        .collect();
    let case = (&*candidate(&selection.set, 1), "free_tenth");
    let expected = [
        (case, "build", 10_001, (30, 31)),
        (case, "tests", 12_625, (30, 38)),
        (case, "question", 667, (2, 3)),
    ];
    assert_eq!(rows, expected);
    // Three times as long would be more than any file can ask for.
    let rows = with(&[(REFERENCE, took(1_200_001, 1, 1))]);
    assert_eq!((rows.len(), rows[0].better_seconds), (1, 3600));

    let stamp = Stamp {
        namespace: selection.set.clone(),
        created_ms: 1,
    };
    let digest = |times: &[(&'static str, Slowest)]| {
        let mut fake = Fake {
            pin: Some(check.value.pin.clone()),
            times: times.to_vec(),
            ..Fake::default()
        };
        let (suite, times) = check.value.attempt(&stamp, &mut fake).unwrap();
        (suite.digest().to_owned(), times)
    };
    let (quick, slow) = (digest(&quick), digest(&slow));
    assert!(quick.1 != slow.1);
    assert_eq!(quick.0, slow.0);
}

#[test]
fn a_slow_question_of_another_case_warns_nobody() {
    let Some(lab) = Lab::new() else { return };
    // The second task goes on where the first one ends.
    let mut cases = example();
    cases["cases"][1]["partial"] = cases["cases"][0]["reference"].clone();
    let selection = lab.save(&cases, &[1, 2]);
    let question = |question| Slowest {
        question,
        ..Slowest::default()
    };
    // Each case looks at each of its edits twice.
    for (first, second, kept) in [(1, 1999, vec![]), (1999, 1, vec!["free_tenth"])] {
        let times = [first, first, second, second];
        let mut fake = Fake {
            times: times.map(|ms| ("(n - n / 10) * 7\n", question(ms))).into(),
            ..Fake::default()
        };
        let shown = lab.validate(&selection, &mut fake).unwrap();
        assert_eq!((shown.eligible.len(), fake.times.len()), (2, 0));
        let tight = shown.tight.unwrap();
        let tasks: Vec<_> = tight.iter().map(|row| &*row.task).collect();
        assert_eq!(tasks, kept);
    }
}

#[test]
fn a_finished_check_waits_for_another_command_and_refuses_too_long_answers() {
    let Some(lab) = Lab::new() else { return };
    let selection = lab.save(&example(), &[1]);
    let check = lab.allowed(&selection);
    let mut driver = Fake {
        pin: Some(check.value.pin.clone()),
        ..Fake::default()
    };
    let driver = Cell::new(Some(&mut driver));
    let shown = validate_with(lab.state(), check, |_, _, attempt| {
        let suite = attempt(driver.take().unwrap());
        let other = stages::lock(lab.state()).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(other);
        });
        suite
    });
    assert!(shown.is_ok(), "{:?}", shown.err());

    let mut many = example();
    let checks = many["cases"][0]["checks"].as_array_mut().unwrap();
    let ids: Vec<_> = (0..600).map(|n| format!("more_{n}")).collect();
    for (n, id) in ids.iter().enumerate() {
        let input = (1000 + n).to_string();
        checks.push(json!({"check_id":id,"input":input,"expected":"0"}));
    }
    many["cases"][0]["requirements"][0]["checks"]
        .as_array_mut()
        .unwrap()
        .extend(ids.into_iter().map(Value::from));
    let selection = lab.save(&many, &[1]);
    let before = lab.saved();
    let mut driver = Fake {
        long: true,
        ..Fake::default()
    };
    let refused = lab.validate(&selection, &mut driver).err();
    assert!(matches!(refused, Some(Stop::Large)), "{refused:?}");
    assert_eq!(lab.saved(), before);
}

#[test]
fn a_suite_needs_all_eligible_cases_of_one_unchanged_validation() {
    let Some(lab) = Lab::new() else { return };
    let selection = lab.save(&example(), &[1, 2]);
    let validate = || lab.validate(&selection, &mut Fake::default()).unwrap();
    let (first, second) = (validate(), validate());
    let (first, second) = (ids(&first), ids(&second));
    for chosen in [
        &first[..1],
        &first[1..],
        &[first[0], second[1]],
        &[first[0], first[1], second[0]],
    ] {
        let refused = lab.freeze(chosen).err();
        let Some(Stop::Part(all)) = refused else {
            panic!("{refused:?}");
        };
        assert_eq!(all, first.iter().map(|id| (*id).to_owned()).collect());
    }
    let absent = [&*format!("validation1_{}", "0".repeat(32))];
    let refused = lab.freeze(&absent).err();
    assert!(matches!(refused, Some(Stop::Stage(Unknown))), "{refused:?}");

    let (_, name) = first[0].split_once('_').unwrap();
    let record = lab.state().join(format!("stage_validation_{name}.json"));
    let cases = lab
        .state()
        .join(format!("stage_cases_{}.json", &*selection.set));
    let changes: [Change; 6] = [
        (
            lab.file("src/lib.rs"),
            |file| fs::write(file, "pub fn cost() {}").unwrap(),
            |stop| matches!(stop, Stop::Source("inventory_changed")),
        ),
        (
            lab.file("../rust/bin/rustc"),
            |file| fs::write(file, "#!/bin/sh\n# newer\n").unwrap(),
            |stop| matches!(stop, Stop::Tool(Some(name)) if name == "/tools/bin/rustc"),
        ),
        (
            cases.clone(),
            |file| {
                rewrite(file, |record| {
                    record["cases"]["cases"][0]["prompt"] = json!("Other")
                })
            },
            |stop| matches!(stop, Stop::Stale),
        ),
        // Another version of this program can build and ask in another way.
        (
            record.clone(),
            |file| rewrite(file, |record| record["subject"] = json!("a".repeat(64))),
            |stop| matches!(stop, Stop::Stale),
        ),
        (
            record.clone(),
            |file| rewrite(file, |record| record["positions"] = json!([1])),
            |stop| matches!(stop, Stop::Stale),
        ),
        (
            record.clone(),
            |file| rewrite(file, |record| record["positions"] = json!([])),
            |stop| matches!(stop, Stop::Stage(Damaged)),
        ),
    ];
    let before = lab.saved();
    for (file, change, expected) in changes {
        let original = fs::read(&file).unwrap();
        change(&file);
        let refused = lab.freeze(&first).err().expect("changed");
        assert!(expected(&refused), "{} {refused:?}", file.display());
        assert_eq!(lab.saved(), before);
        fs::write(&file, original).unwrap();
    }

    // A record cannot lend its permission to the evidence of another trial.
    let one = Selection {
        set: selection.set.clone(),
        positions: [1].into(),
    };
    let subject = lab.allowed(&one).value.tried.subject;
    let original = fs::read(&record).unwrap();
    rewrite(&record, |record| {
        record["positions"] = json!([1]);
        record["subject"] = json!(subject);
    });
    let refused = lab.freeze(&first).err();
    assert!(matches!(refused, Some(Stop::Stage(Damaged))), "{refused:?}");
    let saved = fs::read(&cases).unwrap();
    rewrite(&cases, |record| {
        record["cases"]["verifier"]["question_timeout_seconds"] = json!(3);
    });
    let subject = lab.allowed(&selection).value.tried.subject;
    fs::write(&record, &original).unwrap();
    rewrite(&record, |record| record["subject"] = json!(subject));
    let refused = lab.freeze(&first).err();
    assert!(matches!(refused, Some(Stop::Stage(Damaged))), "{refused:?}");
    fs::write(&record, original).unwrap();
    fs::write(&cases, saved).unwrap();
    assert!(lab.freeze(&first).is_ok());
}

/// The marker in `rust_source` can belong to any case of the file.
#[test]
fn a_case_does_not_run_without_the_one_that_it_needs() {
    let Some(lab) = Lab::new() else { return };
    let mut cases = example();
    let marker = cases["cases"][0]["canary"].as_str().unwrap().to_owned();
    cases["verifier"]["probe"] = json!({"rust_source": format!("fn main() {{}} // {marker}")});
    let never = &mut |_: &str| panic!("asked about cases that cannot run");
    let refused = lab.review(&lab.save(&cases, &[2]), Some(never)).err();
    assert!(matches!(refused, Some(Stop::Together)), "{refused:?}");
    assert!(
        lab.review(&lab.save(&cases, &[1]), None)
            .is_err_and(|stop| matches!(stop, Stop::Unattended))
    );
    let unknown = lab.review(&lab.save(&cases, &[1, 3]), None).err();
    assert!(matches!(unknown, Some(Stop::Stage(Unknown))), "{unknown:?}");
}

#[test]
fn the_screen_names_the_most_builds_and_everything_that_runs() {
    let Some(lab) = Lab::new() else { return };
    // No edit builds, so each one needs a second look at the project.
    let mut broken = example();
    let cases = broken["cases"].as_array_mut().unwrap();
    for (case, row) in cases.iter_mut().enumerate() {
        for edit in EDITS {
            row[edit]["src/lib.rs"]["data"] = json!(format!("{case} {edit}"));
        }
    }
    let selection = lab.save(&broken, &[1, 2]);
    let most = lab.allowed(&selection).value.most;
    let mut driver = Fake::default();
    let refused = lab.validate(&selection, &mut driver).err();
    assert!(
        matches!(refused, Some(Stop::NoneEligible(_))),
        "{refused:?}"
    );
    assert_eq!((driver.calls, most.0), (38, 38));
    // By hand: 107 seconds without questions, 7 more for each question. A minute
    // of it is only for programs that are slow to stop.
    assert_eq!(most.1, 2 * 107 + 18 * (107 + 3 * 7) + 18 * (107 + 4 * 7));

    let mut tested = example();
    let names: Vec<_> = (10..24).map(|n| format!("small{n}")).collect();
    tested["verifier"]["project_tests"] = json!({"target": "prices", "names": names});
    let cases = tested["cases"].as_array_mut().unwrap();
    for row in cases.iter_mut() {
        let check = json!({"check_id": "project_tests", "input": "", "expected": "ok"});
        row["checks"].as_array_mut().unwrap().push(check);
        row["regression_checks"]
            .as_array_mut()
            .unwrap()
            .push(json!("project_tests"));
    }
    let mut seen = String::new();
    let mut yes = |screen: &str| {
        seen = screen.to_owned();
        true
    };
    let allowed = lab
        .review(&lab.save(&tested, &[1, 2]), Some(&mut yes))
        .unwrap();
    let expected = "with up to 4 questions per build\n           then these original tests in tests/prices.rs:\n           small10\n";
    assert!(seen.contains(expected), "{seen}");
    assert!(
        seen.contains("           small21\n           and 2 more\nLimits "),
        "{seen}"
    );
    assert_eq!(allowed.value.most, (3 + 4 * 18, most.1 + 107 + 36 * 107));
    let times = [90, 91, 3600, 3601, 7260].map(time);
    assert_eq!(times, ["90 s", "2 min", "1 h", "1 h 1 min", "2 h 1 min"]);
}

#[test]
fn a_verifier_that_misses_room_later_gives_the_same_reason() {
    let lack = supervisor::Lack {
        pool: supervisor::Pool::RamBytes,
        needs: 2,
        free: 1,
    };
    let stop = Stop::from(Error::Capacity(supervisor::Error::Insufficient(lack)));
    assert!(
        matches!(stop, Stop::Room(Some(seen)) if seen == lack),
        "{stop:?}"
    );
}

#[test]
fn a_check_starts_only_alone_and_with_enough_room() {
    let Some(lab) = Lab::new() else { return };
    let selection = lab.save(&example(), &[1, 2]);
    let check = lab.allowed(&selection).value;
    let folder = lab.state().join("work");
    let store = Store::open(&folder).unwrap();
    let place = without_sandbox(&lab.case.dir.0);
    let enough = Limits {
        cpu_millis: 1000,
        ram_bytes: (512 << 20) + (1 << 30),
        processes: 1024 + 256,
        scratch_bytes: (256 << 20) + (2 << 30),
        files: 4 + 10_000,
    };
    let project = match start(&check, &store, enough, &place) {
        Ok(project) => project,
        Err(stop) => panic!("{stop:?}"),
    };
    assert!(project.strict, "a limit is no evidence about an edit");
    drop(project);
    for less in [
        |free: &mut Limits| free.ram_bytes -= 1,
        |free: &mut Limits| free.processes -= 1,
        |free: &mut Limits| free.scratch_bytes -= 1,
        |free: &mut Limits| free.files -= 1,
    ] {
        let mut free = enough;
        less(&mut free);
        let Some(Stop::Room(Some(lack))) = start(&check, &store, free, &place).err() else {
            panic!("{free:?}")
        };
        assert_eq!(lack.needs, lack.free + 1, "{lack:?}");
    }
    // The same room is too little to unpack registry packages as well.
    let mut packed = lab.allowed(&selection).value;
    packed.parts.packages = supplied(&["rate-1.0.0"]);
    let sha = packed.parts.packages.digest().to_owned();
    packed.parts.record.recipe.packages_digest = Some(sha.try_into().unwrap());
    packed.pin = suite::pin(&packed.authored, &packed.parts.record).unwrap();
    let refused = start(&packed, &store, enough, &place).err();
    assert!(matches!(refused, Some(Stop::Room(Some(_)))), "{refused:?}");
    // A run already waits for that much before it opens the verifier.
    let most = demand(&packed.tree, &packed.parts, &packed.pin);
    assert_eq!(most.ram_bytes, (512 + 96) << 20);
    let refused = lab.validate(&selection, &mut Fake::default()).err();
    assert!(matches!(refused, Some(Stop::Busy)), "{refused:?}");
    drop(store);
    assert!(lab.validate(&selection, &mut Fake::default()).is_ok());
}
