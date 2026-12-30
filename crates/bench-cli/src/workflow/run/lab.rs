//! From a plan that `bench plan` locked to its last grade, with the real
//! sandbox, the real OpenCode and the real verifier. Only the provider is a
//! script. `scripts/check-prepare-command.py --lab` prepares the plan.
use super::*;
use crate::broker::{Call, Outcome, Simulated};
use serde_json::Value;
use std::env::var;

const SOLVED: &str = "/// The price of an order in cents.\npub fn cost(n: usize) -> usize {\n    (n - n / 10) * 7\n}\n";

/// Lets each agent solve its task with one command.
struct Script<'a> {
    connected: usize,
    answered: usize,
    /// Ctrl+C at this answer.
    stop: (usize, &'a AtomicBool),
}

impl broker::Provider for Script<'_> {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        broker::Provider::send(&mut |input: &str| self.reply(input), input, call)
    }
}

impl Script<'_> {
    fn reply(&mut self, input: &str) -> (Simulated, String) {
        self.answered += 1;
        if self.answered == self.stop.0 {
            self.stop.1.store(true, Ordering::Relaxed);
        }
        let request: Value = serde_json::from_str(input).unwrap();
        let done = request["messages"].as_array().unwrap().last().unwrap()["role"] == "tool";
        let choice = if done {
            json!({"message":{"role":"assistant","content":"Done."},"finish_reason":"stop"})
        } else {
            let command = format!("cat > src/lib.rs <<'END'\n{SOLVED}END");
            let input = json!({ "command": command }).to_string();
            let function = json!({"name":"shell","arguments":input});
            let call = json!({"type":"function","id":"call_0","function":function});
            let message = json!({"role":"assistant","content":"","tool_calls":[call]});
            json!({"message":message,"finish_reason":"tool_calls"})
        };
        let key = format!("{} {:?}", self.answered, std::time::Instant::now());
        let reply = Simulated::Demand {
            provider_key: Id::of(key.as_bytes()),
            units: 1,
        };
        (reply, json!({ "choices": [choice] }).to_string())
    }
}

impl Provider for Script<'_> {
    fn notes(&self, _: &Account) -> Option<Vec<String>> {
        Some(vec!["A script on this computer.".into()])
    }
    fn connect(&mut self, broker: &Broker, route: Route, _: &Account) -> Result<(), String> {
        self.connected += 1;
        let session = broker::Session {
            route,
            window: Id::of(b"window"),
            expires_boot_ms: boot_ms() + 24 * 60 * 60 * 1000,
            proof: None,
            guaranteed_through_ms: 0,
        };
        broker
            .sign_in(session)
            .map_err(|error| format!("{error:?}"))
    }
    fn ready(&mut self, _: &Broker) -> Result<(), String> {
        Ok(())
    }
    fn seen(&mut self) -> Vec<String> {
        vec![]
    }
}

#[test]
#[ignore = "requires a plan of check-prepare-command.py, OpenCode 2.6.7 and the dedicated Linux lab for trials"]
fn a_locked_plan_runs_stops_and_resumes_in_the_real_sandbox() {
    let state = PathBuf::from(var("BENCH_TEST_STATE").unwrap());
    let plan = var("BENCH_TEST_PLAN").unwrap();
    let id = plan.strip_prefix("plan_").unwrap().to_owned();
    let id: Namespace = id.try_into().unwrap();
    let go = |how, stop, person: bool| {
        let cancel = AtomicBool::new(false);
        let mut script = Script {
            connected: 0,
            answered: 0,
            stop: (stop, &cancel),
        };
        let mut ask = |screen: &str| {
            println!("{screen}");
            true
        };
        let mut told = Vec::new();
        let mut tell = |step: Event| {
            let line = answer::event(&step, boot_ms());
            println!("{line}");
            told.push(line);
        };
        let hands = Hands {
            ask: person.then_some(&mut ask as Ask),
            provider: &mut script,
            cancel: &cancel,
            tell: &mut tell,
        };
        let shown = run(&state, &id, how, hands).unwrap();
        println!("{:?} {:?} {:?}", shown.code, shown.halt, shown.progress);
        (shown, script.answered, told)
    };

    // The third agent is stopped before it gets its first answer.
    let (shown, answered, _) = go(How::First, 5, true);
    assert_eq!((shown.code, shown.halt), (None, Some(Halt::Cancelled)));
    assert_eq!((shown.places, answered), (6, 5));
    assert_eq!((shown.progress.launched, shown.progress.graded), (3, 2));

    // Nobody has to be there, and nothing runs twice.
    let (shown, answered, told) = go(How::Again, 0, false);
    // One place has no verdict, so the evaluation stays incomplete.
    assert_eq!((shown.code, shown.halt), (Some(3), None));
    assert_eq!((shown.progress.launched, shown.progress.graded), (6, 6));
    assert_eq!(answered, 6);
    let launched: Vec<_> = told
        .iter()
        .filter(|line| line.starts_with("Run "))
        .collect();
    assert_eq!(launched, ["Run 4 of 6 …", "Run 5 of 6 …", "Run 6 of 6 …"]);

    let (shown, answered, told) = go(How::Again, 0, false);
    assert_eq!((shown.code, answered, told.len()), (Some(3), 0, 0));
}
