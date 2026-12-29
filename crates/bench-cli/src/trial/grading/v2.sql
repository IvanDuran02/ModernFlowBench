-- One closed run. The trial journal remains unchanged.
CREATE TABLE run(
    only INTEGER PRIMARY KEY CHECK(only=1),
    setup TEXT NOT NULL
) STRICT;
CREATE TABLE object(
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=64 AND id NOT GLOB '*[^0-9a-f]*'),
    bytes BLOB NOT NULL
) STRICT;
CREATE TABLE grade(
    digest TEXT PRIMARY KEY NOT NULL REFERENCES object(id),
    attempt TEXT NOT NULL,
    capture TEXT,
    driver TEXT NOT NULL,
    original TEXT REFERENCES grade(digest),
    previous TEXT UNIQUE REFERENCES grade(digest)
) STRICT;
CREATE UNIQUE INDEX first_grade ON grade(attempt) WHERE original IS NULL;
CREATE UNIQUE INDEX first_regrade ON grade(original,driver) WHERE previous IS NULL;
CREATE TRIGGER consistent_driver BEFORE INSERT ON grade
WHEN NEW.original IS NULL AND (NEW.previous IS NOT NULL OR EXISTS(
    SELECT 1 FROM grade WHERE original IS NULL AND driver<>NEW.driver))
BEGIN SELECT RAISE(ABORT,'different original driver'); END;
CREATE TRIGGER retry BEFORE INSERT ON grade
WHEN NEW.previous IS NOT NULL AND NOT EXISTS(
    SELECT 1 FROM grade WHERE digest=NEW.previous AND original=NEW.original AND driver=NEW.driver)
BEGIN SELECT RAISE(ABORT,'different version'); END;
CREATE TRIGGER source BEFORE INSERT ON grade
WHEN NEW.original IS NOT NULL AND NOT EXISTS(
    SELECT 1 FROM grade WHERE digest=NEW.original AND original IS NULL
    AND attempt=NEW.attempt AND capture IS NEW.capture)
BEGIN SELECT RAISE(ABORT,'different trial'); END;
CREATE TRIGGER object_update BEFORE UPDATE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER object_delete BEFORE DELETE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER run_update BEFORE UPDATE ON run BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER run_delete BEFORE DELETE ON run BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER grade_update BEFORE UPDATE ON grade BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER grade_delete BEFORE DELETE ON grade BEGIN SELECT RAISE(ABORT,'append only'); END;
-- The original set closes dispatch. Other keys are exploratory verifier digests.
CREATE TABLE cell(
    analysis TEXT NOT NULL,
    position INTEGER NOT NULL CHECK(position>=0),
    digest TEXT NOT NULL REFERENCES object(id),
    selected TEXT REFERENCES grade(digest),
    PRIMARY KEY(analysis, position)
) STRICT;
CREATE TRIGGER cell_update BEFORE UPDATE ON cell BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER cell_delete BEFORE DELETE ON cell BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=2;
