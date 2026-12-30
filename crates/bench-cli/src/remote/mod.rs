//! The way to a real provider. Nothing in the product uses it yet.
//!
//! One call starts one curl with a fixed address. The key goes there through a
//! pipe and nowhere else. See `docs/remote.md` for the rules.
mod alive;
mod curl;
mod key;
#[cfg(test)]
mod lab;
#[allow(dead_code)] // Until the provider uses it.
mod reply;
#[cfg(test)]
mod tests;

pub use curl::{Ask, Left, MAX_BODY, MAX_REPLY, MAX_STREAM, NotReady, Reason, Sender, Sent};
pub use key::{Key, NoKey};
