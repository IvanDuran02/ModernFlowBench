#!/usr/bin/env python3
"""Derive the example suite and both example plans again without the Rust code."""
import hashlib
import json
import subprocess
from collections import Counter
from copy import deepcopy
from pathlib import Path

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")
ROOT = Path(__file__).resolve().parents[1]
SUITE = ROOT / "crates/bench-core/src/suite"


def unique(items):
    assert len(dict(items)) == len(items), "duplicate key"
    return dict(items)


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def digest(value):
    return sha(encode(value))


def validator(path):
    schema = json.loads(path.read_text(), object_pairs_hook=unique)
    Validator.check_schema(schema)
    return Validator(schema)


def tree(files):
    return {sha(path): f"0 {sha(text)}" for path, text in files.items()}


def order(seed, tasks, arms, repetitions):
    """The order-1 schedule as docs/suite.md describes it."""
    def key(*parts):
        return digest(["order-1", seed, list(parts)])

    lanes = sorted(arms, key=lambda arm: key("arm", arm))
    ranks = {task: n for n, task in enumerate(sorted(tasks, key=lambda t: key("task", t)))}
    for repetition in range(1, repetitions + 1):
        for task in sorted(tasks, key=lambda t: key("round", repetition, t)):
            turn = (ranks[task] // 2 + (repetition - 1) // 2) % len(lanes)
            visit = lanes[turn:] + lanes[:turn]
            if (ranks[task] + repetition - 1) % 2:
                visit.reverse()
            for arm in visit:
                yield dict(task_id=task, arm_id=arm, repetition=repetition)


frozen = validator(ROOT / "plan/m0/schemas/local.schema.json")
private = validator(SUITE / "schema.json")
fixture = json.loads((SUITE / "fixture.json").read_text(), object_pairs_hook=unique)
expected = fixture["expected"]
cases = {case["candidate"]["task_id"]: case for case in fixture["cases"]}
components = {row["component_id"]: row for row in fixture["components"]["components"]}
home = {path: file["data"] for row in components.values() for path, file in row["files"].items()}
plans = json.loads(subprocess.check_output(
    ["cargo", "run", "--offline", "--locked", "--quiet", "-p", "modernflowbench-core",
     "--features", "fixture-tests", "--example", "lock_suite"], cwd=ROOT, text=True))
samples = {}


def check(bundle, arms, repetitions, blocked_matter):
    objects = bundle["objects"]
    records, documents, manifests = {}, {}, {}
    for id, text in objects.items():
        assert sha(text) == id
        try:
            value = json.loads(text, object_pairs_hook=unique)
        except ValueError:
            continue
        if not isinstance(value, dict) or not value.keys() & {"kind", "format"}:
            continue
        assert encode(value) == text
        if "kind" in value:
            frozen.validate(value)
            if value["kind"] == "manifest":
                assert manifests.setdefault(value["artifact_digest"], value) is value
            else:
                records.setdefault(value["kind"], {})[id] = value
        else:
            private.validate(value)
            documents.setdefault(value["format"], {})[id] = value
            samples.setdefault(value["format"], value)

    # Everything is reachable from the plan digest, and nothing is missing.
    reached, queue = set(), [bundle["plan_digest"]]
    while queue:
        id = queue.pop()
        if id in reached:
            continue
        reached.add(id)
        if manifest := manifests.get(id):
            reached.add(digest(manifest))
            queue += manifest["inputs"] + manifest["blobs"]
        if files := documents["frozen-suite-1"].get(id, {}).get("files"):
            queue += [file["digest"] for file in files.values()]
    assert reached == objects.keys()

    (plan_digest, plan), = records["plan"].items()
    (suite_digest, suite), = records["suite"].items()
    assert (plan_digest, suite_digest) == (bundle["plan_digest"], bundle["suite_digest"])
    (inventory,), (environment,) = records["inventory"].values(), records["environment"].values()
    policy = json.loads(objects[plan["policy_digest"]])
    preflight = json.loads(objects[plan["preflight_digest"]])
    index = json.loads(objects[policy["index_digest"]])
    assert inventory["snapshot_digest"] == digest(tree(fixture["project"]))
    assert environment["inventory_id"] == inventory["inventory_id"]
    assert index["suite_digest"] == suite_digest

    # Every control failed exactly the checks that the fixture lists by hand.
    candidates = {row["candidate_id"]: row for row in records["candidate"].values()}
    assert len(candidates) == len(cases)
    eligible = {}
    for validation in records["validation"].values():
        candidate = candidates[validation["candidate_id"]]
        case = cases[candidate["task_id"]]
        assert candidate == case["candidate"]
        mandatory = {c for r in candidate["requirements"] if r["mandatory"] for c in r["checks"]}
        mandatory |= set(candidate["regression_checks"])
        assert [c["control_id"] for c in validation["controls"]] == [
            "noop", "partial", "reference", "alternative", "regression"]
        for control in validation["controls"]:
            evidence = json.loads(objects[control["evidence_digest"]])
            first, second = evidence["runs"]
            assert first == second
            wrong = {check["check_id"]
                     for check, answer in zip(case["oracle"]["checks"], first["answers"], strict=True)
                     if [check["check_id"], check["expected"]] != answer}
            assert sorted(wrong) == expected["failed"][candidate["task_id"]][control["control_id"]]
            assert control["observed"] == ("fail" if wrong & mandatory else "pass")
        accepted = validation["disposition"] == "eligible"
        assert accepted == (candidate["candidate_id"] not in expected["rejected"])
        assert validation["quality"] == ("B" if accepted else "C")
        if accepted:
            eligible[candidate["task_id"]] = validation["validation_id"]
    assert suite["entries"] == [
        dict(task_id=t, candidate_id=f"candidate_{t}", validation_id=eligible[t]) for t in sorted(eligible)]

    # Each arm starts with exactly the files that the fixture lists by hand.
    columns = {"bare": 0, "ordinary": 1, "current": 2, "portable_current": 2}
    assert [arm["arm_id"] for arm in plan["arms"]] == arms
    for arm in plan["arms"]:
        column = columns[arm["arm_id"]]
        name = ["bare", "ordinary", "current"][column]
        profile = json.loads(objects[arm["profile_digest"]])
        source = {path: fixture["project"][path] for path in expected["source"][name]}
        overlay = {path: home[path] for path in expected["home"][name]}
        assert profile["arm_id"] == arm["arm_id"]
        assert profile["source_digest"] == digest(tree(source))
        assert profile["home_digest"] == digest(tree(overlay))
        assert {id: row["disposition"] for id, row in profile["components"].items()} == {
            id: row[column] for id, row in expected["dispositions"].items()}
        portable = arm["arm_id"] == "portable_current"
        assert (arm["profile"], arm["treatment"]) == (("ablation", "other") if portable else (name, "none"))
        for id, row in profile["components"].items():
            blocked = components[id]["state"].startswith("blocked")
            assert row["material"] == (blocked_matter or not blocked)
    assert plan["primary"] == dict(baseline="ordinary", treatment=arms[-1])

    # Excluded tasks leave every arm. The rest forms one complete matrix.
    excluded = expected["excluded_with_bare"] if "bare" in arms else {}
    assert {row["task_id"]: row["reason"] for row in preflight["excluded"]} == excluded
    kept = [task for task in sorted(eligible) if task not in excluded]
    assert plan["tasks"] == [
        dict(task_id=t, episode_id=None, step_index=None, origin="authored", **cases[t]["oracle"]["task"])
        for t in kept]
    coverage = {}
    for task in eligible:
        info = cases[task]["oracle"]["task"]
        row = coverage.setdefault(info["stratum"], Counter())
        row.update(tasks=1, weight=info["weight"], kept_tasks=task in kept,
                   kept_weight=info["weight"] * (task in kept))
    assert preflight["coverage"] == [dict(stratum=s, **coverage[s]) for s in sorted(coverage)]
    cells = {(c["task_id"], c["arm_id"], c["repetition"]) for c in plan["schedule"]}
    assert cells == {(t, a, r + 1) for t in kept for a in arms for r in range(repetitions)}
    assert len(plan["schedule"]) == len(cells)
    assert plan["schedule"] == list(order(policy["seed"], kept, arms, repetitions))

    # Settings, limits and open questions.
    config = policy["config"]
    assert (plan["repetitions"], plan["budget"], plan["global_usd_micros"], plan["max_retries"]) == (
        repetitions, "deadline", 0, 0)
    assert plan["cell_limit"] == 1000 * plan["timeout_seconds"] == 1000 * config["timeout_seconds"]
    unknown = sorted(id for id, row in components.items() if row["state"] == "unknown" and row["material"])
    identity = plan["arms"][0]["expected"]
    assert all(arm["expected"] == identity for arm in plan["arms"])
    assert policy["matched_blockers"] == unknown + [
        f"expected.{part}" for part in ("model_id", "model_release", "harness_id", "harness_version", "effort")
        if identity[part] is None]


check(plans["portable"], ["bare", "ordinary", "portable_current"], 3, True)
check(plans["full"], ["ordinary", "current"], 2, False)
assert plans["portable"]["suite_digest"] == plans["full"]["suite_digest"]
defaults = json.loads((ROOT / "plan/m0/schemas/config.schema.json").read_text())["properties"]
config = samples["plan-policy-1"]["config"]
assert all(config[name] == rule["default"] for name, rule in defaults.items()
           if "default" in rule and name != "repetitions")

# Every private format has an example. These changes make each one invalid.
samples["profile-components-1"] = samples["locked-plan-1"]["components"]
assert samples.keys() == {row["properties"]["format"]["const"]
                          for row in private.schema["$defs"].values()
                          if "format" in row.get("properties", {})}
invalid = {
    "authored-oracle-1": [
        lambda d: d.update(canary="mfb-canary-1"), lambda d: d.update(checks=[]),
        lambda d: d["task"].update(weight=0), lambda d: d["task"].update(category="chore"),
        lambda d: d.update(protected=["../tests/"]), lambda d: d["checks"][0].update(note="")],
    "authored-solutions-1": [
        lambda d: d.update(partial={}), lambda d: d.pop("regression"),
        lambda d: d["reference"].update({"/etc/passwd": None}),
        lambda d: d["reference"].update({"a": dict(exec=False, encoding="hex", data="0")}),
        lambda d: d["reference"].update({"a": dict(exec=0, encoding="utf8", data="")})],
    "profile-components-1": [
        lambda d: d["components"][0].update(state="replaced"),
        lambda d: d["components"][0].update(kind="mcp"),
        lambda d: d["components"][0].update(paths=[]),
        lambda d: d["components"][0].update(files={"a": dict(exec=False, encoding="utf8", data="")}),
        lambda d: d["components"][0].pop("material")],
    "health-1": [lambda d: d.update(runs=["broken", "broken"])],
    "control-evidence-1": [
        lambda d: d.update(control_id="other"), lambda d: d["runs"].pop(),
        lambda d: d.update(runs=[{"answers": [["a"]]}] * 2),
        lambda d: d.update(runs=[{"answers": [["a", 1]]}] * 2)],
    "rejections-1": [lambda d: d["rejected"][0].update(reason="disliked")],
    "frozen-suite-1": [
        lambda d: d.update(calls=["lost"]), lambda d: d.update(seed=-1),
        lambda d: d["files"].update({"a/../b": dict(exec=False, digest="0" * 64)})],
    "profile-1": [
        lambda d: d.update(arm_id="best"),
        lambda d: next(iter(d["components"].values())).update(disposition="dropped", reason=None)],
    "preflight-1": [
        lambda d: d["excluded"].append(dict(task_id="a", arm_id=None, reason="slow")),
        lambda d: d.update(coverage=[])],
    "plan-policy-1": [
        lambda d: d.update(approvals=["spend"]), lambda d: d.update(max_retries=1),
        lambda d: d["config"].update(max_spend_usd_micros=1),
        lambda d: d["config"].update(profiles=["bare", "current"]),
        lambda d: d.update(matched_blockers=["expected.luck"])],
    "locked-plan-1": [
        lambda d: d["request"].pop("portable"), lambda d: d.update(suite_digest="0"),
        lambda d: d["request"]["expected"].update(effort="")],
}
assert invalid.keys() == samples.keys()
for name, changes in invalid.items():
    for n, change in enumerate(changes):
        document = deepcopy(samples[name])
        change(document)
        assert not private.is_valid(document), f"{name} accepted change {n}"
        assert not private.is_valid({**samples[name], "extra": 1}), name
print("Suite, profiles, exclusions, order and digests agree with an independent derivation.")
