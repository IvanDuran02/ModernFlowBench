-- Last observed per-attempt quota pressure. Only active claims affect admission.
CREATE TABLE scratch_pressure(
  attempt BLOB NOT NULL REFERENCES start(attempt),
  resource INTEGER NOT NULL CHECK(resource IN (3,4)),
  level INTEGER NOT NULL CHECK(level BETWEEN 0 AND 2),
  needed INTEGER NOT NULL CHECK(needed>=0 AND (level=2)=(needed>0)),
  PRIMARY KEY(attempt,resource)
) STRICT;
PRAGMA user_version=3;
