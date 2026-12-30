//! The way to a real provider, for `bench run` and `bench resume`.
//!
//! One call starts one curl with a fixed address. The key goes there through a
//! pipe and nowhere else. See `docs/remote.md` for the rules.
mod connection;
mod curl;
mod go;
mod key;
#[cfg(test)]
mod lab;
mod reply;
#[cfg(test)]
pub(crate) mod tests;

pub use connection::Connection;
pub use curl::{Ask, MAX_BODY, MAX_REPLY, MAX_STREAM, NotReady, Reason, Sender, Sent};
pub use go::{Case, End, OpenCodeGo, Window};
pub use key::{Key, NoKey};
