//! The way to a real provider. Nothing in the product uses it yet.
//!
//! One call starts one curl with a fixed address. The key goes there through a
//! pipe and nowhere else. See `docs/remote.md` for the rules.
mod alive;
mod curl;
mod go;
mod key;
#[cfg(test)]
mod lab;
mod reply;
#[cfg(test)]
mod tests;

pub use curl::{Ask, MAX_BODY, MAX_REPLY, MAX_STREAM, NotReady, Reason, Sender, Sent};
pub use go::{Case, OpenCodeGo, Window};
pub use key::{Key, NoKey};
