//! Opt-in verifiers for synthetic projects on a dedicated Linux host.
//! Use the fixed C recipes below or the reviewed builds in `project`.
//! No project commands run on the host.
pub mod load;
pub mod project;
mod tools;

use modernflowbench_core::{
    inventory::digest,
    suite::{Driver, Observation, Query, Tree},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    process::{Command, Stdio},
};

pub(crate) const SANDBOX: &str = concat!(names!(python), include_str!("sandbox.py"));
const SERVICES: &str = include_str!("services.py");
const LIMITS: [&str; 14] = [
    "MemoryMax=256M",
    "MemorySwapMax=0",
    "OOMPolicy=continue",
    "TasksMax=32",
    "RuntimeMaxSec=60",
    // A crash must not leave the memory of a program in the system's store.
    "LimitCORE=0",
    "TimeoutStopSec=1",
    "KillMode=control-group",
    "CPUQuota=100%",
    // Keys of the user belong to the kernel and not to any file.
    "KeyringMode=private",
    // The same calls as in a trial. The last three can open sockets past the
    // last rule here.
    "SystemCallFilter=~@keyring syslog perf_event_open \
     io_uring_setup io_uring_enter io_uring_register",
    "SystemCallErrorNumber=EPERM",
    "SystemCallArchitectures=native",
    // Others can lead out of an empty network, such as `AF_VSOCK`.
    "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
];

/// Fixed entry points. Never taken from a project file or a worker message.
#[derive(Clone, Copy)]
pub enum Recipe {
    Parcel,
    Rewards,
}

/// The trusted controller and a pin of the tools on its host.
pub struct Verifier {
    recipe: Recipe,
    script: String,
    tools: tools::Tools,
    pin: Value,
    identity: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    built: bool,
    answers: Vec<Option<String>>,
}

impl Verifier {
    /// Call only on a host approved for the synthetic verifier lab.
    pub fn new(recipe: Recipe) -> io::Result<Self> {
        Self::with_script(recipe, SANDBOX.into())
    }

    pub(crate) fn with_script(recipe: Recipe, script: String) -> io::Result<Self> {
        let tools = tools::Tools::load()?;
        let mode = match recipe {
            Recipe::Parcel => "parcel",
            Recipe::Rewards => "rewards",
        };
        let script = format!("mode = '{mode}'\n{SERVICES}\n{script}");
        let pin = json!({"format":"verifier-1","recipe":mode,"script_digest":digest(&json!([script,LIMITS,include_str!("mod.rs"),include_str!("tools.rs")])),
            "toolchain_digest":tools.digest,"isolation":"bubblewrap","memory_bytes":256<<20,
            "tasks":32,"timeout_seconds":60,"cpu_percent":100});
        let identity = digest(&pin);
        Ok(Self {
            pin,
            recipe,
            script,
            tools,
            identity,
        })
    }

    fn run(&self, job: &Value) -> Option<Reply> {
        let mut nonce = [0; 16];
        fs::File::open("/dev/urandom")
            .ok()?
            .read_exact(&mut nonce)
            .ok()?;
        let unit = format!("--unit=mfb-verify-{:032x}", u128::from_be_bytes(nonce));
        let mut child = Command::new("/usr/bin/timeout")
            .args(["--kill-after=2", "65", "/usr/bin/systemd-run", &unit])
            .args(["--user", "--pipe", "--wait", "--collect", "--quiet"])
            .args(["--expand-environment=no", "--working-directory=/"])
            .args(LIMITS.iter().flat_map(|limit| ["-p", limit]))
            .args(["/usr/bin/env", "-i", "PATH=/usr/bin", "/usr/bin/python3"])
            .args(["-I", "-S", "-c", &self.script])
            .env_clear()
            .env("XDG_RUNTIME_DIR", std::env::var_os("XDG_RUNTIME_DIR")?)
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let sent = child.stdin.take()?.write_all(job.to_string().as_bytes());
        let mut bytes = Vec::new();
        let read = child.stdout.take()?.take(8 << 20).read_to_end(&mut bytes);
        let status = child.wait().ok()?;
        (sent.is_ok() && read.is_ok() && status.success() && bytes.len() < 8 << 20).then_some(())?;
        serde_json::from_slice(&bytes).ok()
    }
}

// Only inputs cross into the transient service. The collector, never the
// project, binds the answers to their check IDs.
fn request(recipe: Recipe, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Option<Value> {
    let files = tree.files();
    let size: usize = files.values().map(|file| file.bytes().len()).sum();
    if tree.has_links()
        || size > 8 << 20
        || files.len() > 256
        || queries.len()
            + queries
                .iter()
                .filter(|q| matches!(recipe, Recipe::Rewards) && q.input == "repeat")
                .count()
            > 14
        || queries.iter().any(|q| q.input.len() > 65536)
    {
        return None;
    }
    let inputs: Vec<_> = queries.iter().map(|q| q.input).collect();
    if matches!(recipe, Recipe::Rewards)
        && inputs
            .iter()
            .any(|input| !matches!(*input, "balance" | "collect" | "repeat" | "outage"))
    {
        return None;
    }
    let files = files
        .iter()
        .map(|(path, file)| {
            let data: String = file.bytes().iter().map(|b| format!("{b:02x}")).collect();
            (path.clone(), json!({"exec":file.exec(),"data":data}))
        })
        .collect::<serde_json::Map<_, _>>();
    Some(json!({"files":files,"inputs":inputs,"seed":seed}))
}

fn observed(reply: Option<Reply>, queries: &[Query<'_>]) -> Observation {
    match reply {
        Some(reply) if !reply.built && reply.answers.is_empty() => Observation::Broken,
        Some(reply) if reply.built && reply.answers.len() == queries.len() => {
            let names = queries.iter().map(|q| q.check_id.to_owned());
            Observation::Answers(names.zip(reply.answers).collect())
        }
        _ => Observation::Lost,
    }
}

impl Driver for Verifier {
    fn identity(&self) -> String {
        if self.tools.unchanged() {
            self.identity.clone()
        } else {
            String::new()
        }
    }

    fn verifier(&self) -> Option<Value> {
        Some(self.pin.clone())
    }

    fn observe(&mut self, tree: &Tree, queries: &[Query<'_>], seed: u64) -> Observation {
        if self.identity() != self.identity {
            return Observation::Lost;
        }
        let reply = request(self.recipe, tree, queries, seed).and_then(|job| self.run(&job));
        observed(reply, queries)
    }
}

#[cfg(test)]
mod tests;
