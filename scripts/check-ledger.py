"""Exercise the proposed M2.1 relationships only, with no persistent runner."""
import sqlite3
from pathlib import Path


def reject(sql):
    try:
        db.execute(sql)
    except sqlite3.IntegrityError:
        return
    raise AssertionError(sql)


schema = Path(__file__).resolve().parents[1] / "crates/bench-cli/src/broker/v1.sql"
db = sqlite3.connect(":memory:", isolation_level=None)
db.executescript(schema.read_text())
assert db.execute("PRAGMA user_version").fetchone() == (1,)
assert db.execute("PRAGMA foreign_keys").fetchone() == (1,)
db.execute("INSERT INTO coordinator VALUES (1,'runner',1,NULL)")
db.execute("INSERT INTO lease VALUES ('l','a','plan','grant',1,'boot',100,0)")
db.execute("INSERT INTO pool VALUES ('disk','bytes',200,30)")
db.execute("INSERT INTO claim VALUES ('l','disk',150,NULL)")
reject("INSERT INTO claim VALUES ('l','disk',30,NULL)")
reject("INSERT INTO claim VALUES ('missing','disk',30,NULL)")
reject("INSERT INTO pool VALUES ('bad','bytes',1,2)")
db.execute("INSERT INTO owned_resource VALUES ('create','l','vm','nonce',NULL,NULL)")
reject("INSERT INTO lease VALUES ('second','a','plan','grant',2,'boot',200,0)")
db.execute("INSERT INTO pool VALUES ('account','usd_micros',500,0)")
db.execute("INSERT INTO pool VALUES ('plan','usd_micros',200,0)")
db.execute("INSERT INTO claim VALUES ('l','account',150,NULL)")
db.execute("INSERT INTO claim VALUES ('l','plan',150,NULL)")
# A dispatch cannot commit without its account claim.
reject("INSERT INTO dispatch VALUES ('send','l','route','request',50,'account')")
db.execute("BEGIN IMMEDIATE")
for op, cap in (("send", 50), ("other", 0), ("breach", 50), ("reuse", 50)):
    db.execute("INSERT INTO dispatch VALUES (?,'l','route','request',?,'account')", (op, cap))
    for pool in ("account", "plan"):
        db.execute("INSERT INTO dispatch_claim VALUES (?,'l',?)", (op, pool))
reject("INSERT INTO dispatch_claim VALUES ('send','l','unknown')")
reject("INSERT INTO dispatch VALUES ('send','l','route','request',50,'account')")
db.commit()
reject("INSERT INTO receipt VALUES ('missing','r','d','unsent',0)")
reject("INSERT INTO receipt VALUES ('send','r','d','billed',NULL)")
reject("INSERT INTO receipt VALUES ('other','r','d','subscription',0)")
db.execute("INSERT INTO receipt VALUES ('other','r2','d2','subscription',NULL)")
db.execute("UPDATE lease SET revoked=1")
db.execute("BEGIN IMMEDIATE")
paid = "INSERT INTO receipt VALUES ('send','r','d','billed',42)"
db.execute(paid)
db.rollback()
assert dict(db.execute("SELECT operation,cap_usd_micros FROM unresolved")) == {
    "send": 50, "breach": 50, "reuse": 50}
db.execute(paid)
db.execute(paid + " ON CONFLICT DO NOTHING")
assert db.execute("SELECT count(*) FROM settlement").fetchone() == (2,)
reject("UPDATE receipt SET usd_micros=1 WHERE operation='send'")
reject("DELETE FROM receipt")
reject("INSERT OR REPLACE INTO receipt VALUES ('send','r','d','billed',1)")
reject("UPDATE dispatch SET cap_usd_micros=999")
reject("DELETE FROM dispatch")
reject("DELETE FROM dispatch_claim WHERE pool_id='plan'")
reject("UPDATE dispatch_claim SET pool_id='disk' WHERE pool_id='plan'")
db.execute("INSERT INTO receipt VALUES ('breach','r3','d3','billed',999)")
db.execute("INSERT INTO receipt VALUES ('send','r','changed','billed',43)")
db.execute("INSERT INTO receipt VALUES ('reuse','r2','d4','billed',5)")
assert dict(db.execute("SELECT * FROM quarantine")) == {
    "breach": "over_cap", "send": "conflict", "reuse": "reused_receipt", "other": "reused_receipt"}
assert db.execute("SELECT count(*) FROM receipt").fetchone() == (5,)
assert db.execute("SELECT count(*) FROM unresolved").fetchone() == (4,)
assert not db.execute("SELECT * FROM settlement").fetchall()
assert db.execute("SELECT count(*) FROM claim WHERE release_proof IS NULL").fetchone() == (3,)
db.close()
print("Runner ledger design passed attribution, uncertainty, quarantine and rollback checks.")
