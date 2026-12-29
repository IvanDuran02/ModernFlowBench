-- New ledgers only. A row records both approvals for the exact, immutable
-- plan binding. The session and the lease are still required to dispatch.
CREATE TABLE subscription (
    plan_digest TEXT PRIMARY KEY REFERENCES plan_binding(plan_digest),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1))
) STRICT;
CREATE TRIGGER withdraw_only BEFORE UPDATE ON subscription
WHEN OLD.plan_digest<>NEW.plan_digest OR OLD.revoked<>0 OR NEW.revoked<>1
BEGIN SELECT RAISE(ABORT,'withdraw only'); END;
CREATE TRIGGER retain_subscription BEFORE DELETE ON subscription
BEGIN SELECT RAISE(ABORT,'retain subscription'); END;

-- A refusal is a provider-confirmed non-call. An accepted call with zero
-- reported usage still counts. A local cancellation is recorded as unsent.
CREATE TABLE refusal (
    operation TEXT PRIMARY KEY REFERENCES dispatch(operation)
) STRICT;
CREATE TRIGGER immutable_refusal BEFORE UPDATE ON refusal
BEGIN SELECT RAISE(ABORT,'immutable refusal'); END;
CREATE TRIGGER retain_refusal BEFORE DELETE ON refusal
BEGIN SELECT RAISE(ABORT,'retain refusal'); END;

-- This can precede the very first reservation in a window. The time is
-- guidance only. Authority to resume comes from a new provider window.
CREATE TABLE window_stop (
    account_pool TEXT NOT NULL,
    reset_boot_ms INTEGER,
    boot_id TEXT NOT NULL
) STRICT;
-- Keep the first actual reset on each boot, even if an earlier notice
-- lacked a time. No observation overwrites another.
CREATE UNIQUE INDEX stop_observation ON window_stop(account_pool,boot_id,reset_boot_ms IS NULL);
CREATE TRIGGER immutable_stop BEFORE UPDATE ON window_stop
BEGIN SELECT RAISE(ABORT,'immutable stop'); END;
CREATE TRIGGER retain_stop BEFORE DELETE ON window_stop
BEGIN SELECT RAISE(ABORT,'retain stop'); END;

-- A rate limit can end a plan without exhausting the account.
CREATE TABLE rate_stop (
    account_pool TEXT NOT NULL REFERENCES pool,
    plan_digest TEXT NOT NULL REFERENCES subscription,
    PRIMARY KEY(account_pool,plan_digest)
) STRICT;
CREATE TRIGGER immutable_rate_stop BEFORE UPDATE ON rate_stop
BEGIN SELECT RAISE(ABORT,'immutable rate stop'); END;
CREATE TRIGGER retain_rate_stop BEFORE DELETE ON rate_stop
BEGIN SELECT RAISE(ABORT,'retain rate stop'); END;

-- Count in model calls for declared plans. Their receipts retain the actual
-- reported units, independently of the local call budget.
CREATE VIEW counted_call AS
    SELECT d.lease_id, d.operation FROM dispatch d
    LEFT JOIN settlement s USING(operation)
    WHERE coalesce(s.basis,'') <> 'unsent'
    AND NOT EXISTS (SELECT 1 FROM refusal r WHERE r.operation=d.operation);
DROP VIEW pool_usage;
CREATE VIEW pool_usage AS
    SELECT pool_id, amount AS units FROM claim WHERE release_proof IS NULL
    UNION ALL
    SELECT c.pool_id, CASE WHEN p.unit='calls' THEN
        EXISTS(SELECT 1 FROM counted_call k WHERE k.operation=s.operation)
        ELSE s.units END
    FROM claim c JOIN pool p ON p.id=c.pool_id
        JOIN dispatch_claim dc ON dc.lease_id=c.lease_id AND dc.pool_id=c.pool_id
        JOIN settlement s ON s.operation=dc.operation
    WHERE c.release_proof IS NOT NULL;
PRAGMA user_version = 3;
