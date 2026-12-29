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
        return json.dumps("query-columns")
    result = cursor.fetchmany(17)
    if len(result) > 16:
        return json.dumps("query-rows")
    encoded = json.dumps(result, allow_nan=False, separators=(",", ":"))
    if len(encoded) > 65536:
        return json.dumps("query-size")
    return encoded


def query(sql):
    try:
        with closing(sqlite3.connect("file:/tmp/service.sqlite3?mode=ro", uri=True)) as connection:
            return rows(connection, sql)
    except sqlite3.Error as error:
        code = getattr(error, "sqlite_errorcode", 0) & 255
        if code in (sqlite3.SQLITE_CORRUPT, sqlite3.SQLITE_NOTADB, sqlite3.SQLITE_CANTOPEN):
            return json.dumps("database")
        if code == sqlite3.SQLITE_TOOBIG:
            return json.dumps("query-size")
        raise


if __name__ == "__main__":
    sys.stdout.write(query(sys.stdin.read(4097)))
