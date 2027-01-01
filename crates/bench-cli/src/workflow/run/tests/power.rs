//! The computer loses power at any moment of a run. `power/lab.py` records a
//! command of the person, cuts it off at every moment and goes on in what a
//! disk could have kept.
use super::*;
use crate::{
    broker::tests::Scratch, remote::tests::connection::through, workflow::suite::check::tests::Fake,
};
use std::{env, io::Write, process::Command};

/// Everything outside the private state that both commands need.
struct Place {
    dir: PathBuf,
    agents: Agents,
    verifier: RefCell<Fake>,
}

impl Machine for Place {
    fn install(&self, agent: &Preset) -> trial::Result<Installed> {
        install(agent)
    }
    fn visible(&self) -> trial::Result<Visible> {
        Ok(names())
    }
    fn tools(&self, toolchain: &Path) -> prepare::Result<Installation> {
        let (_, tools) = rust::library(toolchain, "any")?;
        Ok(without_sandbox(&self.dir)(tools))
    }
    fn create(&self, dir: &Path, job: &Job, stamp: Stamp) -> trial::Result<()> {
        let (agent, tools) = self.worker(job)?;
        let limits = job.agent.limits();
        self.agents
            .create(dir, &job.plan, stamp, agent, tools, limits)
    }
    fn open<'p>(&self, dir: &Path, job: &'p Job) -> trial::Result<Runner<'p>> {
        let (agent, tools) = self.worker(job)?;
        self.agents.open(dir, &job.plan, agent, tools)
    }
    fn judge(
        &self,
        _: &Path,
        _: &Grading,
        work: &mut dyn FnMut(&mut dyn Judge) -> Option<Halt>,
    ) -> Result<Option<Halt>, suite::Stop> {
        Ok(work(&mut *self.verifier.borrow_mut()))
    }
    fn free(&self, _: &Path) -> Result<Limits, suite::Stop> {
        Ok(Limits {
            cpu_millis: 100_000,
            ram_bytes: MUCH,
            processes: 1 << 20,
            scratch_bytes: 1 << 50,
            files: 1 << 40,
        })
    }
}

/// The script starts this test again for each command.
#[test]
#[ignore = "traces a process and needs Bubblewrap"]
fn a_power_loss_neither_forgets_nor_repeats_a_call() {
    let Some(step) = env::var_os("MFB_POWER_STEP") else {
        let lab = "src/workflow/run/tests/power/lab.py";
        let lab = Path::new(env!("CARGO_MANIFEST_DIR")).join(lab);
        let dir = Scratch::new();
        let mut python = Command::new("/usr/bin/python3");
        python.args(["-I", "-B"]).arg(lab);
        let ran = python.arg(env::current_exe().unwrap()).arg(&dir.0).status();
        assert!(ran.unwrap().success());
        return;
    };
    let folder = PathBuf::from(env::var_os("MFB_POWER_DIR").unwrap());
    let about = folder.join("about.json");
    if step == "plan" {
        let desk = go::desk(900).unwrap();
        let id = desk.lock(&mut |_| true).unwrap();
        let known = json!({"dir":desk.lab.case.dir.0,"state":desk.lab.state(),
            "id":id["plan_".len()..],"pin":desk.fake().pin});
        fs::write(about, known.to_string()).unwrap();
        // The next steps need its files.
        std::mem::forget(desk);
        return;
    }
    let known: Value = serde_json::from_slice(&fs::read(about).unwrap()).unwrap();
    let text = |name: &str| known[name].as_str().unwrap();
    let mut verifier = Fake::default();
    verifier.pin = serde_json::from_value(known["pin"].clone()).unwrap();
    let place = Place {
        dir: text("dir").into(),
        agents: Agents::new(solve),
        verifier: verifier.into(),
    };
    let mut log = fs::File::options()
        .append(true)
        .open(folder.join("said"))
        .unwrap();
    // Its progress is no part of the private state.
    let mut say = |text: &str| writeln!(log, "{text}").unwrap();
    let mut provider = through(folder.join("curl"));
    let how = match step.to_str().unwrap() {
        "run" => How::First,
        "resume" => How::Again,
        other => panic!("{other}"),
    };
    let mut asked = 0;
    let mut ask = |_: &str| {
        asked += 1;
        true
    };
    let mut tell = |event: Event| {
        if let Event::Graded(count) = event {
            say(&format!("graded {count}"));
        }
    };
    let id = text("id").to_owned().try_into().unwrap();
    let hands = Hands {
        ask: Some(&mut ask),
        provider: &mut provider,
        cancel: &AtomicBool::new(false),
        tell: &mut tell,
        stop_after: None,
    };
    let ran = run_with(&place, Path::new(text("state")), &id, how, hands);
    let ran = match ran {
        Ok(shown) => {
            let progress = shown.progress.map(|p| [p.launched, p.graded]);
            json!({"places":progress,"code":shown.code,"halt":shown.halt.map(|h| format!("{h:?}"))})
        }
        Err(stop) => json!({ "stop": format!("{stop:?}") }),
    };
    say(&json!({"asked":asked,"ran":ran}).to_string());
}
