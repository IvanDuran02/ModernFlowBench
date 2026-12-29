-- Private journal of one run, version 1. Everything is append-only.
CREATE TABLE object(
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=64 AND id NOT GLOB '*[^0-9a-f]*'),
    bytes BLOB NOT NULL
) STRICT;
-- The setup names the plan, the worker, its sandbox and its limits.
CREATE TABLE run(
    only INTEGER PRIMARY KEY CHECK(only=1),
    setup TEXT NOT NULL REFERENCES object(id)
) STRICT;
-- One attempt at one place in the schedule. Written before anything starts.
CREATE TABLE lease(
    attempt TEXT PRIMARY KEY NOT NULL
        CHECK(length(attempt)=32 AND attempt NOT GLOB '*[^0-9a-f]*'),
    cell INTEGER NOT NULL,
    boot TEXT NOT NULL,
    UNIQUE(attempt,cell)
) STRICT;
-- Written before the worker gets its task. No place is ever used twice.
CREATE TABLE launch(
    cell INTEGER PRIMARY KEY NOT NULL,
    attempt TEXT NOT NULL UNIQUE,
    FOREIGN KEY(attempt,cell) REFERENCES lease(attempt,cell)
) STRICT;
-- Written before the broker gets a request. Only its own journal knows whether
-- the request was sent.
CREATE TABLE operation(
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=64 AND id NOT GLOB '*[^0-9a-f]*'),
    attempt TEXT NOT NULL REFERENCES launch(attempt)
) STRICT;
-- Written after everything of the attempt has stopped.
CREATE TABLE result(
    attempt TEXT PRIMARY KEY NOT NULL REFERENCES lease(attempt),
    record TEXT NOT NULL UNIQUE REFERENCES object(id),
    capture TEXT UNIQUE REFERENCES object(id)
) STRICT;
CREATE TRIGGER lease_order BEFORE INSERT ON lease
WHEN NEW.cell<>(SELECT count(*) FROM launch)
    OR EXISTS(SELECT 1 FROM lease WHERE attempt NOT IN (SELECT attempt FROM result))
BEGIN SELECT RAISE(ABORT,'one at a time, in order'); END;
CREATE TRIGGER launch_open BEFORE INSERT ON launch
WHEN EXISTS(SELECT 1 FROM result WHERE attempt=NEW.attempt)
BEGIN SELECT RAISE(ABORT,'lease ended'); END;
CREATE TRIGGER operation_open BEFORE INSERT ON operation
WHEN EXISTS(SELECT 1 FROM result WHERE attempt=NEW.attempt)
BEGIN SELECT RAISE(ABORT,'lease ended'); END;
CREATE TRIGGER result_launched BEFORE INSERT ON result
WHEN NEW.capture IS NOT NULL AND NOT EXISTS(SELECT 1 FROM launch WHERE attempt=NEW.attempt)
BEGIN SELECT RAISE(ABORT,'never launched'); END;
CREATE TRIGGER object_update BEFORE UPDATE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER object_delete BEFORE DELETE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER run_update BEFORE UPDATE ON run BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER run_delete BEFORE DELETE ON run BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER lease_update BEFORE UPDATE ON lease BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER lease_delete BEFORE DELETE ON lease BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER launch_update BEFORE UPDATE ON launch BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER launch_delete BEFORE DELETE ON launch BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER operation_update BEFORE UPDATE ON operation BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER operation_delete BEFORE DELETE ON operation BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER result_update BEFORE UPDATE ON result BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER result_delete BEFORE DELETE ON result BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=1;
