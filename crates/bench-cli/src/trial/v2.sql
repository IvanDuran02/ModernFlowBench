-- Version 2 adds one private activity document per recorded attempt.
CREATE TABLE activity(
    record TEXT PRIMARY KEY NOT NULL REFERENCES result(record),
    digest TEXT UNIQUE NOT NULL REFERENCES object(id)
) STRICT;
CREATE TRIGGER activity_update BEFORE UPDATE ON activity BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER activity_delete BEFORE DELETE ON activity BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=2;
