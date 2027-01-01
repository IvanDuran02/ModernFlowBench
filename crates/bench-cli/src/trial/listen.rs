//! What a worker says while the coordinator is busy, for example with the
//! provider. Its answer ends the attempt at once, and its edit counts from
//! then on. The open call goes on until its bill is here.
use super::{
    CallMonitor, End, Ended, Inference, Installed, Left, Locked, Outcome, Talk, Wait, Watch, again,
    boot_ms,
    broker::{Broker, Lease},
    decode, harness, sandbox, wire,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    ops::ControlFlow,
    os::unix::net::UnixStream,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

/// How long the rest of a line may take to arrive after a provider limit. It is
/// longer than the socket, or an installed program is just about to end.
const REST_MS: i64 = 1_500;

/// Stops the sandbox after an answer and takes the edit. Returns whether nothing
/// runs any more.
pub(super) type Halt<'a> = dyn Fn(&Watch) -> bool + Sync + 'a;

/// The permission of an attempt, for whoever must not touch its provider.
#[derive(Clone, Copy)]
pub(super) struct Approval<'a> {
    pub broker: &'a Broker,
    pub lease: &'a Lease,
    pub cap: i64,
}

impl Approval<'_> {
    pub fn valid(&self) -> Ended<()> {
        self.broker
            .validate_active(self.lease, self.cap)
            .map_err(|error| (End::Interrupted, format!("{error:?}")))
    }
}

impl Inference<'_> {
    pub(super) fn approval(&self) -> Approval<'_> {
        Approval {
            broker: self.broker,
            lease: &self.lease,
            cap: self.request_cap,
        }
    }
}

/// More bytes were waiting than can be checked, and an answer or a mistake
/// could lie in the part that was not read.
pub(super) fn overfull() -> Ended<String> {
    let detail = "more messages were waiting than can be checked";
    Err((End::Interrupted, detail.into()))
}

#[derive(Default)]
pub(super) struct Heard {
    /// Everything that was read and not used yet.
    pub received: Vec<u8>,
    /// Number of the last request in the lines that were looked at, where the
    /// next line starts, and up to where it has no end.
    number: u64,
    line: usize,
    searched: usize,
    /// The first line that ends the conversation.
    pub end: Option<Ended<String>>,
    /// It is an answer, and the sandbox was stopped for it. Whatever happens
    /// from then on cannot change this end any more.
    pub halted: bool,
    /// The worker has shut its connection, in one direction or in both.
    shut: bool,
    /// Nothing can come any more.
    gone: bool,
    /// There is more than can be checked.
    pub full: bool,
    /// Somebody knows that only the bill is missing.
    told: bool,
    /// Nobody could listen during a call, or look right after it while there was
    /// time. The worker may have answered.
    pub unheard: bool,
}

impl Heard {
    /// Lines from here on came after this request. Without it there can be room
    /// for more again.
    pub fn after(&mut self, request: u64) {
        (self.number, self.line, self.searched) = (request, 0, 0);
        self.full = false;
    }

    /// Look at each complete line that nobody has looked at, as if its turn had
    /// come. Returns the first one that ends the conversation. No request is
    /// sent, and `cap` is how many there may be.
    pub fn next(
        &mut self,
        program: Option<&Installed>,
        plan: &Locked,
        session: &str,
        cap: u64,
    ) -> Option<Ended<String>> {
        loop {
            let rest = &self.received[self.searched..];
            let end = rest.iter().position(|&byte| byte == b'\n');
            let until = end.map_or(self.received.len(), |at| self.searched + at);
            let line = &self.received[self.line..until];
            // An unfinished line must still have room for its line feed.
            if let Some(reason) = harness::oversized(program, line.len() + 1) {
                return Some(Err(reason));
            }
            self.searched = until;
            end?;
            let number = self.number + 1;
            match decode(program, plan, session, number, line) {
                Err(reason) => return Some(Err(reason)),
                Ok(ControlFlow::Break(answer)) => return Some(Ok(answer)),
                Ok(ControlFlow::Continue(_)) if number > cap => {
                    return Some(Err((End::Refused, "too many requests".into())));
                }
                Ok(ControlFlow::Continue(input)) => {
                    if let Err(reason) = harness::approved(program, plan, input) {
                        return Some(Err(reason));
                    }
                }
            }
            self.after_line(number, until + 1);
        }
    }

    fn after_line(&mut self, number: u64, next: usize) {
        (self.number, self.line, self.searched) = (number, next, next);
    }

    /// The worker has finished, or nothing that it gets could help it any more.
    pub fn over(&self) -> bool {
        self.end.is_some() || self.shut
    }
}

/// Everything that a second thread needs for this.
#[derive(Clone, Copy)]
pub(super) struct Ear<'a> {
    program: Option<&'a Installed>,
    plan: &'a Locked,
    session: &'a str,
    stream: &'a UnixStream,
    /// Most requests, or `None` while the worker has no open one.
    cap: Option<u64>,
    watch: &'a Watch,
    cancel: &'a AtomicBool,
    approval: Option<Approval<'a>>,
    halt: &'a Halt<'a>,
    heard: &'a Mutex<Heard>,
}

/// Wait until one of them has something to say, for a tick at most.
fn either(stream: &UnixStream, other: Option<&UnixStream>) -> bool {
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: sandbox::TICK.as_nanos() as _,
    };
    let stream = PollFd::new(stream, PollFlags::IN);
    let mut ready = vec![stream];
    ready.extend(other.map(|other| PollFd::new(other, PollFlags::IN)));
    let _ = poll(&mut ready, Some(&tick));
    other.is_some() && !ready[1].revents().is_empty()
}

/// Wait until the worker has read something, or has something to say if anybody
/// listens, for a tick at most. Returns whether that was the case.
pub(super) fn writable(stream: &UnixStream, listens: bool) -> bool {
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: sandbox::TICK.as_nanos() as _,
    };
    let said = if listens {
        PollFlags::IN
    } else {
        PollFlags::empty()
    };
    let mut ready = [PollFd::new(stream, PollFlags::OUT | said)];
    poll(&mut ready, Some(&tick)).is_ok_and(|ready| ready > 0)
}

impl Ear<'_> {
    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().unwrap()
    }

    /// Take what is in the socket, without waiting for more. Returns whether
    /// it makes sense to go on listening.
    fn hear(&self) -> bool {
        let mut part = [0; 1 << 14];
        loop {
            // Nobody can say that a later line came in time.
            let too_late = self.watch.over();
            let mut heard = self.heard();
            if too_late || heard.end.is_some() || heard.full {
                return false;
            }
            let next = |cap| heard.next(self.program, self.plan, self.session, cap);
            if let Some(end) = self.cap.and_then(next) {
                // This can take a while, and others want to look as well.
                drop(heard);
                self.conclude(end);
                return false;
            }
            if heard.gone {
                return false;
            }
            if heard.received.len() > wire::MAX_QUEUED {
                heard.full = true;
                return false;
            }
            match sandbox::queued(self.stream, &mut part) {
                Ok(0) => (heard.shut, heard.gone) = (true, true),
                Ok(n) => heard.received.extend(&part[..n]),
                Err(error) if again(&error) => {
                    heard.shut |= sandbox::deaf(self.stream);
                    heard.unheard = false;
                    return true;
                }
                Err(_) => (heard.shut, heard.gone) = (true, true),
            }
        }
    }

    /// After an answer stop the sandbox, and decide at this moment whether it
    /// can count. Later the user may cancel the wait for the bill, and the bill
    /// may end the approval. A mistake of the worker needs no hurry, because
    /// its files do not count. How long the call takes can still matter then.
    fn conclude(&self, end: Ended<String>) {
        let halted = end.is_ok() && (self.halt)(self.watch);
        let allowed = || match self.cancel.load(Ordering::Relaxed) {
            true => Err((End::Cancelled, "cancelled".into())),
            false => self.approval.map_or(Ok(()), |approval| approval.valid()),
        };
        let end = end.and_then(|answer| allowed().map(|()| answer));
        let mut heard = self.heard();
        (heard.end, heard.halted) = (Some(end), halted);
    }

    /// Listen while something else takes its time.
    fn during<T>(&self, work: impl FnOnce() -> T) -> T {
        thread::scope(|scope| {
            let listening = UnixStream::pair().and_then(|(working, ended)| {
                #[cfg(test)]
                super::tests::listening()?;
                let listen = move || while self.hear() && !either(self.stream, Some(&ended)) {};
                thread::Builder::new().spawn_scoped(scope, listen)?;
                Ok(working)
            });
            // Without a handle or a thread for it, the worker is heard later.
            if listening.is_err() {
                self.heard().unheard = true;
            }
            let result = work();
            drop(listening);
            result
        })
    }
}

impl Talk<'_> {
    fn ear<'t>(&'t self, approval: Option<Approval<'t>>) -> Ear<'t> {
        Ear {
            program: self.program,
            plan: self.plan,
            session: self.session,
            stream: self.stream,
            cap: self.pending.map(|(_, cap)| cap),
            watch: &self.watch,
            cancel: self.cancel,
            approval,
            halt: self.halt,
            heard: &self.heard,
        }
    }

    /// Take what the worker has said. Returns whether it can say more.
    pub(super) fn hear(&self, approval: Option<Approval<'_>>) -> bool {
        let more = self.ear(approval).hear();
        #[cfg(test)]
        super::tests::looked();
        more
    }

    /// Whether nothing more has to be sent for this worker. It has finished, or
    /// it could not even read a reply.
    pub(super) fn is_over(&self, approval: Option<Approval<'_>>) -> bool {
        self.hear(approval);
        self.heard.lock().unwrap().over()
    }

    /// The same, with the reason.
    pub(super) fn over(&mut self, approval: Option<Approval<'_>>) -> Option<Ended<String>> {
        let over = self.is_over(approval);
        let end = self.heard.get_mut().unwrap().end.take();
        end.or_else(|| over.then(|| Err((End::Exited, "no answer".into()))))
    }

    /// After a limit of the provider the worker may be in the middle of its
    /// last line. Give it time for the rest, but never for a new one.
    ///
    /// A script that writes half a line may still wait for its reply. A relay
    /// writes half a line only when its program does not wait any more. Without
    /// the rest, nobody knows what the program would have done. But it could not
    /// have gone on after this call, so it gets no other try.
    pub(super) fn rest_of_line(&mut self, approval: Option<Approval<'_>>) -> Option<Ended<String>> {
        let until = boot_ms() + REST_MS;
        loop {
            let waited = boot_ms() >= until;
            // Decide by this look alone. What comes after it is found at the stop.
            let end = self.over(approval);
            let heard = self.heard.get_mut().unwrap();
            if end.is_some() || heard.received.len() == heard.line || heard.full {
                return end;
            }
            // After the deadline the time decides, as without a limit.
            let valid = self.valid();
            if valid.is_err() || waited {
                let broken = || valid.and(Err(harness::broken_exchange()));
                return self.program.is_some().then(broken);
            }
            #[cfg(test)]
            super::tests::waiting();
            either(self.stream, None);
        }
    }

    /// The conversation has ended without an answer, but what was written
    /// before that still counts. Returns whether the worker just goes on, which
    /// matters only if no line says more.
    pub(super) fn goes_on(
        &self,
        approval: Option<Approval<'_>>,
        ended: impl FnOnce(&Watch) -> bool,
    ) -> bool {
        !self.ear(approval).during(|| ended(&self.watch))
    }
}

/// The view of the broker on one call.
pub(super) struct Calling<'a, 't> {
    pub talk: &'a Talk<'t>,
    pub approval: Option<Approval<'a>>,
}

impl CallMonitor for Calling<'_, '_> {
    fn allowed(&self) -> bool {
        self.talk.valid().is_ok()
    }

    fn deadline(&self) -> Option<i64> {
        // A wait that goes on has moved it since the last look.
        self.talk.watch.look();
        Some(self.talk.watch.deadline())
    }

    /// The provider asks this again and again, so it is also the time to say
    /// that only the bill is missing.
    fn left(&self) -> Option<Left> {
        let left = self.talk.left();
        if left.is_some() {
            let mut heard = self.talk.heard.lock().unwrap();
            let done = heard.halted && heard.end.as_ref().is_some_and(Result::is_ok);
            if done && !std::mem::replace(&mut heard.told, true) {
                (self.talk.on_wait.borrow_mut())(Wait::Bill(self.talk.last_reply()));
            }
        }
        left
    }

    fn during_reply(&self, reply: impl FnOnce() -> Outcome) -> Outcome {
        let talk = self.talk;
        let wait = || {
            let began = talk.go_on();
            let outcome = match &talk.recorder {
                Some(recorder) => recorder.model(reply),
                None => reply(),
            };
            talk.returned(&outcome, began);
            outcome
        };
        talk.watch.during(|| talk.ear(self.approval).during(wait))
    }
}
