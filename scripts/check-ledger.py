"""Exercise the proposed M2.1 relationships only, with no persistent runner."""
import sqlite3
from pathlib import Path


def reject(sql):
    try:
        db.execute(sql)
    except sqlite3.IntegrityError:
        return
    raise AssertionError(sql)


schema = Path(__file__).resolve().parents[1] / "docs/roadmap/runner-ledger.sql"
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
db.execute("INSERT INTO dispatch VALUES ('send','l','route','request',50)")
reject("INSERT INTO dispatch VALUES ('send','l','route','request',50)")
reject("INSERT INTO settlement VALUES ('missing','r','unsent',0)")
reject("INSERT INTO settlement VALUES ('send','r','billed',NULL)")
reject("INSERT INTO settlement VALUES ('send','r','subscription',0)")
db.execute("INSERT INTO dispatch VALUES ('other','l','route','request2',0)")
reject("INSERT INTO settlement VALUES ('other','r','subscription',0)")
db.execute("INSERT INTO settlement VALUES ('other','r2','subscription',NULL)")
reject("INSERT INTO settlement VALUES ('send','r2','billed',40)")
db.execute("UPDATE lease SET revoked=1")
db.execute("BEGIN IMMEDIATE")
db.execute("INSERT INTO settlement VALUES ('send','r','billed',42)")
db.rollback()
assert db.execute("SELECT operation,cap_usd_micros FROM unresolved").fetchall() == [("send", 50)]
db.execute("INSERT INTO settlement VALUES ('send','r','billed',42)")
reject("INSERT INTO settlement VALUES ('send','r3','billed',42)")
assert not db.execute("SELECT * FROM unresolved").fetchall()
assert db.execute("SELECT amount FROM claim WHERE release_proof IS NULL").fetchall() == [(150,)]
db.close()
print("Runner ledger design passed relationship, uncertainty and rollback checks.")
