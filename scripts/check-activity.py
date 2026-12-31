#!/usr/bin/env python3
"""Independent calculation on the hand examples, one millisecond at a time."""
from collections import Counter
from copy import deepcopy
from hashlib import sha256
import json
import re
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
original, rules = read("rules.json"), read("rules-2.json")
labels = [None]
for revision in (original, rules):
    validate.validate(revision)
    programs = revision["checks"] + revision["other_tools"]
    assert len(programs) == len(set(programs))
    labels += [p for p in programs if p not in labels]
assert labels == schema["$defs"]["program"]["enum"]
assert not validate.is_valid({**rules, "reader": original["reader"]}), "a revision has one reader"


# Tokenize literal words independently from the Rust cursor. Keep the raw
# spelling until assignment detection so "'X=1' pytest" is not a check.
WORD = r"""(?:[a-zA-Z0-9_./=:+,@%-]|'[^']*'|"[^"$`\\]*")+"""
TOKEN = re.compile(r"2>&1|1>&2|>&2|[0-9]*(?:>>?|<)|&>>?|&&|\|\||[;|]|" + WORD)
OPERATORS = {"&&", "||", ";", "|"}
SHELLS = {"sh", "bash", "/bin/sh", "/bin/bash", "/usr/bin/sh", "/usr/bin/bash"}


def chain(line, bash):
    if len(line.encode()) > 8192:
        raise ValueError
    line = line.rstrip(" \t\n").removesuffix(";")
    if "\n" in line or "\r" in line:
        raise ValueError
    words, parts, file_redirect, target, before = [], [], False, False, ""
    pos = 0
    while pos < len(line):
        if line[pos] in " \t":
            pos += 1
            continue
        match = TOKEN.match(line, pos)
        if not match:
            raise ValueError
        token, pos = match.group(), match.end()
        if re.fullmatch(WORD, token):
            literal = re.sub(r'''(?:'([^']*)'|"([^"]*)")''', lambda m: m[1] or m[2] or "", token)
            if target:
                file_redirect |= literal != "/dev/null"
                target = False
            elif words or not re.match(r"[A-Za-z_][A-Za-z_0-9]*=", token):
                words.append(literal)
        elif target:
            raise ValueError
        elif token in OPERATORS:
            if not words or len(parts) == 15:
                raise ValueError
            parts.append((before, words, file_redirect))
            before, words, file_redirect = token, [], False
        else:
            target = token not in {"2>&1", "1>&2", ">&2"}
            if target and token not in {"<", "0<", ">", "1>", "2>", ">>", "1>>", "2>>"}:
                if not bash or token not in {"&>", "&>>"}:
                    raise ValueError
            if not target and pos < len(line) and line[pos] not in " \t;&|<>":
                raise ValueError
    if not words or target:
        raise ValueError
    return parts + [(before, words, file_redirect)]


def matches(rule, argv):
    first, _, last = rule.partition(" ... ")
    words = first.split()
    return argv[:len(words)] == words and (not last or last in argv[len(words):])


def program(rules, argv, failed, allow_shell):
    timeout = argv[0] == "timeout"
    if timeout:
        if len(argv) < 3 or not re.fullmatch(r"[0-9]+[smhd]?", argv[1]):
            raise ValueError
        argv = argv[2:]
    if argv[0] in SHELLS:
        if not allow_shell or len(argv) != 3 or argv[1] not in {"-c", "-lc"}:
            raise ValueError
        labels, hidden = shell(rules, argv[2], failed, argv[0])
    else:
        if argv[0] == "find" and {"-exec", "-execdir", "-ok", "-okdir"}.intersection(argv):
            raise ValueError
        label = next((p for p in rules["checks"] + rules["other_tools"] if matches(p, argv)), None)
        if not label:
            raise ValueError
        labels, hidden = [label], False
    return labels, hidden or (timeout and failed and any(p in rules["checks"] for p in labels))


def shell(rules, line, failed, wrapper=""):
    parts = chain(line, wrapper.endswith("bash"))
    labels, pipeline, trailer, masked = [], False, False, False
    condition = ""
    for i, (before, argv, file_redirect) in enumerate(parts):
        after = parts[i+1][0] if i+1 < len(parts) else ""
        names, hidden = program(rules, argv, failed, not wrapper)
        check = any(p in rules["checks"] for p in names)
        pipe_filter = pipeline and before == "|" and argv[0] in rules["filters"]
        trailer = ((pipeline or trailer) and not file_redirect and before in {"||", ";", "&&"}
                   and argv[0] in {"true", "echo"})
        move = argv[0] == "cd" and len(argv) == 2 and not file_redirect and after in {"&&", ";"}
        if not (move or pipe_filter or trailer):
            labels.extend(names)
        pipeline = pipe_filter or check
        if before != "|":
            condition = before
        skipped = (condition == "&&" and failed) or (condition == "||" and not failed)
        # With `a && b` a failure of `a` is the end, if nothing else can follow.
        rest = [op for op, _, _ in parts[i+1:]]
        proven = (rules["reader"] == "literal-shell-2" and not failed
                  and rest[:1] == ["&&"] and not {"||", ";"}.intersection(rest))
        masked |= hidden or (check and (bool(after) and not proven or skipped or (failed and file_redirect)))
    return labels, masked


def classify(steps, status, rules=rules):
    labels, masked = [], False
    for i, step in enumerate(steps):
        failed = status == "failed"
        try:
            names, hidden = shell(rules, step, failed) if isinstance(step, str) else program(rules, step, failed, True)
        except ValueError:
            names, hidden = [None], False
        masked |= hidden or (i+1 < len(steps) and any(p in rules["checks"] for p in names))
        labels.extend(names)
        if len(labels) > 16:
            return "unknown", status, [None]
    checks = sum(p in rules["checks"] for p in labels)
    group = ("checks" if checks == len(labels) else "mixed" if checks else
             "other_tools" if any(labels) else "unknown")
    if masked and status != "unfinished":
        status = "unknown"
    return group, status, labels


# The examples of the first revision also hold for the second one, unless it has
# another result for the same line.
first, second = ({(json.dumps(step), status): rest for step, status, *rest in read(name)}
                 for name in ("shell-examples.json", "shell-examples-2.json"))
for revision, examples in ((original, first), (rules, {**first, **second})):
    for (step, status), expected in examples.items():
        assert list(classify([json.loads(step)], status, revision)) == expected, (revision["format"], step)
    for group in ("checks", "other_tools"):
        for p in revision[group]:
            for step in (p, p.split()):
                assert classify([step], "passed", revision) == (group, "passed", [p]), step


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
        commands, report["commands"] = report["commands"], []
        for cmd in commands:
            if cmd["end_ms"] is None and (cmd["status"] == "background" or observed["value"]["cutoff_ms"] is None):
                report.setdefault("missing_end_from_ms", cmd["start_ms"])
                continue
            report["commands"].append(cmd)
            steps = cmd.pop("steps")
            key = steps, cmd.pop("cwd")
            if key not in identities:
                identities.append(key)
            cmd["invocation"] = identities.index(key) + 1
            if cmd["end_ms"] is None:
                assert cmd["status"] == "running"
                cmd.update(status="unfinished", end_ms=observed["value"]["cutoff_ms"])
            cmd["group"], cmd["status"], cmd["programs"] = classify(steps, cmd["status"])
        reported = known(report)
    return dict(format="activity-1", attempt_digest="a" * 64, activity_rules_digest=digest(rules),
                observed=observed, reported=reported)


class Unknown(Exception):
    """Why something cannot be known."""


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
    if report and "missing_end_from_ms" in report:
        times["unknown"].update(range(report["missing_end_from_ms"], duration))
    split["unknown_ms"] = len(free & times["unknown"]) if report else len(free)
    split["idle_ms"] = len(free) - split["unknown_ms"]
    assert sum(split.values()) == duration
    result = dict(split=known(split), between_calls_ms=known(len(mark(seen["between_calls"]) - pauses)),
                  checks=doc["reported"])
    if report is None:
        return result

    observations = dict(seen["file_states"])

    def usable(ms, side, command):
        """The readings before or after this moment, nearest first, with nothing
        reported from the beginning of the walk or the moment to the other one."""
        for at in sorted(observations, key=lambda at: abs(at - ms)):
            begun = at if at == duration else next((a for a, b in seen["model"] if a <= at < b), None)
            if begun is None:
                continue
            if side == "end":
                later = [c for c in commands if c is not command and (c["end_ms"] > ms or c["start_ms"] == ms)]
                if at > ms and begun >= ms and all(c["start_ms"] > at for c in later):
                    yield observations[at]
            else:
                earlier = [c for c in commands if side == "stop" or c["start_ms"] < ms]
                if at < ms and all(c["end_ms"] <= begun for c in earlier):
                    yield observations[at]

    def quiet(ms, side, command):
        readings = list(usable(ms, side, command))
        for reading in readings:
            if reading["value"] is not None:
                return "observed", reading["value"]
        raise Unknown(readings[0]["reason"] if readings else "missing_state")

    def boundary(side, command=None):
        return ((duration, report["final_state"]) if command is None else
                (command[side + "_ms"], command[side + "_state"])) + (side, command)

    def state(ms, claimed, side, command):
        if ms in observations:
            if observations[ms]["value"] is None:
                raise Unknown(observations[ms]["reason"])
            return "observed", observations[ms]["value"]
        return ("reported", claimed) if claimed is not None else quiet(ms, side, command)

    def unchanged(first, second, *, during_check=False):
        states = [state(*first), state(*second)]
        start, end = first[0], second[0]
        if states[0][0] != states[1][0]:
            i = [source for source, _ in states].index("reported")
            ms, _, side, command = (first, second)[i]
            try:
                states[i] = quiet(ms, side, command)
            except Unknown:
                raise Unknown("different_sources")
        (a, left), (_, right) = states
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
        if not concurrent:
            known = {r["value"] for ms, r in observations.items()
                     if check["start_ms"] <= ms <= check["end_ms"] and r["value"] is not None}
            return len(known) > 1
        return not unchanged(boundary("start", check), boundary("end", check), during_check=True)

    def latest(rows):
        end = max(c["end_ms"] for c in rows)
        return [c for c in rows if c["end_ms"] == end]

    checks = [c for c in commands if c["group"] == "checks"]
    possible = [c for c in commands if c["group"] == "mixed" or None in c["programs"]]
    outcomes = Counter(c["status"] for c in checks)
    repeats = []
    try:
        for cmd in checks:
            earlier = [p for p in checks if p is not cmd and p["status"] != "unfinished"
                       and p["invocation"] == cmd["invocation"] and p["end_ms"] <= cmd["start_ms"]]
            if not earlier:
                continue
            candidates = latest(earlier)
            if len(candidates) != 1 or candidates[0]["start_ms"] == cmd["start_ms"]:
                raise Unknown("ambiguous_order")
            previous = candidates[0]
            if changed_during_overlap(previous):
                raise Unknown("concurrent_change")
            if unchanged(boundary("end", previous), boundary("start", cmd)):
                if changed_during_overlap(cmd):
                    raise Unknown("concurrent_change")
                repeats.append(cmd)
        repeated = {t for c in repeats for t in span(c)} - pauses
        repetition = known(dict(count=len(repeats), ms=len(repeated)))
    except Unknown as why:
        repetition = missing(why.args[0])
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
        elif last["status"] == "unknown":
            final = missing("unknown_outcome")
        else:
            try:
                if changed_during_overlap(last):
                    raise Unknown("concurrent_change")
                same = unchanged(boundary("end", last), boundary("stop"))
                final = known(last["status"] if same else "changed")
            except Unknown as why:
                final = missing(why.args[0])
    if any(not checks or c["start_ms"] < first["value"] for c in possible):
        first = missing("ambiguous_command")
    if not checks and possible:
        final = missing("ambiguous_command")
    active = duration - len(pauses) - split["provider_limit_ms"]
    result["checks"] = known(dict(
        passed=outcomes["passed"], failed=outcomes["failed"], unfinished=outcomes["unfinished"],
        unknown_outcome=outcomes["unknown"], unrecognized_ms=unrecognized, first_check_ms=first, final_version=final,
        share=known([split["checks_ms"], active]) if active else missing("no_active_time"),
        repeats=repetition))
    if "missing_end_from_ms" in report:
        values = result["checks"]["value"]
        for key in ("share", "final_version", "repeats"):
            values[key] = missing("missing_end")
        if first["value"] is None or first["value"] > report["missing_end_from_ms"]:
            values["first_check_ms"] = missing("missing_end")
    return result


cases = read("examples.json")
harness = read("harness.json")
validate.validate(harness)
assert not validate.is_valid({**harness, "observed": {}})
assert not validate.is_valid({**harness, "format": "activity-1"})
assert harness.pop("format") == "activity-report-1"
for row in harness["commands"]:
    for field in ("start_ms", "end_ms"):
        if row[field] is not None:
            assert 7000 <= row[field] <= 7100
            row[field] -= 7000
assert harness == cases[-1]["report"]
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
# Every example has the same three model calls, with a reading during each of them
# and mostly one after the stop.
for name, commands, readings, final, repeats in read("reading-examples.json"):
    rows = [dict(start_ms=start, end_ms=end, steps=[step.split()], cwd="/", status="passed",
                 start_state=(claim or [None])[0], end_state=(claim or [None])[0])
            for start, end, step, *claim in commands]
    states = [[ms, known(state) if isinstance(state, int) else missing(state)]
              for ms, state in zip((100, 400, 700, 1000), readings)]
    seen = dict(cases[0]["observed"]["value"], duration_ms=1000, model=[[0, 200], [300, 500], [600, 800]],
                pauses=[], provider_limit=[], between_calls=[], cutoff_ms=None, file_states=states)
    doc = document(dict(observed=known(seen), report=dict(commands=rows, final_state=None)))
    validate.validate(doc)
    result = summary(doc)["checks"]["value"]
    assert final in result["final_version"].values(), (name, result["final_version"])
    count = (result["repeats"]["value"] or {}).get("count", result["repeats"]["reason"])
    assert count == repeats, (name, result["repeats"])
for key, value in [("programs", ["private"]), ("cwd", "/"), ("group", "model"), ("start_ms", -1)]:
    invalid = document(cases[0])
    invalid["reported"]["value"]["commands"][0][key] = value
    assert not validate.is_valid(invalid), key
print("Private activity documents and totals match the independent examples.")
