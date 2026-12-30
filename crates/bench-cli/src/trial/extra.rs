//! What a worker finds besides `/usr` and its own file: an installed program,
//! and the tools that prepared its project. All arms get the same, and nobody
//! in the sandbox can change it.
use super::{
    Error, Result,
    harness::{self, Installed},
    sandbox::Host,
};
use crate::prepare::{self, Installation, Tools};
use modernflowbench_core::{
    inventory::digest,
    suite::{Locked, prepared::Preparation},
};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

const BIN: &str = "/tools/bin";
const CARGO: &str = "/tools/bin/cargo";
const LINKER: &str = "target.x86_64-unknown-linux-gnu.linker=";

#[derive(Default)]
pub(super) struct Extra {
    /// Places in the sandbox, and the checked files behind them.
    mounts: BTreeMap<String, String>,
    /// Folders with programs. They come before `/usr/bin`.
    path: Vec<&'static str>,
    env: BTreeMap<&'static str, String>,
}

impl Extra {
    /// Check the tools of the project and collect everything for its workers.
    /// Without a preparation there is nothing to supply.
    pub fn check(
        plan: &Locked,
        program: Option<&Installed>,
        installation: Installation,
    ) -> Result<(Tools, Self)> {
        let prepared = plan.preparation();
        if prepared.is_some_and(|p| !p.packages.files().is_empty()) {
            return Err(Error::Sandbox("cannot supply registry packages yet"));
        }
        let none = BTreeMap::new();
        let expected = prepared.map_or(&none, |p| &p.record.tools);
        let tools = installation.verify(expected).map_err(Error::Tools)?;
        let mut extra = Self::default();
        if let Some(program) = program {
            extra.mount(&program.tools)?;
        }
        extra.mount(&tools)?;
        if let Some(prepared) = prepared {
            extra.configure(prepared);
        }
        Ok((tools, extra))
    }

    /// One place cannot hold two files. The record names its own places.
    fn mount(&mut self, tools: &Tools) -> Result<()> {
        for (place, file) in tools.mounts() {
            let refused = || Error::Tools(prepare::Error::Tool(place.into()));
            let file = file.to_str().ok_or_else(refused)?;
            if self.mounts.insert(place.into(), file.into()).is_some() {
                return Err(refused());
            }
        }
        Ok(())
    }

    /// An ordinary `cargo test` has to work like the approved build.
    fn configure(&mut self, prepared: &Preparation) {
        if self
            .mounts
            .keys()
            .any(|place| Path::new(place).starts_with(BIN))
        {
            self.path.push(BIN);
        }
        if !self.mounts.contains_key(CARGO) {
            return;
        }
        // The home folder of an arm is not a place for downloads and locks.
        self.env.insert("CARGO_HOME", "/tmp/cargo".into());
        self.env.insert("CARGO_NET_OFFLINE", "true".into());
        // `cc` can lead through `/etc`, which no sandbox has.
        let argv = &prepared.record.recipe.argv;
        let linker = argv.iter().find_map(|arg| arg.strip_prefix(LINKER));
        if let Some(Ok(linker)) = linker.map(serde_json::from_str) {
            let name = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER";
            self.env.insert(name, linker);
        }
    }

    /// Whatever a worker could notice of its surroundings. Without mounted
    /// tools it notices nothing of a preparation.
    pub fn sandbox(&self, host: &dyn Host, program: Option<&Installed>, tools: &Tools) -> String {
        let host = harness::sandbox(host.digest(), program);
        let mounted: BTreeMap<_, _> = tools
            .mounts()
            .map(|(place, _)| (place, &tools.pins()[place]))
            .collect();
        if mounted.is_empty() {
            return host;
        }
        let [env, _] = self.arguments();
        digest(&json!(["prepared-1", host, "--ro-bind", mounted, env]))
    }

    /// Arguments for Bubblewrap, for the environment and for the files.
    pub fn arguments(&self) -> [Vec<String>; 2] {
        let mut path = self.path.clone();
        path.push("/usr/bin");
        let mut env = vec!["--setenv".into(), "PATH".into(), path.join(":")];
        for (name, value) in &self.env {
            env.extend(["--setenv".into(), (*name).into(), value.clone()]);
        }
        let mut files = Vec::new();
        for (place, file) in &self.mounts {
            files.extend(["--ro-bind".into(), file.clone(), place.clone()]);
        }
        [env, files]
    }
}

/// Names the tool by its place in the sandbox, never by its host path.
pub(super) fn changed(error: &prepare::Error) -> String {
    match error {
        prepare::Error::Tool(place) => format!("prepared tool changed: {place}"),
        other => format!("{other:?}"),
    }
}
