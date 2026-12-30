"""The project's migration holds a harmless comment that older SQLite refuses."""
# The build step does not run here, so start the source itself.
document["service"]["start"][-1:] = ["app.py"]
requests = [("POST", "/award", {}, b"once"), ("GET", "/balance", {}, b"")]
assert run_api("api", document, requests) == [(201, b""), (200, b"17")]
count = committed(COUNT)
assert count == [[3]], count
for sql, expected in [(COUNT + " ", count), ("SELECT sum(amount) FROM awards", [[17]])]:
    try:
        answer = committed(sql)
    except ValueError as error:
        assert sqlite3.sqlite_version_info < (3, 53, 2) and "3.53.2" in str(error), error
    else:
        assert sqlite3.sqlite_version_info >= (3, 53, 2) and answer == expected, (sql, answer)
print("checked", end="")
