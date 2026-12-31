#!/usr/bin/env python3
"""Exercise the offline report command against synthetic private journals."""
import fcntl
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
commands = ROOT / "crates/bench-cli/src/commands"
schema = json.loads((commands / "report-result.schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
example = json.loads((commands / "report-result.example.json").read_text())
assert validator.is_valid(example), "schema and example disagree"
demo = json.loads((ROOT / "plan/m0/examples/cli-result.json").read_text())
legacy = Validator(json.loads((ROOT / "plan/m0/schemas/cli-result.schema.json").read_text()))
assert legacy.is_valid(demo) and not legacy.is_valid(example), "the old reader still handles the demo"
assert not validator.is_valid(demo), "no implicit conversion from the demo"
if len(sys.argv) == 2:
    bench = Path(sys.argv[1]).resolve()
else:
    subprocess.run(["cargo", "build", "--offline", "--locked", "--bin", "bench"], cwd=ROOT, check=True)
    bench = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "debug/bench").resolve()

run = "run_" + "d" * 32
select = ["--run", run]
files = ["report.json", "report.html", "junit.xml"]


def call(*args, code=0, reason="ok"):
    before = set(home.glob("report_*"))
    out = subprocess.run([bench, "--ci", "--format", "json", "report", *args],
                         env=env, cwd=other, capture_output=True, timeout=20)
    assert out.returncode == code, (out.returncode, out.stdout, out.stderr)
    assert out.stdout.count(b"\n") == 1 and out.stdout.endswith(b"\n"), "one JSON line"
    data = json.loads(out.stdout)
    assert validator.is_valid(data), data
    assert data["exit_code"] == code and data["reason"] == reason, data
    assert not out.stderr and bytes(home) not in out.stdout, "keep storage paths private"
    if code:
        assert set(home.glob("report_*")) == before, "refused command wrote an export"
        assert data["files"] == [], "refused command claimed files"
        if code == 3:
            assert data["refs"] == dict(run_id=run), "identify the run needing recovery"
            assert "bench resume --run" in data["message"], "name the recovery command"
        return data
    assert data["refs"]["run_id"] == run, "the requested run"
    assert data["files"] == files, "list each published file"
    folder = home / data["refs"]["report_id"]
    assert set(home.glob("report_*")) - before == {folder}, "use a fresh directory"
    assert folder.stat().st_mode & 0o777 == 0o700, "private output"
    assert {p.name for p in folder.iterdir()} == set(files), "no raw evidence"
    for name in files:
        assert (folder / name).stat().st_mode & 0o777 == 0o600, "private file"
    return data


def compare(mode, *args):
    data = call(*select, *args)
    assert data["evaluation_exit_code"] == 1, "a gate failure survives a successful export"
    assert {**data, "refs": {**data["refs"], "report_id": "report_" + "a" * 32}} == example, mode
    folder = home / data["refs"]["report_id"]
    for name in files:
        assert (folder / name).read_bytes() == (home / mode / name).read_bytes(), (mode, name)
    for change in [dict(schema_version="1.0"), dict(files=[]), dict(evaluation_exit_code=2),
                   dict(refs={"run_id": "../secret"}), dict(reason="incomplete"), dict(source="hidden")]:
        assert not validator.is_valid({**data, **change}), change
    partial = {**data, "files": files[:1], "exit_code": 4, "reason": "internal", "next": []}
    del partial["evaluation_exit_code"]
    assert validator.is_valid(partial), "list a file when a later write fails"
    for change in [dict(files=[]), dict(files=files[1:]), dict(refs={"run_id": run})]:
        assert not validator.is_valid({**partial, **change}), change


def subscription(root):
    # A run through a subscription with a second attempt at its third place.
    example = root / "example"
    subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "modernflowbench", "--lib", "--",
                    "workflow::run::tests::report::a_report_counts_both_attempts_and_names_both_models", "--exact"],
                   env={**os.environ, "MFB_SUBSCRIPTION_EXAMPLE": str(example)}, cwd=ROOT, check=True)
    state = root / "subscription"
    state.mkdir()
    state = (example / "state").rename(state / "modernflowbench")
    env = {"XDG_STATE_HOME": str(state.parent), "PATH": ""}
    folder, = (state / "runs").iterdir()

    def report(*args):
        out = subprocess.run([bench, "--ci", "--format", "json", "report", "--run", folder.name, *args],
                             env=env, cwd=other, capture_output=True, timeout=20)
        data = json.loads(out.stdout)
        assert validator.is_valid(data) and data["exit_code"] == out.returncode, data
        return data

    for name, args in [("closed", []), ("secondary", ["--treatment", "bare"])]:
        data = report(*args)
        assert (data["exit_code"], data["evaluation_exit_code"], data["files"]) == (0, 0, files), data
        for file in files:
            shown = state / data["refs"]["report_id"] / file
            assert shown.read_bytes() == (example / name / file).read_bytes(), (name, file)
    launch, = state.glob("stage_launch_*.json")
    saved = launch.read_bytes()
    before = set(state.glob("report_*"))
    for content in [None, saved.replace(b"example/Model-1.5", b"example/Model-1.6")]:
        launch.unlink()
        if content:
            launch.write_bytes(content)
            launch.chmod(0o600)
        data = report()
        assert (data["exit_code"], data["reason"], data["files"]) == (4, "internal", []), data
        launch.touch()
    assert set(state.glob("report_*")) == before, "nothing is reported without the names of the plan"


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    other = root / "elsewhere"
    other.mkdir()
    home = root / "modernflowbench"
    env = {"XDG_STATE_HOME": tmp, "PATH": ""}
    call(*select, code=2, reason="invalid_artifact")
    assert not home.exists(), "report never creates missing state"
    home.mkdir(mode=0o700)
    subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "modernflowbench", "--lib",
                    "trial::grading::cells::tests::offline_command_examples", "--", "--exact"],
                   env={**os.environ, "MFB_TEST_REPORT_STATE": str(home)}, cwd=ROOT, check=True)
    directory = home / "runs" / run
    trial = directory / "run.sqlite3"
    path = directory / "grades.sqlite3"
    original = path.read_bytes()
    run_bytes = trial.read_bytes()
    for args in [[], ["--run"], ["--run", "../" + run], ["--run", run.upper()],
                 ["--run", run[4:]], ["--run", run[:-1]], ["--run", run + "0"],
                 ["--run", run.replace("run_", "plan_")],
                 select * 2, select + ["--treatment", "bare"] * 2,
                 select + ["--treatment", "../bare"], select + ["--yes"]]:
        call(*args, code=2, reason="usage")
    for flag in ["--out", "--report"]:
        call(*select, flag, "other", code=2, reason="unsupported")
    for name in ["ordinary", "absent"]:
        call(*select, "--treatment", name, code=2, reason="invalid_artifact")
    call("--run", "run_" + "c" * 32, code=2, reason="invalid_artifact")
    call("--run", "run_" + "b" * 32, code=4, reason="internal")
    # A subscription plan without the record that names its agent.
    call("--run", "run_" + "e" * 32, code=4, reason="internal")
    directory.rename(home / "moved")
    call(*select, code=2, reason="invalid_artifact")
    (home / "moved").rename(directory)
    index = home / ("stage_plan_" + run[4:] + ".json")
    saved = index.read_bytes()
    index.write_bytes(b"{}")
    call(*select, code=4, reason="internal")
    index.write_bytes(saved)
    for locked in [home, directory]:
        fd = os.open(locked, os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            call(*select, code=2, reason="busy")
        finally:
            os.close(fd)

    compare("closed")
    compare("secondary", "--treatment", "bare")
    text = subprocess.run([bench, "report", *select], env=env, cwd=other, check=True, capture_output=True)
    assert text.stdout.startswith(b"Ordinary got 1 of 2") and b"includes 15 ms paused" in text.stdout, "readable summary"
    assert text.stdout.count(b"  Task ") == 6 and bytes(home) not in text.stdout, "all places, no path"
    assert path.read_bytes() == original and trial.read_bytes() == run_bytes, "preserve stored evidence"
    path.write_bytes((home / "open.sqlite3").read_bytes())
    compare("open")
    assert path.read_bytes() == (home / "open.sqlite3").read_bytes(), "report never seals an open run"
    path.unlink()
    call(*select, code=3, reason="incomplete")
    assert not path.exists(), "no installation when absent"
    path.touch(mode=0o600)
    for content in [b"", (home / "empty.sqlite3").read_bytes()]:
        path.write_bytes(content)
        call(*select, code=3, reason="incomplete")
        assert path.read_bytes() == content, "no changes to an ungraded run"
    trial.write_bytes((home / "unstarted.sqlite3").read_bytes())
    assert call(*select)["evaluation_exit_code"] == 3, "an empty schedule so far is incomplete"
    trial.write_bytes(run_bytes)
    path.write_bytes(b"damaged")
    call(*select, code=4, reason="internal")
    path.write_bytes(original)
    with sqlite3.connect(path) as db:
        db.execute("PRAGMA user_version=99")
    db.close()
    version = call(*select, code=4, reason="internal")
    assert "journal format" in version["message"], "explain the version problem"
    path.write_bytes(original)
    with sqlite3.connect(trial) as db:
        db.execute("INSERT INTO lease VALUES(?,6,'test')", ["e" * 32])
    db.close()
    call(*select, code=3, reason="uncertain_dispatch")
    subscription(root)
print("The offline command reproduced the primary, secondary and open reports from private journals.")
