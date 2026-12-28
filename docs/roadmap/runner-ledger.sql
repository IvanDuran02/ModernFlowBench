-- M2.1 design fixture. Bootstrap an empty coordinator database only.
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;
CREATE TABLE coordinator (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    runner TEXT NOT NULL UNIQUE,
    epoch INTEGER NOT NULL CHECK (epoch > 0),
    migrated_from_digest TEXT
) STRICT;
CREATE TABLE pool (
    id TEXT PRIMARY KEY,
    unit TEXT NOT NULL,
    ceiling INTEGER NOT NULL CHECK (ceiling >= 0),
    reserve INTEGER NOT NULL CHECK (reserve BETWEEN 0 AND ceiling)
) STRICT;
CREATE TABLE lease (
    id TEXT PRIMARY KEY,
    attempt TEXT NOT NULL UNIQUE,
    plan_digest TEXT NOT NULL,
    grant_digest TEXT NOT NULL,
    epoch INTEGER NOT NULL CHECK (epoch > 0),
    boot_id TEXT NOT NULL,
    deadline_boot_ms INTEGER NOT NULL CHECK (deadline_boot_ms > 0),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0, 1))
) STRICT;
CREATE TABLE claim (
    lease_id TEXT NOT NULL REFERENCES lease,
    pool_id TEXT NOT NULL REFERENCES pool,
    amount INTEGER NOT NULL CHECK (amount > 0),
    release_proof TEXT,
    PRIMARY KEY (lease_id, pool_id)
) STRICT;
CREATE TABLE owned_resource (
    operation TEXT PRIMARY KEY,
    lease_id TEXT NOT NULL REFERENCES lease,
    backend TEXT NOT NULL,
    owner_nonce TEXT NOT NULL UNIQUE,
    instance_id TEXT,
    cleanup_proof TEXT
) STRICT;
CREATE TABLE dispatch (
    operation TEXT PRIMARY KEY,
    lease_id TEXT NOT NULL REFERENCES lease,
    route_digest TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    cap_usd_micros INTEGER NOT NULL CHECK (cap_usd_micros >= 0)
) STRICT;
-- Only a final authoritative outcome settles an intent.
CREATE TABLE settlement (
    operation TEXT PRIMARY KEY REFERENCES dispatch,
    receipt_key TEXT NOT NULL UNIQUE,
    basis TEXT NOT NULL CHECK (basis IN ('billed','subscription','unsent')),
    usd_micros INTEGER,
    CHECK (CASE basis
        WHEN 'subscription' THEN usd_micros IS NULL
        WHEN 'unsent' THEN usd_micros IS 0
        ELSE usd_micros IS NOT NULL AND usd_micros >= 0 END)
) STRICT;
CREATE VIEW unresolved AS
    SELECT d.* FROM dispatch d LEFT JOIN settlement s USING (operation)
    WHERE s.operation IS NULL;
PRAGMA user_version = 1;
COMMIT;
