//! From a plan that `bench plan` locked to its last grade, with the real
//! sandbox, the real OpenCode and the real verifier. Only the provider is a
//! script, and curl for the connection to OpenCode Go.
//! `scripts/check-prepare-command.py --lab` prepares the plan.
use super::*;
use crate::{
    broker::{Call, Outcome, Simulated},
    remote::tests::{connection::Go, planted},
};
use serde_json::Value;
use std::env::var;

const SOLVED: &str = "/// The price of an order in cents.\npub fn cost(n: usize) -> usize {\n    (n - n / 10) * 7\n}\n";

/// Agents start at the top of the project, also if its library lies deeper.
fn command() -> String {
    let library = var("BENCH_TEST_LIBRARY").unwrap();
    format!("cat > {library} <<'END'\n{SOLVED}END")
}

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
            let input = json!({ "command": command() }).to_string();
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
    /// Those of the connection that goes on later. With others it would have to
    /// ask again.
    fn notes(&self, to: &Account) -> Option<Vec<String>> {
        Go::new().connection(None).notes(to)
    }
    fn asks(&self) -> bool {
        false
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
    fn stopped(&self) -> Option<String> {
        None
    }
    fn ready(&mut self, _: &Broker) -> Result<(), String> {
        Ok(())
    }
    fn used(&mut self, _: bool) -> Vec<String> {
        vec![]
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
    let go = |how, cancel: &AtomicBool, provider: &mut dyn Provider, person, stop_after| {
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
            ask: bool::then_some(person, &mut ask as Ask),
            provider,
            cancel,
            tell: &mut tell,
            stop_after,
        };
        let shown = run(&state, &id, how, hands).unwrap();
        println!("{:?} {:?} {:?}", shown.code, shown.halt, shown.progress);
        let progress = shown.progress.unwrap();
        (shown, told, (progress.launched, progress.graded))
    };

    // The third agent is stopped before it gets its first answer.
    let cancel = AtomicBool::new(false);
    let mut script = Script {
        connected: 0,
        answered: 0,
        stop: (5, &cancel),
    };
    let (shown, _, places) = go(How::First, &cancel, &mut script, true, None);
    assert_eq!((shown.code, shown.halt), (None, Some(Halt::Cancelled)));
    assert_eq!((shown.places, script.answered), (6, 5));
    assert_eq!(places, (3, 2));

    // A command that ends after the fourth place sends nothing for the fifth,
    // also when somebody repeats it.
    let provider = Go::new();
    provider.chat(&[json!({ "command": command() })]);
    let mut connection = provider.connection(Some(&planted()));
    for (person, chats) in [(true, 2), (false, 0)] {
        let (shown, _, places) = go(How::Again, &provider.stop, &mut connection, person, Some(4));
        assert_eq!((shown.code, shown.halt), (None, Some(Halt::Enough)));
        assert_eq!(places, (4, 4));
        let sent = provider.sent();
        assert_eq!(sent.iter().filter(|kind| *kind == "chat").count(), chats);
        assert_eq!(sent.is_empty(), chats == 0);
    }

    // Nobody has to agree to the whole plan again, and nothing runs twice.
    provider.chat(&[json!({ "command": command() })]);
    let (shown, told, places) = go(How::Again, &provider.stop, &mut connection, false, None);
    // One place has no verdict, so the evaluation stays incomplete.
    assert_eq!((shown.code, shown.halt), (Some(3), None));
    assert_eq!(places, (6, 6));
    let sent = provider.sent();
    assert_eq!(sent.iter().filter(|kind| *kind == "chat").count(), 4);
    let launched: Vec<_> = told
        .iter()
        .filter(|line| line.starts_with("Run "))
        .collect();
    assert_eq!(launched, ["Run 5 of 6 …", "Run 6 of 6 …"]);

    let (shown, told, _) = go(How::Again, &provider.stop, &mut connection, false, None);
    assert_eq!((shown.code, told.len()), (Some(3), 0));
    assert!(provider.sent().is_empty());
}
