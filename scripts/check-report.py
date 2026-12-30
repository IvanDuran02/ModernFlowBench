#!/usr/bin/env python3
"""Recalculate the private reports from synthetic SQLite journals, without the Rust reader."""
from collections import Counter
from copy import deepcopy
from fractions import Fraction
from hashlib import sha256
import json
from pathlib import Path
import os
import runpy
import sqlite3
import stat
import subprocess
import tempfile
from xml.etree import ElementTree

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
activity_summary = runpy.run_path(str(ROOT / "scripts/check-activity.py"))["summary"]
schema = json.loads((ROOT / "crates/bench-cli/src/report/schema.json").read_text())
Validator.check_schema(schema)
validate = Validator(schema)


def get(db, key):
    data, = db.execute("SELECT bytes FROM object WHERE id=?", (key,)).fetchone()
    assert sha256(data).hexdigest() == key
    return json.loads(data)


def activity(doc):
    result = activity_summary(doc)
    observed = doc["observed"]["value"]
    commands = doc["reported"]["value"]
    source = "observed" if commands is None else "partial" if "missing_end_from_ms" in commands else "reported"
    checks = result["checks"]["value"]
    first = checks["first_check_ms"]["value"] if checks else None
    paused = None if first is None else sum(t < first for a, b in observed["pauses"] for t in range(a, b))
    return dict(result, source=source, first_check_paused_ms=paused, **{
        key: observed[key] if observed else doc["observed"] for key in ["cpu_ms", "peak_memory_bytes"]
    })


def schedule(plan, run, grades, sealed, key):
    # Start from the plan, not the selected cells in the grade journal.
    tasks = {t["task_id"]: (i, t["weight"]) for i, t in enumerate(plan["tasks"], 1)}
    rows = []
    for i, place in enumerate(plan["schedule"]):
        task, weight = tasks[place["task_id"]]
        row = dict(position=i+1, task=task, weight=weight, round=place["repetition"],
                   arm=place["arm_id"], attempts=[])
        rows.append(row)
        launch = run.execute("SELECT record,digest FROM launch JOIN result USING(attempt) "
                             "JOIN activity USING(record) WHERE cell=?", (i,)).fetchone()
        if not launch:
            row.update(status="unrun" if sealed else "not_run_yet", reason="cancelled" if sealed else "pending",
                       drift="unknown", regression="unknown", cost_usd_micros=dict(value=0, reason=None),
                       elapsed=dict(ms=None, reason="not_applicable", paused_ms=None, pause_reason="not_applicable"))
            continue
        record, timeline = launch
        attempt = get(run, record)
        assert attempt["cell"] == place
        evidence = get(run, attempt["evidence_digest"])
        doc = get(run, timeline)
        assert doc["attempt_digest"] == record
        digest, = run_grade(grades, record, key)
        grade = get(grades, digest)
        assert grade["attempt_id"] == attempt["attempt_id"]
        row.update({k: grade["outcome"][k] for k in ["status", "reason", "regression", "drift"]})
        assert attempt["usage"]["basis"] == "synthetic"
        row["cost_usd_micros"] = attempt["usage"]["cost_usd_micros"]
        ms = evidence["duration_ms"]
        row["elapsed"] = dict(ms=ms, reason=None if ms is not None else "coordinator_lost",
                              paused_ms=evidence["paused_ms"], pause_reason=evidence["pause_reason"])
        checks = [{k: c[k] for k in ["result", "assurance"]} for c in grade["checks"]]
        row["attempts"].append(dict(end=evidence["end"], operations=len(evidence["operations"]),
                                    build=grade["build"], completion_ppm=grade["completion_ppm"],
                                    checks=checks, cargo_manifests=None, cargo_manifests_reason="not_recorded",
                                    activity=activity(doc), activity_reason=None))
    return rows


def run_grade(db, record, key):
    result, = db.execute("SELECT digest FROM grade WHERE attempt=? AND "
                         "((original IS NULL AND ? IS NULL) OR (original IS NOT NULL AND driver=?)) "
                         "ORDER BY rowid DESC LIMIT 1", (record, key, key))
    return result


def ppm(n, d):
    return round(Fraction(1_000_000*n, d)) if d else None


def checks(row):
    if not row["attempts"]:
        return None
    return row["attempts"][0]["activity"]["checks"]["value"]


def share(row):
    c = checks(row)
    return c and c["share"]["value"]


def arm(name, rows, paired, reported):
    counts = Counter(r["status"] for r in rows)
    good, bad = counts["pass"], counts["fail"]
    final = {s: [0, 0, 0] for s in ["passed", "failed", "changed", "never_checked", "unknown"]}
    for row in rows:
        if row["attempts"]:
            c = checks(row)
            state = c and c["final_version"]["value"]
            final[state or "unknown"][["pass", "fail", "invalid"].index(row["status"])] += 1
    times = [r["elapsed"] for r in rows]

    def percentile(p):
        for t in times:
            if t["ms"] is None:
                return t
        return sorted(times, key=lambda t: t["ms"])[(len(times)*p - 1)//100]

    elapsed = [r["elapsed"]["ms"] for r in paired]

    def average(pairs, value):
        tasks = {}
        for row in pairs:
            tasks.setdefault(row["task"], []).append(row)
        weighted, weights = 0, 0
        for rounds in tasks.values():
            weight = rounds[0]["weight"]
            weighted += weight * Fraction(sum(map(value, rounds)), len(rounds))
            weights += weight
        return weighted / weights if weights else None

    mean = average(paired, lambda r: r["elapsed"]["ms"])
    n, d = [average(reported, lambda r: share(r)[j]) for j in (0, 1)]
    timing = dict(total_ms=sum(elapsed) if paired else None, weighted_mean_ms=round(mean) if mean is not None else None,
                  reason=None if paired else "no_pairs", pause_reason=None if paired else "no_pairs",
                  includes_pause=any(r["elapsed"]["paused_ms"] for r in paired) if paired else None,
                  reported_share_ppm=ppm(n, d), share_reason=None if d else "no_paired_reports")
    # The pilot has unknown identity in every arm and no priced launches.
    assert all(r["drift"] == "unknown" for r in rows)
    return dict(name=name, scheduled=len(rows), passed=good, failed=bad, invalid=counts["invalid"],
                unrun=counts["unrun"], not_run_yet=counts["not_run_yet"], valid_rate_ppm=ppm(good, good+bad),
                scheduled_rate_ppm=ppm(good, len(rows)), weighted_rate_ppm=None,
                total_usd_micros=None if any(r["attempts"] for r in rows) else 0,
                observed_per_delivery_usd_micros=None, weighted_per_delivery_usd_micros=None,
                p50=percentile(50), p95=percentile(95), paired=timing, final_checks=final)


def expected(plan, run, grades, mode):
    setup = get(run, run.execute("SELECT setup FROM run").fetchone()[0])
    sealed = mode != "open"
    original = schedule(plan, run, grades, sealed, None)
    verdicts = all(r["status"] in ("pass", "fail") for r in original)
    regressions = {r["regression"] for r in original} if plan["fail_on_new_regression"] else set()
    code = 0 if sealed and verdicts and "unknown" not in regressions else 3
    if "major" in regressions:
        code = 1
    key = None
    if mode == "regrade":
        (key,), = grades.execute("SELECT DISTINCT driver FROM grade WHERE original IS NOT NULL")
    rows = schedule(plan, run, grades, sealed, key) if key else original
    names = [plan["primary"]["baseline"], "bare" if mode == "secondary" else plan["primary"]["treatment"]]
    places = [r for r in rows if r["arm"] in names]
    by_arm = [[r for r in places if r["arm"] == name] for name in names]
    keys = lambda arm: {(r["task"], r["round"]) for r in arm if r["status"] in ("pass", "fail")}
    pairs = keys(by_arm[0]) & keys(by_arm[1])
    shared = pairs - {(r["task"], r["round"]) for r in places if share(r) is None}
    select = lambda arm, keys: [r for r in arm if (r["task"], r["round"]) in keys]
    arms = [arm(name, values, select(values, pairs), select(values, shared)) for name, values in zip(names, by_arm)]
    return dict(format="private-report-1", reducer=plan["reducer"], run_id="run_"+setup["setup"]["stamp"]["namespace"],
                plan_digest=setup["plan_digest"], sealed=sealed, secondary=mode == "secondary", regrade=key,
                basis="synthetic", evaluation_exit_code=code, arms=arms, places=places, delta_ppm=None,
                lower_ppm=-1_000_000, upper_ppm=1_000_000, paired_tasks=len({t for t, _ in pairs}),
                paired_rounds=len(pairs), reported_rounds=len(shared)), rows


def elapsed_property(elapsed):
    if elapsed["ms"] is None:
        return "unknown (" + elapsed["reason"].replace("_", " ") + ")"
    value = str(elapsed["ms"]) + " ms"
    if elapsed["paused_ms"] is None:
        return value + " (pause unknown, " + elapsed["pause_reason"].replace("_", " ") + ")"
    if elapsed["paused_ms"]:
        return value + f' (includes {elapsed["paused_ms"]} ms paused)'
    return value


def check(folder, run, grades, plan):
    report = json.loads((folder / "report.json").read_text())
    validate.validate(report)
    wanted, rows = expected(plan, run, grades, folder.name)
    for key, value in wanted.items():
        assert report[key] == value, (folder.name, key, report[key], value)
    assert report == wanted
    if folder.parent.name in ("missing", "unrun"):
        assert not plan["fail_on_new_regression"] and report["sealed"]
        missing = [row["status"] for row in rows if row["status"] not in ("pass", "fail")]
        assert missing == (["invalid"] if folder.parent.name == "missing" else ["unrun", "unrun"])
        assert report["evaluation_exit_code"] == 3
    if folder.parent.name == "ungated" and folder.name == "regrade":
        assert report["evaluation_exit_code"] == 0 and report["regrade"]
    assert stat.S_IMODE(folder.stat().st_mode) == 0o700
    assert {p.name for p in folder.iterdir()} == {"report.json", "report.html", "junit.xml"}
    assert all(stat.S_IMODE(p.stat().st_mode) == 0o600 for p in folder.iterdir())
    suite = ElementTree.parse(folder / "junit.xml").getroot()
    assert len(suite) == int(suite.get("tests")) == len(rows)
    assert int(suite.get("errors")) == sum(r["status"] not in ("pass", "fail") for r in rows)
    assert int(suite.get("failures")) == sum(r["status"] == "fail" for r in rows)
    for case, row in zip(suite, rows):
        assert case.get("classname") == row["arm"]
        assert case.get("name") == f'task-{row["task"]}-round-{row["round"]}'
        metadata = {p.get("name"): p.get("value") for p in case.findall("properties/property")}
        assert metadata["elapsed"] == elapsed_property(row["elapsed"])
        verdict = row["status"].replace("_", " ")
        if row["attempts"]:
            verdict += " (" + row["reason"].replace("_", " ") + ")"
        assert metadata["verdict"] == verdict
        assert (case.find("error") is not None) == (row["status"] not in ("pass", "fail"))
        assert (case.find("failure") is not None) == (row["status"] == "fail")
    for change in [dict(format="private-report-2"), dict(arms=[]), dict(reducer="unknown"), dict(basis="actual"),
                   dict(probe="hidden")]:
        assert not validate.is_valid({**report, **change})
    wrong = deepcopy(report)
    del wrong["places"][0]["elapsed"]["paused_ms"]
    assert not validate.is_valid(wrong)


with tempfile.TemporaryDirectory() as tmp:
    subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "modernflowbench", "--lib",
                    "trial::grading::cells::tests::report_"],
                   env={**os.environ, "MFB_REPORT_EXAMPLES": tmp}, cwd=ROOT, check=True)
    examples = Path(tmp) / "examples"
    for name, modes in {
        "full": ["open", "closed", "secondary", "regrade"], "partial": ["open", "closed"], "empty": ["open", "closed"],
        "uneven": ["closed"], "ungated": ["open", "closed", "regrade"], "timeout": ["closed"],
        "missing": ["closed"], "unrun": ["closed"],
    }.items():
        root = examples if name in ("full", "partial", "empty") else Path(tmp)
        directory = root / name
        plan_file = (examples if root == examples else directory) / "plan.json"
        plan = json.loads(plan_file.read_bytes())
        with sqlite3.connect(directory / "run.sqlite3") as run, sqlite3.connect(directory / "grades.sqlite3") as grades:
            for mode in modes:
                check(directory / mode, run, grades, plan)
assert not validate.is_valid(json.loads((ROOT / "plan/m0/examples/report.json").read_text()))
print("All fifteen reports agree with an independent calculation from the stored grades.")
