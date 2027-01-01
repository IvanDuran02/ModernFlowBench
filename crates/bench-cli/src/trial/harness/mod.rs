//! Installed workers. Only the controller chooses the files, settings and
//! model. A relay inside the sandbox has the same authority as any script.
mod opencode;
mod request;
mod usage;

use super::{
    End, Error, Limits, Locked, Refusal, Result, Runner, Sha, Stamp, Start, Systemd, memory,
    recording, wire,
};
use crate::prepare::{Installation, Tools};
use modernflowbench_core::{
    inventory::digest,
    suite::{Id, Identity},
};
use request::Policy;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) use opencode::approved_version;
pub(super) use usage::observed;

pub(super) const CHANGED: &str = "installed program changed";
const AGENT: &str = "/tools/agent";
const PYTHON: &str = "/usr/bin/python3";
const RELAY: &str = include_str!("relay.py");

/// The label of a model in plans and records, made from the provider's name for
/// it. Lower case, and `-` for a dot, slash or colon. It keeps a grader marker,
/// so that no plan can be made with one. OpenCode never sent a request for a
/// name with `#`, so no name can have any other character.
pub fn model_id(model: &str) -> Result<Id> {
    let label = |c: char| match c.to_ascii_lowercase() {
        c @ ('a'..='z' | '0'..='9' | '_' | '-') => Some(c),
        '.' | '/' | ':' => Some('-'),
        _ => None,
    };
    let label: Option<String> = model.chars().map(label).collect();
    let id: Option<Id> = label.and_then(|text| text.try_into().ok());
    Ok(id.ok_or(Refusal::Config("model name"))?)
}

/// The most tokens that a model can hold, and the most of one answer.
#[derive(Clone, Copy)]
pub struct Window {
    pub context: u32,
    pub output: u32,
}

impl Window {
    /// In a wider one the limit of a request could come before a summary.
    pub const WIDEST: u32 = 1_200_000;

    pub(crate) fn fits(self) -> bool {
        self.output < self.context && self.context <= Self::WIDEST
    }
}

/// Trusted local installation, single use. Inspect anew for every create or open.
pub struct Installed {
    pub(super) tools: Tools,
    policy: Policy,
    /// How to start OpenCode. Any other program takes the relay's interface.
    opencode: Option<Value>,
    settings: Sha,
}

impl Installed {
    /// A controller-selected program that takes the loopback provider URL and
    /// JSON settings as arguments, reads the prompt and prints its answer.
    /// `model` is the provider's name for it, whose [`model_id`] is in
    /// `identity`.
    pub fn inspect(path: &Path, identity: &Identity, model: &str, window: Window) -> Result<Self> {
        let policy = Policy::new(identity, model, window)?;
        Ok(Self::pinned(tools(path)?, policy, None))
    }

    /// For a model whose name is its own label.
    #[cfg(test)]
    pub(super) fn labelled(path: &Path, identity: &Identity, output: Option<u32>) -> Result<Self> {
        let model = identity.model_id.as_deref().unwrap_or_default();
        let window = output.map_or(WINDOW, |output| Window { output, ..WINDOW });
        Self::inspect(path, identity, model, window)
    }

    fn pinned(tools: Tools, policy: Policy, opencode: Option<Value>) -> Self {
        let settings = digest(&json!([
            "installed-1",
            tools.pins(),
            RELAY,
            policy,
            opencode,
            wire::INSTALLED,
            wire::MAX_REQUEST,
            wire::MAX_FRAME
        ]))
        .try_into()
        .expect("digest");
        Self {
            tools,
            policy,
            opencode,
            settings,
        }
    }

    #[must_use]
    pub fn settings_digest(&self) -> &Sha {
        &self.settings
    }

    #[must_use]
    pub fn build_digest(&self) -> &Sha {
        &self.tools.pins()[AGENT].sha256
    }

    /// Whether this program can work in every arm within these limits. Nobody
    /// should be asked to lock a plan that no run can start with.
    pub fn fits(&self, arms: &[Start], limits: &Limits) -> Result<()> {
        if self.opencode.is_some() {
            opencode::check_arms(arms.iter())?;
        }
        memory(arms.iter(), limits, &self.relay()).map(|_| ())
    }

    /// Whether an approved request asks for a summary of the conversation.
    /// Only OpenCode's way of asking is known.
    pub(super) fn summarizes(&self, body: &str) -> Option<bool> {
        self.opencode.as_ref().map(|_| opencode::summarizes(body))
    }

    pub(super) fn changed(&self) -> bool {
        self.tools.check().is_err()
    }

    pub(super) fn verify(&self, plan: &Locked) -> Result<Sha> {
        let expected = plan.expected();
        if expected.model_id.as_ref() != Some(&self.policy.label)
            || expected.effort != self.policy.effort
            || plan.subscription().is_some_and(|s| {
                s.settings_digest != self.settings || &s.harness_build_digest != self.build_digest()
            })
        {
            return Err(Refusal::Config("installed settings").into());
        }
        if self.opencode.is_some() {
            opencode::check_arms(plan.draft().starts())?;
        }
        if self.changed() {
            return Err(Error::Sandbox(CHANGED));
        }
        Ok(self.build_digest().clone())
    }

    pub(super) fn relay(&self) -> Vec<u8> {
        let activity = self.opencode.as_ref().map(|_| activity());
        let settings = json!({"policy": self.policy, "max_request":wire::MAX_REQUEST,
                              "max_frame":wire::MAX_FRAME,"agent":AGENT,
                              "opencode":self.opencode, "activity":activity});
        RELAY
            .replace("SETTINGS_JSON", &json!(settings.to_string()).to_string())
            .into_bytes()
    }
}

/// Where the relay reports the tools of OpenCode.
pub(super) fn activity() -> String {
    format!("/tmp/{}", recording::NAME)
}

fn tools(path: &Path) -> Result<Tools> {
    Installation::programs(AGENT, [(AGENT, path), (PYTHON, Path::new(PYTHON))])
        .map_err(|_| Error::Sandbox("check the installed worker and Python"))
}

/// Of a model that no test names.
#[cfg(test)]
pub(super) const WINDOW: Window = Window {
    context: 200_000,
    output: 32_000,
};

#[test]
fn installed_settings_pin_the_interpreter_separately() {
    let expected = modernflowbench_core::suite::fixture::request().expected;
    let path = Path::new("/usr/bin/true");
    let original = Installed::labelled(path, &expected, None).unwrap();
    // Substitute only the interpreter bytes. Neither executable is run.
    let tools = Installation::programs(AGENT, [(AGENT, path), (PYTHON, path)]).unwrap();
    let changed = Installed::pinned(
        tools,
        Policy::new(&expected, "model", WINDOW).unwrap(),
        None,
    );
    assert_eq!(original.build_digest(), changed.build_digest());
    assert_ne!(original.settings_digest(), changed.settings_digest());
}

pub(super) fn sandbox(host: String, settings: Option<&Sha>) -> String {
    match settings {
        Some(settings) => digest(&json!([
            "installed-1",
            host,
            "--ro-bind",
            "--mfb-v3",
            settings
        ])),
        None => host,
    }
}

pub(super) fn version(program: Option<&Installed>) -> u8 {
    if program.is_some() {
        wire::INSTALLED
    } else {
        wire::SCRIPT
    }
}

/// What may be sent for this input. Only a script chooses all of it.
pub(super) fn approved(
    program: Option<&Installed>,
    plan: &Locked,
    input: String,
) -> super::Ended<String> {
    match program {
        Some(agent) => agent.request(plan, &input),
        None => Ok(input),
    }
}

/// How the conversation ends if a line has this length with its line feed.
pub(super) fn oversized(program: Option<&Installed>, size: usize) -> Option<(End, String)> {
    match program {
        Some(_) => (size > wire::MAX_REQUEST).then(too_large),
        None => (size > wire::MAX_FRAME).then(|| (End::Protocol, "a line is too long".into())),
    }
}

/// One call more than the plan allows. A report finds it by these words, because
/// an attempt can also be refused for other reasons.
pub(crate) const TOO_MANY: &str = "too many requests";

pub(super) fn too_large() -> (End, String) {
    (End::Refused, "model request exceeds 8 MiB".into())
}

/// Nobody knows what the program would have done with a working connection.
pub(super) fn broken_exchange() -> (End, String) {
    let detail = "the exchange with the installed program broke";
    (End::Interrupted, detail.into())
}

impl<'p> Runner<'p> {
    /// Start a run with a real program. `tools` leads to exactly the files that
    /// the preparation of the project lists, and is empty without one.
    pub fn create_installed(
        dir: &Path,
        plan: &'p Locked,
        stamp: Stamp,
        program: Installed,
        tools: Installation,
        limits: Limits,
    ) -> Result<Self> {
        Self::create_worker(
            Box::new(Systemd),
            dir,
            plan,
            stamp,
            (&program.relay(), Some(program)),
            tools,
            limits,
        )
    }

    pub fn open_installed(
        dir: &Path,
        plan: &'p Locked,
        program: Installed,
        tools: Installation,
    ) -> Result<Self> {
        Self::open_worker(Box::new(Systemd), dir, plan, Some(program), tools)
    }
}

/// Only a coordinator reply can establish a context refusal. Never record
/// the provider's message, which may echo private input.
pub(super) fn check_reply(plan: &Locked, text: &str) -> super::Ended<()> {
    let invalid = || (End::Interrupted, "invalid model reply".to_string());
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| invalid())?;
    if plan.leaks(value.to_string().as_bytes()) {
        return Err(super::marked("reply"));
    }
    if value["error"]["code"] == "context_length_exceeded" {
        return Err((End::Refused, "provider context length exceeded".into()));
    }
    let choices = value["choices"].as_array().ok_or_else(invalid)?;
    if choices.len() != 1
        || !choices[0]["message"].is_object()
        || !choices[0]["finish_reason"].is_string()
    {
        return Err(invalid());
    }
    let calls = &choices[0]["message"]["tool_calls"];
    if !calls.is_null()
        && !calls
            .as_array()
            .is_some_and(|a| a.iter().all(serde_json::Value::is_object))
    {
        return Err(invalid());
    }
    Ok(())
}
