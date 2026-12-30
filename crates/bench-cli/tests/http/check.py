"""Extra trusted checks, appended to the lab helper inside Bubblewrap."""
# A worker in a separate session should be killed before the SQL check.
document["service"]["start"][-1:] = ["-c", """
import runpy, subprocess, sys
subprocess.Popen([sys.executable, "-I", "-S", "-c", "import time; time.sleep(60)"],
                 start_new_session=True)
runpy.run_path("app.py", run_name="__main__")
"""]
post = ("POST", "/award", {}, b"once")
get = ("GET", "/balance", {}, b"")
body = b'"' + b"x" * 65534 + b'"'
echo = ("POST", "/echo", {"Content-Type": "application/json", "Authorization": "Fixture"}, body)
# Both readiness and this request take longer than one second.
slow = ("GET", "/slow", {}, b"")
answers = run_api("api", document, [post, post, echo, slow] + [get] * 28)
assert answers == [(201, b""), (409, b""), (200, body), (200, b"done")] + [(200, b"17")] * 28
assert committed("SELECT count(*), sum(amount) FROM awards") == [[2, 17]]
assert committed("SELECT name FROM sqlite_schema WHERE type='index' AND name='award_amount'") == [["award_amount"]]
with closing(sqlite3.connect(DATABASE)) as db:
    db.execute("CREATE TABLE wide (" + ",".join(f"c{i}" for i in range(17)) + ")")
    # The reader must preserve the project's interpretation of stored views.
    db.executescript("""
        ALTER TABLE awards ADD COLUMN state TEXT DEFAULT 'inactive';
        UPDATE awards SET state = 'active' WHERE token = 'initial';
        CREATE VIEW active AS SELECT token, amount FROM awards WHERE state = "active";
    """)
    view = "SELECT count(*), sum(amount) FROM active"
    assert db.execute(view).fetchone() == (1, 10)
assert committed(view) == [[1, 10]]
assert committed("SELECT count(*) FROM wide") == [[0]]
for sql in ("DELETE FROM awards", "ATTACH ':memory:' AS other"):
    try:
        committed(sql)
    except subprocess.CalledProcessError:
        continue
    raise AssertionError(sql)


def fails(sql, reason):
    try:
        committed(sql)
    except ProjectFailure as error:
        assert str(error) == reason
        return
    raise AssertionError(reason)


fails("SELECT status FROM awards", "query")
fails("SELECT count(*) FROM awards WHERE [order] > 0", "query")
assert committed("SELECT sum([amount]) FROM awards") == [[17]]
assert committed("SELECT 'active', char(34)") == [["active", '"']]
for sql in ('SELECT count(*) FROM awards WHERE "status" IS NOT NULL',
            'SELECT count(*) FROM awards WHERE "order" > 0',
            'SELECT sum("amount") FROM awards', "SELECT '\"'", 'SELECT 1 -- "'):
    try:
        committed(sql)
    except ValueError as error:
        assert "[order]" in str(error) and "char(34)" in str(error)
    else:
        raise AssertionError("accepted a double quote")
fails("SELECT count(*) FROM orders", "query")
fails("SELECT CAST(x'ff' AS TEXT)", "query-value")
fails("SELECT length(hex(zeroblob(40000)))", "query-size")
assert committed("SELECT 'format(-1)', NULL AS printf, hex(x'ff')") == [["format(-1)", None, "FF"]]
with closing(sqlite3.connect(DATABASE)) as db:
    db.executescript("""
        CREATE VIEW label AS SELECT PrInTf('%s', 'ok') AS value;
        CREATE TABLE labels(v, rendered AS (printf('%100000s', v)), next AS (v+1));
        INSERT INTO labels(v) VALUES(1);
        CREATE VIEW matched AS SELECT count(*) AS n FROM labels a JOIN labels b USING(rendered);
        CREATE TABLE pragma_table_xinfo(information, n AS (information+1));
        INSERT INTO pragma_table_xinfo(information) VALUES(10);
    """)
    if sqlite3.sqlite_version_info >= (3, 38, 0):
        db.executescript("""
            CREATE TABLE names(v, rendered AS (format('%100000s', v)));
            INSERT INTO names(v) VALUES(1);
        """)
assert committed("SELECT v, next FROM labels") == [[1, 2]]
assert committed("SELECT n FROM pragma_table_xinfo") == [[11]]
oversized = [
    "SELECT length(printf('%100000s', 'x'))",
    "SELECT coalesce(printf('%100000s', 'x'), 'lost')",
    "SELECT rendered FROM labels",
    "SELECT count(*) FROM labels a JOIN labels b USING(rendered)",
    "SELECT count(*) FROM labels a NATURAL JOIN labels b",
    "SELECT count(*) FROM labels a LEFT JOIN labels b USING(rendered) WHERE b.v IS NULL",
    "SELECT n FROM matched",
]
with closing(sqlite3.connect(DATABASE)) as db:
    modules = {name for name, in db.execute("PRAGMA module_list")}
    db.executescript("""
        CREATE TABLE notes(id INTEGER PRIMARY KEY, title, body, doc AS (printf('%s %s', title, body)));
        INSERT INTO notes(title, body) VALUES(hex(zeroblob(20000)), hex(zeroblob(20000)));
    """)
    if "fts4" in modules:
        db.executescript("""
            CREATE VIRTUAL TABLE bycolumn USING fts4(content='notes', doc);
            INSERT INTO bycolumn(docid, doc) SELECT id, doc FROM notes;
            CREATE VIRTUAL TABLE plain USING fts4(subject);
            INSERT INTO plain VALUES('hello');
        """)
        assert db.execute("SELECT length(doc) FROM bycolumn").fetchone() == (80001,)
assert committed("SELECT id FROM notes") == [[1]]
if "json_each" in modules:
    assert committed("SELECT value FROM json_each('[1, 2]')") == [[1], [2]]
if "fts4" in modules:
    assert committed("SELECT subject FROM plain") == [["hello"]]
    # Check the reader's exact reason before the controller translates it.
    expected = "query-format" if sqlite3.sqlite_version_info < (3, 53, 2) else "query-size"
    for sql in [
        "SELECT length(doc) FROM bycolumn",
        "SELECT count(*) FROM bycolumn WHERE doc IS NULL",
        "SELECT count(*) FROM bycolumn WHERE bycolumn MATCH '0*' AND doc IS NULL",
    ]:
        raw = subprocess.check_output([sys.executable, "-I", "-S", "-c", QUERY], input=sql.encode(), timeout=2)
        assert json.loads(raw) == expected, (sql, raw)
else:
    print("Skipping external content checks because SQLite lacks FTS4", file=sys.stderr)
short = ["SELECT value FROM label"]
if sqlite3.sqlite_version_info >= (3, 38, 0):
    oversized.extend(["SELECT length(format('%100000s', 'x'))", "SELECT rendered FROM names"])
    short.append("SELECT FORMAT('%s', 'ok')")
if sqlite3.sqlite_version_info < (3, 53, 2):
    for sql in oversized + short:
        try:
            committed(sql)
        except ValueError as error:
            assert "3.53.2" in str(error)
        else:
            raise AssertionError("accepted unsafe formatting in " + sql)
else:
    for sql in oversized:
        fails(sql, "query-size")
    for sql in short:
        assert committed(sql) == [["ok"]]
fails("SELECT zeroblob(65537)", "query-size")
fails("SELECT * FROM wide", "query-columns")
fails("VALUES " + ",".join(["(0)"] * 17), "query-rows")

# Crash a writer after spilling uncommitted pages. The reader must see
# the last commit and leave all original files byte-for-byte unchanged.
def original():
    return {p: hashlib.sha256(p.read_bytes()).digest() for p in DATABASE.parent.glob(DATABASE.name + "*")}


for mode, suffix in [("DELETE", "-journal"), ("WAL", "-wal")]:
    for path in original():
        path.unlink()
    crash = subprocess.run([sys.executable, "-I", "-S", "-c", """
import os, signal, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("CREATE TABLE tally(n INTEGER, data BLOB)")
db.execute("INSERT INTO tally VALUES(10, NULL)")
db.commit()
assert db.execute("PRAGMA journal_mode=" + sys.argv[2]).fetchone()[0] == sys.argv[2].lower()
db.execute("PRAGMA cache_size=20")
db.execute("UPDATE tally SET n=42")
db.commit()
db.execute("UPDATE tally SET n=99, data=zeroblob(12582912)")
os.kill(os.getpid(), signal.SIGKILL)
""", str(DATABASE), mode])
    assert crash.returncode == -signal.SIGKILL
    before = original()
    assert Path(str(DATABASE) + suffix) in before
    assert committed("SELECT n FROM tally") == [[42]]
    assert original() == before
    DATABASE.chmod(0)
    fails("SELECT n FROM tally", "database")
    DATABASE.chmod(0o600)

for path in original():
    path.unlink()
DATABASE.write_bytes(b"invalid" * 100)
fails("SELECT count(*) FROM sqlite_schema", "database")
DATABASE.unlink()
fails("SELECT 1", "database")
print("checked", end="")
