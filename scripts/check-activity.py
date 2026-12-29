#!/usr/bin/env python3
"""Independent calculation on the hand examples, one millisecond at a time."""
from collections import Counter
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1] / "crates/bench-core/src/suite/activity"


def read(name):
    def unique(pairs):
        assert len(pairs) == len(dict(pairs)), "duplicate key"
        return dict(pairs)
    return json.loads((ROOT / name).read_text(), object_pairs_hook=unique)


def digest(data):
    return sha256(json.dumps(data, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


schema = read("schema.json")
Validator.check_schema(schema)
validate = Validator(schema)
rules = read("rules.json")
validate.validate(rules)
programs = rules["checks"] + rules["other_tools"]
assert [None] + programs == schema["$defs"]["program"]["enum"]
assert len(programs) == len(set(programs))


def known(value):
    return dict(value=value, reason=None)


def missing(reason):
    return dict(value=None, reason=reason)


def document(case):
    observed = case["observed"]
    report = deepcopy(case["report"])
    reported = missing(observed["reason"] or "not_reported")
    if report is not None:
        identities = []
        for cmd in report["commands"]:
            steps = cmd.pop("steps")
            key = steps, cmd.pop("cwd")
            if key not in identities:
                identities.append(key)
            cmd["invocation"] = identities.index(key) + 1
            labels = [next((p for p in programs if argv[:len(p.split())] == p.split()), None)
                      for argv in steps]
            cmd["programs"] = labels
            checks = sum(label in rules["checks"] for label in labels)
            cmd["group"] = ("checks" if checks == len(steps) else "mixed" if checks else
                            "other_tools" if any(labels) else "unknown")
            if cmd["end_ms"] is None:
                assert cmd["status"] == "running"
                cmd.update(status="unfinished", end_ms=observed["value"]["cutoff_ms"])
        reported = known(report)
    return dict(format="activity-1", attempt_digest="a" * 64, activity_rules_digest=digest(rules),
                observed=observed, reported=reported)


def summary(doc):
    seen, report = doc["observed"]["value"], doc["reported"]["value"]
    if seen is None:
        return dict.fromkeys(["split", "between_calls_ms", "checks"], doc["observed"])
    duration = seen["duration_ms"]

    def mark(spans):
        return {t for start, end in spans for t in range(start, end)}

    def span(command):
        return range(command["start_ms"], command["end_ms"])

    # Build disjoint sets by removing each higher priority group in turn.
    commands = report["commands"] if report else []
    times = {group: {t for c in commands if c["group"] == group for t in span(c)}
             for group in ("checks", "mixed", "other_tools", "unknown")}
    pauses = mark(seen["pauses"])
    free = set(range(duration))
    unrecognized = len(times["unknown"] - pauses)
    split = {}
    for lane, active in [("paused", pauses), ("checks", times["checks"]), ("mixed", times["mixed"]),
                         ("other_tools", times["other_tools"]), ("provider_limit", mark(seen["provider_limit"])),
                         ("model", mark(seen["model"]))]:
        split[lane + "_ms"] = len(free & active)
        free -= active
    split["unknown_ms"] = len(free & times["unknown"]) if report else len(free)
    split["idle_ms"] = len(free) - split["unknown_ms"]
    assert sum(split.values()) == duration
    result = dict(split=known(split), between_calls_ms=known(len(mark(seen["between_calls"]) - pauses)),
                  checks=doc["reported"])
    if report is None:
        return result

    observations = dict(seen["file_states"])

    def state(offset, claimed):
        observed = observations.get(offset)
        if observed is not None:
            return "observed", observed["value"]
        return "reported", claimed

    def unchanged(start, before, end, after, *, during_check=False):
        a, left = state(start, before)
        b, right = state(end, after)
        assert a == b and None not in (left, right), "the examples require comparable states"
        if not during_check:
            return left == right
        values = {"reported": set(), "observed": set()}
        values[a].update([left, right])
        for ms, reading in observations.items():
            if start < ms < end and reading["value"] is not None:
                values["observed"].add(reading["value"])
        for c in commands:
            for boundary in ["start", "end"]:
                ms, number = c[boundary + "_ms"], c[boundary + "_state"]
                if start < ms < end and ms not in observations and number is not None:
                    values["reported"].add(number)
        return all(len(group) <= 1 for group in values.values())

    def changed_during_overlap(check):
        concurrent = any(other is not check and (other["start_ms"] == check["start_ms"] or
                         other["start_ms"] < check["end_ms"] and other["end_ms"] > check["start_ms"])
                         for other in commands)
        sampled = any(check["start_ms"] < ms < check["end_ms"] for ms in observations)
        return (concurrent or sampled) and not unchanged(
            check["start_ms"], check["start_state"], check["end_ms"], check["end_state"], during_check=True)

    def latest(rows):
        end = max(c["end_ms"] for c in rows)
        return [c for c in rows if c["end_ms"] == end]

    checks = [c for c in commands if c["group"] == "checks"]
    possible = [c for c in commands if c["group"] == "mixed" or None in c["programs"]]
    outcomes = Counter(c["status"] for c in checks)
    repeats = []
    for cmd in checks:
        earlier = [p for p in checks if p is not cmd and p["status"] != "unfinished"
                   and p["invocation"] == cmd["invocation"] and p["end_ms"] <= cmd["start_ms"]]
        if earlier:
            candidates = latest(earlier)
            if len(candidates) != 1 or candidates[0]["start_ms"] == cmd["start_ms"]:
                repetition = missing("ambiguous_order")
                break
            previous = candidates[0]
            if changed_during_overlap(previous):
                repetition = missing("concurrent_change")
                break
            if unchanged(previous["end_ms"], previous["end_state"], cmd["start_ms"], cmd["start_state"]):
                if changed_during_overlap(cmd):
                    repetition = missing("concurrent_change")
                    break
                repeats.append(cmd)
    else:
        repeated = {t for c in repeats for t in span(c)} - pauses
        repetition = known(dict(count=len(repeats), ms=len(repeated)))
    final = known("never_checked")
    first = missing("never_checked")
    if checks:
        first = known(min(c["start_ms"] for c in checks))
        candidates = latest(checks)
        last = candidates[0]
        if any(c["end_ms"] >= last["end_ms"] for c in possible):
            final = missing("ambiguous_command")
        elif len(candidates) > 1:
            final = missing("ambiguous_order")
        elif last["status"] == "unfinished":
            final = missing("unfinished")
        elif changed_during_overlap(last):
            final = missing("concurrent_change")
        else:
            same = unchanged(last["end_ms"], last["end_state"], duration, report["final_state"])
            final = known(last["status"] if same else "changed")
    if any(not checks or c["start_ms"] < first["value"] for c in possible):
        first = missing("ambiguous_command")
    if not checks and possible:
        final = missing("ambiguous_command")
    active = duration - len(pauses) - split["provider_limit_ms"]
    result["checks"] = known(dict(
        passed=outcomes["passed"], failed=outcomes["failed"], unfinished=outcomes["unfinished"],
        unrecognized_ms=unrecognized, first_check_ms=first, final_version=final,
        share=known([split["checks_ms"], active]) if active else missing("no_active_time"),
        repeats=repetition))
    return result


cases = read("examples.json")
for case in cases:
    doc = document(case)
    validate.validate(doc)
    assert digest(doc) == case["activity_digest"], case["name"]
    assert summary(doc) == case["expected"], case["name"]
    assert not validate.is_valid({**doc, "format": "activity-2"})
    assert not validate.is_valid({**doc, "arguments": []})
    assert not validate.is_valid({**doc, "attempt_digest": "0"})
    assert not validate.is_valid({**doc, "reported": missing(None)})
    if doc["observed"]["value"]:
        invalid = deepcopy(doc)
        invalid["observed"]["value"].pop("provider_limit")
        assert not validate.is_valid(invalid), "the observed provider limits are required"
for key, value in [("programs", ["private"]), ("cwd", "/"), ("group", "model"), ("start_ms", -1)]:
    invalid = document(cases[0])
    invalid["reported"]["value"]["commands"][0][key] = value
    assert not validate.is_valid(invalid), key
print("Private activity documents and totals match the independent examples.")
