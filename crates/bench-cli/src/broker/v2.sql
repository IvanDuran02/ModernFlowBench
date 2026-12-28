-- Applied only to an empty v1 fixture. Historical records have no attested
-- allowance units. Never infer them, even for a previously settled receipt.
ALTER TABLE dispatch ADD COLUMN mode TEXT NOT NULL CHECK (mode IN ('subscription','api'));
ALTER TABLE dispatch ADD COLUMN max_units INTEGER NOT NULL CHECK (max_units > 0);
ALTER TABLE receipt ADD COLUMN units INTEGER NOT NULL CHECK (units >= 0);

DROP VIEW unresolved;
DROP VIEW settlement;
DROP VIEW quarantine;
ALTER TABLE lease ADD COLUMN max_calls INTEGER NOT NULL CHECK (max_calls > 0);
CREATE VIEW blocked AS
    -- Only compare amounts in the same unit. The v1 USD-only comparison
    -- could not describe included usage and treated any bill as an overrun.
    SELECT operation, 'over_cap' AS reason FROM receipt JOIN dispatch USING (operation)
    WHERE units > max_units AND ((basis = 'subscription' AND mode = 'subscription')
        OR (basis = 'billed' AND mode = 'api'))
    UNION ALL
    SELECT operation, 'conflict' FROM receipt GROUP BY operation HAVING count(*) > 1
    UNION ALL
    SELECT DISTINCT operation, 'reused_receipt' FROM receipt WHERE receipt_key IN
        (SELECT receipt_key FROM receipt GROUP BY receipt_key HAVING count(DISTINCT operation) > 1)
    UNION ALL
    SELECT operation, 'wrong_basis_or_units' FROM receipt JOIN dispatch USING (operation)
    WHERE (basis = 'subscription' AND mode <> 'subscription') OR
          (basis = 'billed' AND (mode <> 'api' OR usd_micros <> units)) OR
          (basis = 'unsent' AND units <> 0);
CREATE VIEW settlement AS
    SELECT * FROM receipt WHERE operation NOT IN (SELECT operation FROM blocked);
CREATE VIEW unresolved AS
    SELECT d.* FROM dispatch d LEFT JOIN settlement s USING (operation)
    WHERE s.operation IS NULL;
CREATE VIEW frozen_pool AS
    SELECT DISTINCT pool_id FROM dispatch_claim JOIN blocked USING (operation);

-- A held lease consumes its whole claim. After release only actual usage
-- remains charged to the window. A late conflict freezes even a released pool.
CREATE VIEW pool_usage AS
    SELECT pool_id, amount AS units FROM claim WHERE release_proof IS NULL
    UNION ALL
    SELECT c.pool_id, s.units FROM claim c
        JOIN dispatch_claim dc USING (lease_id,pool_id)
        JOIN settlement s USING (operation)
    WHERE c.release_proof IS NOT NULL;

CREATE TRIGGER fence_lease BEFORE UPDATE ON lease
WHEN NOT (OLD.revoked = 0 AND NEW.revoked = 1 AND
    (OLD.id, OLD.attempt, OLD.plan_digest, OLD.grant_digest, OLD.epoch, OLD.boot_id,
     OLD.deadline_boot_ms, OLD.max_calls) =
    (NEW.id, NEW.attempt, NEW.plan_digest, NEW.grant_digest, NEW.epoch, NEW.boot_id,
     NEW.deadline_boot_ms, NEW.max_calls))
BEGIN SELECT RAISE(ABORT, 'immutable lease'); END;
CREATE TRIGGER retain_lease BEFORE DELETE ON lease
BEGIN SELECT RAISE(ABORT, 'retain lease'); END;
CREATE TRIGGER fence_claim BEFORE UPDATE ON claim
WHEN NOT (OLD.release_proof IS NULL AND length(coalesce(NEW.release_proof,'')) > 0 AND
    (OLD.lease_id, OLD.pool_id, OLD.amount) = (NEW.lease_id, NEW.pool_id, NEW.amount)
    AND EXISTS (SELECT 1 FROM lease WHERE id = OLD.lease_id AND revoked = 1)
    AND NOT EXISTS (SELECT 1 FROM unresolved WHERE lease_id = OLD.lease_id))
BEGIN SELECT RAISE(ABORT, 'immutable or unsettled claim'); END;
CREATE TRIGGER retain_claim BEFORE DELETE ON claim
BEGIN SELECT RAISE(ABORT, 'retain claim'); END;
CREATE TRIGGER immutable_pool BEFORE UPDATE ON pool
BEGIN SELECT RAISE(ABORT, 'immutable window'); END;
CREATE TRIGGER retain_pool BEFORE DELETE ON pool
BEGIN SELECT RAISE(ABORT, 'retain window'); END;
PRAGMA user_version = 2;

CREATE TABLE pause (
    account_pool TEXT PRIMARY KEY REFERENCES pool,
    until_boot_ms INTEGER NOT NULL,
    boot_id TEXT NOT NULL
) STRICT;
CREATE TABLE plan_binding (
    plan_digest TEXT PRIMARY KEY,
    binding TEXT NOT NULL
) STRICT;
CREATE TRIGGER immutable_binding BEFORE UPDATE ON plan_binding
BEGIN SELECT RAISE(ABORT, 'immutable plan binding'); END;
CREATE TRIGGER retain_binding BEFORE DELETE ON plan_binding
BEGIN SELECT RAISE(ABORT, 'retain plan binding'); END;
