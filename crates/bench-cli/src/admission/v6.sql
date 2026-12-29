-- A run must come back to the pool in which it started.
CREATE TABLE instance(
  singleton INTEGER PRIMARY KEY CHECK(singleton=1),
  nonce BLOB NOT NULL CHECK(length(nonce)=32)
) STRICT;
PRAGMA user_version=6;
