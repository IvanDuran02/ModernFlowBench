//! What a run needs around its calls, with a script in place of curl.
use super::{Scratch, planted, script};
use crate::{
    broker::{Billing, Broker, Call, Id, Left, Outcome, Provider as _, Route},
    preset::Account,
    remote::{Connection, NoKey, Sender, curl::GO},
    workflow::run::Provider,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// OpenCode Go for one test. It answers from two files.
pub(crate) struct Go {
    dir: Scratch,
    /// How often somebody was asked for the key.
    pub asked: Rc<Cell<usize>>,
    pub stop: Arc<AtomicBool>,
}

pub(crate) fn page(limits: [&str; 3]) -> Value {
    let limit = |status| json!({"status":status,"resetsAt":"2026-12-31T10:20:30.000Z"});
    let [rolling, weekly, monthly] = limits.map(limit);
    let usage = json!({"rolling":rolling,"weekly":weekly,"monthly":monthly});
    json!({"answer":json!({ "usage": usage }).to_string()})
}

/// Nothing is used up, and this much is used in percent.
pub(crate) fn filled(used: [Value; 3]) -> Value {
    let limit =
        |percent| json!({"status":"ok","percent":percent,"resetsAt":"2026-12-31T10:20:30.000Z"});
    let [rolling, weekly, monthly] = used.map(limit);
    let usage = json!({"rolling":rolling,"weekly":weekly,"monthly":monthly});
    json!({"answer":json!({ "usage": usage }).to_string()})
}

/// An answer with this status instead.
pub(crate) fn status(status: u16, answer: &Value) -> Value {
    json!({"answer":answer.to_string(),"report":format!("mfb-1 {status} 300 0.001200 \n")})
}

/// No connection to the provider.
pub(crate) fn offline() -> Value {
    json!({"exit":7,"report":"mfb-1 000 0 0.000000 \n","answer":""})
}

/// A whole reply in pieces, with this end.
pub(crate) fn told(usage: &Value) -> Value {
    let piece = json!({"choices":[{"delta":{"content":"Edit it."},"finish_reason":"stop"}],
        "usage":usage});
    json!({"answer":format!("data: {piece}\n\ndata: [DONE]\n\n")})
}

pub(crate) fn paid(source: &str) -> Value {
    told(&json!({"prompt_tokens":1,"cost":0,
        "opencode":{"billing_source":source,"allowance":0.002}}))
}

impl Go {
    pub fn new() -> Self {
        let dir = Scratch::new();
        symlink(script(), dir.0.join("curl")).unwrap();
        let go = Self {
            dir,
            asked: Rc::default(),
            stop: Arc::default(),
        };
        go.usage(&[page(["ok"; 3])]);
        go.chat(&[paid("go")]);
        go
    }
    /// The next looks at the usage page. The last one stays.
    pub fn usage(&self, answers: &[Value]) {
        fs::write(self.dir.0.join("usage"), json!(answers).to_string()).unwrap();
    }
    pub fn chat(&self, answers: &[Value]) {
        fs::write(self.dir.0.join("chat"), json!(answers).to_string()).unwrap();
    }
    /// Everything that was sent since the last question.
    pub fn sent(&self) -> Vec<String> {
        let file = self.dir.0.join("seen");
        let text = fs::read_to_string(&file).unwrap_or_default();
        fs::write(&file, "").unwrap();
        text.lines().map(str::to_owned).collect()
    }
    pub fn connection(&self, typed: Option<&str>) -> Connection {
        let mut connection = Connection::new(typed.is_some(), self.stop.clone());
        let (asked, typed) = (self.asked.clone(), typed.map(str::to_owned));
        connection.ask = Box::new(move |question, _| {
            assert!(question.contains("not shown"));
            asked.set(asked.get() + 1);
            // Without a line the question has ended with Ctrl+C.
            typed.clone().filter(|typed| typed != "^C")
        });
        let curl = self.dir.0.join("curl");
        connection.open = Box::new(move |key| Sender::with(&curl, GO, key));
        // Enough for one more look.
        connection.tries = Duration::from_secs(1);
        connection
    }
}

/// For a command of its own, with this script in place of curl.
pub(crate) fn through(curl: PathBuf) -> Connection {
    let mut connection = Connection::new(true, Arc::default());
    connection.ask = Box::new(|_, _| Some(planted()));
    connection.open = Box::new(move |key| Sender::with(&curl, GO, key));
    connection
}

fn account(destination: &str) -> Account {
    let account = json!({"provider":"OpenCode Go","account":"personal","destination":destination});
    serde_json::from_value(account).unwrap()
}

fn route() -> Route {
    Route {
        provider: Id::of(b"provider"),
        account: Id::of(b"account"),
        destination: Id::of(b"destination"),
        harness_build: Id::of(b"harness"),
        model_controls: Id::of(b"model"),
        billing: Billing::Subscription,
    }
}

#[test]
fn remote_connection_leads_only_to_its_own_address() {
    let go = Go::new();
    let connection = go.connection(None);
    let notes = connection.notes(&account(GO)).unwrap();
    // Next to the name of the entry, no line breaks in a terminal of 80 columns.
    assert!(notes.iter().all(|line| line.len() <= 69), "{notes:?}");
    let notes = notes.join("\n");
    for part in [
        "asks for your API key",
        "usage page",
        "Use balance",
        "breaks off or comes too late cannot say so",
    ] {
        assert!(notes.contains(part), "{notes}");
    }
    for other in [
        "https://opencode.ai/inference/go/",
        "https://opencode.ai/inference/zen",
        "https://models.example.com/v1",
    ] {
        assert_eq!(connection.notes(&account(other)), None);
    }
    assert_eq!((go.asked.get(), go.sent().len()), (0, 0));
}

#[test]
fn remote_connection_needs_a_key_and_an_open_allowance() {
    let go = Go::new();
    let dir = Scratch::new();
    let broker = Broker::create(&dir.0, Id::of(b"runner")).unwrap();
    let refused = |typed: Option<&str>, asked, looks| {
        let mut connection = go.connection(typed);
        let text = connection
            .connect(&broker, route(), &account(GO))
            .unwrap_err();
        assert!(!text.contains(&planted()), "{text}");
        assert_eq!(go.asked.replace(0), asked);
        assert_eq!(go.sent(), vec!["usage"; looks]);
        // Nothing goes out through a connection that has not begun.
        assert!(connection.ready(&broker).is_err());
        assert!(connection.used(false).is_empty() && connection.used(true).is_empty());
        go.sent();
        text
    };
    assert!(refused(None, 0, 0).starts_with("Nobody can type the key"));
    assert!(!go.stop.load(Ordering::Relaxed));
    assert!(refused(Some("^C"), 1, 0).starts_with("Nobody typed a key"));
    assert!(go.stop.swap(false, Ordering::Relaxed));
    assert!(refused(Some(""), 1, 0).starts_with("That is not a key"));
    assert!(refused(Some("a key"), 1, 0).starts_with("That is not a key"));

    let key = planted();
    // Nobody types a key that a crash could store.
    let mut connection = go.connection(Some(&key));
    connection.protect = || Err(NoKey::Memory);
    let text = connection.connect(&broker, route(), &account(GO));
    assert!(text.unwrap_err().contains("could store the key"));
    assert_eq!((go.asked.get(), go.sent().len()), (0, 0));
    // Whoever can type it hears early that this will be asked.
    assert!(connection.asks() && !go.connection(None).asks());

    for (answer, text) in [
        (
            page(["ok", "rate-limited", "ok"]),
            "The allowance of OpenCode Go is used up until 2026-12-31 10:20 UTC.",
        ),
        (
            page(["ok", "new", "ok"]),
            "OpenCode Go did not say whether its allowance is open. The last try: answered in an unknown form (usage.weekly.status).",
        ),
        (
            status(
                401,
                &json!({"error":{"type":"AuthError","message":"private"}}),
            ),
            "OpenCode Go did not say whether its allowance is open. The last try: refused, because the key is not valid (status 401, AuthError).",
        ),
        (
            json!({"echo":true}),
            "OpenCode Go did not say whether its allowance is open. The last try: reply contained the key and was dropped.",
        ),
    ] {
        go.usage(&[answer]);
        assert_eq!(refused(Some(&key), 1, 1), text);
    }
}

#[test]
fn remote_connection_starts_nothing_after_a_stop() {
    let go = Go::new();
    let dir = Scratch::new();
    let broker = Broker::create(&dir.0, Id::of(b"runner")).unwrap();
    let mut connection = go.connection(Some(&planted()));
    connection.connect(&broker, route(), &account(GO)).unwrap();
    go.chat(&[told(&json!({"prompt_tokens":1,"cost":0}))]);
    let minute = Duration::from_secs(60);
    let left = || {
        Some(Left {
            send: minute,
            reply: minute,
        })
    };
    let call = Call::alone(Id::of(b"call"), Id::of(b"attempt"), &left);
    let input = "{\"messages\":[]}";
    assert_eq!(connection.stopped(), None);
    let first = connection.send(input, &call);
    assert!(matches!(first, Outcome::Uncertain { .. }));
    assert!(matches!(connection.send(input, &call), Outcome::Unsent));
    let why = "reply did not say clearly who paid (usage.opencode.billing_source)";
    let text = connection.stopped().unwrap();
    assert_eq!(text, format!("The last call to OpenCode Go: {why}."));
    assert!(connection.used(true).is_empty());
    assert_eq!(go.sent(), ["usage", "chat"]);
}

#[test]
fn remote_connection_shows_how_much_is_used_and_never_fails_for_it() {
    let go = Go::new();
    let dir = Scratch::new();
    let broker = Broker::create(&dir.0, Id::of(b"runner")).unwrap();
    let mut connection = go.connection(Some(&planted()));
    let odd = filled([json!(100), json!("7"), json!(101)]);
    let new = filled([json!(0), json!(12), json!(30.5)]);
    go.usage(&[odd, new, offline()]);
    connection.connect(&broker, route(), &account(GO)).unwrap();
    let lines = |used: [&str; 3]| {
        let names = ["5-hour", "weekly", "monthly"].into_iter().zip(used);
        let line = |(name, used)| format!("The {name} limit of OpenCode Go: {used}.");
        names.map(line).collect::<Vec<_>>()
    };
    let unknown = "not known how much is used";
    let first = lines(["100 % used", unknown, unknown]);
    // It does not read the page again without a reason.
    assert_eq!(
        [(); 2].map(|()| connection.used(false)),
        [&first; 2].map(Vec::clone)
    );
    assert_eq!(go.sent(), ["usage"]);
    assert_eq!(
        connection.used(true),
        lines(["0 % used", "12 % used", unknown])
    );
    // Without a connection there is one try, and then none.
    for looks in [1, 0] {
        go.sent();
        assert_eq!(connection.used(true), lines([unknown; 3]));
        assert_eq!(go.sent().len(), looks);
    }
    assert_eq!(connection.stopped(), None);
    // After Ctrl+C nobody waits for it.
    go.stop.store(true, Ordering::Relaxed);
    assert!(connection.used(true).is_empty());
}

#[test]
fn remote_connection_looks_again_before_every_launch() {
    let go = Go::new();
    let dir = Scratch::new();
    let broker = Broker::create(&dir.0, Id::of(b"runner")).unwrap();
    let mut connection = go.connection(Some(&planted()));
    // An error of the page is worth another look.
    let open = page(["ok"; 3]);
    go.usage(&[status(503, &json!({})), open.clone()]);
    connection.connect(&broker, route(), &account(GO)).unwrap();
    assert_eq!(go.sent(), ["usage"; 2]);
    connection.ready(&broker).unwrap();
    assert_eq!((go.asked.get(), go.sent().len()), (1, 1));

    go.usage(&[page(["rate-limited", "ok", "ok"]), open]);
    let text = connection.ready(&broker).unwrap_err();
    assert!(
        text.contains("used up until 2026-12-31 10:20 UTC"),
        "{text}"
    );
    connection.ready(&broker).unwrap();

    // The ledger knows of an end that the page no longer shows.
    let window = broker.open_window(route()).unwrap();
    broker.end_window(route(), window, None).unwrap();
    let text = connection.ready(&broker).unwrap_err();
    assert_eq!(
        text,
        "The allowance of OpenCode Go was used up, and a new one has begun. Go on with bench resume."
    );

    // Ctrl+C ends the look at once.
    go.sent();
    go.stop.store(true, Ordering::Relaxed);
    assert!(connection.ready(&broker).is_err());
    assert!(go.sent().is_empty());
}
