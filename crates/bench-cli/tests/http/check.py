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
answers = run_api("api", document, [post, post, echo] + [get] * 29)
assert answers == [(201, b""), (409, b""), (200, body)] + [(200, b"17")] * 29
assert committed("SELECT count(*), sum(amount) FROM awards") == [[2, 17]]
assert committed("SELECT name FROM sqlite_schema WHERE type='index' AND name='award_amount'") == [["award_amount"]]
with closing(sqlite3.connect(DATABASE)) as db:
    db.execute("CREATE TABLE wide (" + ",".join(f"c{i}" for i in range(17)) + ")")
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


fails("SELECT zeroblob(65537)", "query-size")
fails("SELECT * FROM wide", "query-columns")
fails("VALUES " + ",".join(["(0)"] * 17), "query-rows")
DATABASE.write_bytes(b"invalid" * 100)
fails("SELECT count(*) FROM sqlite_schema", "database")
DATABASE.unlink()
fails("SELECT 1", "database")
print("checked", end="")
