-- Private suite store, version 1. Everything is append-only.
CREATE TABLE object(
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=64 AND id NOT GLOB '*[^0-9a-f]*'),
    bytes BLOB NOT NULL
) STRICT;
-- A suite or plan can be found only after all of its objects were committed.
CREATE TABLE root(
    id TEXT PRIMARY KEY NOT NULL REFERENCES object(id),
    kind TEXT NOT NULL CHECK(kind IN ('suite','plan'))
) STRICT;
-- Part of the name of the only folder that a store ever deletes.
CREATE TABLE store(
    one INTEGER PRIMARY KEY CHECK(one=1),
    token TEXT NOT NULL CHECK(length(token)=32 AND token NOT GLOB '*[^0-9a-f]*')
) STRICT;
CREATE TRIGGER object_update BEFORE UPDATE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER object_delete BEFORE DELETE ON object BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER root_update BEFORE UPDATE ON root BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER root_delete BEFORE DELETE ON root BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER store_update BEFORE UPDATE ON store BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER store_delete BEFORE DELETE ON store BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=1;
