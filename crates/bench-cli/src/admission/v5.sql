-- Only an explicit discard of a closed attempt can clear its optional bytes.
CREATE TABLE discarded(
  attempt BLOB PRIMARY KEY REFERENCES diagnostic(attempt),
  retained INTEGER NOT NULL CHECK(retained BETWEEN 0 AND 4096)
) STRICT;
CREATE TRIGGER discard_closed BEFORE INSERT ON discarded
WHEN NOT EXISTS(SELECT 1 FROM release JOIN diagnostic USING(attempt)
    WHERE attempt=new.attempt AND length(excerpt)=new.retained)
BEGIN SELECT RAISE(ABORT,'no closed diagnostic'); END;
CREATE TRIGGER clear_excerpt AFTER INSERT ON discarded
BEGIN UPDATE diagnostic SET excerpt=x'' WHERE attempt=new.attempt; END;
CREATE TRIGGER update_diagnostic BEFORE UPDATE ON diagnostic
WHEN new.attempt!=old.attempt OR new.bytes!=old.bytes OR new.digest!=old.digest
  OR new.suppressed!=old.suppressed OR length(new.excerpt)!=0
  OR NOT EXISTS(SELECT 1 FROM discarded WHERE attempt=old.attempt)
BEGIN SELECT RAISE(ABORT,'immutable evidence'); END;
CREATE TRIGGER delete_diagnostic BEFORE DELETE ON diagnostic
BEGIN SELECT RAISE(ABORT,'immutable evidence'); END;
-- Staging can precede the first group. Installation runs on empty tables only.
DROP TABLE scratch_pressure;
-- Last observed per-attempt quota pressure. Only active claims affect admission.
CREATE TABLE scratch_pressure(
  attempt BLOB NOT NULL REFERENCES lease(attempt),
  resource INTEGER NOT NULL CHECK(resource IN (3,4)),
  level INTEGER NOT NULL CHECK(level BETWEEN 0 AND 2),
  needed INTEGER NOT NULL CHECK(needed>=0 AND (level=2)=(needed>0)),
  PRIMARY KEY(attempt,resource)
) STRICT;
PRAGMA user_version=5;
