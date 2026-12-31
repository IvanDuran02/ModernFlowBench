//! What a worker finds besides `/usr` and its own file: an installed program,
//! and the tools and registry packages that prepared its project. All arms get
//! the same, and nobody in the sandbox can change it.
use super::{
    Error, Result,
    harness::{self, Installed},
    sandbox::Host,
};
use crate::{
    prepare::{self, Installation, Offline, Tools},
    supervisor,
};
use modernflowbench_core::{
    inventory::digest,
    suite::{
        Locked, Sha,
        prepared::{Preparation, Tool},
    },
};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

const BIN: &str = "/tools/bin";
const CARGO: &str = "/tools/bin/cargo";
const LINKER: &str = "target.x86_64-unknown-linux-gnu.linker=";

#[derive(Default)]
pub(super) struct Extra {
    /// Tools of the project outside `/usr`, as the plan pins them.
    tools: BTreeMap<String, Tool>,
    /// The compilers among all tools of the project, at one more place.
    links: Vec<(&'static str, String)>,
    /// Places in the sandbox, and the checked files behind them.
    mounts: BTreeMap<String, String>,
    /// Folders with programs. They come before `/usr/bin`.
    path: Vec<&'static str>,
    env: BTreeMap<&'static str, String>,
    /// The approved archives, and the code that unpacks them.
    archives: Option<Sha>,
    /// Their files, from the first check until the end of this runner.
    packages: Option<Offline<'static>>,
}

impl Extra {
    /// Everything that the plan alone decides. This reads no tool.
    pub fn new(plan: &Locked) -> Self {
        let mut extra = Self::default();
        if let Some(prepared) = plan.preparation() {
            extra.configure(prepared);
        }
        extra
    }

    /// A new run needs every mounted tool itself. A copy that another run has
    /// left could be gone tomorrow, so it must not decide.
    pub fn require(&self, installation: &Installation) -> Result<()> {
        let mut places = self.tools.keys();
        match places.find(|place| !installation.names(place)) {
            Some(place) => Err(Error::Tools(prepare::Error::Tool(place.clone()))),
            None => Ok(()),
        }
    }

    /// Check the tools of the project and the program, unpack its packages and
    /// mount all of them for its workers. Without a preparation there are none.
    pub fn supply(
        &mut self,
        host: &dyn Host,
        plan: &Locked,
        program: Option<&mut Installed>,
        installation: &Installation,
    ) -> Result<Tools> {
        let (copies, none) = (host.copies(), BTreeMap::new());
        let approved = plan.preparation().map_or(&none, |p| &p.record.tools);
        let tools = copies.supply(approved, installation);
        let tools = tools.map_err(Error::Tools)?;
        if let Some(program) = program {
            program.tools = copies.keep(&program.tools).map_err(Error::Tools)?;
            self.mount(&program.tools)?;
        }
        self.mount(&tools)?;
        if self.archives.is_some()
            && let Some(prepared) = plan.preparation()
        {
            self.packages = Some(host.unpack(&tools, prepared)?);
        }
        Ok(tools)
    }

    /// Whether the packages are still the unpacked ones. Unlike a tool they
    /// have no approved digest of their own, so nothing can replace them.
    pub fn check(&self) -> prepare::Result<()> {
        self.packages.as_ref().map_or(Ok(()), Offline::check)
    }

    /// Add what the packages take next to each sandbox.
    pub fn claim(&self, claim: supervisor::Limits) -> supervisor::Limits {
        let packages = self.packages.as_ref();
        packages.map_or(claim, |packages| packages.claim(claim))
    }

    /// One place cannot hold two files. The record names its own places.
    pub(super) fn mount(&mut self, tools: &Tools) -> Result<()> {
        if !tools.neutral() {
            return Err(Error::Sandbox("would show where a tool is installed"));
        }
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
        self.archives = Offline::digest(&prepared.record);
        let mounted = prepared.record.tools.iter();
        let mounted = mounted.filter(|(place, _)| place.starts_with("/tools/"));
        self.tools = mounted.map(|(p, tool)| (p.clone(), tool.clone())).collect();
        let links = prepare::links(&prepared.record.tools).into_iter();
        self.links = links.map(|(link, file)| (link, file.to_owned())).collect();
        if self
            .tools
            .keys()
            .any(|place| Path::new(place).starts_with(BIN))
        {
            self.path.push(BIN);
        }
        if !self.tools.contains_key(CARGO) {
            return;
        }
        // The home folder of an arm is not a place for downloads and locks.
        self.env.insert("CARGO_HOME", "/tmp/cargo".into());
        self.env.insert("CARGO_NET_OFFLINE", "true".into());
        // The same file as in the approved build, whatever `cc` is later.
        let argv = &prepared.record.recipe.argv;
        let linker = argv.iter().find_map(|arg| arg.strip_prefix(LINKER));
        if let Some(Ok(linker)) = linker.map(serde_json::from_str) {
            let name = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER";
            self.env.insert(name, linker);
        }
    }

    /// Whatever a worker could notice of its surroundings, except for where
    /// its files come from. Without mounted files it notices nothing of a
    /// preparation. `settings` are those of an installed program.
    pub fn sandbox(&self, host: &dyn Host, settings: Option<&Sha>) -> String {
        let host = harness::sandbox(host.digest(), settings);
        if self.tools.is_empty() && self.links.is_empty() && self.archives.is_none() {
            return host;
        }
        let [env, _] = self.arguments();
        let (tools, links) = (&self.tools, &self.links);
        let prepared = json!([
            "prepared-2",
            host,
            "--ro-bind",
            tools,
            "--symlink",
            links,
            env
        ]);
        match &self.archives {
            Some(archives) => digest(&json!(["packages-1", prepared, archives])),
            None => digest(&prepared),
        }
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
        for (link, file) in &self.links {
            files.extend(["--symlink".into(), file.clone(), (*link).into()]);
        }
        for (place, folder) in self.packages.iter().flat_map(Offline::mounts) {
            let folder = folder.to_string_lossy().into_owned();
            files.extend(["--ro-bind".into(), folder, place.into()]);
        }
        [env, files]
    }
}

/// Names a tool or the packages by the place in the sandbox, never by the host
/// path.
pub(super) fn changed(error: &prepare::Error) -> String {
    match error {
        prepare::Error::Tool(place) => format!("prepared tool changed: {place}"),
        other => format!("{other:?}"),
    }
}
