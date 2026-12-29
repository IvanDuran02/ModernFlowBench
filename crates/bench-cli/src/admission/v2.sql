-- Bind the group before allocation. Only a separate, one-shot authorization
-- permits the waiting group to receive its task.
CREATE UNIQUE INDEX job_identity ON start(job);
CREATE TABLE ready(
  attempt BLOB PRIMARY KEY REFERENCES start(attempt)
) STRICT;
CREATE TRIGGER live_ready BEFORE INSERT ON ready
WHEN EXISTS(SELECT 1 FROM release WHERE attempt=new.attempt)
BEGIN SELECT RAISE(ABORT,'released'); END;
PRAGMA user_version=2;
