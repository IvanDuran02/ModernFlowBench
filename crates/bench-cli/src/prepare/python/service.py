"""Trusted HTTP controller inside the build or verification sandbox."""
from contextlib import closing, contextmanager
from http.client import HTTPConnection, HTTPException
import hashlib
import json
import os
from pathlib import Path
import signal
import sqlite3
import stat
import subprocess
import sys
import time


DATABASE = Path("/tmp/service.sqlite3")
PORT = 8080  # Each launch has its own network namespace.
BODY = 4096


class ProjectFailure(Exception):
    """A named observation of the project. Other exceptions are runner faults."""


class Expired(Exception):
    pass


@contextmanager
def deadline(ms, reason):
    def expire(*_):
        raise Expired

    previous = signal.signal(signal.SIGALRM, expire)
    signal.setitimer(signal.ITIMER_REAL, ms / 1000)
    try:
        yield time.monotonic() + ms / 1000
    except Expired:
        raise ProjectFailure(reason) from None
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def apply(path, expected, stage, end):
    with (Path("/work") / path).open("rb") as stream:
        data = stream.read(65537)
    if len(data) > 65536 or hashlib.sha256(data).hexdigest() != expected:
        raise RuntimeError("wrong SQL input")
    with closing(sqlite3.connect(DATABASE, isolation_level=None)) as db:
        # Python can defer signal delivery during a long sqlite3_step.
        db.set_progress_handler(lambda: time.monotonic() >= end, 10000)
        try:
            db.executescript("BEGIN;\n" + data.decode() + "\n;COMMIT;")
        except sqlite3.Error as error:
            if error.sqlite_errorcode & 255 not in (sqlite3.SQLITE_ERROR, sqlite3.SQLITE_CONSTRAINT,
                                                     sqlite3.SQLITE_INTERRUPT):
                raise
            raise ProjectFailure(stage) from error


def alone():
    # PID 1 is Bubblewrap's init. A surviving child (even a detached one)
    # invalidates the observation. The outer service owns final cleanup.
    if any(name.isdecimal() and int(name) not in (1, os.getpid()) for name in os.listdir("/proc")):
        raise RuntimeError("live descendants")


def request(method, path, body):
    connection = HTTPConnection("127.0.0.1", PORT, timeout=1)
    with closing(connection):
        connection.request(method, path, body=body)
        with connection.getresponse() as reply:
            data = reply.read(BODY + 1)
            if len(data) > BODY:
                raise ProjectFailure("oversize")
            if reply.length:
                raise ProjectFailure("truncated")
            return reply.status, data


def ready(app, service):
    while app.poll() is None:
        try:
            status, _ = request("GET", service["ready_path"], None)
            if status == service["ready_status"]:
                return
        except (ConnectionError, TimeoutError, HTTPException):
            pass
        time.sleep(0.025)
    raise ProjectFailure("exited")


def serve(root, service, timeout, requests):
    env = {**os.environ, service["port_env"]: str(PORT), service["database_env"]: str(DATABASE)}
    with subprocess.Popen(service["start"], cwd=Path("/work") / root, env=env,
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL) as app:
        try:
            with deadline(timeout, "readiness"):
                ready(app, service)
            answers = []
            for method, path, body in requests:
                with deadline(1500, "late"):
                    try:
                        answers.append(request(method, path, body))
                    except TimeoutError as error:
                        raise ProjectFailure("late") from error
                    except (ConnectionError, HTTPException) as error:
                        raise ProjectFailure("response") from error
            if app.poll() is not None:
                raise ProjectFailure("exited")
            return answers
        finally:
            app.kill()
            app.wait()
            alone()


def run_api(root, document, requests):
    """One fresh database and API for up to eight (method, path, bytes) triples."""
    if len(requests) > 8:
        raise ValueError("request count")
    for method, path, body in requests:
        if (not 1 <= len(method) <= 16 or not method.isascii() or not method.isalpha()
                or not path.startswith("/") or len(path) > 1024
                or not all("!" <= ch <= "~" for ch in path)
                or not isinstance(body, bytes) or len(body) > BODY):
            raise ValueError("request format or size")
    alone()
    DATABASE.touch(exist_ok=False)
    service = document["service"]
    for stage, timeout in document["startup"]:
        if stage == "ready":
            return serve(root, service, timeout, requests)
        with deadline(timeout, stage) as end:
            apply(service[stage], document[stage + "_digest"], stage, end)
    raise RuntimeError("missing service")


def committed(sql):
    """Send one read-only check to a separate process only after teardown."""
    alone()
    if len(sql.encode()) > 4096:
        raise ValueError("query limit")
    for suffix in ("", "-journal", "-wal", "-shm"):
        path = Path(str(DATABASE) + suffix)
        if (not suffix or os.path.lexists(path)) and not stat.S_ISREG(path.lstat().st_mode):
            raise RuntimeError("irregular database")
    result = subprocess.run([sys.executable, "-I", "-S", "-c", QUERY], input=sql.encode(),
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            timeout=2, check=True)
    return json.loads(result.stdout)


def check_api(root, document):
    try:
        run_api(root, document, [])
    except ProjectFailure as error:
        return str(error)
    committed("SELECT count(*) FROM sqlite_schema")
    return None
