-- New subscription journals only. The v1 and v2 definitions just created
-- empty tables. A run opened for recovery never executes this script.
ALTER TABLE run ADD COLUMN max_retries INTEGER NOT NULL CHECK(max_retries IN (0,1));
ALTER TABLE lease ADD COLUMN window_digest TEXT NOT NULL
    CHECK(length(window_digest)=64 AND window_digest NOT GLOB '*[^0-9a-f]*');
ALTER TABLE lease ADD COLUMN retry_of TEXT REFERENCES result(attempt);
ALTER TABLE result ADD COLUMN started INTEGER NOT NULL CHECK(started IN (0,1));
ALTER TABLE result ADD COLUMN stopped_ms INTEGER CHECK(stopped_ms IS NULL OR (stopped_ms>=0 AND started=1));
ALTER TABLE result ADD COLUMN provider_limit TEXT
    CHECK(provider_limit IS NULL OR (provider_limit IN ('rate','allowance') AND stopped_ms IS NOT NULL AND capture IS NULL));

-- A launch is durable intent. A coordinator that never handed the task over
-- can still record not_started. A lost coordinator cannot make that claim.
DROP TRIGGER lease_order;
DROP TABLE launch;
CREATE TABLE launch(
    cell INTEGER NOT NULL,
    attempt TEXT PRIMARY KEY NOT NULL,
    FOREIGN KEY(attempt,cell) REFERENCES lease(attempt,cell)
) STRICT;
CREATE TRIGGER launch_open BEFORE INSERT ON launch
WHEN EXISTS(SELECT 1 FROM result WHERE attempt=NEW.attempt)
BEGIN SELECT RAISE(ABORT,'lease ended'); END;
CREATE TRIGGER launch_update BEFORE UPDATE ON launch BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER launch_delete BEFORE DELETE ON launch BEGIN SELECT RAISE(ABORT,'append only'); END;

-- A repeat consumes the one opportunity even if it also hits a limit.
-- An abandoned preparation leaves exactly the same turn open.
CREATE VIEW next_turn AS
WITH latest AS (
    SELECT l.cell,l.attempt,
           r.provider_limit IS NOT NULL AND l.retry_of IS NULL AND run.max_retries=1 AS can_retry
    FROM run LEFT JOIN result r ON r.rowid=(SELECT rowid FROM result WHERE started=1 ORDER BY rowid DESC LIMIT 1)
    LEFT JOIN lease l ON l.attempt=r.attempt
)
SELECT CASE WHEN can_retry THEN cell ELSE coalesce(cell+1,0) END AS cell,
       CASE WHEN can_retry THEN attempt END AS retry_of
FROM latest;
CREATE TRIGGER lease_order BEFORE INSERT ON lease
WHEN NOT EXISTS(SELECT 1 FROM next_turn WHERE cell=NEW.cell AND retry_of IS NEW.retry_of)
    OR EXISTS(SELECT 1 FROM lease WHERE attempt NOT IN (SELECT attempt FROM result))
    OR EXISTS(SELECT 1 FROM lease JOIN result USING(attempt) WHERE attempt=NEW.retry_of
              AND provider_limit='allowance' AND window_digest=NEW.window_digest)
BEGIN SELECT RAISE(ABORT,'one at a time, in order'); END;
CREATE TRIGGER result_start BEFORE INSERT ON result
WHEN (NEW.started=1 AND NOT EXISTS(SELECT 1 FROM launch WHERE attempt=NEW.attempt))
    OR (NEW.started=0 AND (NEW.capture IS NOT NULL OR EXISTS(SELECT 1 FROM operation WHERE attempt=NEW.attempt)))
BEGIN SELECT RAISE(ABORT,'inconsistent launch'); END;

-- Retain confirmed receipts across a crash. A final operation without a row
-- here has unknown outcome. Recovery must never send it again.
CREATE TABLE provider_call(
    id TEXT PRIMARY KEY NOT NULL REFERENCES operation(id),
    receipt BLOB NOT NULL
) STRICT;
CREATE TRIGGER call_open BEFORE INSERT ON provider_call
WHEN EXISTS(SELECT 1 FROM operation JOIN result USING(attempt) WHERE id=NEW.id)
BEGIN SELECT RAISE(ABORT,'attempt ended'); END;
CREATE TRIGGER call_order BEFORE INSERT ON operation
WHEN EXISTS(SELECT 1 FROM operation WHERE attempt=NEW.attempt AND id NOT IN (SELECT id FROM provider_call))
BEGIN SELECT RAISE(ABORT,'prior call still open'); END;
CREATE TRIGGER limit_settled BEFORE INSERT ON result
WHEN NEW.provider_limit IS NOT NULL AND EXISTS(
    SELECT 1 FROM operation WHERE attempt=NEW.attempt AND id NOT IN (SELECT id FROM provider_call))
BEGIN SELECT RAISE(ABORT,'no limit repeat with an open call'); END;
CREATE TRIGGER call_update BEFORE UPDATE ON provider_call BEGIN SELECT RAISE(ABORT,'append only'); END;
CREATE TRIGGER call_delete BEFORE DELETE ON provider_call BEGIN SELECT RAISE(ABORT,'append only'); END;
PRAGMA user_version=3;
