//! The way to a real provider. Nothing in the product uses it yet.
//!
//! One call starts one curl with a fixed address. The key goes there through a
//! pipe and nowhere else. See `docs/remote.md` for the rules.
mod curl;
mod key;
#[cfg(test)]
mod lab;
#[cfg(test)]
mod tests;

pub use curl::{Ask, Left, MAX_BODY, MAX_REPLY, NotReady, Reason, Sender, Sent};
pub use key::{Key, NoKey};
