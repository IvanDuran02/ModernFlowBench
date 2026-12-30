"""Trusted HTTP controller inside the build or verification sandbox."""
from contextlib import closing, contextmanager
from http.client import HTTPConnection, HTTPException
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import sqlite3
import subprocess
import sys
import time


DATABASE = Path("/tmp/service.sqlite3")
PORT = 8080  # Each launch has its own network namespace.
BODY = 65536
# Preparation asks only this. The reader exempts exactly these bytes.
COUNT = "SELECT count(*) FROM sqlite_schema"


class ProjectFailure(Exception):
    """A named observation of the project. Other exceptions are runner faults."""


class CapacityError(Exception):
    """A storage limit, distinct from a wrong project answer."""


class Expired(Exception):
    pass


@contextmanager
def deadline(ms, reason=None):
    def expire(*_):
        raise Expired

    previous = signal.signal(signal.SIGALRM, expire)
    signal.setitimer(signal.ITIMER_REAL, ms / 1000)
    try:
        yield time.monotonic() + ms / 1000
    except Expired:
        if reason is None:
            raise TimeoutError from None
        raise ProjectFailure(reason) from None
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def apply(path, expected, stage, end):
    with (Path("/work") / path).open("rb") as stream:
        data = stream.read(65537)
    if len(data) > 65536 or hashlib.sha256(data).hexdigest() != expected:
        raise RuntimeError("wrong SQL input")
    # A file may contain its own transaction. Never append SQL that a
    # trailing comment could swallow. Discard the whole scratch database
    # on failure, before any application can see a partial migration.
    script = data.decode()
    if not sqlite3.complete_statement(script + "\n;"):
        raise ProjectFailure(stage)
    with closing(sqlite3.connect(DATABASE, isolation_level=None)) as db:
        # Python can defer signal delivery during a long sqlite3_step.
        db.set_progress_handler(lambda: time.monotonic() >= end, 10000)
        try:
            db.executescript(script)
        except sqlite3.Error as error:
            # SQLITE_FULL also covers page and row ID limits with disk space left.
            if error.sqlite_errorcode & 255 == sqlite3.SQLITE_FULL:
                raise CapacityError("sqlite-full") from error
            # The initial connection and other storage errors are runner faults.
            # A project statement can itself try to open a missing database.
            if error.sqlite_errorcode & 255 not in (
                sqlite3.SQLITE_ERROR, sqlite3.SQLITE_CONSTRAINT, sqlite3.SQLITE_INTERRUPT,
                sqlite3.SQLITE_MISMATCH, sqlite3.SQLITE_TOOBIG, sqlite3.SQLITE_CANTOPEN,
                sqlite3.SQLITE_READONLY, sqlite3.SQLITE_NOTADB, sqlite3.SQLITE_CORRUPT,
            ):
                raise
            raise ProjectFailure(stage) from error
        if db.in_transaction:
            raise ProjectFailure(stage + "-transaction")


def children():
    return any(name.isdecimal() and int(name) not in (1, os.getpid()) for name in os.listdir("/proc"))


def stop(app=None):
    # The controller is the sole payload under Bubblewrap's namespace init.
    # Never broadcast in the caller's namespace or under an unknown init.
    if os.getpid() != 2 or os.getppid() != 1 or Path("/proc/1/comm").read_bytes() != b"bwrap\n":
        raise RuntimeError("unexpected PID namespace")
    try:
        os.kill(-1, signal.SIGKILL)
    except ProcessLookupError:
        pass
    if app is not None:
        app.wait(timeout=1)
    end = time.monotonic() + 0.5
    while children():
        if time.monotonic() >= end:
            raise RuntimeError("live descendants")
        time.sleep(0.01)


def validate_headers(headers):
    if not isinstance(headers, dict) or len(headers) > 32:
        raise ValueError("request headers")
    seen = set()
    size = 0
    for key, value in headers.items():
        size += len(key) + len(value) + 4  # colon, space and CRLF
        if (size > 16384 or not re.fullmatch(r"[!#$%&'*+.^_\x60|~a-zA-Z0-9-]+", key)
                or not all(" " <= ch <= "~" for ch in value)
                or key.lower() in seen or key.lower() in ("content-length", "transfer-encoding")):
            raise ValueError("request headers")
        seen.add(key.lower())


def request(method, path, headers, body):
    # The caller's deadline covers the whole exchange, including a silent peer.
    connection = HTTPConnection("127.0.0.1", PORT, timeout=None)
    with closing(connection):
        connection.request(method, path, body=body, headers=headers)
        with connection.getresponse() as reply:
            data = reply.read(BODY + 1)
            if len(data) > BODY:
                raise ProjectFailure("oversize")
            if reply.length:
                raise ProjectFailure("truncated")
            return reply.status, data


def ready(app, service, timeout):
    attempt = service.get("readiness", {}).get("attempt_ms", 2000)
    end = time.monotonic() + timeout / 1000
    while app.poll() is None:
        remaining = end - time.monotonic()
        if remaining <= 0:
            raise ProjectFailure("readiness")
        try:
            # Bound the entire attempt, even if the peer sends a byte at a time.
            with deadline(min(attempt, remaining * 1000)):
                status, _ = request("GET", service["ready_path"], {}, None)
            if status == service["ready_status"]:
                return
        except (ConnectionError, TimeoutError, HTTPException):
            pass
        time.sleep(min(0.025, max(0, end - time.monotonic())))
    raise ProjectFailure("exited")


def serve(root, service, timeout, requests):
    env = {**os.environ, service["port_env"]: str(PORT), service["database_env"]: str(DATABASE)}
    with subprocess.Popen(service["start"], cwd=Path("/work") / root, env=env,
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL) as app:
        try:
            ready(app, service, timeout)
            answers = []
            for method, path, headers, body in requests:
                with deadline(1500, "late"):
                    try:
                        answers.append(request(method, path, headers, body))
                    except TimeoutError as error:
                        raise ProjectFailure("late") from error
                    except (ConnectionError, HTTPException) as error:
                        raise ProjectFailure("response") from error
            if app.poll() is not None:
                raise ProjectFailure("exited")
            return answers
        finally:
            stop(app)


def run_api(root, document, requests):
    """One fresh database and API for (method, path, headers, bytes) requests."""
    if len(requests) > 32:
        raise ValueError("request count")
    for method, path, headers, body in requests:
        validate_headers(headers)
        if (not 1 <= len(method) <= 16 or not method.isascii() or not method.isalpha()
                or not path.startswith("/") or len(path) > 1024
                or not all("!" <= ch <= "~" for ch in path)
                or not isinstance(body, bytes) or len(body) > BODY):
            raise ValueError("request format or size")
    if children():
        stop()
    DATABASE.touch(exist_ok=False)
    service = document["service"]
    for stage, timeout in document["startup"]:
        if stage == "ready":
            return serve(root, service, timeout, requests)
        with deadline(timeout, stage) as end:
            if stage == "migration":
                for path, expected in sorted(document["migration_digests"].items()):
                    apply(path, expected, stage, end)
            else:
                apply(service["seed"], document["seed_digest"], stage, end)
    raise RuntimeError("missing service")


def committed(sql):
    """Send one read-only check to a separate process only after teardown."""
    if children():
        raise RuntimeError("query before teardown")
    if len(sql.encode()) > 4096:
        raise ValueError("query limit")
    result = subprocess.run([sys.executable, "-I", "-S", "-c", QUERY, COUNT], input=sql.encode(),
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            timeout=2, check=True)
    answer = json.loads(result.stdout)
    if answer == "query-format":
        raise ValueError(
            "SQLite before 3.53.2 can lose oversized printf() and format() results. "
            "Remove them from the query and the database schema or use a newer SQLite. "
            "Either name counts before an opening bracket or a comment, and anywhere in a virtual table."
        )
    if answer == "query-quotes":
        raise ValueError(
            "No double quotes in the supplied SELECT, even in text or comments. "
            "Use [order] for names, single quotes for text and char(34) for the character itself."
        )
    if answer in ("scratch", "sqlite-full"):
        raise CapacityError(answer)
    if answer in ("database", "query", "query-size", "query-columns", "query-rows", "query-value"):
        raise ProjectFailure(answer)
    if not isinstance(answer, list):
        raise RuntimeError("missing query evidence")
    return answer


def check_api(root, document):
    try:
        run_api(root, document, [])
        committed(COUNT)
    except (ProjectFailure, CapacityError) as error:
        return str(error)
    return None
