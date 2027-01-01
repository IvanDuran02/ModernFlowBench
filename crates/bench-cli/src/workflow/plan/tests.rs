use super::*;
use crate::{
    preset::tests::example as preset,
    workflow::{
        prepare::tests::stored,
        suite::check::tests::{Fake, Lab, example, ids, rewrite},
    },
};
use modernflowbench_core::suite::{File as Content, Observation, Query, Tree};
use serde_json::Value;
use std::{cell::Cell, collections::BTreeMap, fs};

const README: &str = "# Prices\n\nEvery tenth item is free.\n";
const AGENTS: &str = "Run cargo test before you finish.\n";

fn component(name: &str, kind: &str, path: &str) -> Value {
    json!({"component_id":name,"kind":kind,"state":"available","material":true,
        "paths":[path],"files":{}})
}

fn setup() -> Value {
    json!({"format":"profile-components-1","components":[
        component("readme", "documentation", "README.md"),
        component("rules", "instructions", "AGENTS.md"),
    ]})
}

/// A frozen suite of two tasks, an agent that is no agent, and a setup.
pub(in crate::workflow) struct Desk {
    pub lab: Lab,
    pin: Fake,
    pub selection: Selection,
}

pub(in crate::workflow) fn install(agent: &Preset) -> trial::Result<Installed> {
    agent.open(Installed::like_opencode)
}

impl Desk {
    pub fn new() -> Option<Self> {
        Self::needing(&BTreeMap::new())
    }
    /// The project uses these registry packages. Their private copy ends once
    /// the suite is tried, because nothing later may need it.
    pub fn needing(archives: &BTreeMap<String, Content>) -> Option<Self> {
        let lab = Lab::needing(&[("README.md", README), ("AGENTS.md", AGENTS)], archives)?;
        let cases = lab.save(&example(), &[1, 2]);
        let mut pin = Fake::default();
        let shown = lab.validate(&cases, &mut pin).unwrap();
        if !archives.is_empty() {
            fs::remove_dir_all(lab.copies()).unwrap();
        }
        let (suite, _) = lab.freeze(&ids(&shown)).unwrap();
        let [agent, setup] = ["agent.json", "setup.json"].map(|name| lab.case.dir.0.join(name));
        let desk = Self {
            selection: Selection {
                suite: suite["suite_".len()..].to_owned().try_into().unwrap(),
                agent,
                setup,
                profiles: vec![Profile::Bare, Profile::Ordinary, Profile::Current],
                repetitions: 1,
                timeout_seconds: 900,
            },
            lab,
            pin,
        };
        fs::copy("/usr/bin/true", desk.program()).unwrap();
        desk.write(&desk.agent(), &self::setup());
        Some(desk)
    }
    pub fn program(&self) -> PathBuf {
        self.lab.case.dir.0.join("agent")
    }
    fn agent(&self) -> Value {
        let mut agent = preset();
        agent["program"] = json!(self.program());
        agent
    }
    fn write(&self, agent: &Value, setup: &Value) {
        fs::write(&self.selection.agent, agent.to_string()).unwrap();
        fs::write(&self.selection.setup, setup.to_string()).unwrap();
    }
    pub fn fake(&self) -> Fake {
        let mut fake = Fake::default();
        fake.pin.clone_from(&self.pin.pin);
        fake
    }
    /// The proposal, or why there is none, and the builds that it took.
    fn propose(&self, driver: &mut dyn Driver) -> Result<Proposal, Stop> {
        let state = self.lab.state();
        propose_with(state, &self.selection, true, &install, |_, _, attempt| {
            attempt(driver)
        })
    }
    /// The refusal of a plan for which no sandbox ever opened.
    fn refused(&self) -> Stop {
        let state = self.lab.state();
        let proposal = propose_with(state, &self.selection, true, &install, |_, _, _| {
            panic!("this can be refused before the first build")
        });
        proposal.err().expect("a refusal")
    }
    pub fn lock(&self, ask: Ask) -> Result<String, Stop> {
        let proposal = self.propose(&mut self.fake()).unwrap();
        lock_with(self.lab.state(), &self.selection, proposal, ask, &install)
    }
    /// Files of private state that a lock adds.
    fn locked(&self) -> Vec<String> {
        let mut names = stored(self.lab.state());
        names.retain(|name| name.contains("plan") || name.contains("launch"));
        names
    }
}

#[test]
fn a_yes_locks_the_plan_on_the_screen_and_allows_nothing() {
    let Some(desk) = Desk::new() else { return };
    let grants = desk.lab.grants();
    let mut fake = desk.fake();
    let mut announced = (0, 0);
    let proposal = propose_with(
        desk.lab.state(),
        &desk.selection,
        true,
        &install,
        |_, most, attempt| {
            announced = most;
            attempt(&mut fake)
        },
    );
    assert!(proposal.is_ok());
    // Both tasks, twice each without and with the reference edit, in 3 arms.
    assert_eq!(announced.0, 24);
    assert!((1..=24).contains(&fake.calls), "{}", fake.calls);

    let refused = desk.lock(&mut |_| false).err();
    assert!(matches!(refused, Some(Stop::Declined)), "{refused:?}");
    assert_eq!(desk.locked(), Vec::<String>::new());

    let mut seen = String::new();
    let id = desk.lock(&mut |screen| {
        seen = screen.to_owned();
        true
    });
    let (plan, launch) = stages::launch(desk.lab.state(), &id.unwrap()).unwrap();
    let (first, program) = (&plan.schedule()[0], desk.program());
    let expected = format!(
        "Suite      suite_{}
Tasks      free_tenth
           price_cap
Question   Is current better than ordinary?
Arms       bare      the source, without documentation, instructions, skills and memory
           ordinary  the source with its documentation
           current   everything that the setup keeps
Setup      readme (documentation) only in ordinary and current
           rules (instructions) only in current
Not known  the exact release of the model
Agent      OpenCode at {}, fixed by checksum
Model      example/Model-1.5, effort high, up to 32000 tokens per answer
           It can hold 200000 tokens. Close to that OpenCode asks for a summary of
           the conversation and goes on with it. That counts as a call.
Provider   \"Example Provider\", account personal
           https://models.example.com/v1
           You declare this as a subscription. It can still cost extra, for example
           when the included usage is used up.
Runs       6, which is 2 tasks in 3 arms, once each
           The first one is {} in the arm {}.
           and up to 6 more if a limit of the provider ends one
Each run   15 min, 40 calls, 2048 MiB memory, 1024 processes, 200% of a core
           plus up to 10 min if it waits for the provider, so 25 min at most
           512 MiB new files in the project, 64 at home, 256 in each temporary folder
At most    480 calls to the model in 5 h, plus the checks of each result
           and up to 120 more if replies break off
           Each arm adds 2 runs and up to 160 calls. For fewer of them:
           --profiles ordinary,current
Keeps      This plan in private state.
Now        Nothing was sent, and no agent has started. bench run asks again before that.",
        &*desk.selection.suite,
        program.display(),
        first.task_id,
        first.arm_id
    );
    assert_eq!(seen, expected);

    assert_eq!(launch.agent.model, "example/Model-1.5");
    assert_eq!(plan.schedule().len(), 6);
    let route = plan.subscription().unwrap();
    let program = install(&launch.agent).unwrap();
    assert_eq!(route.harness_build_digest, *program.build_digest());
    assert_eq!(route.settings_digest, *program.settings_digest());
    assert_eq!(desk.lab.grants(), grants, "a lock permits nothing");
}

#[test]
fn the_plan_keeps_the_chosen_runs_and_their_exact_time() {
    let Some(mut desk) = Desk::new() else { return };
    desk.selection.profiles = vec![Profile::Ordinary, Profile::Current];
    desk.selection.repetitions = 3;
    desk.selection.timeout_seconds = 91;
    let mut seen = String::new();
    let id = desk.lock(&mut |screen| {
        seen = screen.to_owned();
        true
    });
    for part in [
        "\nRuns       12, which is 2 tasks in 2 arms, 3 times each\n",
        "\nEach run   91 s, 40 calls,",
        " if it waits for the provider, so 691 s at most\n",
        "\nAt most    960 calls to the model in 4 h 37 min, plus",
    ] {
        assert!(seen.contains(part), "{part}\n{seen}");
    }
    assert!(!seen.contains("--profiles"), "{seen}");
    let (plan, _) = stages::launch(desk.lab.state(), &id.unwrap()).unwrap();
    assert_eq!(plan.schedule().len(), 12);
    let config = &plan.draft().review()["policy"]["config"];
    assert_eq!(config["repetitions"], 3);
    assert_eq!(config["timeout_seconds"], 91);
}

/// Not every model has such a setting, and nobody may invent one.
#[test]
fn a_missing_effort_is_visible_and_stays_missing() {
    let Some(desk) = Desk::new() else { return };
    let mut agent = desk.agent();
    agent["effort"] = Value::Null;
    desk.write(&agent, &setup());
    let mut seen = String::new();
    let id = desk.lock(&mut |screen| {
        seen = screen.to_owned();
        true
    });
    for part in [
        "\n           the effort of the model\n",
        "\nModel      example/Model-1.5, effort not set, the provider decides, up to 32000",
    ] {
        assert!(seen.contains(part), "{part}\n{seen}");
    }
    let (plan, launch) = stages::launch(desk.lab.state(), &id.unwrap()).unwrap();
    assert_eq!(
        (&plan.expected().effort, &launch.agent.effort),
        (&None, &None)
    );
}

/// The person agreed to what the screen showed, and to nothing newer.
#[test]
fn a_change_while_the_lock_question_is_open_locks_nothing() {
    let Some(desk) = Desk::new() else { return };
    type Change = (PathBuf, fn(&Path), fn(&Stop) -> bool);
    let validation = format!("stage_validation_{}.json", &*desk.selection.suite);
    fn edit(file: &Path, change: impl FnOnce(&mut Value)) {
        let mut value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        change(&mut value);
        fs::write(file, value.to_string()).unwrap();
    }
    let changed = |stop: &Stop| matches!(stop, Stop::Changed);
    let changes: [Change; 7] = [
        (
            desk.selection.agent.clone(),
            |file| {
                edit(file, |agent| {
                    agent["subscription"]["account"] = json!("work")
                })
            },
            changed,
        ),
        // The plan only has a short name, which stays the same here.
        (
            desk.selection.agent.clone(),
            |file| edit(file, |agent| agent["model"] = json!("example-model-1.5")),
            changed,
        ),
        (
            desk.selection.agent.clone(),
            |file| edit(file, |agent| agent["limits"]["memory_mib"] = json!(4096)),
            changed,
        ),
        (
            desk.selection.setup.clone(),
            |file| {
                edit(file, |setup| {
                    setup["components"][1]["material"] = json!(false)
                })
            },
            changed,
        ),
        (
            desk.program(),
            |file| {
                let mut bytes = fs::read(file).unwrap();
                bytes.push(0);
                fs::write(file, bytes).unwrap();
            },
            changed,
        ),
        (
            desk.lab.state().join(&validation),
            |file| rewrite(file, |record| record["positions"] = json!([1])),
            changed,
        ),
        (
            desk.lab.state().join(&validation),
            |file| fs::write(file, "{}").unwrap(),
            |stop| matches!(stop, Stop::Suite(suite::Stop::Stage(_))),
        ),
    ];
    for (n, (file, change, expected)) in changes.into_iter().enumerate() {
        let original = fs::read(&file).unwrap();
        let asked = Cell::new(0);
        let refused = desk.lock(&mut |_| {
            asked.set(asked.get() + 1);
            change(&file);
            true
        });
        let refused = refused
            .err()
            .unwrap_or_else(|| panic!("change {n} was locked"));
        assert!(expected(&refused), "{n} {refused:?}");
        assert_eq!((asked.get(), desk.locked()), (1, vec![]), "{n}");
        fs::write(&file, original).unwrap();
    }
    assert!(desk.lock(&mut |_| true).is_ok());
}

#[test]
fn nothing_is_built_without_a_permission_and_a_person() {
    let Some(desk) = Desk::new() else { return };
    let state = desk.lab.state();
    let unattended = propose_with(state, &desk.selection, false, &install, |_, _, _| {
        panic!("nobody can answer")
    });
    assert!(matches!(unattended.err(), Some(Stop::Unattended)));

    // Even then a person learns what is wrong with a file.
    let mut twice = setup();
    twice["components"][1]["component_id"] = json!("readme");
    desk.write(&desk.agent(), &twice);
    let refused = propose_with(state, &desk.selection, false, &install, |_, _, _| {
        panic!("a wrong setup")
    });
    let refused = refused.err();
    assert!(matches!(refused, Some(Stop::Faults(_))), "{refused:?}");
    desk.write(&desk.agent(), &setup());

    // Other cases than the ones that somebody allowed.
    let record = stages::validation(state, &desk.selection.suite).unwrap().0;
    let cases = state.join(format!("stage_cases_{}.json", &*record.set));
    let original = fs::read(&cases).unwrap();
    rewrite(&cases, |record| {
        record["cases"]["cases"][1]["prompt"] = json!("Other");
    });
    let refused = desk.refused();
    let stale = matches!(refused, Stop::Suite(suite::Stop::Stale));
    assert!(stale, "{refused:?}");
    fs::write(&cases, original).unwrap();

    for name in stored(state) {
        if name.starts_with("grant_") {
            fs::remove_file(state.join(name)).unwrap();
        }
    }
    let refused = desk.refused();
    assert!(matches!(refused, Stop::Unchecked), "{refused:?}");
}

#[test]
fn a_person_learns_of_everything_wrong_before_the_first_build() {
    let Some(mut desk) = Desk::new() else { return };
    let mut agent = desk.agent();
    agent["max_retries"] = json!(2);
    agent["program"] = json!("agent");
    let none = json!({"format":"profile-components-1","components":[]});
    desk.write(&agent, &none);
    let refused = desk.refused();
    let points = |stop: &Stop, profiles: &[Profile]| {
        let points = answer::points(stop, profiles).into_iter();
        points.map(|p| (p.file, p.reason)).collect::<Vec<_>>()
    };
    let all = [
        ("agent", "program"),
        ("agent", "max_retries"),
        ("setup", "unreviewed"),
        ("setup", "unreviewed"),
    ];
    assert_eq!(points(&refused, &[]), all);
    let list = answer::list(&refused, &[]).unwrap();
    assert!(list.contains("An agent may read AGENTS.md"), "{list}");

    // Refusals of the planner itself.
    let blocked = |setup: &mut Value| setup["components"][1]["state"] = json!("blocked_host");
    let same = |setup: &mut Value| setup["components"][0]["state"] = json!("essential");
    let kind = |setup: &mut Value| setup["components"][1]["kind"] = json!("documentation");
    type Row = (fn(&mut Value), &'static str, &'static str);
    let table: [Row; 3] = [
        (blocked, "blocked", "material: rules. Compare"),
        (same, "no_difference", "--profiles ordinary,current"),
        (kind, "agent_file", "rules: An agent loads"),
    ];
    for (change, reason, text) in table {
        let mut setup = setup();
        change(&mut setup);
        desk.write(&desk.agent(), &setup);
        let refused = desk.refused();
        let profiles = &desk.selection.profiles;
        assert_eq!(points(&refused, profiles), [("setup", reason)]);
        let list = answer::list(&refused, profiles).unwrap();
        assert!(list.contains(text), "{list}");
    }

    let mut agent = desk.agent();
    agent["limits"]["memory_mib"] = json!(1);
    desk.write(&agent, &setup());
    let refused = desk.refused();
    assert!(matches!(refused, Stop::Unfit("limits")), "{refused:?}");
    assert_eq!(points(&refused, &[]), [("agent", "limits")]);

    // The name of the model reaches the agent with its task.
    let mut agent = desk.agent();
    agent["model"] = example()["cases"][0]["canary"].clone();
    desk.write(&agent, &setup());
    assert_eq!(points(&desk.refused(), &[]), [("agent", "model")]);

    let inside = desk.lab.file("agent.json");
    fs::write(&inside, desk.agent().to_string()).unwrap();
    desk.selection.agent = inside;
    let refused = desk.refused();
    assert!(matches!(refused, Stop::Inside("--agent")), "{refused:?}");
    desk.selection.agent = desk.lab.case.dir.0.join("missing.json");
    let refused = desk.refused();
    assert!(
        matches!(refused, Stop::Unreadable("--agent")),
        "{refused:?}"
    );
}

/// A project that needs its documentation in order to build.
struct Needy<'a>(&'a mut Fake);

impl Driver for Needy<'_> {
    fn identity(&self) -> String {
        self.0.identity()
    }
    fn verifier(&self) -> Option<Value> {
        self.0.verifier()
    }
    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        if tree.files().contains_key("README.md") {
            self.0.observe(tree, queries, seed)
        } else {
            Observation::Broken
        }
    }
}

#[test]
fn only_tasks_that_work_in_every_arm_are_compared() {
    let Some(desk) = Desk::new() else { return };
    let refused = desk.propose(&mut Needy(&mut desk.fake())).err();
    let Some(Stop::Nothing(rows)) = &refused else {
        panic!("{refused:?}")
    };
    assert_eq!(rows.len(), 2);
    let list = answer::list(refused.as_ref().unwrap(), &[]).unwrap();
    let row = "free_tenth (bare): the project does not build in this arm";
    assert!(list.contains(row), "{list}");

    let mut lost = desk.fake();
    lost.lost = Some(3);
    let refused = desk.propose(&mut lost).err();
    assert!(matches!(refused, Some(Stop::Lost(_))), "{refused:?}");
}
