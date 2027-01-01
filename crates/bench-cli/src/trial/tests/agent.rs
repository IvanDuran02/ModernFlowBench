//! A stand-in for the sandbox with an installed agent in it, for the tests of
//! the commands. Its journals, its broker and its time are real.
use super::*;

/// What an agent does with its task.
pub(crate) struct Worker<'a>(&'a mut Inside);

impl Worker<'_> {
    pub(crate) fn write(&self, path: &str, text: &str) {
        fs::write(self.0.project.join(path), text).unwrap();
    }
    fn send(&mut self, name: &str, value: &Value) {
        let line = json!({"version":wire::INSTALLED,"session":self.0.session,name:value});
        self.0.write(format!("{line}\n").as_bytes());
    }
    /// One request to the model, without a look at the reply.
    pub(crate) fn request(&mut self, id: u64, body: &Value) {
        self.send("infer", &json!({"id":id,"input":body.to_string()}));
    }
    /// One request to the model. `None` if the conversation ended instead.
    pub(crate) fn ask(&mut self, id: u64, body: &Value) -> Option<Value> {
        self.request(id, body);
        serde_json::from_str(&self.0.line()?).ok()
    }
    pub(crate) fn answer(&mut self) {
        self.send("answer", &json!("done"));
    }
    /// Wait until the coordinator has ended the conversation.
    pub(crate) fn stay(&mut self) {
        while self.0.line().is_some() {}
    }
}

#[derive(Clone)]
pub(crate) struct Agents(Fake, Arc<Mutex<Option<&'static str>>>);

impl Agents {
    pub(crate) fn new(work: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static) -> Self {
        let fake = Fake::new(move |inside, task| {
            work(&mut Worker(inside), task["prompt"].as_str().unwrap());
        });
        // A worker blocked on inference normally has to be stopped.
        *fake.0.exit.lock().unwrap() = (None, Some(0));
        Self(fake, Arc::default())
    }
    /// The next runner loses its coordinator at this step.
    pub(crate) fn crash_next(&self, step: &'static str) {
        *self.1.lock().unwrap() = Some(step);
    }
    /// From now on this is the computer.
    pub(crate) fn change(&self, kernel: &str) {
        *self.0.0.computer.lock().unwrap() = computer(kernel, 1, 1);
    }
    /// How often the kernel refuses a process and stops one for lack of memory,
    /// in each of the next sandboxes.
    pub(crate) fn count_next(&self, rows: &[(Option<u64>, Option<u64>)]) {
        let rows = rows
            .iter()
            .map(|&(refused_processes, oom_kills)| sandbox::Counts {
                oom_kills,
                refused_processes,
            });
        self.0.0.counts.lock().unwrap().extend(rows);
    }
    /// The next sandbox does not start.
    pub(crate) fn break_next(&self) {
        self.0.0.broken.store(true, Ordering::Relaxed);
    }
    pub(crate) fn create(
        &self,
        dir: &Path,
        plan: &Locked,
        stamp: Stamp,
        agent: Installed,
        tools: Installation,
        limits: Limits,
    ) -> Result<()> {
        let worker = (&*agent.relay(), Some(agent));
        let host = Box::new(self.0.clone());
        Runner::create_worker(host, dir, plan, stamp, worker, tools, limits).map(drop)
    }
    pub(crate) fn open<'p>(
        &self,
        dir: &Path,
        plan: &'p Locked,
        agent: Installed,
        tools: Installation,
    ) -> Result<Runner<'p>> {
        *self.0.0.place.lock().unwrap() = Some(dir.into());
        let host = Box::new(self.0.clone());
        let mut runner = Runner::open_worker(host, dir, plan, Some(agent), tools)?;
        runner.crash = self.1.lock().unwrap().take();
        Ok(runner)
    }
}
