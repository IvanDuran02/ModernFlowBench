use rustix::process::{Resource, Rlimit, setrlimit};
use std::{fs, path::Path};

/// The key that a person typed. It lives only in memory, so it can be neither
/// printed, copied nor stored. Only [`super::Sender`] reads it.
pub struct Key(String);

#[derive(Debug, PartialEq, Eq)]
pub enum NoKey {
    /// Not 8 to 512 characters that a bearer token can have.
    Shape,
    /// A crash could write the key to disk, and that can't be switched off.
    Memory,
}

impl Key {
    pub fn new(typed: &str) -> Result<Self, NoKey> {
        protect()?;
        // The characters of a bearer token in RFC 6750. None of them ends a
        // quoted line of curl's configuration.
        let fits = |b: u8| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b);
        if !(8..=512).contains(&typed.len()) || !typed.bytes().all(fits) {
            return Err(NoKey::Shape);
        }
        Ok(Self(typed.into()))
    }

    pub(super) fn text(&self) -> &str {
        &self.0
    }

    pub(super) fn is_in(&self, bytes: &[u8]) -> bool {
        bytes
            .windows(self.0.len())
            .any(|part| part == self.0.as_bytes())
    }
}

/// Before anybody types a key, too.
pub(super) fn protect() -> Result<(), NoKey> {
    no_memory_in_crashes(Path::new("/proc/self/coredump_filter"))
}

/// Neither this process nor curl may leave its memory in a file after a crash.
/// The limit alone is not enough: the kernel then still hands the crash to the
/// system's collector, and Ubuntu's stores it. So the kernel also leaves all
/// memory out of what it hands over. curl inherits both.
pub(super) fn no_memory_in_crashes(filter: &Path) -> Result<(), NoKey> {
    fs::write(filter, "0").map_err(|_| NoKey::Memory)?;
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    setrlimit(Resource::Core, none).map_err(|_| NoKey::Memory)
}
