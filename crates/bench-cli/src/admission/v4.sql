-- Immutable staging identity, cleanup proofs and bounded private diagnostics.
CREATE TABLE stage(
  attempt BLOB PRIMARY KEY REFERENCES lease(attempt),
  device TEXT NOT NULL,
  inode TEXT NOT NULL,
  digest BLOB NOT NULL CHECK(length(digest)=32),
  allocated INTEGER NOT NULL CHECK(allocated>0)
) STRICT;
CREATE TABLE published(
  attempt BLOB PRIMARY KEY REFERENCES stage(attempt),
  changed INTEGER NOT NULL,
  nanos INTEGER NOT NULL
) STRICT;
CREATE TABLE removing(attempt BLOB PRIMARY KEY REFERENCES stage(attempt)) STRICT;
CREATE TABLE reclaimed(
  attempt BLOB PRIMARY KEY REFERENCES removing(attempt),
  observed INTEGER NOT NULL CHECK(observed IN (0,1))
) STRICT;
CREATE TABLE diagnostic(
  attempt BLOB PRIMARY KEY REFERENCES ready(attempt),
  bytes INTEGER NOT NULL CHECK(bytes>=0),
  digest BLOB NOT NULL CHECK(length(digest)=32),
  suppressed INTEGER NOT NULL CHECK(suppressed IN (0,1)),
  excerpt BLOB NOT NULL CHECK(length(excerpt)<=4096 AND length(excerpt)<=bytes
                               AND (suppressed=0 OR length(excerpt)=0))
) STRICT;
CREATE TRIGGER cleanup_required BEFORE INSERT ON release
WHEN EXISTS(SELECT 1 FROM stage WHERE attempt=new.attempt)
 AND NOT EXISTS(SELECT 1 FROM reclaimed WHERE attempt=new.attempt)
BEGIN SELECT RAISE(ABORT,'scratch still owned'); END;
PRAGMA user_version=4;
