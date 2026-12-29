-- Private tmpfs pages written by the coordinator before the first task.
-- Each attempt gets at most one credit, even if its worker deletes files.
CREATE TABLE initial_files(
  attempt BLOB PRIMARY KEY REFERENCES start(attempt),
  bytes INTEGER NOT NULL CHECK(bytes>=0)
) STRICT;
PRAGMA user_version=7;
