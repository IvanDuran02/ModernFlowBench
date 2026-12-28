-- Dedicated synthetic supervisor database. No provider state.
PRAGMA user_version=1;
CREATE TABLE runner (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    identity TEXT NOT NULL, epoch INTEGER NOT NULL CHECK(epoch>0)
) STRICT;

CREATE TABLE cache (
    key TEXT PRIMARY KEY, header BLOB NOT NULL CHECK(length(header) BETWEEN 1 AND 256)
) STRICT;
CREATE TRIGGER immutable_cache BEFORE UPDATE ON cache
BEGIN SELECT RAISE(ABORT,'sealed input'); END;
CREATE TRIGGER retain_cache BEFORE DELETE ON cache
BEGIN SELECT RAISE(ABORT,'sealed input'); END;

CREATE TABLE job (
    attempt TEXT PRIMARY KEY,
    nonce TEXT UNIQUE NOT NULL,
    binding TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    boot TEXT NOT NULL,
    deadline INTEGER NOT NULL,
    cpu_millis INTEGER NOT NULL, ram_bytes INTEGER NOT NULL,
    processes INTEGER NOT NULL, scratch_bytes INTEGER NOT NULL, files INTEGER NOT NULL,
    cache_key TEXT NOT NULL REFERENCES cache(key), warm INTEGER NOT NULL CHECK(warm IN (0,1))
) STRICT;
CREATE TABLE image (
    attempt TEXT PRIMARY KEY REFERENCES job,
    device TEXT NOT NULL, inode TEXT NOT NULL, digest TEXT NOT NULL, allocated INTEGER NOT NULL
) STRICT;
CREATE TABLE published (
    attempt TEXT PRIMARY KEY REFERENCES image,
    changed INTEGER NOT NULL, nanos INTEGER NOT NULL
) STRICT;
CREATE TABLE dispatch (
    attempt TEXT PRIMARY KEY REFERENCES published
) STRICT;
-- Decimal text preserves a synthetic burst larger than SQLite signed integers.
CREATE TABLE usage (
    attempt TEXT PRIMARY KEY REFERENCES dispatch,
    cpu_millis TEXT NOT NULL, ram_bytes TEXT NOT NULL, processes TEXT NOT NULL,
    scratch_bytes TEXT NOT NULL, files TEXT NOT NULL, written_bytes TEXT NOT NULL, output_bytes TEXT NOT NULL
) STRICT;
CREATE TABLE capture (
    attempt TEXT PRIMARY KEY REFERENCES dispatch, artifact TEXT NOT NULL
) STRICT;
CREATE TABLE stopping (
    attempt TEXT PRIMARY KEY REFERENCES job
) STRICT;
CREATE TABLE released (
    attempt TEXT PRIMARY KEY REFERENCES stopping,
    receipt TEXT, reason TEXT NOT NULL CHECK(reason IN ('finished','abandoned')),
    CHECK((reason='finished')=(receipt IS NOT NULL))
) STRICT;
CREATE VIEW active AS SELECT * FROM job WHERE attempt NOT IN (SELECT attempt FROM released);
CREATE TRIGGER one_slot BEFORE INSERT ON job WHEN EXISTS (SELECT 1 FROM active)
BEGIN SELECT RAISE(ABORT,'single slot'); END;
