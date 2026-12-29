"""Separate process inside Bubblewrap. Only run after the application stops."""
import json
import sqlite3
import sys
from contextlib import closing


def authorize(action, *_):
    if action in (sqlite3.SQLITE_SELECT, sqlite3.SQLITE_READ, sqlite3.SQLITE_FUNCTION):
        return sqlite3.SQLITE_OK
    return sqlite3.SQLITE_DENY


def rows(db, sql):
    db.execute("PRAGMA trusted_schema=OFF")
    db.execute("PRAGMA query_only=ON")
    db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 65536)
    db.set_authorizer(authorize)
    cursor = db.execute(sql)
    if len(cursor.description) > 16:
        raise ValueError("column limit")
    result = cursor.fetchmany(17)
    if len(result) > 16:
        raise ValueError("row limit")
    encoded = json.dumps(result, allow_nan=False, separators=(",", ":"))
    if len(encoded) > 4096:
        raise ValueError("answer limit")
    return encoded


if __name__ == "__main__":
    with closing(sqlite3.connect("file:/tmp/service.sqlite3?mode=ro", uri=True)) as connection:
        sys.stdout.write(rows(connection, sys.stdin.read(4097)))
