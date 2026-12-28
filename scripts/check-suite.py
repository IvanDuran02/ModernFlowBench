#!/usr/bin/env python3
"""Derive every object behind the example suite and both example plans without the Rust code."""
import hashlib
import json
import re
import subprocess
from collections import Counter
from copy import deepcopy
from pathlib import Path

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")
ROOT = Path(__file__).resolve().parents[1]
SUITE = ROOT / "crates/bench-core/src/suite"
CONTROLS = {"noop": "fail", "partial": "fail", "reference": "pass", "alternative": "pass", "regression": "fail"}
PROFILES = ["bare", "ordinary", "current"]
REASONS = dict(essential="needed_to_build", replaced="same_in_every_arm", blocked_credential="needs_credential",
               blocked_host="needs_host_access", unknown="not_determined")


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


def edit(files, changes):
    """Apply a scripted edit. Every fixture file is plain text without the executable bit."""
    files = dict(files)
    for path, content in changes.items():
        files.pop(path, None)
        if content is not None:
            assert (content["exec"], content["encoding"]) == (False, "utf8")
            files[path] = content["data"]
    return files


def answers(files, queries):
    """What src/parcel.c prints for each input."""
    title = files.get("README.md", "").partition("\n")[0]
    bands = re.findall(r'^UPTO\((-?\d+), "(.*)"\)$', files["src/rates.def"], re.M)

    def line(text):
        if text == "help\n":
            return title
        return next((price for limit, price in bands if int(text) <= int(limit)), "refused")
    return [[query["check_id"], line(query["input"]) + "\n"] for query in queries]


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


class Objects(dict):
    """Texts by digest, in the order in which they were derived."""

    def text(self, text):
        self[sha(text)] = text
        return sha(text)

    def keep(self, value):
        return self.text(encode(value))

    def record(self, created_ms, inputs, blobs, **fields):
        """A frozen record, and the manifest that names its direct parents and inputs."""
        id = self.keep({**fields, "schema_version": "1.0"})
        self.keep(dict(schema_version="1.0", kind="manifest", producer="authored_1", created_ms=created_ms,
                       artifact_kind=fields["kind"], artifact_digest=id, inputs=inputs, blobs=blobs))
        return id

    def observe(self, calls, files, queries, seed):
        """One recorded driver call."""
        seen = self.keep(dict(format="observation-1", seen=dict(answers=answers(files, queries))))
        calls.append(dict(request_digest=digest([digest(tree(files)), queries, seed]), seen_digest=seen))
        return seen


def derive(fixture, request):
    """All objects, the plan digest and what a person has to review. The expected
    decisions were written by hand and are checked against the answers here."""
    objects, expected, project = Objects(), fixture["expected"], fixture["project"]
    stamp = {field: fixture[field] for field in ("namespace", "created_ms")}
    ms, driver, seed, calls = stamp["created_ms"], sha("parcel-in-process-1"), 7, []

    def name(kind):
        return f"{kind}_{stamp['namespace']}"

    # The pinned project.
    for text in project.values():
        objects.text(text)
    snapshot, exclusions = objects.keep(tree(project)), objects.keep([])
    context = objects.keep(sorted(map(sha, expected["context"])))
    inventory = objects.record(
        ms, [], [snapshot, exclusions, context], kind="inventory", inventory_id=name("inventory"),
        snapshot_digest=snapshot, vcs="plain", source="fixture", stack=fixture["stack"],
        exclusions_digest=exclusions, history="none", context_index_digest=context)
    recipe = objects.keep(fixture["recipe"])
    health = objects.keep(dict(format="health-1", driver_digest=driver, tree_digest=digest(tree(project)),
                               runs=[objects.observe(calls, project, [], 0) for _ in range(2)]))
    environment = objects.record(
        ms, [inventory], [recipe, health], kind="environment", environment_id=name("environment"),
        inventory_id=name("inventory"), recipe_digest=recipe, image_digest=None, resource="synthetic",
        isolation="synthetic", health_digest=health)

    # Five controls per case, twice each, in task order.
    cases = {case["candidate"]["task_id"]: case for case in fixture["cases"]}
    cases = {task: cases[task] for task in sorted(cases)}
    queries = {task: [dict(check_id=check["check_id"], input=check["input"]) for check in case["oracle"]["checks"]]
               for task, case in cases.items()}
    proven, parents = {}, {}
    for task, case in cases.items():
        candidate = case["candidate"]
        blobs = [objects.text(case["prompt"]), objects.keep(case["oracle"]), objects.keep(case["solutions"])]
        assert blobs == [candidate[f"{part}_digest"] for part in ("prompt", "oracle", "reference")]
        parents[task] = objects.record(ms, [inventory, environment], blobs, **candidate)
    entries, rejected, validations = [], [], []
    for n, (task, case) in enumerate(cases.items(), 1):
        candidate, rows = case["candidate"], []
        required = {check for r in candidate["requirements"] if r["mandatory"] for check in r["checks"]}
        required |= set(candidate["regression_checks"])
        for control, outcome in CONTROLS.items():
            files = edit(project, case["solutions"].get(control, {}))
            runs = [objects.observe(calls, files, queries[task], seed) for _ in range(2)]
            proven[task, control] = runs[0]
            failed = expected["failed"][task][control]
            assert failed == sorted(
                check["check_id"] for check, (_, answer) in zip(case["oracle"]["checks"], answers(files, queries[task]))
                if check["expected"] != answer)
            rows.append(dict(control_id=control, observed="fail" if required & set(failed) else "pass",
                             expected=outcome, evidence_digest=objects.keep(dict(
                                 format="control-evidence-1", candidate_id=candidate["candidate_id"],
                                 control_id=control, seed=seed, driver_digest=driver,
                                 tree_digest=digest(tree(files)), runs=runs))))
        reason = expected["rejected"].get(candidate["candidate_id"])
        row = dict(candidate_id=candidate["candidate_id"], validation_id=name(f"validation{n}"))
        validations.append(objects.record(
            ms, [parents[task]], [row["evidence_digest"] for row in rows], kind="validation", **row, controls=rows,
            quality="C" if reason else "B", disposition="quarantine" if reason else "eligible",
            independent_review=False))
        if reason:
            rejected.append(dict(row, reason=reason))
        else:
            entries.append(dict(row, task_id=task))
    index = objects.keep(dict(
        format="frozen-suite-1", stamp=stamp, stack=fixture["stack"], recipe=fixture["recipe"], driver_digest=driver,
        files={path: dict(exec=False, digest=sha(text)) for path, text in project.items()}, seed=seed, calls=calls,
        candidates=[case["candidate"] for case in cases.values()]))
    rejections = objects.keep(dict(format="rejections-1", index_digest=index, rejected=rejected))
    suite = objects.record(ms, validations, [rejections, index], kind="suite", suite_id=name("suite"),
                           entries=entries, rejections_digest=rejections)

    # Each arm starts with exactly the files that the fixture lists by hand.
    config, portable, components = request["config"], request["portable"], fixture["components"]["components"]
    blocked = sorted(row["component_id"] for row in components
                     if row["state"].startswith("blocked") and row["material"])
    assert blocked == (expected["missing"] if portable else [])
    arms = {"portable_current" if portable and p == "current" else p: p for p in PROFILES if p in config["profiles"]}
    starts = {arm: {path: project[path] for path in expected["source"][p]} for arm, p in arms.items()}
    home = edit({}, {path: file for row in components for path, file in row["files"].items()})

    # One arm that cannot run a task takes it out of every arm.
    calls = []

    def unfit(task):
        solutions = cases[task]["solutions"]
        edited = {path for control in CONTROLS for path in solutions.get(control, {})}
        if any(path in project and path not in files for path in edited for files in starts.values()):
            return dict(task_id=task, arm_id=None, reason="managed_path")
        for arm, files in starts.items():
            for control, reason in dict(noop="baseline_changed", reference="reference_rejected").items():
                files = edit(files, solutions.get(control, {}))
                if objects.observe(calls, files, queries[task], seed) != proven[task, control]:
                    objects.observe(calls, files, queries[task], seed)
                    return dict(task_id=task, arm_id=arm, reason=reason)

    eligible = [entry["task_id"] for entry in entries]
    excluded = [row for task in eligible if (row := unfit(task))]
    lost = {row["task_id"]: row["reason"] for row in excluded}
    assert lost == (expected["excluded_with_bare"] if "bare" in arms else {})
    kept, coverage = [task for task in eligible if task not in lost], {}
    for task in eligible:
        info = cases[task]["oracle"]["task"]
        coverage.setdefault(info["stratum"], Counter()).update(
            tasks=1, weight=info["weight"], kept_tasks=int(task in kept), kept_weight=info["weight"] * (task in kept))

    # The locked plan.
    identity = request["expected"]
    unknown = sorted(row["component_id"] for row in components if row["state"] == "unknown" and row["material"])
    unknown += [f"expected.{part}" for part in ("model_id", "model_release", "harness_id", "harness_version", "effort")
                if identity[part] is None]
    index = objects.keep(dict(format="locked-plan-1", suite_digest=suite, components=fixture["components"],
                              request=request, calls=calls))
    policy = dict(
        format="plan-policy-1", approvals=[], config=config, portable=portable, order="order-1", seed=request["seed"],
        timeout="equal_deadline", holdout=None, max_retries=0, resource="synthetic", matched_blockers=unknown,
        index_digest=index)
    preflight = dict(format="preflight-1", driver_digest=driver, seed=seed, excluded=excluded,
                     coverage=[dict(stratum=stratum, **coverage[stratum]) for stratum in sorted(coverage)])
    workflow, policy_digest, preflight_digest = map(
        objects.keep, (dict(format="workflow-1", workflow="solo"), policy, preflight))
    profiles = [dict(
        format="profile-1", arm_id=arm, source_digest=digest(tree(starts[arm])),
        home_digest=digest(tree({path: home[path] for path in expected["home"][p]})),
        components={row["component_id"]: dict(
            disposition=(kept_as := expected["dispositions"][row["component_id"]][PROFILES.index(p)]),
            reason=REASONS.get(row["state"], None if kept_as == "retained" else "outside_profile"),
            material=row["material"], kind=row["kind"]) for row in components})
        for arm, p in arms.items()]
    digests = list(map(objects.keep, profiles))
    primary = dict(baseline="ordinary", treatment=[arm for arm in arms if arm != "ordinary"][-1])
    tasks = [dict(task_id=task, episode_id=None, step_index=None, origin="authored", **cases[task]["oracle"]["task"])
             for task in kept]
    schedule = list(order(request["seed"], kept, arms, config["repetitions"]))
    plan = objects.record(
        request["stamp"]["created_ms"], [suite], [policy_digest, index, preflight_digest, workflow, *digests],
        kind="plan", plan_id=f"plan_{request['stamp']['namespace']}", suite_id=name("suite"), protocol="1.0",
        reducer="paired-1", design="tasks", purpose="pilot", primary=primary, arms=[dict(
            arm_id=arm, profile="ablation" if arm == "portable_current" else p,
            treatment="other" if arm == "portable_current" else "none", expected=identity, profile_digest=profile,
            workflow_digest=workflow, isolation="synthetic") for (arm, p), profile in zip(arms.items(), digests)],
        tasks=tasks, repetitions=config["repetitions"], schedule=schedule, budget="deadline",
        cell_limit=1000 * config["timeout_seconds"], global_usd_micros=0, timeout_seconds=config["timeout_seconds"],
        max_workers=config["max_workers"], max_retries=0, fail_on_new_regression=config["fail_on_new_regression"],
        policy_digest=policy_digest, preflight_digest=preflight_digest)
    # Every task in every arm and repetition, exactly once.
    cells = {(c["task_id"], c["arm_id"], c["repetition"]) for c in schedule}
    assert len(schedule) == len(cells) == len(kept) * len(arms) * config["repetitions"] > 0
    return objects, plan, dict(
        plan_digest=plan, suite_digest=suite, stamp=request["stamp"], expected=identity, primary=primary, tasks=tasks,
        cells=len(schedule), policy=policy, preflight=preflight, profiles=profiles, rejected=rejected)


frozen = validator(ROOT / "plan/m0/schemas/local.schema.json")
private = validator(SUITE / "schema.json")
fixture = json.loads((SUITE / "fixture.json").read_text(), object_pairs_hook=unique)
defaults = json.loads((ROOT / "plan/m0/schemas/config.schema.json").read_text())["properties"]
defaults = {field: rule["default"] for field, rule in defaults.items() if "default" in rule}
request = dict(
    stamp=dict(namespace="b" * 32, created_ms=1), config=dict(defaults, config_version="1.0"), seed=11, portable=True,
    expected=dict(model_id="model", model_release="model_1", harness_id="harness", harness_version="v1", effort=None))
bundles = json.loads(subprocess.check_output(
    ["cargo", "run", "--offline", "--locked", "--quiet", "-p", "modernflowbench-core",
     "--features", "fixture-tests", "--example", "lock_suite"], cwd=ROOT, text=True))
samples = {}


def check(bundle, fixture, request):
    objects, plan, review = derive(fixture, request)
    # Later documents name earlier ones, so the first difference is the cause.
    for id, text in objects.items():
        assert bundle["objects"].get(id) == text, f"Rust did not store {text}"
    assert bundle["objects"].keys() == objects.keys(), "Rust stored something else"
    assert (bundle["plan_digest"], bundle["review"]) == (plan, review)

    documents = {id: json.loads(text) for id, text in objects.items() if text.startswith('{"')}
    manifests = {}
    for id, value in documents.items():
        if "kind" in value:
            frozen.validate(value)
        if "format" in value:
            private.validate(value)
            samples.setdefault(value["format"], value)
        if value.get("kind") == "manifest":
            manifests[value["artifact_digest"]] = id
    # Everything is reachable from the plan digest, and nothing is missing.
    reached, queue = set(), [plan]
    while queue:
        if (id := queue.pop()) not in reached:
            reached.add(id)
            queue += [manifests[id]] if id in manifests else []
            queue += objects.keys() & set(re.findall(r"\b[0-9a-f]{64}\b", objects[id]))
    assert reached == objects.keys()
    return review["suite_digest"]


portable = check(bundles["portable"], fixture, dict(request, config=dict(request["config"], repetitions=3)))
# The same project after its owner decided that nothing blocked matters.
settled = deepcopy(fixture)
for row in settled["components"]["components"]:
    row["material"] &= row["component_id"] not in fixture["expected"]["missing"]
full = dict(request["config"], profiles=["ordinary", "current"], repetitions=2)
assert check(bundles["full"], settled, dict(request, config=full, portable=False)) == portable

# Every private format has an example. These changes make each one invalid.
samples["profile-components-1"] = fixture["components"]
assert samples.keys() == {row["properties"]["format"]["const"]
                          for row in private.schema["$defs"].values()
                          if "format" in row.get("properties", {})}
plain = dict(exec=False, encoding="utf8", data="")
invalid = {
    "authored-oracle-1": [
        lambda d: d.update(canary="mfb-canary-1"), lambda d: d.update(checks=[]),
        lambda d: d["task"].update(weight=0), lambda d: d["task"].update(category="chore"),
        lambda d: d.update(protected=["../tests/"]), lambda d: d["checks"][0].update(note="")],
    "authored-solutions-1": [
        lambda d: d.update(partial={}), lambda d: d.pop("regression"),
        lambda d: d["reference"].update({"/etc/passwd": None}),
        lambda d: d["reference"].update({"a": dict(plain, encoding="hex", data="0")}),
        lambda d: d["reference"].update({"a": dict(plain, exec=0)})],
    "profile-components-1": [
        lambda d: d["components"][0].update(state="replaced"),
        lambda d: d["components"][0].update(kind="mcp"),
        lambda d: d["components"][0].update(paths=[]),
        lambda d: d["components"][0].update(files={"a": plain}),
        lambda d: d["components"][4].update(files={"a": dict(plain, exec=True)}),
        lambda d: d["components"][2].update(state="unknown"),
        lambda d: d["components"][2].update(kind="defaults", state="replaced"),
        lambda d: d["components"][0].pop("material")],
    "observation-1": [
        lambda d: d.update(seen="fine"), lambda d: d.update(seen={"answers": [["a"]]}),
        lambda d: d.update(seen={"answers": [["a", 1]]}), lambda d: d.update(seen={"answers": [["a", "", ""]]})],
    "workflow-1": [lambda d: d.update(workflow="factory")],
    "health-1": [lambda d: d.update(runs=["broken", "broken"])],
    "control-evidence-1": [
        lambda d: d.update(control_id="other"), lambda d: d["runs"].pop(), lambda d: d.update(runs=["lost", "lost"])],
    "rejections-1": [lambda d: d["rejected"][0].update(reason="disliked")],
    "frozen-suite-1": [
        lambda d: d.update(calls=["lost"]), lambda d: d["calls"][0].pop("seen_digest"), lambda d: d.update(seed=-1),
        lambda d: d.update(stack=[f"part_{n}" for n in range(1001)]),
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
print("Every object of the suite and both plans agrees with an independent derivation.")
