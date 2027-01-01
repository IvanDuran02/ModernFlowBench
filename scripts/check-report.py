#!/usr/bin/env python3
"""Recalculate the private reports from synthetic SQLite journals, without the Rust reader."""
from collections import Counter
from copy import deepcopy
from datetime import date
from fractions import Fraction
from hashlib import sha256
import json
from pathlib import Path
import os
import re
import runpy
import sqlite3
import stat
import subprocess
import tempfile
from xml.etree import ElementTree

from jsonschema import Draft202012Validator as Validator
from referencing import Registry, Resource

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
activity_summary = runpy.run_path(str(ROOT / "scripts/check-activity.py"))["summary"]
schema, extended = [json.loads((ROOT / "crates/bench-cli/src/report" / name).read_text())
                    for name in ["schema.json", "subscription.schema.json"]]
Validator.check_schema(schema)
Validator.check_schema(extended)
validate = Validator(schema)
registry = Registry().with_resource(schema["$id"], Resource.from_contents(schema))
validate_subscription = Validator(extended, registry=registry)
NAMES = json.loads((ROOT / "crates/bench-core/src/suite/run/names.json").read_text())
DATED = re.compile(r"(.*)-(?:(20\d\d)(-?)(\d\d)\3(\d\d)|(\d\d)(\d\d))", re.ASCII)
# Calls that may have used something.
WORKED = ("accepted", "broken", "uncertain")
TOKENS = ["input_tokens", "cached_input_tokens", "output_tokens", "reasoning_tokens"]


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


def dated(name):
    # The name without a date after it, the year if there is one, and the day.
    name = name.lower().split("/")[-1]
    if not (match := DATED.fullmatch(name)):
        return name, None, None
    bare, year, _, *days = match.groups()
    try:
        # A leap year, because a build without a year can be from one.
        return bare, year, date(2024, *(int(n) for n in days if n))
    except ValueError:
        return name, None, None


def drift(asked, named):
    # A name fits if only a route before it or one date after it is different.
    # A missing year says nothing about the build, so it fits every year.
    bare, years, days = ({part, other} - {None} for part, other in zip(dated(asked), dated(named)))
    return "unknown" if len(bare) == 1 and len(years) < 2 and len(days) < 2 else "mismatch"


for asked, named, result in NAMES:
    assert drift(asked, named) == drift(named, asked) == result, (asked, named)


def total(measures):
    # One rule for any number of attempts and places, over the single calls.
    values = [m["value"] for m in measures if m["value"] is not None]
    reasons = {m["reason"] for m in measures if m["value"] is None}
    if not reasons:
        return dict(value=sum(values), reason=None)
    reason = "partial" if values else reasons.pop() if len(reasons) == 1 else "missing"
    return dict(value=None, reason=reason)


def tokens(calls):
    worked = [c for c in calls if c["outcome"] in WORKED]
    return {key: total([c[key] for c in worked]) for key in TOKENS}


def allowance(calls):
    return total([c["quota_units"] for c in calls if c["outcome"] in WORKED])


def bounds(calls):
    # Next to each total, its known part and how many calls lack the number.
    worked = [c for c in calls if c["outcome"] in WORKED]
    values = {key: [c[key]["value"] for c in worked] for key in [*TOKENS, "quota_units"]}
    return {key: dict(at_least=sum(v for v in found if v is not None), unknown_calls=found.count(None))
            for key, found in values.items()}


def summaries(calls):
    # Only accepted calls. A program that nobody can tell it from has no mark.
    marks = [c.get("summary") for c in calls if c["outcome"] == "accepted"]
    return total([dict(value=None, reason="unsupported") if m is None else dict(value=int(m), reason=None) for m in marks])


def answers(calls):
    outcomes = Counter(c["outcome"] for c in calls)
    names = Counter(c["model"]["value"] for c in calls if c["outcome"] in WORKED)
    unnamed = names.pop(None, 0)
    return dict(calls={k: outcomes[k] for k in ["accepted", "refused", "unsent", "broken", "uncertain"]},
                models=[dict(name=k, calls=names[k]) for k in sorted(names)], unnamed_calls=unnamed)


def returned(evidence, back):
    # Waiting moved the deadline this far. Only a timeout after a longer wait is excused.
    wait = evidence["allowance_wait_ms"]
    given = wait if wait["value"] is None else dict(value=min(wait["value"], back), reason=None)
    return given, evidence["end"] == "timeout" and wait != given


def unanswered(evidence):
    # It has no verdict because an answer of the provider did not arrive.
    missing = evidence["calls"][-1:] and evidence["calls"][-1]["outcome"] == "unsent"
    alone = evidence["duration_ms"] is not None and evidence["provider_limit"] is None
    return evidence["end"] == "unsettled" or bool(evidence["end"] == "interrupted" and alone and missing)


def used(rows, back):
    # Everything that one arm asked for, from the raw records of its attempts.
    raw = [record for row in rows for record in row["raw"]]
    given = [returned(record, back) for record in raw]
    calls = [call for record in raw for call in record["calls"]]
    return dict(second_attempts=sum(record["retry_of"] is not None for record in raw),
                waiting_ms=total([record["allowance_wait_ms"] for record in raw]), quota_units=allowance(calls),
                lower_bounds=bounds(calls), returned_ms=total([ms for ms, _ in given]), excused_timeouts=sum(excused for _, excused in given),
                unanswered=sum(map(unanswered, raw)),
                summary_calls=summaries(calls), **tokens(calls), **answers(calls))


def elapsed_time(evidence):
    ms = [e["duration_ms"] for e in evidence]
    paused = [e["paused_ms"] for e in evidence]
    return dict(ms=None if None in ms else sum(ms), reason="coordinator_lost" if None in ms else None,
                paused_ms=None if None in paused else sum(paused), pause_reason=evidence[-1]["pause_reason"])


def observed(grades, grade):
    # The raw observations of this grade that say more than answers.
    source = grade["adjudication_digest"] or grade["checks"][0]["evidence_digest"]
    seen = [get(grades, call["seen_digest"])["seen"] for call in get(grades, source)["calls"] or []]
    return [what for what in seen if isinstance(what, dict)]


def outside(seen):
    # What other programs used up.
    kinds = [what["outside"] for what in seen if "outside" in what]
    return next(("memory" if kind == "memory" else "processors" for kind in kinds), None)


def reached(evidence, seen, reason, calls):
    # A process that the verifier refused explains no fault of the verifier.
    most = [what["refused"]["processes"] for what in seen if "refused" in what and reason != "grader"]
    return dict(refused_processes=evidence["refused_processes"], oom_kills=evidence["oom_kills"],
                verifier_processes=next(iter(most), None),
                calls=calls if (evidence["end"], evidence["detail"]) == ("refused", "too many requests") else None)


def limited(rows):
    # Places, not attempts. A count that nobody could read is not a zero.
    own = [[a["limits"] for a in row["attempts"]] for row in rows]
    places = lambda what: sum(any(map(what, attempts)) for attempts in own)
    return dict(processes=places(lambda a: (a["refused_processes"] or 0) > 0), memory=places(lambda a: (a["oom_kills"] or 0) > 0),
                verifier_processes=places(lambda a: a["verifier_processes"] is not None),
                calls=places(lambda a: a["calls"] is not None),
                unknown=places(lambda a: None in (a["refused_processes"], a["oom_kills"])))


def disturbed(rows):
    grading = [a["grading"] for row in rows for a in row["attempts"] if "grading" in a]
    return {"grading": dict(graded_again=sum(g["grades"] > 1 for g in grading),
                            without_verdict=sum(g["disturbed_by"] is not None for g in grading))} if grading else {}


def schedule(plan, run, grades, sealed, key, agent=None, back=0):
    # Start from the plan, not the selected cells in the grade journal.
    subscription = plan["schema_version"] == "subscription-1"
    tasks = {t["task_id"]: (i, t["weight"]) for i, t in enumerate(plan["tasks"], 1)}
    rows = []
    for i, place in enumerate(plan["schedule"]):
        task, weight = tasks[place["task_id"]]
        row = dict(position=i+1, task=task, weight=weight, round=place["repetition"],
                   arm=place["arm_id"], attempts=[], raw=[])
        rows.append(row)
        launches = run.execute("SELECT record,digest FROM launch JOIN result USING(attempt) "
                               "JOIN activity USING(record) WHERE cell=? ORDER BY result.rowid", (i,)).fetchall()
        assert len(launches) <= 1 + subscription
        if subscription:
            row.update(tokens=tokens([]), provisional=False)
        if not launches:
            row.update(status="unrun" if sealed else "not_run_yet", reason="cancelled" if sealed else "pending",
                       drift="unknown", regression="unknown", cost_usd_micros=dict(value=0, reason=None),
                       elapsed=dict(ms=None, reason="not_applicable", paused_ms=None, pause_reason="not_applicable"))
            continue
        for record, timeline in launches:
            attempt = get(run, record)
            assert attempt["cell"] == place
            evidence = get(run, attempt["evidence_digest"])
            doc = get(run, timeline)
            assert doc["attempt_digest"] == record
            digest, = run_grade(grades, record, key)
            grade = get(grades, digest)
            assert grade["attempt_id"] == attempt["attempt_id"]
            # The last attempt decides.
            row.update({k: grade["outcome"][k] for k in ["status", "reason", "regression", "drift"]})
            assert attempt["usage"]["basis"] == ("subscription" if subscription else "synthetic")
            row["cost_usd_micros"] = attempt["usage"]["cost_usd_micros"]
            checks = [{k: c[k] for k in ["result", "assurance"]} for c in grade["checks"]]
            shown = dict(end=evidence["end"], operations=len(evidence["calls" if subscription else "operations"]),
                         build=grade["build"], completion_ppm=grade["completion_ppm"],
                         checks=checks, cargo_manifests=None, cargo_manifests_reason="not_recorded",
                         activity=activity(doc), activity_reason=None)
            if subscription:
                named = answers(evidence["calls"])["models"]
                found = {drift(agent["model"], model["name"]) for model in named}
                assert grade["outcome"]["drift"] == min(found, default="unknown"), found
                given, excused = returned(evidence, back)
                if evidence["end"] == "timeout":
                    assert (grade["outcome"]["reason"] == "infra") == excused
                shown["provider"] = dict(elapsed=elapsed_time([evidence]), gap_ms=evidence["gap_ms"],
                                         returned_ms=given, excused_timeout=excused,
                                         unanswered=unanswered(evidence),
                                         waiting_ms=evidence["allowance_wait_ms"], limit=evidence["provider_limit"],
                                         quota_units=allowance(evidence["calls"]), lower_bounds=bounds(evidence["calls"]),
                                         summary_calls=summaries(evidence["calls"]), **answers(evidence["calls"]))
                count, = grades.execute("SELECT count(*) FROM grade WHERE attempt=? AND original IS NULL", (record,)).fetchone()
                seen = observed(grades, grade)
                reason = outside(seen)
                shown["limits"] = reached(evidence, seen, grade["outcome"]["reason"], agent["calls_per_attempt"])
                assert count <= 3 and (reason is None or grade["outcome"]["reason"] == "grader")
                if sealed and not key:
                    shown["grading"] = dict(grades=count, disturbed_by=reason)
                row["provisional"] |= not sealed and count < 3 and reason is not None
            row["attempts"].append(shown)
            row["raw"].append(evidence)
        row["elapsed"] = elapsed_time(row["raw"])
        if subscription:
            row["tokens"] = tokens([call for evidence in row["raw"] for call in evidence["calls"]])
            assert [e["retry_of"] is not None for e in row["raw"]] == [False, True][:len(launches)]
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
    return row["attempts"][-1]["activity"]["checks"]["value"]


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
    assert all(r["drift"] in ("unknown", "mismatch") for r in rows)
    return dict(name=name, scheduled=len(rows), passed=good, failed=bad, invalid=counts["invalid"],
                unrun=counts["unrun"], not_run_yet=counts["not_run_yet"], valid_rate_ppm=ppm(good, good+bad),
                scheduled_rate_ppm=ppm(good, len(rows)), weighted_rate_ppm=None,
                total_usd_micros=None if any(r["attempts"] for r in rows) else 0,
                observed_per_delivery_usd_micros=None, weighted_per_delivery_usd_micros=None,
                p50=percentile(50), p95=percentile(95), paired=timing, final_checks=final)


def states(run):
    # Every state of the computer that somebody noticed. The oldest journals have none.
    version, = run.execute("PRAGMA user_version").fetchone()
    if version < 4:
        return None
    during = "attempt IS NOT NULL" if version > 4 else "0"
    return run.execute(f"SELECT cell+1,{during},kernel FROM computer ORDER BY rowid").fetchall()


def expected(plan, run, grades, mode, agent, wait):
    # Milliseconds that an attempt gets back at most for waiting.
    back = 1000 * (wait or 0)
    setup = get(run, run.execute("SELECT setup FROM run").fetchone()[0])
    sealed = mode != "open"
    original = schedule(plan, run, grades, sealed, None, agent, back)
    verdicts = all(r["status"] in ("pass", "fail") for r in original)
    regressions = {r["regression"] for r in original} if plan["fail_on_new_regression"] else set()
    code = 0 if sealed and verdicts and "unknown" not in regressions else 3
    if "major" in regressions:
        code = 1
    key = None
    if mode == "regrade":
        (key,), = grades.execute("SELECT DISTINCT driver FROM grade WHERE original IS NOT NULL")
    rows = schedule(plan, run, grades, sealed, key, agent, back) if key else original
    names = [plan["primary"]["baseline"], "bare" if mode == "secondary" else plan["primary"]["treatment"]]
    places = [r for r in rows if r["arm"] in names]
    by_arm = [[r for r in places if r["arm"] == name] for name in names]
    keys = lambda arm: {(r["task"], r["round"]) for r in arm if r["status"] in ("pass", "fail")}
    pairs = keys(by_arm[0]) & keys(by_arm[1])
    shared = pairs - {(r["task"], r["round"]) for r in places if share(r) is None}
    select = lambda arm, keys: [r for r in arm if (r["task"], r["round"]) in keys]
    arms = [arm(name, values, select(values, pairs), select(values, shared)) for name, values in zip(names, by_arm)]
    if agent:
        for shown, values in zip(arms, by_arm):
            shown.update(provider=used(values, back), limits=limited(values), **disturbed(values))
    # Every arm, also the one that is not compared.
    every = [used([r for r in rows if r["arm"] == name], back) for name in {r["arm"] for r in rows}] if agent else []
    partial = any(provider[key]["reason"] == "partial" for provider in every for key in [*TOKENS, "quota_units"])
    for row in rows:
        del row["raw"]
    # The program of these examples is no approved build, and nobody knows how its provider counts.
    more = dict(tasks=len({r["task"] for r in places}),
                agent=dict(harness_id=agent["harness"], harness_version=None, harness_version_source=None,
                           model=agent["model"], effort=agent["effort"],
                           context_tokens=agent["context_tokens"], provider=agent["subscription"]["provider"],
                           account=agent["subscription"]["account"], quota_unit=None,
                           limits={k: agent["limits"][k] for k in ["processes", "memory_mib"]},
                           provider_wait_seconds=wait)) if agent else {}
    seen = states(run)
    changes = None if seen is None else [dict(position=n, during_attempt=bool(during)) for n, during, _ in seen[1:]]
    more.update(system_changes=changes, system_changes_reason="not_recorded" if changes is None else None)
    return dict(more, format="private-report-2" if agent else "private-report-1", reducer=plan["reducer"], run_id="run_"+setup["setup"]["stamp"]["namespace"],
                plan_digest=setup["plan_digest"], sealed=sealed, secondary=mode == "secondary", regrade=key,
                basis="subscription" if agent else "synthetic", evaluation_exit_code=code, arms=arms, places=places, delta_ppm=None,
                lower_ppm=-1_000_000, upper_ppm=1_000_000, paired_tasks=len({t for t, _ in pairs}),
                paired_rounds=len(pairs), reported_rounds=len(shared)), rows, partial


def elapsed_property(elapsed):
    if elapsed["ms"] is None:
        return "unknown (" + elapsed["reason"].replace("_", " ") + ")"
    value = str(elapsed["ms"]) + " ms"
    if elapsed["paused_ms"] is None:
        return value + " (pause unknown, " + elapsed["pause_reason"].replace("_", " ") + ")"
    if elapsed["paused_ms"]:
        return value + f' (includes {elapsed["paused_ms"]} ms paused)'
    return value


def check(folder, run, grades, plan, agent=None, wait=None):
    report = json.loads((folder / "report.json").read_text())
    reader, other = (validate_subscription, validate) if agent else (validate, validate_subscription)
    reader.validate(report)
    assert not other.is_valid(report), "each format has its own reader"
    wanted, rows, partial = expected(plan, run, grades, folder.name, agent, wait)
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
    shown = (folder / "report.html").read_text()
    signs = report["system_changes"]
    place = signs and f'{"after the start of" if signs[0]["during_attempt"] else "before"} an attempt at place {signs[0]["position"]} of {len(rows)}. '
    line = ("Nobody looked whether the system of this computer changed" if signs is None else
            f'first noticed {place}{len(signs)} sign{"s"[:len(signs) > 1]} in total: ' if signs else
            "There is no sign that the system of this computer changed before the last attempt ended.")
    assert shown.count(line) == shown.count("system of this computer") == 1, line
    # Somebody can have chosen the name of the kernel.
    for _, _, kernel in states(run) or []:
        assert len(kernel) < 6 or not any(kernel in p.read_text() for p in folder.iterdir()), kernel
    # The report counts this over all arms, also the one that is not compared.
    other = sum(row["drift"] == "mismatch" for row in rows)
    line = f'At {other} place{"s"[:other > 1]} the answers name another model'
    assert shown.count(line) == shown.count("name another model") == (other > 0), line
    # Next to the results, for every arm, as soon as one place of any arm has it.
    names = [arm["name"] for arm in report["arms"]]
    arms = {name: [r for r in rows if r["arm"] == name] for name in sorted({r["arm"] for r in rows}, key=lambda n: (*names, n).index(n))}
    found = {name: limited(own) for name, own in arms.items()} if agent else {}
    for what, start in dict(calls="Agents wanted more than the {calls} calls to the model", processes="Agents reached their limit of {processes} processes and threads",
                            memory="Agents reached their limit of {memory_mib} MiB of memory",
                            verifier_processes="Edits needed more than the", unknown="Nobody could read whether the agent reached a limit").items():
        places = ", ".join(f'{name} at {n[what]} of {len(arms[name])} place{"s"[:len(arms[name]) > 1]}' for name, n in found.items())
        start = start.format(**agent["limits"], calls=agent["calls_per_attempt"]) if agent else start
        lines = [line for line in re.findall("<p>(.*?)</p>", shown) if line.startswith(start)]
        assert len(lines) == any(n[what] for n in found.values()), (what, lines)
        assert not lines or f": {places}." in lines[0] and shown.index(lines[0]) < shown.index("<p>The difference ("), (places, lines)
    uneven = len({tuple(n[k] for k in ["processes", "memory", "verifier_processes", "calls"]) for n in found.values()}) > 1
    assert shown.count("The arms did not reach these limits equally often") == uneven
    # A known part never stands there alone.
    assert shown.count("do not compare it with another arm") == partial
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
            verdict += " (" + row["reason"].replace("_", " ") + (", not final" if row.get("provisional") else "") + ")"
        assert metadata["verdict"] == verdict
        assert (case.find("error") is not None) == (row["status"] not in ("pass", "fail"))
        assert (case.find("failure") is not None) == (row["status"] == "fail")
    for change in [dict(format="private-report-3"), dict(arms=[]), dict(reducer="unknown"), dict(basis="actual"),
                   dict(probe="hidden"), dict(system_changes=None, system_changes_reason=None),
                   dict(system_changes=[], system_changes_reason="not_recorded"),
                   dict(system_changes=[dict(position=1, during_attempt=True, kernel="6.12.0")])]:
        assert not reader.is_valid({**report, **change})
    wrong = deepcopy(report)
    del wrong["places"][0]["elapsed"]["paused_ms"]
    assert not reader.is_valid(wrong)
    if agent:
        attempts = max((place["attempts"] for place in report["places"]), key=len)
        for change in [lambda p: p.pop("tokens"), lambda p: p["attempts"][0].pop("provider"),
                       lambda p: p["attempts"].extend(attempts * 2), lambda p: p["tokens"].update(cost=1),
                       lambda p: p["tokens"]["input_tokens"].update(value=1, reason="partial"),
                       lambda p: p["attempts"][0]["provider"].pop("quota_units"),
                       lambda p: p["attempts"][0]["provider"].pop("summary_calls"),
                       lambda p: p["attempts"][0]["provider"].pop("lower_bounds"),
                       lambda p: p["attempts"][0]["provider"].pop("returned_ms"),
                       lambda p: p["attempts"][0]["provider"].pop("excused_timeout"),
                       lambda p: p["attempts"][0]["provider"].pop("unanswered"),
                       lambda p: p["attempts"][0].pop("limits"), lambda p: p["attempts"][0]["limits"].pop("refused_processes"),
                       lambda p: p["attempts"][0]["limits"].update(oom_kills=-1), lambda p: p["attempts"][0]["limits"].pop("calls"),
                       lambda p: p["attempts"][0]["limits"].update(verifier_processes=0)]:
            wrong = deepcopy(report)
            change(wrong["places"][0])
            assert not reader.is_valid(wrong)
        known = dict(harness_version="2.6.7", harness_version_source="approved_build", quota_unit="usd_micros")
        reader.validate({**report, "agent": {**report["agent"], **known}})
        for key in ["harness_version", "harness_version_source"]:
            assert not reader.is_valid({**report, "agent": {**report["agent"], **known, key: None}}), key


with tempfile.TemporaryDirectory() as tmp:
    subscription = Path(tmp) / "subscription"
    subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "modernflowbench", "--lib", "--",
                    "trial::grading::cells::tests::report_", "workflow::run::tests::report::a_report_counts_",
                    "workflow::run::tests::report::a_report_shows_", "workflow::run::tests::other::a_report_says_", "workflow::run::tests::again::a_report_compares_",
                    "workflow::run::tests::limits::a_report_names_"],
                   env={**os.environ, "MFB_REPORT_EXAMPLES": tmp, "MFB_SUBSCRIPTION_EXAMPLE": str(subscription)},
                   cwd=ROOT, check=True)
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
    # Five runs through a subscription. The third place of the first one got a
    # second attempt. Another model answered at the last place of the second.
    # Other programs got in the way of some grades of the third. The fourth has
    # a pause, calls that never left, a lost reply, another model in the arm that
    # is not compared and two signs of a change. Its order says whether it closed.
    # In the fifth, attempts and an edit reached a limit.
    trouble, = (path.name for path in (subscription / "trouble").iterdir() if path.name in ("open", "closed"))
    for root, before, last in [(subscription, ["open"], ["closed", "secondary"]), (subscription / "other", [], ["open"]),
                               (subscription / "again", ["open"], ["closed", "secondary"]),
                               (subscription / "trouble", [], [trouble]),
                               (subscription / "limits", [], ["closed", "secondary"])]:
        plan = json.loads((root / "plan.json").read_bytes())
        policy = (root / "policy.json").read_bytes()
        assert sha256(policy).hexdigest() == plan["policy_digest"]
        wait = json.loads(policy)["config"]["subscription"].get("provider_wait_seconds")
        launch, = (root / "state").glob("stage_launch_*.json")
        agent = json.loads(launch.read_bytes())["record"]["agent"]
        closed, = (root / "state/runs").iterdir()
        for directory, modes in [(root / "stopped", before), (closed, last)]:
            if not modes:
                continue
            with (sqlite3.connect(directory / "run.sqlite3") as run,
                  sqlite3.connect(directory / "grades.sqlite3") as grades):
                for mode in modes:
                    check(root / mode, run, grades, plan, agent, wait)
    places = json.loads((subscription / "other/open/report.json").read_text())["places"]
    used = [p["drift"] for p in places if p["attempts"]]
    assert used.count("mismatch") == 1 and used[-1] == "mismatch", used
    opened, closed = (json.loads((subscription / "again" / mode / "report.json").read_text()) for mode in ["open", "closed"])
    report = json.loads((subscription / "trouble" / trouble / "report.json").read_text())
    calls = report["arms"][0]["provider"]["calls"]
    assert calls["unsent"] == 2 and calls["uncertain"] == 1 and len(report["system_changes"]) == 2
    assert max(p["elapsed"]["paused_ms"] or 0 for p in report["places"]) >= 1000
    assert not any(p["drift"] == "mismatch" for p in report["places"])
    assert sum(p["provisional"] for p in opened["places"]) == 2 and not any(p["provisional"] for p in closed["places"])
    limits = json.loads((subscription / "limits/closed/report.json").read_text())
    assert [a["limits"] for a in limits["arms"]] == [dict(processes=1, memory=1, verifier_processes=0, calls=0, unknown=0),
                                                     dict(processes=0, memory=0, verifier_processes=1, calls=0, unknown=1)]
    # The other place of that arm was refused for another reason.
    assert json.loads((subscription / "limits/secondary/report.json").read_text())["arms"][1]["limits"]["calls"] == 1
    assert [a["grading"] for a in closed["arms"]] == [dict(graded_again=1, without_verdict=n) for n in [1, 0]]
assert not validate.is_valid(json.loads((ROOT / "plan/m0/examples/report.json").read_text()))
print("All twenty-five reports agree with an independent calculation from the stored grades.")
