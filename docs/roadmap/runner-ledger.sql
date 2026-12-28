-- M2.1 design fixture. Bootstrap an empty coordinator database only.
PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON;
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
    cap_usd_micros INTEGER NOT NULL CHECK (cap_usd_micros >= 0),
    account_pool TEXT NOT NULL,
    UNIQUE (operation, lease_id),
    FOREIGN KEY (operation, lease_id, account_pool)
        REFERENCES dispatch_claim DEFERRABLE INITIALLY DEFERRED
) STRICT;
-- The account claim is mandatory. Also link each applicable plan/window claim.
CREATE TABLE dispatch_claim (
    operation TEXT NOT NULL,
    lease_id TEXT NOT NULL,
    pool_id TEXT NOT NULL,
    PRIMARY KEY (operation, lease_id, pool_id),
    FOREIGN KEY (operation, lease_id) REFERENCES dispatch (operation, lease_id),
    FOREIGN KEY (lease_id, pool_id) REFERENCES claim
) STRICT;
-- Preserve all distinct final observations, including contradictory ones.
CREATE TABLE receipt (
    operation TEXT NOT NULL REFERENCES dispatch,
    receipt_key TEXT NOT NULL,
    evidence_digest TEXT NOT NULL,
    basis TEXT NOT NULL CHECK (basis IN ('billed','subscription','unsent')),
    usd_micros INTEGER,
    PRIMARY KEY (operation, receipt_key, evidence_digest),
    CHECK (CASE basis
        WHEN 'subscription' THEN usd_micros IS NULL
        WHEN 'unsent' THEN usd_micros IS 0
        ELSE usd_micros IS NOT NULL AND usd_micros >= 0 END)
) STRICT;
CREATE INDEX receipt_by_key ON receipt (receipt_key);
CREATE TRIGGER immutable_receipt BEFORE UPDATE ON receipt BEGIN
    SELECT RAISE(ABORT, 'immutable receipt');
END;
CREATE TRIGGER retain_receipt BEFORE DELETE ON receipt BEGIN
    SELECT RAISE(ABORT, 'retain receipt');
END;
CREATE TRIGGER immutable_dispatch BEFORE UPDATE ON dispatch BEGIN
    SELECT RAISE(ABORT, 'immutable dispatch');
END;
CREATE TRIGGER retain_dispatch BEFORE DELETE ON dispatch BEGIN
    SELECT RAISE(ABORT, 'retain dispatch');
END;
CREATE TRIGGER immutable_dispatch_claim BEFORE UPDATE ON dispatch_claim BEGIN
    SELECT RAISE(ABORT, 'immutable dispatch claim');
END;
CREATE TRIGGER retain_dispatch_claim BEFORE DELETE ON dispatch_claim BEGIN
    SELECT RAISE(ABORT, 'retain dispatch claim');
END;
CREATE VIEW quarantine AS
    SELECT operation, 'over_cap' AS reason FROM receipt JOIN dispatch USING (operation)
        WHERE usd_micros > cap_usd_micros
    UNION ALL
    SELECT operation, 'conflict' FROM receipt GROUP BY operation HAVING count(*) > 1
    UNION ALL
    SELECT DISTINCT operation, 'reused_receipt' FROM receipt WHERE receipt_key IN
        (SELECT receipt_key FROM receipt GROUP BY receipt_key HAVING count(DISTINCT operation) > 1);
CREATE VIEW settlement AS
    SELECT * FROM receipt WHERE operation NOT IN (SELECT operation FROM quarantine);
CREATE VIEW unresolved AS
    SELECT d.* FROM dispatch d LEFT JOIN settlement s USING (operation)
    WHERE s.operation IS NULL;
PRAGMA user_version = 1;
COMMIT;
