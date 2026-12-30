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
    /// One request to the model. `None` if the conversation ended instead.
    pub(crate) fn ask(&mut self, id: u64, body: &Value) -> Option<Value> {
        self.send("infer", &json!({"id":id,"input":body.to_string()}));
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
pub(crate) struct Agents(Fake);

impl Agents {
    pub(crate) fn new(work: impl Fn(&mut Worker<'_>, &str) + Send + Sync + 'static) -> Self {
        let fake = Fake::new(move |inside, task| {
            work(&mut Worker(inside), task["prompt"].as_str().unwrap());
        });
        // A worker blocked on inference normally has to be stopped.
        *fake.0.exit.lock().unwrap() = (None, Some(0));
        Self(fake)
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
        Runner::open_worker(Box::new(self.0.clone()), dir, plan, Some(agent), tools)
    }
}
