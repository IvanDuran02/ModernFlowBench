#!/usr/bin/env python3
"""Black-box M1 checks. Run after building bench in release mode."""

import hashlib
import json
import os
import resource
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path
from xml.etree import ElementTree

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
M0 = ROOT / "plan/m0"
BENCH = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release/bench"
DEMO = ["demo", "--fixture", "inventory-v1"]


def load(path):
    return json.loads(path.read_bytes())


def validator(name):
    return Draft202012Validator(load(M0 / f"schemas/{name}.schema.json"))


cli = validator("cli-result")
local = validator("local")


def invoke(home, *args, code=0):
    result = subprocess.run(
        [BENCH, *args], cwd=home, env={"HOME": str(home), "CI": "true"},
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15,
    )
    assert result.returncode == code, result
    assert not result.stderr, result
    return result.stdout


def machine(home, *args, reason="ok"):
    code = 0 if reason == "ok" else 2
    line = invoke(home, "--ci", "--format", "json", *args, code=code)
    assert line.endswith("\n") and line.count("\n") == 1
    result = json.loads(line)
    cli.validate(result)
    assert result["reason"] == reason and result["exit_code"] == code
    if code:
        assert result["files"] == [] and result["refs"] == {}
    return result


def check_artifacts(out, refs):
    assert out.stat().st_mode & 0o777 == 0o700
    assert all(f.stat().st_mode & 0o777 == 0o600 for f in out.iterdir())
    report = load(out / "report.json")
    local.validate(report)
    assert all(report[k] == v for k, v in refs.items())
    expected = load(M0 / "examples/report.json")
    for key in ["run_id", "report_id", "plan_digest", "cell_set_digest"]:
        assert expected[key] != report[key]
        expected[key] = report[key]
    assert report == expected
    suite = ElementTree.parse(out / "junit.xml").getroot()
    assert len(suite.findall("testcase")) == 4
    assert len(suite.findall("testcase/failure")) == 1
    assert not suite.findall("testcase/error")
    html = (out / "report.html").read_text()
    assert "+50 pp" in html and "No winner" in html and "<script" not in html

    check_journal(out,report,4,24)


def check_journal(out,report,dispatches,records):
    db = sqlite3.connect((out / "state.sqlite3").as_uri() + "?mode=ro", uri=True)
    try:
        objects = {}
        for digest, body in db.execute("SELECT digest,body FROM objects"):
            assert hashlib.sha256(body).hexdigest() == digest
            objects[digest] = json.loads(body)
        events = dict(db.execute("SELECT record,manifest FROM events"))
        assert len(events) == records
        for digest, manifest_digest in events.items():
            record, manifest = objects[digest], objects[manifest_digest]
            local.validate(record)
            local.validate(manifest)
            assert manifest["artifact_digest"] == digest
            assert manifest["artifact_kind"] == record["kind"]
            assert set(manifest["inputs"]) <= events.keys()
            assert set(manifest["blobs"]) <= objects.keys()
            if record["kind"] == "report":
                assert record == report
        assert db.execute("SELECT count(output) FROM dispatch").fetchone() == (dispatches,)
    finally:
        db.close()


def check_failure(home):
    # RLIMIT_NPROC is ignored for root. Only restrict this one child.
    if os.geteuid() != 0:
        out = home / "partial"
        result = subprocess.run(
            [BENCH, "--format", "json", *DEMO, "--out", out],
            env={"HOME": str(home)}, capture_output=True, timeout=15,
            preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_NPROC, (0, 0)),
        )
        assert result.returncode == 3, result
        response = json.loads(result.stdout)
        cli.validate(response)
        report = load(out / "report.json")
        local.validate(report)
        assert response["reason"] == "uncertain_dispatch"
        assert response["files"] == ["report.json", "report.html", "junit.xml"]
        assert response["refs"] == {k: report[k] for k in ("run_id", "report_id")}
        assert report["evaluation_exit_code"] == 3 and report["delta_ppm"] is None
        assert report["classification"] == "incomplete"
        assert sum(a["unrun"] for a in report["arms"]) == 3
        assert sum(a["invalid"] for a in report["arms"]) == 1
        assert "Incomplete run" in (out / "report.html").read_text()
        suite = ElementTree.parse(out / "junit.xml").getroot()
        assert len(suite.findall("testcase/error")) == 4
        check_journal(out, report, 1, 14)
        db = sqlite3.connect((out / "state.sqlite3").as_uri() + "?mode=ro", uri=True)
        try:
            body, = db.execute("SELECT body FROM dispatch JOIN objects ON output=digest").fetchone()
            assert json.loads(body) == {"worker": {"cause": "spawn"}}
        finally:
            db.close()
    with open("/dev/full", "wb") as full:
        result = subprocess.run([BENCH, "--help"], stdout=full, stderr=subprocess.PIPE)
        assert result.returncode == 4 and not result.stderr


def check_concurrent_first_runs(home):
    root = home / "shared"
    root.mkdir()
    processes = [subprocess.Popen(
        [BENCH, "--format", "json", *DEMO], env={"HOME": str(root)},
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
    ) for _ in range(8)]
    responses = [proc.communicate(timeout=15)[0] for proc in processes]
    assert all(proc.returncode == 0 for proc in processes)
    assert len({json.loads(data)["refs"]["run_id"] for data in responses}) == len(processes)


def check(home):
    assert "Usage" in invoke(home, "--help")
    assert "Usage" in invoke(home, "demo", "--help")
    assert invoke(home, "--version").startswith("bench ")
    assert machine(home, "verify", reason="unsupported")["command"] == "verify"
    assert machine(home, "other", reason="usage")["command"] == "unknown"
    for args in [
        ["demo"], ["demo", "--fixture", "./inventory-v1"], ["--ci", *DEMO],
        ["--format", "text", *DEMO], [*DEMO, "--fixture", "inventory-v1"],
        [*DEMO, "--out", "one", "--out", "two"], [*DEMO, "--repo", "."],
    ]:
        machine(home, *args, reason="usage")
    assert not list(home.iterdir())
    text = invoke(home, *DEMO)
    assert text.startswith(
        "Synthetic inventory-v1   4/4 graded   $0\n"
        "Baseline   1/2     Current   2/2     Difference   +50 pp\n"
        "Descriptive only. No winner declared.\n"
    )
    default, = (home / ".local/state/modernflowbench").iterdir()
    assert default.name in text
    check_artifacts(default, {"run_id": default.name})
    out = home / "results with spaces"
    (home / "bench.yaml").write_text("not a valid project configuration")
    result = machine(home, *DEMO, "--out", out.name)
    expected = load(M0 / "examples/cli-result.json")
    expected["refs"] = result["refs"]
    assert expected == result and result["refs"]["run_id"] != default.name
    check_artifacts(out, result["refs"])
    (home / "alias").symlink_to(out)
    for path in [out, "alias", "alias/child", "missing/child", "alias/../escape"]:
        machine(home, *DEMO, "--out", path, reason="scope_denied")
    assert not (out / "child").exists() and not (home / "escape").exists()


with tempfile.TemporaryDirectory() as root:
    home = Path(root).resolve()
    check(home)
    check_failure(home)
    check_concurrent_first_runs(home)
print("M1 offline CLI, storage, schema and report checks passed.")
