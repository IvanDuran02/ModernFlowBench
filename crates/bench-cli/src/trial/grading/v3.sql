-- Other programs can get in the way of the verifier. Then an original grade can
-- have successors, and the last one counts. Everything else stays the same.
DROP INDEX first_grade;
CREATE UNIQUE INDEX first_grade ON grade(attempt) WHERE original IS NULL AND previous IS NULL;
DROP TRIGGER consistent_driver;
CREATE TRIGGER consistent_driver BEFORE INSERT ON grade
WHEN NEW.original IS NULL AND EXISTS(
    SELECT 1 FROM grade WHERE original IS NULL AND driver<>NEW.driver)
BEGIN SELECT RAISE(ABORT,'different original driver'); END;
DROP TRIGGER retry;
CREATE TRIGGER retry BEFORE INSERT ON grade
WHEN NEW.previous IS NOT NULL AND NOT EXISTS(
    SELECT 1 FROM grade WHERE digest=NEW.previous AND original IS NEW.original AND driver=NEW.driver
    AND attempt=NEW.attempt AND capture IS NEW.capture)
BEGIN SELECT RAISE(ABORT,'different version'); END;
-- The record does not name other programs. Whoever reads the grade checks that.
CREATE TRIGGER conclusive BEFORE INSERT ON grade
WHEN NEW.original IS NULL AND NEW.previous IS NOT NULL AND NOT EXISTS(
    SELECT 1 FROM object WHERE id=NEW.previous
    AND json_extract(CAST(bytes AS TEXT),'$.outcome.reason')='grader')
BEGIN SELECT RAISE(ABORT,'conclusive grade'); END;
CREATE TRIGGER limited BEFORE INSERT ON grade
WHEN NEW.original IS NULL AND
    (SELECT count(*) FROM grade WHERE original IS NULL AND attempt=NEW.attempt)>=3
BEGIN SELECT RAISE(ABORT,'graded three times'); END;
-- A regrade belongs to the grade that counts, so that one is then final.
CREATE TRIGGER replaced BEFORE INSERT ON grade
WHEN EXISTS(SELECT 1 FROM grade WHERE previous=NEW.original)
    OR NEW.original IS NULL AND EXISTS(SELECT 1 FROM grade WHERE original=NEW.previous)
BEGIN SELECT RAISE(ABORT,'another grade counts'); END;
PRAGMA user_version=3;
