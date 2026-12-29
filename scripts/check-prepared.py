#!/usr/bin/env python3
"""Derive the private preparation example without the Rust library."""
from copy import deepcopy
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import runpy
import tarfile
import tempfile
from types import SimpleNamespace
from unittest.mock import ANY, MagicMock, call, patch

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

root = Path(__file__).resolve().parents[1] / "crates/bench-core/src/suite/prepared"


def digest(text):
    if not isinstance(text, str):
        text = json.dumps(text, sort_keys=True, separators=(",", ":"))
    return sha256(text.encode()).hexdigest()


schema = json.loads((root / "schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
fixture = json.loads((root / "example.json").read_text())
tools = fixture["tool"]
files = fixture["source"]
expected = dict(
    format="prepared-environment-1", platform="linux-x86_64",
    manifest_digest=digest("manifest"), driver_digest=digest("driver"),
    snapshot_digest=digest({digest(path): "0 " + digest(data) for path, data in files.items()}),
    lockfiles={"Cargo.lock": digest(files["Cargo.lock"])},
    tools={"/tools/bin/cargo": dict(sha256=digest(tools), bytes=len(tools.encode()), executable=True)},
    unpinned=["/usr"],
    recipe=dict(root="", argv=["/tools/bin/cargo", "build", "--frozen"], artifact="debug/libunit.rlib",
                packages_digest=None, services_digest=None),
    limits=dict(memory_bytes=512 << 20, scratch_bytes=256 << 20, tasks=48, cpu_percent=100, timeout_seconds=30),
)
validator.validate(expected)
assert expected == fixture["record"] and digest(expected) == fixture["digest"], "wrong preparation example"
for name in expected:
    bad = expected.copy()
    del bad[name]
    assert not validator.is_valid(bad), f"missing {name}"
for name, value in [("format", "future"), ("unpinned", []), ("host", "/host"), ("driver_digest", "x" * 64)]:
    assert not validator.is_valid({**expected, name: value}), f"invalid {name}"
for name, value in [("argv", []), ("root", ".."), ("artifact", "/tmp/file"), ("services_digest", "1")]:
    bad = deepcopy(expected)
    bad["recipe"][name] = value
    assert not validator.is_valid(bad), f"invalid recipe {name}"

# Check the trusted helpers with plain files. No sandbox or project process.
helpers = root.parents[3] / "bench-cli/src/prepare"
launch = runpy.run_path(str(helpers / "limits.py"))["launch"]
outcome = runpy.run_path(str(helpers / "build.py"))["outcome"]
with tempfile.TemporaryDirectory() as folder:
    group = Path(folder)
    controls = {"cpu.max": "100 100", "memory.max": str(512 << 20), "memory.swap.max": "0", "pids.max": "48"}
    for name, value in controls.items():
        (group / name).write_text(value)
    events = group / "pids.events"
    events.write_text("max 0\n")
    with patch("subprocess.Popen") as start:
        child = start.return_value.__enter__.return_value
        child.wait.return_value = 0
        child.stdout.read.return_value = b"failed"
        for name, value in controls.items():
            (group / name).write_text("1 2" if name == "cpu.max" else "1")
            assert launch(group, expected["limits"], []) is None, f"changed {name}"
            assert not start.called, f"launched with changed {name}"
            (group / name).write_text(value)
        assert launch(group, expected["limits"], []) == b"failed", "matching limits"
        assert start.call_args.args[0] == ["/usr/bin/bwrap"], "wrong launcher"
        events.write_text("max 1\n")
        assert launch(group, expected["limits"], []) == b"tasks", "denied fork"
        child.wait.return_value = 1
        assert launch(group, expected["limits"], []) is None, "sandbox failure"
        child.wait.return_value = 0
        child.stdout.read.return_value = b"1" * 65
        assert launch(group, expected["limits"], []) is None, "long response"

    out = group / "out"
    out.mkdir()
    output = out / "output"
    assert outcome(0, group, "output") == "missing", "missing output"
    output.write_text("output")
    assert outcome(0, group, "output") == digest("output"), "wrong artifact"
    assert outcome(1, group, "output") == "failed", "project failure"
    assert outcome(-9, group, "output") == "signal:9", "killed program"
    with patch("stat.S_ISREG", return_value=False):
        assert outcome(0, group, "output") == "missing", "irregular output"
    (out / "link").symlink_to("output")
    assert outcome(0, group, "link") == "missing", "linked output"
    (out / "sub").symlink_to(".")
    assert outcome(0, group, "sub/output") == "missing", "linked folder"
    with patch.object(os, "statvfs") as space:
        for blocks, files in [(0, 1), (1, 0)]:
            space.return_value = SimpleNamespace(f_bavail=blocks, f_files=2, f_favail=files)
            assert outcome(1, group, "output") == "scratch", "full scratch space"
    with output.open("wb") as target:
        target.truncate((16 << 20) + 1)
    assert outcome(0, group, "output") == "missing", "oversized output"
    output.write_bytes(b"")
    assert outcome(0, group, "output") == "missing", "empty output"
    output.write_text("output")
    out.rename(group / "elsewhere")
    out.symlink_to("elsewhere")
    assert outcome(0, group, "output") == "missing", "linked output root"
# Archive checks use only a marker file. Never launch Cargo or package code.
vendor = runpy.run_path(str(helpers / "rust/vendor.py"))["vendor"]


def check_archive(names, kind=tarfile.REGTYPE):
    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder)
        source, home = tmp / "archives", tmp / "home"
        source.mkdir()
        home.mkdir()
        package = source / "unit-1.crate"
        with tarfile.open(package, "w:gz") as archive:
            for name in names:
                member = tarfile.TarInfo(name)
                member.type = kind
                member.size = 4
                archive.addfile(member, io.BytesIO(b"unit"))
        try:
            vendor(source, home)
        except (ValueError, FileExistsError):
            return False
        except (tarfile.TarError, KeyError) as error:
            raise AssertionError("invalid archive reached extraction") from error
        dest = home / "vendor/unit-1"
        checks = json.loads((dest / ".cargo-checksum.json").read_text())
        assert checks == dict(files={"marker": digest("unit")}, package=sha256(package.read_bytes()).hexdigest()), "wrong vendor checksum"
        assert (dest / "marker").read_bytes() == b"unit", "missing marker"
        config = (home / ".cargo/config.toml").read_text()
        assert 'directory = "/tmp/vendor"' in config and 'replace-with = "prepared"' in config, "wrong Cargo source"
        return True


assert check_archive(["unit-1/marker"]), "valid archive"
assert not check_archive(["unit-1/marker"] * 2), "duplicate entry"
assert not check_archive(["unit-1/../marker"]), "escaping file"
assert not check_archive(["other/marker"]), "wrong package directory"
assert not check_archive(["unit-1/marker"], tarfile.SYMTYPE), "archive link"
for limit in ["MAX_BYTES", "MAX_FILES", "MAX_FILE"]:
    with patch.dict(vendor.__globals__, {limit: 0}):
        assert not check_archive(["unit-1/marker"]), f"ignored {limit}"
print("Private preparation record, package archives, build limits and output checks passed.")


# Independent derivation. Only read fixture bytes. Real HTTP and SQLite
# run in the opt-in lab, never in this process.
api = helpers / "python"
sample = helpers.parents[1] / "tests/http"
service = dict(start=["/usr/bin/python3", "-I", "-S", "-B", "/tmp/out/app.pyc"],
               port_env="PORT", database_env="DATABASE_PATH", migration="db/migrate.sql",
               seed="db/seed.sql", ready_path="/health", ready_status=200)
document = dict(format="http-sqlite-1", service=service,
                startup=[["migration", 3000], ["seed", 3000], ["ready", 4000]],
                migration_digest=sha256((sample / service["migration"]).read_bytes()).hexdigest(),
                seed_digest=sha256((sample / service["seed"]).read_bytes()).hexdigest())
schema = json.loads((api / "schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
validator.validate(document)
assert json.loads((api / "example.json").read_text()) == dict(document=document, digest=digest(document)), "service example"
for name in document:
    bad = document.copy()
    del bad[name]
    assert not validator.is_valid(bad), f"missing {name}"
for key, value in [("format", "http-sqlite-2"), ("startup", []), ("migration_digest", "bad"), ("host", "/")]:
    assert not validator.is_valid({**document, key: value}), f"invalid service {key}"
for key, value in [("start", ["/bin/sh"]), ("database_env", "LD_PRELOAD"), ("port_env", "DB=1"),
                   ("ready_path", "http://other"), ("ready_status", 600), ("seed", "../other")]:
    assert not validator.is_valid({**document, "service": {**service, key: value}}), f"invalid {key}"


def refused(exception, reason, function, *args):
    try:
        function(*args)
    except exception as error:
        assert str(error) == reason, f"wrong refusal for {reason}"
        return
    raise AssertionError(f"accepted {reason}")


# The build helper must require startup after compilation and propagate
# failures. Standalone builds and failed compilation never start a service.
for pin, status, answer in [(digest(document), 0, "readiness"), (None, 0, digest("output")),
                             (digest(document), 1, "failed")]:
    job = dict(argv=["ignored"], root="api", artifact="output", services_digest=pin, service=document)
    check = MagicMock(return_value="readiness")
    build = runpy.run_path(str(helpers / "build.py"))["build"]
    result = "failed" if status else digest("output")
    with patch("subprocess.run"), patch.dict(build.__globals__, check_api=check,
                                             outcome=MagicMock(return_value=result)):
        assert build(job) == answer, "build and startup result"
        assert check.called == bool(pin and not status), "service requires successful build"

controller = runpy.run_path(str(api / "service.py"))
run_api = controller["run_api"]
scope = run_api.__globals__
failure = controller["ProjectFailure"]
post = ("POST", "/add", b"item")
with patch.object(Path, "touch") as touch, patch.dict(scope, QUERY="reader"), \
        patch("os.listdir", return_value=["1", str(os.getpid())]) as processes, \
        patch("subprocess.Popen") as start, patch("time.sleep") as sleep, \
        patch("signal.setitimer") as timer:
    app = start.return_value.__enter__.return_value
    app.poll.return_value = None
    hooks = MagicMock()
    with patch.dict(scope, apply=hooks.apply, request=hooks.request):
        hooks.request.side_effect = [(503, b""), (200, b""), (201, b"one"), (409, b"two"), (500, b"three")]
        answers = run_api("api", document, [post, post, ("GET", "/", b"")])
        assert answers == [(201, b"one"), (409, b"two"), (500, b"three")], "ordered replies"
        assert hooks.mock_calls == [
            call.apply("db/migrate.sql", document["migration_digest"], "migration", ANY),
            call.apply("db/seed.sql", document["seed_digest"], "seed", ANY),
            call.request("GET", "/health", None), call.request("GET", "/health", None),
            call.request(*post), call.request(*post), call.request("GET", "/", b"")], "order and readiness"
        assert touch.call_args == call(exist_ok=False), "fresh database"
        assert sleep.call_count == 1 and timer.call_count == 12, "stage and request timers"
        assert start.call_count == 1 and start.call_args.args == (service["start"],), "one start"
        launch = start.call_args.kwargs
        assert launch["env"]["PORT"] == "8080" and launch["env"]["DATABASE_PATH"] == "/tmp/service.sqlite3", "service env"
        assert all(launch.get(fd) == -3 for fd in ("stdin", "stdout", "stderr")), "project streams"
        assert app.kill.called and app.wait.called, "stop before query"
        hooks.request.side_effect = [(200, b""), TimeoutError()]
        refused(failure, "late", run_api, "api", document, [post])
        hooks.request.side_effect = controller["Expired"]
        refused(failure, "readiness", run_api, "api", document, [])
        app.poll.return_value = 1
        refused(failure, "exited", run_api, "api", document, [])
        with patch.dict(scope, serve=MagicMock()):
            refused(ValueError, "request count", run_api, "api", document, [post] * 9)
            for bad in [("GET", "bad", b""), ("GET", "/\n", b""), ("POST", "/", b"z" * 4097)]:
                refused(ValueError, "request format or size", run_api, "api", document, [bad])
            assert not scope["serve"].called, "request validation before launch"
        processes.return_value += ["99999999"]
        refused(RuntimeError, "live descendants", controller["alone"])

with patch.dict(scope, HTTPConnection=MagicMock()) as client:
    reply = client["HTTPConnection"].return_value.getresponse.return_value.__enter__.return_value
    reply.status, reply.length = 500, None
    reply.read.return_value = b"error"
    assert controller["request"](*post) == (500, b"error"), "status is an answer"
    assert client["HTTPConnection"].call_args == call("127.0.0.1", 8080, timeout=1), "loopback only"
    assert reply.read.call_args == call(4097), "bounded HTTP read"
    reply.length = 1
    refused(failure, "truncated", controller["request"], *post)
    reply.read.return_value = b"x" * 4097
    refused(failure, "oversize", controller["request"], *post)

with patch.object(Path, "open", return_value=io.BytesIO(b"other")), patch("sqlite3.connect"):
    refused(RuntimeError, "wrong SQL input", controller["apply"], "seed", document["seed_digest"], "seed", 0)
with patch.object(Path, "open", return_value=io.BytesIO(b"fixture")), patch("sqlite3.connect") as connect:
    controller["apply"]("seed", digest("fixture"), "seed", 10)
    db = connect.return_value
    assert db.executescript.call_args == call("BEGIN;\nfixture\n;COMMIT;"), "commit the stage"
    assert db.set_progress_handler.called, "interrupt a long SQL statement"
    expired, interval = db.set_progress_handler.call_args.args
    with patch("time.monotonic", side_effect=[9, 10]):
        assert interval == 10000 and not expired() and expired(), "SQL deadline"
with patch.dict(scope, run_api=MagicMock(), committed=MagicMock(side_effect=RuntimeError("missing evidence"))):
    refused(RuntimeError, "missing evidence", controller["check_api"], "api", document)
    scope["run_api"].side_effect = failure("exited")
    assert controller["check_api"]("api", document) == "exited", "project failure"
    assert scope["committed"].call_count == 1, "do not query after failed start"

with patch.dict(scope, QUERY="reader", alone=MagicMock()), patch("subprocess.run") as child, \
        patch.object(Path, "lstat") as info, patch("os.path.lexists", return_value=False):
    child.return_value.stdout = b"[[10]]"
    info.return_value.st_mode = 0o100600
    assert controller["committed"]("query") == [[10]], "query result"
    assert scope["alone"].called, "query after teardown"
    assert child.call_args.args[0][1:] == ["-I", "-S", "-c", "reader"], "separate query process"
    assert child.call_args.kwargs["input"] == b"query" and child.call_args.kwargs["check"], "checked query"
    info.return_value.st_mode = 0o120777
    refused(RuntimeError, "irregular database", controller["committed"], "query")
    info.return_value.st_mode = 0o100600
    refused(ValueError, "query limit", controller["committed"], "q" * 4097)

with patch("sqlite3.connect") as connect, patch("sys.stdin", io.StringIO("query")), patch("sys.stdout", io.StringIO()), \
        patch("sqlite3.SQLITE_LIMIT_LENGTH", 0, create=True):
    db = connect.return_value
    cursor = db.execute.return_value
    cursor.description = ["value"]
    cursor.fetchmany.return_value = [(10,)]
    reader = runpy.run_path(str(api / "query.py"), run_name="__main__")
    assert connect.call_args == call("file:/tmp/service.sqlite3?mode=ro", uri=True), "read-only open"
    assert db.execute.call_args_list == [call("PRAGMA trusted_schema=OFF"), call("PRAGMA query_only=ON"),
                                         call("query")], "read-only query"
    assert db.setlimit.call_args_list == [call(0, 65536)], "SQLite limits"
    sql = reader["sqlite3"]
    assert db.set_authorizer.called, "missing authorizer"
    authorize = db.set_authorizer.call_args.args[0]
    for action in [sql.SQLITE_SELECT, sql.SQLITE_READ, sql.SQLITE_FUNCTION]:
        assert authorize(action) == sql.SQLITE_OK, "safe query"
    for action in [sql.SQLITE_ATTACH, sql.SQLITE_DELETE, sql.SQLITE_PRAGMA]:
        assert authorize(action) == sql.SQLITE_DENY, "unsafe query"
    assert cursor.fetchmany.call_args == call(17), "bounded row count"
    cursor.description = ["field"] * 17
    refused(ValueError, "column limit", reader["rows"], db, "query")
    cursor.description = ["field"]
    cursor.fetchmany.return_value = [(0,)] * 17
    refused(ValueError, "row limit", reader["rows"], db, "query")
    cursor.fetchmany.return_value = [("x" * 4096,)]
    refused(ValueError, "answer limit", reader["rows"], db, "query")
print("HTTP service settings, startup, bounded replies and read-only query checks passed.")
