PRAGMA user_version=1;

CREATE TABLE pool(
  singleton INTEGER PRIMARY KEY CHECK(singleton=1),
  machine TEXT NOT NULL CHECK(length(machine)=64),
  parent TEXT NOT NULL CHECK(parent GLOB '/?*')
) STRICT;
CREATE TABLE policy(
  resource INTEGER PRIMARY KEY CHECK(resource BETWEEN 0 AND 4),
  ceiling INTEGER NOT NULL CHECK(ceiling>0),
  emergency INTEGER NOT NULL CHECK(emergency>0),
  growth INTEGER NOT NULL CHECK(growth>=0 AND growth<=9223372036854775807-ceiling-emergency)
) STRICT;
CREATE TABLE pressure(
  resource INTEGER PRIMARY KEY REFERENCES policy,
  level INTEGER NOT NULL CHECK(level BETWEEN 0 AND 3),
  revision INTEGER NOT NULL CHECK(revision>=0)
) STRICT;
CREATE TABLE lease(
  number INTEGER PRIMARY KEY,
  attempt BLOB NOT NULL UNIQUE CHECK(length(attempt)=32),
  controller TEXT NOT NULL CHECK(length(controller)=64),
  boot TEXT NOT NULL CHECK(length(boot)=64),
  cpu INTEGER NOT NULL CHECK(cpu>0),
  ram INTEGER NOT NULL CHECK(ram>0),
  processes INTEGER NOT NULL CHECK(processes>0),
  scratch INTEGER NOT NULL CHECK(scratch>=0),
  files INTEGER NOT NULL CHECK(files>=0 AND (files=0)=(scratch=0))
) STRICT;
CREATE TABLE term(
  attempt BLOB NOT NULL REFERENCES lease(attempt),
  deadline INTEGER NOT NULL CHECK(deadline>0),
  PRIMARY KEY(attempt,deadline)
) STRICT;
CREATE TABLE start(
  attempt BLOB PRIMARY KEY REFERENCES lease(attempt),
  job TEXT NOT NULL CHECK(job GLOB '/?*')
) STRICT;
CREATE TABLE release(
  attempt BLOB PRIMARY KEY REFERENCES lease(attempt),
  proof TEXT NOT NULL CHECK(proof IN ('unstarted','ended','restarted'))
) STRICT;
CREATE TABLE lost(controller TEXT PRIMARY KEY CHECK(length(controller)=64)) STRICT;

CREATE VIEW active AS
SELECT lease.*, job,
       (SELECT max(deadline) FROM term WHERE term.attempt=lease.attempt) AS deadline,
       EXISTS(SELECT 1 FROM lost WHERE controller=lease.controller) AS fenced
FROM lease LEFT JOIN start USING(attempt)
WHERE NOT EXISTS(SELECT 1 FROM release WHERE release.attempt=lease.attempt);

CREATE TRIGGER live_start BEFORE INSERT ON start
WHEN EXISTS(SELECT 1 FROM release WHERE attempt=new.attempt)
BEGIN SELECT RAISE(ABORT,'released'); END;
CREATE TRIGGER live_term BEFORE INSERT ON term
WHEN EXISTS(SELECT 1 FROM release WHERE attempt=new.attempt)
BEGIN SELECT RAISE(ABORT,'released'); END;
CREATE TRIGGER proof BEFORE INSERT ON release
WHEN new.proof!='restarted' AND
     (new.proof='ended')!=EXISTS(SELECT 1 FROM start WHERE attempt=new.attempt)
BEGIN SELECT RAISE(ABORT,'wrong proof'); END;
