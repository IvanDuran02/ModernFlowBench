"""Separate process inside Bubblewrap. Only run after the application stops."""
import errno
import json
from pathlib import Path
import re
import shutil
import sqlite3
import stat
from tempfile import TemporaryDirectory
import sys
from contextlib import closing


# A call, or a comment that could hide its bracket. SQLite ignores letter case
# and treats a byte order mark as whitespace.
CALL = re.compile(rb"(?<![\w$])(?:printf|format)[]\"`]?[\s\xef\xbb\xbf]*(?:\(|--|/\*)", re.IGNORECASE)
NAME = re.compile(rb"(?<![\w$])(?:printf|format)(?![\w$])", re.IGNORECASE)


def formats(text, stored=False):
    """Whether SQL could reach a formatter. Matches in strings only refuse more."""
    if CALL.search(text):
        return True
    # FTS4 builds calls itself from options such as uncompress=printf.
    return stored and b"virtual" in text.lower() and NAME.search(text) is not None


def authorize(action, *_):
    if action in (sqlite3.SQLITE_SELECT, sqlite3.SQLITE_READ, sqlite3.SQLITE_FUNCTION):
        return sqlite3.SQLITE_OK
    return sqlite3.SQLITE_DENY


def rows(db, sql, fixed=None):
    db.execute("PRAGMA trusted_schema=OFF")
    db.execute("PRAGMA query_only=ON")
    db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 65536)
    db.set_authorizer(authorize)
    try:
        if sqlite3.sqlite_version_info < (3, 53, 2) and sql != fixed:
            # Either formatter can silently return NULL on overflow. Views,
            # generated columns and virtual tables all come from the schema.
            db.text_factory = bytes
            stored = db.execute("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL")
            if formats(sql.encode()) or any(formats(row[0], True) for row in stored):
                return json.dumps("query-format")
        # Decode TEXT explicitly so invalid UTF-8 is distinct from a reader fault.
        db.text_factory = bytes.decode
        cursor = db.execute(sql)
        if len(cursor.description) > 16:
            return json.dumps("query-columns")
        result = cursor.fetchmany(17)
    except UnicodeDecodeError:
        return json.dumps("query-value")
    except sqlite3.Error as error:
        # Only the supplied SELECT can fail on a missing table or column.
        if getattr(error, "sqlite_errorcode", 0) & 255 == sqlite3.SQLITE_ERROR:
            return json.dumps("query")
        raise
    if len(result) > 16:
        return json.dumps("query-rows")
    try:
        encoded = json.dumps(result, allow_nan=False, separators=(",", ":"))
    except (ValueError, TypeError):
        return json.dumps("query-value")
    if len(encoded) > 65536:
        return json.dumps("query-size")
    return encoded


def snapshot(target):
    # No writer remains. Copy the journal or WAL beside the database and
    # let SQLite rebuild its transient shared-memory index on the copy.
    for suffix in ("", "-journal", "-wal", "-shm"):
        path = Path("/tmp/service.sqlite3" + suffix)
        try:
            info = path.lstat()
        except FileNotFoundError:
            if suffix:
                continue
            return False
        if (not stat.S_ISREG(info.st_mode) or not info.st_mode & stat.S_IRUSR
                or (not suffix and info.st_size < 100)):
            return False
        if suffix != "-shm":
            shutil.copyfile(path, target + suffix)
    return True


def query(sql, fixed=None):
    # A missing "column" can become a string. Changing the connection's
    # quoting rules would also change the meaning of the project's views.
    if '"' in sql:
        return json.dumps("query-quotes")
    try:
        with TemporaryDirectory(dir="/tmp") as folder:
            target = folder + "/copy.sqlite3"
            if not snapshot(target):
                return json.dumps("database")
            # A hot rollback journal needs a writable connection. The
            # supplied query only ever reaches the read-only connection.
            with closing(sqlite3.connect("file:" + target + "?mode=rw", uri=True)) as recovery:
                recovery.execute("PRAGMA trusted_schema=OFF")
                recovery.execute("SELECT count(*) FROM sqlite_schema").fetchone()
            with closing(sqlite3.connect("file:" + target + "?mode=ro", uri=True)) as connection:
                return rows(connection, sql, fixed)
    except OSError as error:
        if error.errno == errno.EACCES:
            return json.dumps("database")
        if error.errno == errno.ENOSPC:
            return json.dumps("scratch")
        raise
    except sqlite3.Error as error:
        code = getattr(error, "sqlite_errorcode", 0) & 255
        if code == sqlite3.SQLITE_FULL:
            return json.dumps("sqlite-full")
        if code in (sqlite3.SQLITE_CORRUPT, sqlite3.SQLITE_NOTADB, sqlite3.SQLITE_CANTOPEN):
            return json.dumps("database")
        if code == sqlite3.SQLITE_TOOBIG:
            return json.dumps("query-size")
        raise


if __name__ == "__main__":
    # The controller's own query cannot reach a formatter and is exempt.
    sys.stdout.write(query(sys.stdin.read(4097), *sys.argv[1:]))
