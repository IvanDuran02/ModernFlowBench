//! From a frozen suite, a described setup and an agent to a locked plan. The
//! checks run once more in every arm, which a person allowed with
//! `bench suite validate`. No worker starts here and nothing is sent.
pub mod answer;
mod screen;
use super::suite::{self, check};
use crate::{
    permission::Ask,
    preset::{Fault, Preset},
    stages::{self, Launch, Tried},
    trial::{self, harness::Installed},
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Config, Draft, Driver, Exclusion, Namespace, Profile, Refusal, Request, Stamp, Suite,
        unreviewed,
    },
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Selection {
    pub suite: Namespace,
    pub agent: PathBuf,
    pub setup: PathBuf,
    pub profiles: Vec<Profile>,
    pub repetitions: u64,
    pub timeout_seconds: u64,
}

/// Everything wrong with the files that a person wrote.
#[derive(Debug, Default)]
pub struct Faults {
    pub agent: Vec<Fault>,
    pub setup: Option<Refusal>,
    /// Files of the project that nobody decided about.
    pub open: Vec<String>,
}

/// Why nothing was locked. Names in it can come from the project.
#[derive(Debug)]
pub enum Stop {
    /// Private state, the tools of the project, or the room for its builds.
    Suite(suite::Stop),
    /// Nobody allows the checks of this suite any more.
    Unchecked,
    /// This option names a file that cannot be read, or one in the project.
    Unreadable(&'static str),
    Inside(&'static str),
    Faults(Faults),
    /// The program of the agent, and what it needs.
    Program(&'static str),
    /// The agent cannot work in one of the arms, or not within its limits.
    Unfit(&'static str),
    /// This arm would start like the ordinary one.
    Same(&'static str),
    /// These parts of the setup are blocked and important.
    Blocked(Vec<String>),
    /// No task works in every arm.
    Nothing(Vec<Exclusion>),
    /// The checks of this task gave no usable answer.
    Lost(String),
    Large,
    Unattended,
    Declined,
    Changed,
    /// The core refuses a setting that nobody can choose here.
    Unsupported,
}

impl From<suite::Stop> for Stop {
    fn from(stop: suite::Stop) -> Self {
        match stop {
            suite::Stop::Unattended => Self::Unchecked,
            other => Self::Suite(other),
        }
    }
}

impl From<stages::Error> for Stop {
    fn from(error: stages::Error) -> Self {
        Self::Suite(error.into())
    }
}

type Install<'a> = &'a dyn Fn(&Preset) -> trial::Result<Installed>;
/// Tries every task in every arm with one driver.
type Attempt<'a> = &'a dyn Fn(&mut dyn Driver) -> Result<Draft, Stop>;

/// Everything that decides what the plan says, read again after the answer.
struct Inputs {
    suite: Suite,
    tried: Tried,
    agent: Preset,
    setup: Vec<u8>,
    program: Installed,
}

impl Inputs {
    fn read(state: &Path, selection: &Selection, install: Install) -> Result<Self, Stop> {
        let suite = stages::suite(state, &format!("suite_{}", &*selection.suite))?;
        let (tried, _) = stages::validation(state, &selection.suite)?;
        let environment = stages::environment(state, &tried.environment_id)?;
        let project = stages::inventory(state, &environment.inventory_id)?.root;
        let file = |path: &Path, option| {
            suite::read(path, &project).map_err(|stop| match stop {
                suite::Stop::Inside => Stop::Inside(option),
                _ => Stop::Unreadable(option),
            })
        };
        let agent = file(&selection.agent, "--agent")?;
        let setup = file(&selection.setup, "--setup")?;
        let (tree, _) = suite.verifier_inputs().ok_or(suite::Stop::Ungradable)?;
        let mut faults = Faults::default();
        let agent = Preset::read(&agent).map_err(|found| faults.agent = found);
        match unreviewed(&setup, tree) {
            Ok(files) => faults.open = files,
            Err(why) => faults.setup = Some(why),
        }
        let agent = match agent {
            Ok(agent) if faults.setup.is_none() && faults.open.is_empty() => agent,
            _ => return Err(Stop::Faults(faults)),
        };
        let program = install(&agent).map_err(|error| match error {
            trial::Error::Sandbox(needs) => Stop::Program(needs),
            trial::Error::Refused(Refusal::Config("model name")) => fault("model"),
            _ => Stop::Unsupported,
        })?;
        Ok(Self {
            suite,
            tried,
            agent,
            setup,
            program,
        })
    }

    fn digest(&self) -> String {
        digest(&json!([
            "plan-inputs-1",
            self.suite.digest(),
            self.tried.environment_id,
            self.tried.set,
            self.tried.positions,
            self.tried.subject,
            self.agent,
            format!("{:x}", Sha256::digest(&self.setup)),
            self.program.build_digest(),
            self.program.settings_digest(),
        ]))
    }

    fn request(&self, selection: &Selection) -> Result<Request, Stop> {
        let random = stages::random().map_err(stages::Error::from)?;
        // Below 2^52, so that every reader of JSON gets the same number.
        let seed = u64::from_str_radix(&random[..13], 16).expect("hexadecimal digits");
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let (build, settings) = (self.program.build_digest(), self.program.settings_digest());
        Ok(Request {
            stamp: Stamp {
                namespace: random.try_into().expect("32 hexadecimal digits"),
                created_ms: now.map_or(0, |now| now.as_millis() as u64),
            },
            config: Config {
                config_version: "subscription-1".into(),
                profiles: selection.profiles.clone(),
                repetitions: selection.repetitions,
                timeout_seconds: selection.timeout_seconds,
                max_spend_usd_micros: None,
                subscription: Some(self.agent.subscription(build, settings)),
                ..Config::default()
            },
            seed,
            expected: self.agent.identity(),
            portable: false,
        })
    }
}

fn fault(reason: &'static str) -> Stop {
    let detail = String::new();
    Stop::Faults(Faults {
        agent: vec![Fault { reason, detail }],
        ..Faults::default()
    })
}

fn refused(why: Refusal) -> Stop {
    match why {
        Refusal::Leak(place) if place == "expected.model_id" => fault("model"),
        Refusal::NoDifference(arm) => Stop::Same(arm),
        Refusal::Incomplete(parts) => Stop::Blocked(parts),
        Refusal::NoContrast(excluded) => Stop::Nothing(excluded),
        Refusal::Unverified(task, _) => Stop::Lost(task),
        Refusal::Driver => suite::Stop::Tool(None).into(),
        Refusal::Limit(_) => Stop::Large,
        Refusal::Format(_)
        | Refusal::Path(_)
        | Refusal::Link(..)
        | Refusal::Leak(_)
        | Refusal::Component(..) => Stop::Faults(Faults {
            setup: Some(why),
            ..Faults::default()
        }),
        _ => Stop::Unsupported,
    }
}

/// A complete plan that nobody has confirmed.
pub struct Proposal {
    inputs: Inputs,
    draft: Draft,
}

/// Try every task in every arm. `start` hears of the most builds and seconds
/// before the first one. `attended` says whether somebody can lock the result.
pub fn propose(
    state: &Path,
    selection: &Selection,
    attended: bool,
    start: impl FnOnce((usize, u64)),
) -> Result<Proposal, Stop> {
    let install = &Preset::install;
    propose_with(
        state,
        selection,
        attended,
        install,
        |check, most, attempt| {
            start(most);
            check::drive(state, check, attempt)
        },
    )
}

fn propose_with(
    state: &Path,
    selection: &Selection,
    attended: bool,
    install: Install,
    run: impl FnOnce(&check::Check, (usize, u64), Attempt) -> Result<Draft, Stop>,
) -> Result<Proposal, Stop> {
    let inputs = Inputs::read(state, selection, install)?;
    let request = inputs.request(selection)?;
    // Everything that is wrong without a build is said before the first one.
    let arms = inputs.suite.starts(&inputs.setup, &request);
    let fits = inputs
        .program
        .fits(&arms.map_err(refused)?, &inputs.agent.limits());
    fits.map_err(|error| match error {
        trial::Error::Refused(Refusal::Config(what)) => Stop::Unfit(what),
        _ => Stop::Unsupported,
    })?;
    let check = check::again(state, &inputs.suite, &inputs.tried)?;
    // Without an answer at the end, the builds would be for nothing.
    if !attended {
        return Err(Stop::Unattended);
    }
    let tasks: Vec<_> = inputs.suite.tasks().collect();
    let most = check.value.in_arms(&tasks, selection.profiles.len());
    let draft = run(&check.value, most, &|driver| {
        let draft = inputs.suite.propose(&inputs.setup, request.clone(), driver);
        draft.map_err(refused)
    })?;
    Ok(Proposal { inputs, draft })
}

/// Show the plan, ask, and save it after a yes. This allows no run.
pub fn lock(
    state: &Path,
    selection: &Selection,
    proposal: Proposal,
    ask: Ask,
) -> Result<String, Stop> {
    lock_with(state, selection, proposal, ask, &Preset::install)
}

fn lock_with(
    state: &Path,
    selection: &Selection,
    proposal: Proposal,
    ask: Ask,
    install: Install,
) -> Result<String, Stop> {
    let Proposal { inputs, draft } = proposal;
    if !ask(&screen::screen(selection, &inputs, &draft)) {
        return Err(Stop::Declined);
    }
    // The plan follows from its inputs and from what the checks showed, which
    // is part of it. So nothing has to be built again.
    if Inputs::read(state, selection, install)?.digest() != inputs.digest() {
        return Err(Stop::Changed);
    }
    let confirmed = draft.digest().to_owned();
    let plan = draft.lock(&confirmed).map_err(refused)?;
    let launch = Launch {
        environment_id: inputs.tried.environment_id,
        agent: inputs.agent,
    };
    Ok(stages::save_launch(state, &plan, &launch)?)
}

#[cfg(test)]
pub(in crate::workflow) mod tests;
