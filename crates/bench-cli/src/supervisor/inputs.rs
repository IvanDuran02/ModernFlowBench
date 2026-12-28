//! Sealed synthetic inputs. No host paths, repository scripts, or arbitrary
//! dependency bytes cross the provisioning boundary.
use crate::broker::Id;
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
pub struct CacheKey {
    pub trust: Id,
    pub recipe: Id,
    pub platform: Id,
    pub toolchain: Id,
}

#[derive(Clone, Copy, Serialize)]
pub enum Fixture {
    Ordinary,
    Changed,
}

/// The only approved dependency closure in this revision.
const HEADER: &[u8] = b"#define ADDEND 7\n";

impl CacheKey {
    pub fn digest(self) -> Id {
        Id::bind(("fixture-cache-1", self, Id::of(HEADER)))
    }
}

impl Fixture {
    fn source(self) -> &'static [u8] {
        match self {
            Self::Ordinary => b"#include \"fixture.h\"\nint answer(void){return 35+ADDEND;}\n",
            Self::Changed => b"#include \"fixture.h\"\nint answer(void){return 36+ADDEND;}\n",
        }
    }

    pub fn snapshot(self) -> Snapshot {
        Snapshot {
            source: self.source().to_vec(),
            dependency: HEADER.to_vec(),
        }
    }
}

/// Per-attempt copies. Neither candidate edits nor build products can be
/// published to the dependency cache.
pub struct Snapshot {
    source: Vec<u8>,
    dependency: Vec<u8>,
}

impl Snapshot {
    pub fn digest(&self) -> Id {
        Id::bind(("snapshot-1", Id::of(&self.source), Id::of(&self.dependency)))
    }
    pub fn source(&self) -> &[u8] {
        &self.source
    }
    pub fn dependency(&self) -> &[u8] {
        &self.dependency
    }
}

impl Snapshot {
    pub(super) fn with_cached_header(mut self, header: Vec<u8>) -> Self {
        self.dependency = header;
        self
    }

    pub(super) fn build(&self) -> Id {
        let body = self
            .source
            .splitn(2, |byte| *byte == b'\n')
            .nth(1)
            .expect("fixed fixture");
        let value = self
            .dependency
            .strip_prefix(b"#define ADDEND ")
            .expect("pinned header");
        let source = std::str::from_utf8(body).expect("fixed fixture");
        Id::of(
            source
                .replace("ADDEND", std::str::from_utf8(value).expect("header").trim())
                .as_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_preserve_baseline_and_partition_cache() {
        let mut a = Fixture::Ordinary.snapshot();
        let baseline = a.digest();
        a.source.clear();
        a.dependency.clear();
        assert_eq!(Fixture::Ordinary.snapshot().digest(), baseline);
        assert_ne!(baseline, Fixture::Changed.snapshot().digest());
        let same = Id::of(b"a");
        let key = CacheKey {
            trust: same,
            recipe: same,
            platform: same,
            toolchain: same,
        };
        let other = Id::of(b"other");
        for k in [
            CacheKey {
                trust: other,
                ..key
            },
            CacheKey {
                recipe: other,
                ..key
            },
            CacheKey {
                platform: other,
                ..key
            },
            CacheKey {
                toolchain: other,
                ..key
            },
        ] {
            assert_ne!(key.digest(), k.digest());
        }
    }
}
