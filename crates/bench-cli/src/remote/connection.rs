//! What `bench run` needs around the calls to OpenCode Go: the question for
//! the key, a look at the allowance before every launch, and the sign-in to
//! the ledger.
use super::{Case, End, Key, NoKey, NotReady, OpenCodeGo, Sender, Used, Window, key};
use crate::{
    broker::{self, Broker, Call, Error, Id, Left, Outcome, Route, Session, boot_ms},
    permission,
    preset::Account,
    workflow::run,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::sleep,
    time::{Duration, Instant},
};

const QUESTION: &str = "Key for OpenCode Go (it is not shown):";
/// For one look at the usage page, and for all tries together.
const LOOK: Duration = Duration::from_secs(20);
const TRIES: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_secs(2);

type Question = Box<dyn FnMut(&str, &AtomicBool) -> Option<String>>;
type Opener = Box<dyn Fn(Key) -> Result<Sender, NotReady>>;
type Protection = fn() -> Result<(), NoKey>;

/// The connection of one command. It asks for the key only once.
pub struct Connection {
    /// Somebody can type the key.
    attended: bool,
    /// Set by Ctrl+C.
    stop: Arc<AtomicBool>,
    pub(super) protect: Protection,
    pub(super) ask: Question,
    pub(super) open: Opener,
    pub(super) tries: Duration,
    provider: Option<OpenCodeGo>,
    signed: Option<(Route, Id)>,
    /// What the last look at the usage page has shown, if it could be read.
    used: Option<Used>,
}

impl Connection {
    #[must_use]
    pub fn new(attended: bool, stop: Arc<AtomicBool>) -> Self {
        Self {
            attended,
            stop,
            protect: key::protect,
            ask: Box::new(permission::secret),
            open: Box::new(Sender::new),
            tries: TRIES,
            provider: None,
            signed: None,
            used: None,
        }
    }

    /// One try to read the usage page, or `None` without a key.
    fn glance(&mut self) -> Option<Result<Window, End>> {
        self.used = None;
        let (began, stop) = (Instant::now(), &self.stop);
        let seen = self.provider.as_mut()?.window(&mut || {
            let left = LOOK.checked_sub(began.elapsed());
            let left = left.filter(|_| !stop.load(Ordering::Relaxed))?;
            let (send, reply) = (left, left);
            Some(Left { send, reply })
        });
        Some(seen.map(|(window, used)| {
            self.used = Some(used);
            window
        }))
    }

    /// The usage page. It is no model call, so it can be read again.
    fn look(&mut self) -> Result<(), String> {
        let began = Instant::now();
        loop {
            let stop = self.stop.clone();
            match self.glance().ok_or("There is no connection.")? {
                Ok(Window::Open) => return Ok(()),
                Ok(Window::UsedUp(until)) => {
                    return Err(format!(
                        "The allowance of OpenCode Go is used up until {until} UTC."
                    ));
                }
                Err(End {
                    case: Case::Unconnected | Case::Overloaded,
                    ..
                }) if began.elapsed() < self.tries && !stop.load(Ordering::Relaxed) => {
                    sleep(PAUSE);
                }
                Err(end) => {
                    return Err(format!(
                        "OpenCode Go did not say whether its allowance is open. The last try: {end}."
                    ));
                }
            }
        }
    }
}

impl broker::Provider for Connection {
    fn send(&mut self, input: &str, call: &Call<'_>) -> Outcome {
        match &mut self.provider {
            Some(provider) => provider.send(input, call),
            None => Outcome::Unsent,
        }
    }
}

impl run::Provider for Connection {
    fn notes(&self, to: &Account) -> Option<Vec<String>> {
        let agent = super::curl::AGENT;
        (to.destination == super::curl::GO).then(|| {
            [
                "After your yes, this program asks for your API key. It stays in",
                "memory only, so each command asks again.",
                "At the start, before each run and at the end, the usage page of",
                "OpenCode Go is read. That is no call to the model.",
                "If \"Use balance\" is on, a call can cost extra once the included",
                "usage is used up. Turn it off on the page of OpenCode Go. This",
                "program stops as soon as a reply says that its call cost extra. A",
                "reply that breaks off or comes too late cannot say so. That can",
                "happen several times.",
                &format!("Every request names this program as {agent},"),
                "and each run has an ID of its own.",
            ]
            .map(str::to_owned)
            .into()
        })
    }

    fn asks(&self) -> bool {
        self.attended
    }

    fn connect(&mut self, broker: &Broker, route: Route, _: &Account) -> Result<(), String> {
        let unsafe_here =
            "This system could store the key after a crash, so this program does not ask for it.";
        (self.protect)().map_err(|_| unsafe_here)?;
        if !self.attended {
            return Err(
                "Nobody can type the key for OpenCode Go here. Go on in a terminal, without --ci and --format json."
                    .into(),
            );
        }
        let Some(typed) = (self.ask)(QUESTION, &self.stop) else {
            // Ctrl+C is only a key while nothing is shown.
            self.stop.store(true, Ordering::Relaxed);
            return Err("Nobody typed a key for OpenCode Go.".into());
        };
        let key = Key::new(&typed).map_err(|error| match error {
            NoKey::Shape => "That is not a key of OpenCode Go. Nothing was sent.",
            NoKey::Memory => unsafe_here,
        })?;
        let sender = (self.open)(key).map_err(|error| match error {
            NotReady::Tool(name) => format!("{name} is missing or cannot be used."),
            NotReady::Version => "curl has to be version 8.4.0 or newer and support HTTPS.".into(),
        })?;
        self.provider = Some(OpenCodeGo::new(sender));
        self.look()?;
        let window = open(broker, route)?;
        let session = Session {
            route,
            window,
            // The key has no known end. The provider refuses it when it is over.
            expires_boot_ms: i64::MAX,
            proof: None,
            guaranteed_through_ms: 0,
        };
        let signed = broker.sign_in(session);
        signed.map_err(|_| "The record of the calls cannot be used.")?;
        self.signed = Some((route, window));
        Ok(())
    }

    fn stopped(&self) -> Option<String> {
        let end = self.provider.as_ref().and_then(OpenCodeGo::stopped)?;
        Some(format!("The last call to OpenCode Go: {end}."))
    }

    fn ready(&mut self, broker: &Broker) -> Result<(), String> {
        let (route, window) = self.signed.ok_or("There is no connection.")?;
        self.look()?;
        if open(broker, route)? != window {
            return Err("The allowance of OpenCode Go was used up, and a new one has begun. Go on with bench resume.".into());
        }
        Ok(())
    }

    fn used(&mut self, now: bool) -> Vec<String> {
        let over = self.stop.load(Ordering::Relaxed) || self.stopped().is_some();
        if over || self.signed.is_none() {
            return vec![];
        }
        // A page that could not be read a moment ago is not worth another wait.
        if now && self.used.is_some() {
            self.glance();
        }
        self.used.unwrap_or_default().lines()
    }

    fn seen(&mut self) -> Vec<String> {
        let seen = self.provider.as_mut().map(OpenCodeGo::seen);
        seen.unwrap_or_default()
    }
}

/// The window of the ledger, once the usage page has said that it is open.
fn open(broker: &Broker, route: Route) -> Result<Id, String> {
    broker.open_window(route).map_err(|error| match error {
        Error::Allowance(until) => {
            let left = until.unwrap_or_default().saturating_sub(boot_ms());
            let minutes = left.max(0) as u64;
            let minutes = minutes.div_ceil(60_000);
            format!("The allowance of OpenCode Go is used up. Try again in {minutes} minutes.")
        }
        Error::Quarantined => {
            "A call for this account was paid outside the subscription, so nothing more is sent. Look at the billing page of OpenCode Go.".into()
        }
        _ => "The record of the calls cannot be used.".into(),
    })
}
