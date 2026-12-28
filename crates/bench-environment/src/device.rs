//! Synthetic, single-controller device slot for lease and cleanup tests.
//! No device discovery, ADB, forwarding, physical devices or launch handles.
use std::rc::Rc;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    Expired,
    Stale,
    Unclean,
}

#[derive(Debug)]
pub struct Lease {
    identity: Rc<u64>,
    deadline: u64,
}

#[derive(Default)]
pub struct Slot {
    active: Option<Rc<u64>>,
    last_ms: u64,
    fenced: bool,
}

impl Slot {
    pub fn reserve(&mut self, attempt: u64, now: u64, deadline: u64) -> Result<Lease, Error> {
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        if now < self.last_ms || deadline <= now {
            return Err(Error::Expired);
        }
        // Distinct allocation per session, including across controllers
        // and resets with identical attempt numbers.
        let identity = Rc::new(attempt);
        self.last_ms = now;
        self.active = Some(identity.clone());
        self.fenced = false;
        Ok(Lease { identity, deadline })
    }

    fn matches(&self, lease: &Lease) -> Result<(), Error> {
        if self
            .active
            .as_ref()
            .is_none_or(|active| !Rc::ptr_eq(active, &lease.identity))
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    pub fn check(&mut self, lease: &Lease, now: u64, connected: bool) -> Result<(), Error> {
        self.matches(lease)?;
        self.fenced |= now < self.last_ms || now >= lease.deadline || !connected;
        self.last_ms = self.last_ms.max(now);
        if self.fenced {
            Err(Error::Expired)
        } else {
            Ok(())
        }
    }

    /// Losing a session never frees capacity. Reconcile both the bridge
    /// and the writable snapshot before reusing the synthetic slot.
    pub fn reconcile(&mut self, lease: &Lease, detached: bool, reset: bool) -> Result<(), Error> {
        self.matches(lease)?;
        self.fenced = true;
        if !detached || !reset {
            return Err(Error::Unclean);
        }
        self.active = None;
        Ok(())
    }
}
