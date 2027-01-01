#!/usr/bin/env python3
"""Derive every object behind the example suite, five example plans and two runs without the Rust code."""
import hashlib
import json
import re
import runpy
import sqlite3
import subprocess
from collections import Counter
from copy import deepcopy
from fractions import Fraction
from pathlib import Path

from jsonschema import Draft202012Validator as Validator
from referencing import Registry, Resource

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
    rows = {sha(path): ("link " + sha(text["link"]) if isinstance(text, dict) else "0 " + sha(text))
            for path, text in files.items()}
    return dict(format="tree-2", files=rows) if any(row.startswith("link ") for row in rows.values()) else rows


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
        id = self.keep({"schema_version": "1.0", **fields})
        self.keep(dict(schema_version="1.0", kind="manifest", producer="authored_1", created_ms=created_ms,
                       artifact_kind=fields["kind"], artifact_digest=id, inputs=inputs, blobs=blobs))
        return id

    def observe(self, calls, files, queries, seed):
        """One recorded driver call."""
        seen = self.keep(dict(format="observation-1", seen=dict(answers=answers(files, queries))))
        calls.append(dict(request_digest=digest([digest(tree(files)), queries, seed]), seen_digest=seen))
        return seen


def prepare(project, stack):
    """What discovery and preparation leave behind for a project with two archives,
    and a verifier for exactly that. `project` receives the Cargo.lock."""
    archives = {f"{name}.crate": name for name in ("rate-1.0.0", "zone-0.2.1")}
    lock = "version = 4\n"
    for name, version in (("rate", "1.0.0"), ("zone", "0.2.1")):
        lock += (f'\n[[package]]\nname = "{name}"\nversion = "{version}"\n'
                 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                 f'checksum = "{sha(archives[f"{name}-{version}.crate"])}"\n')
    project["Cargo.lock"] = lock
    exclusions = encode([sha("target")])
    inventory = dict(
        schema_version="1.0", kind="inventory", inventory_id="inventory_" + "e" * 32, stack=stack, vcs="git",
        source="commit", history="full", snapshot_digest=digest(tree(project)), exclusions_digest=sha(exclusions),
        context_index_digest=digest(sorted(map(sha, fixture["expected"]["context"]))))
    blobs = sorted([sha("discovery"), *(inventory[f"{part}_digest"] for part in ("snapshot", "exclusions", "context_index"))])
    manifest = dict(schema_version="1.0", kind="manifest", producer="preflight_3", created_ms=2,
                    artifact_kind="inventory", artifact_digest=digest(inventory), inputs=[], blobs=blobs)
    limits = dict(memory_bytes=512 << 20, scratch_bytes=256 << 20, tasks=1024, cpu_percent=100, timeout_seconds=30)
    record = dict(
        format="prepared-environment-1", platform="linux-x86_64", unpinned=["/usr"], limits=limits,
        manifest_digest=digest(manifest), snapshot_digest=digest(tree(project)), driver_digest=sha("preparation"),
        lockfiles={"Cargo.lock": sha(lock)}, tools={f"/tools/bin/{name}": dict(sha256=sha("tool"), bytes=4, executable=True) for name in ("cargo", "rustdoc")},
        recipe=dict(root="", argv=["/tools/bin/cargo", "build", "--frozen"], artifact="debug/parcel",
                    packages_digest=digest(tree(archives)), services_digest=None))
    verifier = dict(format="verifier-2", isolation="bubblewrap", prepared_digest=digest(record),
                    snapshot_digest=digest(tree(project)), script_digest=sha("verifier"), limits=limits,
                    question_timeout_seconds=2, probe="executable", regression=None)
    return dict(record=record, manifest=manifest, inventory=inventory, exclusions=exclusions, archives=archives,
                verifier=verifier)


def derive(fixture, request, prepared=None):
    """All objects, the plan digest and what a person has to review. The expected
    decisions were written by hand and are checked against the answers here."""
    objects, expected, project = Objects(), fixture["expected"], fixture["project"]
    stamp = {field: fixture[field] for field in ("namespace", "created_ms")}
    ms, driver, seed, calls = stamp["created_ms"], fixture.get("driver", sha("parcel-in-process-1")), 7, []
    # A synthetic project names itself so. A prepared one names where it came
    # from, its exact limits and a sandbox that can read the /usr of the host.
    origin, settings = dict(vcs="plain", source="fixture", history="none"), fixture["recipe"]
    resource, isolation, inline = "synthetic", "synthetic", {}
    if prepared:
        driver, settings = digest(prepared["verifier"]), {}
        origin = {field: prepared["inventory"][field] for field in origin}
        resource, isolation = "other", "restricted"
        inline = dict(verifier=prepared["verifier"], prepared=dict(
            record_digest=digest(prepared["record"]),
            packages={path: dict(exec=False, digest=objects.text(text)) for path, text in prepared["archives"].items()}))
        for part in ("manifest", "inventory"):
            objects.keep(prepared[part])

    def name(kind):
        return f"{kind}_{stamp['namespace']}"

    # The pinned project.
    stored = {}
    for path, text in project.items():
        if isinstance(text, dict):
            stored[path] = dict(link=objects.text(text["link"]))
        else:
            stored[path] = dict(exec=False, digest=objects.text(text))
    snapshot = objects.keep(tree(project))
    exclusions = objects.text(prepared["exclusions"] if prepared else "[]")
    context = objects.keep(sorted(map(sha, expected["context"])))
    inventory = objects.record(
        ms, [], [snapshot, exclusions, context], kind="inventory", inventory_id=name("inventory"),
        snapshot_digest=snapshot, stack=fixture["stack"], exclusions_digest=exclusions,
        context_index_digest=context, **origin)
    recipe = objects.keep(prepared["record"] if prepared else settings)
    health = objects.keep(dict(format="health-1", driver_digest=driver, tree_digest=digest(tree(project)),
                               runs=[objects.observe(calls, project, [], 0) for _ in range(2)]))
    environment = objects.record(
        ms, [inventory], [recipe, health], kind="environment", environment_id=name("environment"),
        inventory_id=name("inventory"), recipe_digest=recipe, image_digest=None, resource=resource,
        isolation=isolation, health_digest=health)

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
        format="frozen-suite-2" if inline or any("link" in row for row in stored.values()) else "frozen-suite-1",
        stamp=stamp, stack=fixture["stack"], recipe=settings, driver_digest=driver, **inline,
        files=stored, seed=seed, calls=calls,
        candidates=[case["candidate"] for case in cases.values()]))
    rejections = objects.keep(dict(format="rejections-1", index_digest=index, rejected=rejected))
    suite = objects.record(ms, validations, [rejections, index], kind="suite", suite_id=name("suite"),
                           entries=entries, rejections_digest=rejections)

    if request is None:
        return objects, suite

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
    # No original file, control or protected rule names an output directory.
    generated = dict(names=[".cache", ".dart_tool", ".git", ".gradle", ".hypothesis", ".mypy_cache",
                            ".next", ".nox", ".nuxt", ".parcel-cache", ".pytest_cache", ".ruff_cache",
                            ".svelte-kit", ".tox", ".turbo", ".venv",
                            "__pycache__", "build", "dist", "node_modules", "target", "venv"], source_dirs=[])
    rules = objects.keep(json.loads((SUITE / "activity/rules-2.json").read_text(), object_pairs_hook=unique))
    declaration = config.get("subscription")
    revision = "subscription-1" if declaration else "1.0"
    retries = declaration["max_retries"] if declaration else 0
    index = objects.keep(dict(format="locked-plan-3" if declaration else "locked-plan-2", suite_digest=suite, components=fixture["components"],
                              request=request, calls=calls, generated_dirs=generated, activity_rules_digest=rules))
    policy = dict(
        format="plan-policy-1", approvals=[], config=config, portable=portable, order="order-1", seed=request["seed"],
        timeout="equal_deadline", holdout=None, max_retries=0, resource=resource, matched_blockers=unknown,
        index_digest=index)
    if declaration:
        attempts = len(kept) * len(arms) * config["repetitions"] * (1 + retries)
        policy.update(format="plan-policy-2", max_retries=retries,
                      max_attempts=attempts, max_calls=attempts * declaration["calls_per_attempt"])
    preflight = dict(format="preflight-1", driver_digest=driver, seed=seed, excluded=excluded,
                     coverage=[dict(stratum=stratum, **coverage[stratum]) for stratum in sorted(coverage)])
    workflow, policy_digest, preflight_digest = map(
        objects.keep, (dict(format="workflow-1", workflow="solo"), policy, preflight))
    profiles = [dict(
        format="profile-2" if "CLAUDE.md" in starts[arm] else "profile-1",
        arm_id=arm, source_digest=digest(tree(starts[arm])),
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
        request["stamp"]["created_ms"], [suite], [policy_digest, index, preflight_digest, workflow, rules, *digests],
        kind="plan", plan_id=f"plan_{request['stamp']['namespace']}", suite_id=name("suite"),
        schema_version=revision, protocol=revision,
        reducer="paired-subscription-1" if declaration else "paired-1", design="tasks", purpose="pilot", primary=primary, arms=[dict(
            arm_id=arm, profile="ablation" if arm == "portable_current" else p,
            treatment="other" if arm == "portable_current" else "none", expected=identity, profile_digest=profile,
            workflow_digest=workflow, isolation=isolation) for (arm, p), profile in zip(arms.items(), digests)],
        tasks=tasks, repetitions=config["repetitions"], schedule=schedule, budget="deadline",
        cell_limit=1000 * config["timeout_seconds"], global_usd_micros=config["max_spend_usd_micros"],
        timeout_seconds=config["timeout_seconds"],
        max_workers=config["max_workers"], max_retries=retries, fail_on_new_regression=config["fail_on_new_regression"],
        policy_digest=policy_digest, preflight_digest=preflight_digest)
    # Every task in every arm and repetition, exactly once.
    cells = {(c["task_id"], c["arm_id"], c["repetition"]) for c in schedule}
    assert len(schedule) == len(cells) == len(kept) * len(arms) * config["repetitions"] > 0
    return objects, plan, dict(
        plan_digest=plan, suite_digest=suite, stamp=request["stamp"], expected=identity, primary=primary, tasks=tasks,
        cells=len(schedule), policy=policy, preflight=preflight, profiles=profiles, rejected=rejected,
        generated_dirs=generated, activity_rules_digest=rules)


def keep_work(found, row, project):
    """Store the answer and the edit of a trial, and say which tree to grade."""
    answer = None if row["answer"] is None else found.text(row["answer"])
    if row["changes"] is None:
        return answer, None, [], None
    expected = row["expected"]
    files = {path: change and f"{int(change['exec'])} {found.text(change['data'])}"
             for path, change in row["changes"].items()}
    # Graded on the whole project, whatever this arm started with.
    whole = {path: f"0 {sha(text)}" for path, text in project.items()}
    whole.update((path, entry) for path, entry in files.items() if path not in expected["managed"])
    result = None
    if not expected["protected"] and not expected["marked"]:
        result = digest({sha(path): entry for path, entry in whole.items() if entry})
    blobs = sorted({entry.split()[1] for entry in files.values() if entry})
    return answer, found.keep(dict(format="edit-1", files=files)), blobs, result


def keep_capture(found, ms, parents, blobs, names, arm, project):
    """The record of a stopped worker. The parents are attempt, plan and suite,
    and the first two blobs are the edit and the evidence."""
    return found.record(
        ms, parents, blobs, kind="capture", **names, plan_digest=parents[1], suite_digest=parents[2],
        snapshot_digest=digest(tree(project)), profile_digest=arm["profile_digest"],
        applied_tree_digest=arm["start"], patch_digest=blobs[0], cleanup_digest=blobs[1], stopped=True)


def derive_run(fixture, plan, plan_objects, setup):
    """The records of a run of one plan. Which paths an edit may not touch, or
    shares with the difference between two arms, was worked out by hand."""
    record, project = json.loads(plan_objects[plan]), fixture["project"]
    stamp, objects, ms = setup["stamp"], Objects(), setup["stamp"]["created_ms"]
    suite, = (id for id, text in plan_objects.items() if text.startswith('{') and
              json.loads(text).get("kind") == "suite")
    run = f"run_{stamp['namespace']}"
    root = objects.keep(dict(format="run-setup-2", plan_digest=plan, setup=setup))
    parent = objects.record(ms, [plan], [root], kind="run", run_id=run, plan_id=record["plan_id"], plan_digest=plan,
                            started_ms=ms)

    def missing(reason):
        return dict(value=None, reason=reason)

    trials = []
    for row in fixture["trials"]:
        found, expected, cell = Objects(), row["expected"], row["place"]
        arm, = (arm for arm in record["arms"] if arm["arm_id"] == cell["arm_id"])
        start = json.loads(plan_objects[arm["profile_digest"]])["source_digest"]
        answer, edit_digest, blobs, result = keep_work(found, row, project)
        pause_reason = None
        if row["duration_ms"] is None:
            pause_reason = "not_applicable" if row["end"] == "not_started" else "coordinator_lost"
        else:
            assert 0 <= row["paused_ms"] <= row["duration_ms"]
        # The first worker left a four-byte object and an eleven-byte link.
        paths = {"src/build": dict(files=1, bytes=4)} if not trials else {}
        caches = {".tox": dict(files=1, bytes=11)} if not trials else {}
        rows = [*paths.values(), *caches.values()]
        totals = dict(files=sum(r["files"] for r in rows), bytes=sum(r["bytes"] for r in rows),
                      folders=dict(paths=paths, caches=caches, unlisted=0))
        omitted = {"omitted": totals} if edit_digest else {"omitted_reason": "no_capture"}
        evidence = found.keep(dict(
            format="trial-2", setup_digest=root, attempt=row["attempt"], cell=record["schedule"].index(cell),
            end=row["end"], detail=row["detail"], duration_ms=row["duration_ms"], operations=row["operations"],
            paused_ms=row["paused_ms"], pause_reason=pause_reason,
            answer_digest=answer, edit_digest=edit_digest, exit_code=row["exit_code"], oom_kills=row["oom_kills"],
            proof="emptied", **omitted,
            **{field: expected[field] for field in ("protected", "managed", "marked")}))
        names = dict(run_id=run, attempt_id=f"attempt_{row['attempt']}", lease_id=f"lease_{row['attempt']}")
        duration = dict(value=row["duration_ms"], reason=None)
        if row["duration_ms"] is None:
            duration = missing("not_applicable" if row["end"] == "not_started" else "missing")
        unknown = missing("unsupported")
        attempt = found.record(
            ms, [parent], [evidence, *filter(None, [answer])], kind="attempt", **names, cell=cell, retry_of=None,
            phase=expected["phase"], provenance="unknown", observed_controls_digest=None, evidence_digest=evidence,
            observed=dict.fromkeys(["model_id", "model_release", "harness_id", "harness_version", "effort"]),
            usage=dict(dict.fromkeys(["input_tokens", "cached_input_tokens", "output_tokens", "reasoning_tokens",
                                      "compute_ms", "peak_rss_bytes"], unknown),
                       cost_usd_micros=missing("not_applicable"), duration_ms=duration, basis="synthetic",
                       price_version=None),
            context=dict.fromkeys(["supplied_tokens", "loaded_tokens", "skills_available", "skills_activated",
                                   "memory_reads", "tool_calls", "child_count"], unknown))
        capture = None
        if edit_digest:
            capture = keep_capture(found, ms, [attempt, plan, suite], [edit_digest, evidence, *blobs], names,
                                   dict(arm, start=start), project)
        trials.append(dict(attempt=attempt, capture=capture, result=result, objects=dict(found)))
    place = dict(task_id="heavy", arm_id="bare", repetition=3)
    assert place in record["schedule"] and all(row["place"] != place for row in fixture["trials"])
    unused, zero, na = Objects(), dict(value=0, reason=None), missing("not_applicable")
    cell = unused.record(ms, [parent], [], kind="cell", run_id=run, cell=place, attempt_ids=[], grade_id=None,
                         outcome=dict(status="unrun", strict_pass=None, reason="cancelled", regression="unknown",
                                      drift="unknown"),
                         usage=dict(input_tokens=zero, cached_input_tokens=zero, output_tokens=zero,
                                    reasoning_tokens=zero, cost_usd_micros=zero, duration_ms=na,
                                    compute_ms=na, peak_rss_bytes=na, basis="synthetic", price_version=None))
    return dict(digest=root, setup=setup, trials=trials, objects=dict(objects), unrun=dict(digest=cell, objects=unused))


def subscription_run(bundle, setup, fixture, waits):
    """Two attempts on the first place, with one reset in between. Then two that
    ran out of time while the model was busy, after these waits. The last worker
    had finished its edit before the reply to its last request was there."""
    plan = bundle["plan_digest"]
    record = json.loads(bundle["objects"][plan])
    # Only a plan with this number gives back what an attempt had to wait.
    config = json.loads(bundle["objects"][record["policy_digest"]])["config"]
    back = 1000 * config["subscription"].get("provider_wait_seconds", 0)
    waits = [1000, 0, *waits, 0]
    setup = deepcopy(setup)
    setup["limits"]["inference"].update(requests=3, units=3)
    run = "run_" + setup["stamp"]["namespace"]
    objects, ms = Objects(), setup["stamp"]["created_ms"]
    root = objects.keep(dict(format="run-setup-3", plan_digest=plan, setup=setup))
    parent = objects.record(ms, [plan], [root], kind="run", run_id=run, plan_id=record["plan_id"],
                            plan_digest=plan, started_ms=ms)
    trials = []

    def known(value):
        return dict(value=value, reason=None)

    na, unknown = (dict(value=None, reason=r) for r in ("not_applicable", "unsupported"))
    tokens = ["input_tokens", "cached_input_tokens", "output_tokens", "reasoning_tokens"]
    accepted = dict(outcome="accepted", model=known("model"), quota_units=known(1), input_tokens=known(8),
                    output_tokens=known(4), reasoning_tokens=unknown, cached_input_tokens=unknown, summary=False)
    refused = dict(dict.fromkeys(tokens, na), outcome="refused", model=na, quota_units=known(0))
    calls = [[dict(refused, operation="a" * 64), dict(accepted, operation="b" * 64),
              dict(refused, operation="c" * 64)],
             [dict(accepted, operation="d" * 64), dict(accepted, operation="e" * 64, summary=True)]]
    # The reply to the last request never got complete.
    lost = dict(value=None, reason="missing")
    early = dict(accepted, model=unknown, output_tokens=unknown)
    del early["summary"]  # As in a record of an earlier version.
    late = dict(dict.fromkeys(tokens, lost), outcome="uncertain", model=lost, quota_units=lost)
    calls += [[dict(early, operation=a * 64), dict(late, operation=b * 64)] for a, b in ("34", "56", "89")]
    # The same request was sent again after its first reply broke off.
    calls[3].insert(1, dict(late, outcome="broken", operation="7" * 64))
    limits = [record["cell_limit"] + min(wait, back) for wait in waits]
    known_tokens = [(known(8), known(4)), (known(16), known(8)), *[(dict(lost, reason="partial"), lost)] * 3]
    # The last worker adds the missing band. Nobody gave it a file to manage.
    band = 'UPTO(5, "4")\nUPTO(20, "9")\nUPTO(30, "15")\n'
    finished = dict(answer="done", changes={"src/rates.def": dict(exec=False, data=band)},
                    expected=dict(protected=[], managed=[], marked=None, phase="collected"))
    nothing = dict(answer=None, changes=None, expected=dict(phase="failed"))
    suite, = (id for id, text in bundle["objects"].items() if text.startswith('{') and
              json.loads(text).get("kind") == "suite")
    for ordinal, rows in enumerate(calls):
        repeat, late = ordinal == 1, ordinal > 1
        found, duration = Objects(), [2000, 3000, limits[2] + 20000, limits[3], 2500][ordinal]
        name = "12569"[ordinal] * 32
        answer, edit_digest, blobs, tested = keep_work(found, nothing if ordinal < 4 else finished, fixture["project"])
        retry = "1" * 32 if repeat else None
        place = max(0, ordinal - 1)
        observed = dict.fromkeys(["harness_build_digest", "settings_digest", "model_id", "model_release", "effort"],
                                 unknown)
        evidence = found.keep(dict(
            format="trial-3", setup_digest=root, attempt=name, cell=place,
            end=["interrupted", "exited", "timeout", "timeout", "collected"][ordinal],
            detail=None, duration_ms=duration, paused_ms=0, pause_reason=None, answer_digest=answer,
            edit_digest=edit_digest, exit_code=1 if repeat else None, oom_kills=0,
            refused_processes=[0, 3, None, 0, 2][ordinal], proof="emptied", protected=[], managed=[], marked=None,
            **(dict(omitted=dict(files=0, bytes=0, folders=dict(paths={}, caches={}, unlisted=0)))
               if edit_digest else dict(omitted_reason="no_capture")),
            window_digest=("8" if ordinal else "7") * 64, retry_of=retry,
            gap_ms=known(60000) if repeat else na, allowance_wait_ms=known(waits[ordinal]),
            provider_limit=None if ordinal else "allowance", observed=observed, calls=rows))
        # Only the accepted calls used tokens. No call reported the subsets.
        # Nobody knows what an open call or one with a broken reply used.
        used, written = known_tokens[ordinal]
        subset = lost if late else unknown
        usage = dict(input_tokens=used, output_tokens=written, reasoning_tokens=subset, cached_input_tokens=subset)
        names = dict(run_id=run, attempt_id="attempt_" + name, lease_id="lease_" + name)
        attempt = found.record(
            ms, [parent], [evidence, *filter(None, [answer])], kind="attempt", **names,
            cell=record["schedule"][place], retry_of="attempt_" + retry if repeat else None,
            phase=["uncertain", "failed", "failed", "failed", "collected"][ordinal], provenance="unknown", observed_controls_digest=None,
            evidence_digest=evidence,
            observed=dict.fromkeys(["model_id", "model_release", "harness_id", "harness_version", "effort"]),
            usage=dict(usage, cost_usd_micros=unknown, duration_ms=known(duration), basis="subscription",
                       price_version=None, compute_ms=unknown, peak_rss_bytes=unknown),
            context=dict.fromkeys(["supplied_tokens", "loaded_tokens", "skills_available", "skills_activated",
                                   "memory_reads", "tool_calls", "child_count"], unknown))
        capture = None
        if edit_digest:
            arm, = (arm for arm in record["arms"] if arm["arm_id"] == record["schedule"][place]["arm_id"])
            start = json.loads(bundle["objects"][arm["profile_digest"]])["source_digest"]
            capture = keep_capture(found, ms, [attempt, plan, suite], [edit_digest, evidence, *blobs], names,
                                   dict(arm, start=start), fixture["project"])
        trials.append(dict(attempt=attempt, objects=found, capture=capture, result=tested))
    result = dict(digest=root, setup=setup, trials=trials, objects=objects)
    place = record["schedule"][0]
    rows = [dict(attempt="1" * 32, place=place, end="interrupted", provider_limit="allowance"),
            dict(attempt="2" * 32, place=place, end="exited", expected=dict(phase="failed")),
            *(dict(attempt=name * 32, place=record["schedule"][cell], end="timeout", excused=waits[cell + 1] > back,
                   expected=dict(phase="failed")) for name, cell in [("5", 1), ("6", 2)]),
            dict(finished, attempt="9" * 32, place=record["schedule"][3], end="collected")]
    derive_grades(dict(fixture, trials=rows), result, regrade=False)
    # By hand: the 1 s wait is inside the first 2 s. Then 60 s away, then 3 s.
    # The grade on the second attempt closes exactly one place in 5 s.
    parents = [id for t in trials[:2] for id in (t["attempt"], t["grades"][0]["digest"])]
    grade = trials[1]["grades"][0]
    selected = json.loads(grade["objects"][grade["digest"]])
    cells = Objects()
    cell = cells.record(ms, parents, [], kind="cell", run_id=run, cell=place, grade_id=selected["grade_id"],
                        attempt_ids=["attempt_" + row["attempt"] for row in rows[:2]],
                        outcome=dict(status="fail", strict_pass=False, reason="abandoned",
                                     regression="unknown", drift="unknown"),
                        usage=dict(input_tokens=known(24), output_tokens=known(12), reasoning_tokens=unknown,
                                   cached_input_tokens=unknown, cost_usd_micros=unknown,
                                   duration_ms=known(5000), basis="subscription", price_version=None,
                                   compute_ms=unknown, peak_rss_bytes=unknown))
    result["combined"] = dict(digest=cell, objects=cells)
    return result


def subscription_journal(run):
    """Feed independently derived trials to the private journal in dispatch order."""
    def fresh():
        db = sqlite3.connect(":memory:", isolation_level=None)
        db.executescript("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA recursive_triggers=ON;")
        # Version 4 is another way to go on after version 3.
        for version in (1, 2, 3, 5):
            db.executescript((ROOT / f"crates/bench-cli/src/trial/v{version}.sql").read_text())
        return db

    db = fresh()
    assert db.execute("PRAGMA user_version").fetchone() == (5,)

    def store(objects):
        db.executemany("INSERT INTO object VALUES(?,?)", [(id, txt.encode()) for id, txt in objects.items()])

    def next_turn():
        return db.execute("SELECT cell,retry_of FROM next_turn").fetchall()

    def blocked(statement, params=()):
        try:
            db.execute(statement, params)
        except sqlite3.IntegrityError:
            return
        raise AssertionError(f"journal accepted {statement}")

    store(run["objects"])
    db.execute("INSERT INTO run VALUES(1,?,1,0)", [run["digest"]])
    lease = "INSERT INTO lease VALUES(?,?,?,?,?)"
    launch = "INSERT INTO launch VALUES(?,?)"
    result = "INSERT INTO result VALUES(?,?,?,?,?,?)"
    operation = "INSERT INTO operation VALUES(?,?)"
    receipt = "INSERT INTO provider_call VALUES(?,?)"
    assert next_turn() == [(0, None)]
    for ordinal, trial in enumerate(run["trials"][:2]):
        store(trial["objects"])
        attempt = json.loads(trial["objects"][trial["attempt"]])
        row = json.loads(trial["objects"][attempt["evidence_digest"]])
        name, window = row["attempt"], row["window_digest"]
        if ordinal:
            assert next_turn() == [(0, "1" * 32)], "lost the repeat"
            blocked(lease, [name, 1, "boot", window, row["retry_of"]])
            blocked(lease, [name, 1, "boot", window, None])
            blocked(lease, [name, 0, "boot", window, None])
            blocked(lease, [name, 0, "boot", "7" * 64, row["retry_of"]])
            # A preparation stopped before launch leaves the repeat available.
            pending = "3" * 32
            key = sha("not started")
            store({key: "not started"})
            db.execute(lease, [pending, 0, "boot", window, row["retry_of"]])
            blocked(result, [pending, key, None, 0, 42, None])
            db.execute(result, [pending, key, None, 0, None, None])
            blocked(launch, [0, pending])
            assert next_turn() == [(0, "1" * 32)], "lost the repeat"
        db.execute(lease, [name, 0, "boot", window, row["retry_of"]])
        blocked(lease, ["f" * 32, 0, "boot", window, row["retry_of"]])
        blocked(result, [name, trial["attempt"], None, 1, 0, None])
        blocked(launch, [1, name])
        db.execute(launch, [0, name])
        blocked(launch, [0, name])
        blocked("DELETE FROM launch WHERE attempt=?", [name])
        blocked(result, [name, trial["attempt"], None, 0, None, None])
        blocked(result, [name, trial["attempt"], None, 1, None, "rate"])
        blocked(result, [name, trial["attempt"], None, 1, 42, "timeout"])
        blocked(result, [name, trial["attempt"], run["digest"], 1, 42, "rate"])
        blocked(result, [name, trial["attempt"], None, 0, 42, None])
        for call in row["calls"]:
            db.execute(operation, [call["operation"], name])
            blocked(operation, ["0" * 64, name])
            db.execute(receipt, [call["operation"], encode(call).encode()])
        blocked(result, [name, trial["attempt"], None, 0, None, None])
        if ordinal:
            db.execute("SAVEPOINT another_limit")
            db.execute(result, [name, trial["attempt"], None, 1, 65000, "rate"])
            assert next_turn() == [(1, None)], "unexpected third launch"
            db.execute("ROLLBACK TO another_limit")
            db.execute("RELEASE another_limit")
        else:
            # A rate pause can end in this window. Exhaustion below cannot.
            db.execute("SAVEPOINT rate_pause")
            db.execute(result, [name, trial["attempt"], None, 1, 2000, "rate"])
            try:
                db.execute(lease, ["2" * 32, 0, "boot", window, name])
            except sqlite3.IntegrityError as error:
                raise AssertionError("a rate pause blocked a repeat in the same window") from error
            db.execute("ROLLBACK TO rate_pause")
            db.execute("RELEASE rate_pause")
        db.execute(result, [name, trial["attempt"], None, 1, 65000 if ordinal else 2000, row["provider_limit"]])
        blocked(operation, ["0" * 64, name])
    assert next_turn() == [(1, None)], "unexpected third launch"
    blocked(lease, ["f" * 32, 0, "boot", "9" * 64, "2" * 32])
    # Loss after writing the intent. Late receipts cannot change the decision.
    pending = "4" * 32
    key = sha("lost")
    store({key: "lost"})
    db.execute(lease, [pending, 1, "boot", "8" * 64, None])
    db.execute(launch, [1, pending])
    # Even loss before the first request consumes the launch.
    db.execute("SAVEPOINT launched")
    db.execute(result, [pending, key, None, 1, None, None])
    assert next_turn() == [(2, None)], "reused a recorded launch"
    db.execute("ROLLBACK TO launched")
    db.execute("RELEASE launched")
    db.execute(operation, ["0" * 64, pending])
    blocked(result, [pending, key, None, 1, 1234, "rate"])
    db.execute(result, [pending, key, None, 1, None, None])
    blocked(receipt, ["0" * 64, b"late"])
    assert next_turn() == [(2, None)]
    for table in ("result", "lease", "launch", "provider_call"):
        blocked(f"DELETE FROM {table}")
        blocked(f"UPDATE {table} SET rowid=rowid")
    # A run with no retry budget advances after the original interruption.
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    db.close()
    db = fresh()
    store(run["objects"])
    store(run["trials"][0]["objects"])
    db.execute("INSERT INTO run VALUES(1,?,0,0)", [run["digest"]])
    db.execute(lease, ["1" * 32, 0, "boot", "7" * 64, None])
    db.execute(launch, [0, "1" * 32])
    db.execute(result, ["1" * 32, run["trials"][0]["attempt"], None, 1, 2000, "rate"])
    assert next_turn() == [(1, None)], "ignored the zero repeat budget"
    db.close()


def derive_grades(fixture, run, regrade=True, pin=None):
    """Repeat the controls in a new namespace. Grade each started trial. The
    pinned verifier names a package for each project that does not build."""
    checked = deepcopy(fixture)
    driver = digest(pin) if pin else sha("parcel-in-process-1")
    checked["driver"] = driver
    checked.update(namespace="c" * 32, created_ms=4)
    for case in checked["cases"]:
        for parent in ("inventory", "environment"):
            case["candidate"][f"{parent}_id"] = f"{parent}_{checked['namespace']}"
    controls, suite = derive(checked, None)
    cases = {case["candidate"]["task_id"]: case for case in fixture["cases"]}
    for row, trial in zip(fixture["trials"], run["trials"], strict=True):
        trial["grades"] = []
        if row["end"] == "not_started":
            continue
        objects, calls, checks = Objects(controls), [], []
        parent = trial["capture"] or trial["attempt"]
        regression, completion = "unknown", None
        broken = False
        if trial["result"]:
            case = cases[row["place"]["task_id"]]
            candidate, oracle = case["candidate"], case["oracle"]["checks"]
            queries = [dict(check_id=c["check_id"], input=c["input"]) for c in oracle]
            files = dict(fixture["project"])
            for path, change in row["changes"].items():
                if path not in row["expected"]["managed"]:
                    files[path] = change["data"]
            broken = files["src/rates.def"].startswith("#error")
            if broken:
                original_tree = digest(tree(fixture["project"]))
                seen = objects.keep(dict(format="observation-2", seen=dict(unresolved="spare-part")) if pin
                                    else dict(format="observation-1", seen="broken"))
                base = objects.keep(dict(format="observation-1", seen=dict(answers=answers(fixture["project"], queries))))
                calls = [dict(request_digest=digest([project, queries, 7]), seen_digest=observation)
                         for project, observation in [(trial["result"], seen), (original_tree, base)] * 2]
                reason = "build_break"
            else:
                for _ in range(2):
                    seen = objects.keep(dict(format="observation-1", seen=dict(answers=answers(files, queries))))
                    calls.append(dict(request_digest=digest([trial["result"], queries, 7]), seen_digest=seen))
                wrong = {name for (name, text), check in zip(answers(files, queries), oracle, strict=True)
                         if text != check["expected"]}
                checks = [dict(check_id=c["check_id"], assurance="external" if pin else "synthetic",
                               result="fail" if c["check_id"] in wrong else "pass") for c in oracle]
                required = candidate["requirements"]
                met = [r for r in required if wrong.isdisjoint(r["checks"])]
                completion = round(Fraction(1_000_000 * sum(r["weight"] for r in met), sum(r["weight"] for r in required)))
                regression = "none" if wrong.isdisjoint(candidate["regression_checks"]) else "major"
                reason = "verified" if all(r in met or not r["mandatory"] for r in required) else "requirement"
                if regression == "major":
                    reason = "regression"
        elif row.get("provider_limit") or row.get("excused"):
            reason = "infra"
        elif row["expected"]["phase"] == "failed":
            reason = "task_timeout" if row["end"] == "timeout" else "abandoned"
        else:
            reason = "uncertain"
        status = {"verified": "pass", "uncertain": "invalid", "infra": "invalid"}.get(reason, "fail")
        outcome = dict(status=status, strict_pass={"pass": True, "fail": False}.get(status),
                       reason=reason, regression=regression, drift="unknown")
        parents = [parent, suite]
        for original in ([False, True] if regrade else [False]):
            stored = Objects(objects)
            if original and broken:
                stored = Objects(controls)
                calls = None
                outcome = dict(status="invalid", strict_pass=None, reason="grader", regression="unknown", drift="unknown")
            form = f"isolated-grade-evidence-{2 if broken else 1}" if pin else "grade-evidence-1"
            evidence = stored.keep(dict(format=form, attempt_digest=trial["attempt"],
                                        recheck_digest=suite, original_digest=parents[-1] if original else None,
                                        calls=calls))
            grade = stored.record(
                4, parents, [evidence, *([stored.keep(pin)] if pin else [])], kind="grade", grade_id="grade_" + evidence[:32],
                run_id="run_" + run["setup"]["stamp"]["namespace"], attempt_id="attempt_" + row["attempt"],
                capture_digest=trial["capture"], verifier_digest=driver,
                build=False if broken and not original else (True if checks else None),
                checks=[dict(c, evidence_digest=evidence) for c in checks],
                adjudication_digest=None if checks else evidence, outcome=outcome, completion_ppm=completion)
            item = json.loads(trial["objects"][trial["attempt"]])
            cells = Objects()
            cell = cells.record(4, [trial["attempt"], grade], [], kind="cell", run_id=item["run_id"],
                                cell=row["place"], attempt_ids=[item["attempt_id"]], grade_id="grade_" + evidence[:32],
                                outcome=outcome, usage=item["usage"])
            trial["grades"].append(dict(digest=grade, objects=stored, cell=dict(digest=cell, objects=cells)))
            parents.append(grade)


frozen = validator(ROOT / "plan/m0/schemas/local.schema.json")
registry = Registry().with_resource("urn:mfb:local:1.0", Resource.from_contents(frozen.schema))
subscription_record = Validator(validator(SUITE / "subscription-plan.schema.json").schema, registry=registry)
private = validator(SUITE / "schema.json")
assert private.schema["$defs"]["trial3"]["properties"]["calls"]["maxItems"] == 4 * 10000 + 4096, "trial row limit"
snapshots = validator(ROOT / "crates/bench-cli/src/preflight/schema.json")
records = validator(SUITE / "prepared/schema.json")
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


def check(bundle, fixture, request, prepared=None):
    objects, plan, review = derive(fixture, request, prepared)
    # Later documents name earlier ones, so the first difference is the cause.
    for id, text in objects.items():
        assert bundle["objects"].get(id) == text, f"Rust did not store {text}"
    assert bundle["objects"].keys() == objects.keys(), "Rust stored something else"
    assert (bundle["plan_digest"], bundle["review"]) == (plan, review)

    manifests = validate(objects)
    # Everything is reachable from the plan digest, and nothing is missing.
    reached, queue = set(), [plan]
    while queue:
        if (id := queue.pop()) not in reached:
            reached.add(id)
            queue += [manifests[id]] if id in manifests else []
            queue += objects.keys() & set(re.findall(r"\b[0-9a-f]{64}\b", objects[id]))
    assert reached == objects.keys()
    return review["suite_digest"]


def validate(objects):
    """Check every document against its schema, and return the manifest of each record."""
    documents = {id: json.loads(text) for id, text in objects.items() if text.startswith('{"')}
    manifests = {}
    for id, value in documents.items():
        if value.get("schema_version") == "subscription-1":
            subscription_record.validate(value)
            assert not frozen.is_valid(value)
            for change in [dict(global_usd_micros=0), dict(reducer="paired-1"), dict(max_retries=2),
                           dict(protocol="1.0"), dict(schema_version="1.0"), dict(max_workers=2)]:
                assert not subscription_record.is_valid({**value, **change})
        elif "kind" in value:
            frozen.validate(value)
        if value.get("format") == "activity-rules-2":
            validator(SUITE / "activity/schema.json").validate(value)
        elif value.get("format") == "tree-2":
            snapshots.validate(value)
        elif value.get("format") == "prepared-environment-1":
            records.validate(value)
        elif "format" in value:
            private.validate(value)
            samples.setdefault(value["format"], value)
        if value.get("kind") == "manifest":
            manifests[value["artifact_digest"]] = id
    return manifests


portable = check(bundles["portable"], fixture, dict(request, config=dict(request["config"], repetitions=3)))
declaration = dict(billing="subscription", provider_digest=sha("provider"), account_digest=sha("account"),
                   destination_digest=sha("destination"), harness_build_digest=sha("worker"),
                   settings_digest=sha("settings"), repository="none", calls_per_attempt=3, max_retries=1,
                   provider_wait_seconds=600)
subscription_request = dict(request, expected=dict(request["expected"], effort="low"),
                            config=dict(request["config"], config_version="subscription-1",
                                        max_spend_usd_micros=None, subscription=declaration))
assert check(bundles["subscription"], fixture, subscription_request) == portable
# Earlier versions did not give back what an attempt had to wait for its provider.
earlier = deepcopy(subscription_request)
del earlier["config"]["subscription"]["provider_wait_seconds"]
assert check(bundles["earlier"], fixture, earlier) == portable
# A model without levels of effort. The provider decides, so nothing may claim a match.
unset = dict(subscription_request, expected=dict(subscription_request["expected"], effort=None))
assert check(bundles["unset_effort"], fixture, unset) == portable
assert "expected.effort" in bundles["unset_effort"]["review"]["policy"]["matched_blockers"]
assert "expected.effort" not in bundles["subscription"]["review"]["policy"]["matched_blockers"]
# The same project after its owner decided that nothing blocked matters.
settled = deepcopy(fixture)
for row in settled["components"]["components"]:
    row["material"] &= row["component_id"] not in fixture["expected"]["missing"]
full = dict(request["config"], profiles=["ordinary", "current"], repetitions=2)
assert check(bundles["full"], settled, dict(request, config=full, portable=False)) == portable

# An alias of the project instructions. Its name belongs to the same owner
# and appears only in the current arm. Its target text is a separate object.
linked = deepcopy(fixture)
linked["project"]["CLAUDE.md"] = dict(link="./AGENTS.md")
linked["expected"]["context"].append("CLAUDE.md")
linked["expected"]["source"]["current"].append("CLAUDE.md")
linked["components"]["components"][2]["paths"].append("CLAUDE.md")
assert check(bundles["linked"], linked, request) != portable

# The same project after discovery and preparation. The suite names the approved
# build, and neither its records nor its plan call the project synthetic.
real = deepcopy(fixture)
parts = prepare(real["project"], real["stack"])
for arm in PROFILES:
    real["expected"]["source"][arm].append("Cargo.lock")
assert check(bundles["prepared"], real, request, parts) != portable
frozen_with, = (json.loads(text) for text in bundles["prepared"]["objects"].values()
                if text.startswith('{"') and json.loads(text).get("format") == "frozen-suite-2")
for change in [
    lambda d: d.update(format="frozen-suite-1"), lambda d: d.update(prepared=None), lambda d: d.pop("verifier"),
    lambda d: d.update(recipe={"profile": "release"}), lambda d: d["prepared"].pop("record_digest"),
    lambda d: d["prepared"].update(service="0" * 64), lambda d: d["prepared"].update(packages={}),
    lambda d: d["prepared"].update(packages=None), lambda d: d["prepared"]["packages"]["rate-1.0.0.crate"].update(exec=True),
    lambda d: d["prepared"]["packages"].update({"rate-1.0.0.crate": dict(link="0" * 64)}),
    lambda d: d["prepared"]["packages"].update({"../rate-1.0.0.crate": dict(exec=False, digest="0" * 64)}),
]:
    document = deepcopy(frozen_with)
    change(document)
    assert not private.is_valid(document), document["prepared"]
del frozen_with["prepared"]["packages"]
private.validate(frozen_with)

# A run of the first plan. Its setup stands for a sandbox and a worker that do not exist.
bundle = bundles["run"]
setup = dict(
    stamp=dict(namespace="d" * 32, created_ms=3), worker_digest=sha("worker"), sandbox_digest=sha("sandbox"),
    limits=dict(memory_bytes=1 << 28, project_bytes=1 << 26, home_bytes=1 << 24, scratch_bytes=1 << 24,
                cpu_percent=100, tasks=32, inference=dict(requests=10000, units=10000, units_per_request=1)))
run = derive_run(fixture, bundles["portable"]["plan_digest"], bundles["portable"]["objects"], setup)
derive_grades(fixture, run)
validate(run["unrun"]["objects"])
for trial, stored in zip(run["trials"], bundle["trials"], strict=True):
    for grade, actual in zip(trial["grades"], stored["grades"], strict=True):
        validate(grade["objects"])
        validate(grade["cell"]["objects"])
        assert grade["cell"] == actual["cell"], "Cell or manifest differs"
        for id, text in grade["objects"].items():
            assert actual["objects"].get(id) == text, f"Rust did not store {text}"
for part in [run, *run["trials"]]:
    validate(part["objects"])
for part, stored in zip([run, *run["trials"]], [bundle, *bundle["trials"]], strict=True):
    for id, text in part["objects"].items():
        assert stored["objects"].get(id) == text, f"Rust did not store {text}"
assert bundle == run

pin = dict(format="verifier-1", recipe="parcel", script_digest="a" * 64, toolchain_digest="b" * 64,
           isolation="bubblewrap", memory_bytes=256 << 20, tasks=32, cpu_percent=100, timeout_seconds=60)
derive_grades(fixture, run, regrade=False, pin=pin)
pinned = [grade for trial in run["trials"] for grade in trial["grades"]]
named = 0
for grade, actual in zip(pinned, bundles["pinned"], strict=True):
    validate(grade["objects"])
    validate(grade["cell"]["objects"])
    for id, text in grade["objects"].items():
        assert actual["objects"].get(id) == text, f"Rust did not store {text}"
    explanation = actual.pop("explanation")
    assert actual == grade
    broken = json.loads(grade["objects"][grade["digest"]])["outcome"]["reason"] == "build_break"
    assert ("`spare-part`" in explanation) if broken else explanation is None, "only a broken build has a reason"
    named += broken
assert named, "an example with a reason"

subscribed = subscription_run(bundles["subscription"], setup, fixture, [600_000, 600_001])
earlier = subscription_run(bundles["earlier"], setup, fixture, [0, 1000])


def is_valid(document):
    """A schema cannot say that nothing follows an open call."""
    calls = document.get("calls") if document.get("format") == "trial-3" else None
    return private.is_valid(document) and all(c["outcome"] != "uncertain" for c in (calls or [])[:-1])


# Whether the last call was paid is open. The model was too slow either way, and
# a worker that had finished did not need the reply any more.
for trial, end in zip(subscribed["trials"][2:], ["timeout", "timeout", "collected"], strict=True):
    late = json.loads(trial["objects"][json.loads(trial["objects"][trial["attempt"]])["evidence_digest"]])
    assert late["end"] == end and late["calls"][-1]["outcome"] == "uncertain"
    assert is_valid(late), f"An open call has to allow {end}"
    assert not is_valid(dict(late, calls=late["calls"][::-1])), f"{end} accepted a call after an open one"
    assert not is_valid(dict(late, calls=late["calls"][-1:] * 2)), f"{end} accepted two open calls"
unusable = dict(late, end="unusable", edit_digest=None, omitted_reason="no_capture")
del unusable["omitted"]
assert is_valid(unusable), "An edit that nobody can store is the worker's own as well"
for derived, actual in [(subscribed, bundles["subscription_run"]), (earlier, bundles["earlier_run"])]:
    subscription_journal(derived)
    validate(derived["combined"]["objects"])
    for trial in derived["trials"]:
        for grade in trial["grades"]:
            validate(grade["objects"])
            validate(grade["cell"]["objects"])
    for part, stored in zip([derived, *derived["trials"]], [actual, *actual["trials"]], strict=True):
        validate(part["objects"])
        for id, text in part["objects"].items():
            assert stored["objects"].get(id) == text, f"Rust did not store {text}"
    assert derived == actual
    reasons = [json.loads(t["grades"][0]["objects"][t["grades"][0]["digest"]])["outcome"]["reason"]
               for t in derived["trials"][2:4]]
    assert reasons == ["task_timeout", "infra"]

# Every private format has an example. These changes make each one invalid.
samples["edit-2"] = dict(format="edit-2", files={"rates": "link " + sha("./src/parcel.c"),
                                                "deleted": None, "file": "0 " + sha("text")})
private.validate(samples["edit-2"])
samples["trial-1"] = dict(samples["trial-2"], format="trial-1")
del samples["trial-1"]["paused_ms"], samples["trial-1"]["pause_reason"], samples["trial-1"]["omitted"]
early = dict(samples["trial-2"])
del early["omitted"]
private.validate(early)
private.validate(dict(early, omitted=dict(files=2, bytes=15)))
previous = deepcopy(samples["locked-plan-2"])
del previous["activity_rules_digest"]
private.validate(previous)
previous["generated_dirs"]["names"] = [".cache", ".dart_tool", ".mypy_cache", ".pytest_cache", ".venv",
                                       "__pycache__", "build", "dist", "node_modules", "target", "venv"]
private.validate(previous)
private.validate(dict(early, omitted_reason="legacy_plan"))
private.validate(samples["trial-1"])
# With the usual minute, the longest attempt fills a day. Without the wait it has more time of its own.
longest = deepcopy(samples["plan-policy-2"])
longest["config"]["timeout_seconds"] = 85_740
private.validate(longest)
longest["config"]["timeout_seconds"] = 86_340
del longest["config"]["subscription"]["provider_wait_seconds"]
private.validate(longest)
private.validate(dict(samples["verifier-1"], recipe="rewards"))
private.validate(dict(samples["isolated-grade-evidence-1"], calls=None))
private.validate(dict(samples["isolated-grade-evidence-1"], calls=[]))
for seen in ["unlinked", dict(outside="memory"), *(dict(outside=dict(processors=share)) for share in [0, 100]),
             *(dict(stopped=limit) for limit in ["time", "memory", "processes"]),
             dict(refused=dict(processes=1, answers=None)),
             dict(refused=dict(processes=1024, answers=[["a", "1"], ["b", None]]))]:
    private.validate(dict(format="observation-2", seen=seen))
pin = dict(format="verifier-2", question_timeout_seconds=2, prepared_digest="a" * 64, snapshot_digest="b" * 64,
           script_digest="c" * 64, isolation="bubblewrap", probe={"rust_function": "cost"},
           regression={"target": "rates", "names": ["small", "zero"]},
           limits=dict(memory_bytes=512 << 20, scratch_bytes=256 << 20, cpu_percent=100,
                       tasks=1024, timeout_seconds=30))
samples["verifier-2"] = pin
assert bundles["verifier"] == pin and bundles["verifier_digest"] == digest(pin)
private.validate(pin)
private.validate(dict(pin, regression=None, probe="executable"))
# An older suite keeps its own limit. New ones get the most that is allowed.
private.validate(dict(pin, limits=dict(pin["limits"], tasks=48)))
private.validate(dict(pin, probe={"rust_source": "fn main() {}"}))
private.validate(dict(samples["frozen-suite-1"], format="frozen-suite-2", verifier=pin))
samples["profile-components-1"] = fixture["components"]
samples["locked-plan-1"] = dict(samples["locked-plan-2"], format="locked-plan-1")
del samples["locked-plan-1"]["generated_dirs"], samples["locked-plan-1"]["activity_rules_digest"]
private.validate(samples["locked-plan-1"])
assert samples.keys() == {row["properties"]["format"]["const"]
                          for row in private.schema["$defs"].values()
                          if "format" in row.get("properties", {})}
plain = dict(exec=False, encoding="utf8", data="")
# A trial without an edit.
empty = dict(answer_digest=None, edit_digest=None, protected=[], managed=[])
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
        lambda d: d.update(seen="unlinked"), lambda d: d.update(seen={"unresolved": "ghost"}),
        lambda d: d.update(seen={"outside": "memory"}),
        lambda d: d.update(seen={"answers": [["a", 1]]}), lambda d: d.update(seen={"answers": [["a", "", ""]]})],
    "observation-2": [
        lambda d: d.update(format="observation-1"), lambda d: d.update(format="observation-3"),
        *(lambda d, seen=seen: d.update(seen=seen) for seen in [
            "broken", "lost", "unresolved", dict(answers=[]), dict(unlinked="ghost"), dict(unresolved=None),
            "outside", dict(outside="disk"), dict(outside=dict(memory=1)), "stopped", dict(stopped="disk"), "refused",
            *(dict(refused=dict(processes=most, answers=None)) for most in [0, 1025, None]),
            *(dict(refused=dict(processes=1024, answers=rows)) for rows in [[], [["a", "1"]], "none"]),
            dict(refused=dict(processes=1024)), dict(refused=dict(answers=None)),
            *(dict(outside=dict(processors=share)) for share in [-1, 101, 0.5, "42", None]),
            *(dict(unresolved=name) for name in ["", "gh ost", "2x", "-x", "g" * 65])])],
    "workflow-1": [lambda d: d.update(workflow="factory")],
    "health-1": [lambda d: d.update(runs=["broken", "broken"])],
    "control-evidence-1": [
        lambda d: d.update(control_id="other"), lambda d: d["runs"].pop(), lambda d: d.update(runs=["lost", "lost"])],
    "rejections-1": [lambda d: d["rejected"][0].update(reason="disliked")],
    "frozen-suite-1": [
        lambda d: d.update(calls=["lost"]), lambda d: d["calls"][0].pop("seen_digest"), lambda d: d.update(seed=-1),
        lambda d: d.update(stack=[f"part_{n}" for n in range(1001)]),
        lambda d: d["files"].update({"a/../b": dict(exec=False, digest="0" * 64)})],
    "frozen-suite-2": [
        lambda d: d.update(format="frozen-suite-1"), lambda d: d["files"].pop("CLAUDE.md"),
        lambda d: d["files"]["CLAUDE.md"].update(exec=False),
        lambda d: d["files"]["CLAUDE.md"].update(link="AGENTS.md")],
    "profile-2": [lambda d: d.update(source_digest="text"), lambda d: d.update(format="profile-3")],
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
    "plan-policy-2": [
        lambda d: d.update(approvals=["consume"]), lambda d: d.update(max_retries=2),
        lambda d: d.pop("max_attempts"), lambda d: d.update(max_calls=0),
        lambda d: d["config"].update(max_spend_usd_micros=0),
        lambda d: d["config"]["subscription"].update(repository="commit"),
        lambda d: d["config"]["subscription"].update(billing="metered"),
        lambda d: d["config"]["subscription"].update(calls_per_attempt=10001),
        lambda d: d["config"]["subscription"].update(provider_wait_seconds=601),
        lambda d: d["config"]["subscription"].update(provider_wait_seconds=None),
        lambda d: d["config"].update(timeout_seconds=85_741),
        lambda d: d["config"]["subscription"].update(max_retries=2)],
    "locked-plan-3": [
        lambda d: d.pop("activity_rules_digest"), lambda d: d.update(format="locked-plan-2"),
        lambda d: d["request"]["config"].pop("subscription"),
        lambda d: d["request"]["config"]["subscription"].pop("settings_digest"),
        lambda d: d["request"]["config"]["subscription"].update(account_digest="account"),
        lambda d: d["request"]["expected"].update(model_id=None),
        lambda d: d["request"]["expected"].update(effort="")],
    "locked-plan-1": [
        lambda d: d["request"].pop("portable"), lambda d: d.update(suite_digest="0"),
        lambda d: d.update(generated_dirs={})],
    "locked-plan-2": [
        lambda d: d.update(activity_rules_digest=None), lambda d: d.update(activity_rules_digest="bad"),
        lambda d: d.pop("generated_dirs"), lambda d: d.update(format="locked-plan-1"),
        lambda d: d["generated_dirs"].update(names=["src"]),
        lambda d: d["generated_dirs"].update(source_dirs=["../tests"]),
        lambda d: d["generated_dirs"].update(source_dirs=["tests", "tests"]),
        lambda d: d["generated_dirs"].update(ignore_file=".gitignore"),
        lambda d: d["request"]["expected"].update(effort="")],
    "run-setup-3": [
        lambda d: d.pop("plan_digest"), lambda d: d["setup"]["limits"].update(inference=None),
        lambda d: d["setup"]["limits"]["inference"].update(units_per_request=2),
        lambda d: d["setup"].pop("worker_digest")],
    "trial-3": [
        lambda d: d.update(format="trial-2"), lambda d: d.update(operations=[]),
        lambda d: d.pop("window_digest"), lambda d: d.pop("allowance_wait_ms"),
        lambda d: d.pop("refused_processes"), lambda d: d.update(refused_processes=-1),
        lambda d: d.update(refused_processes="3"), lambda d: d.update(refused_processes=2**53),
        # Whoever did not see the worker cannot have counted anything.
        lambda d: d.update({**empty, "duration_ms": None, "exit_code": None, "oom_kills": None, "end": "interrupted",
                            "paused_ms": None, "pause_reason": "coordinator_lost", "provider_limit": None,
                            "refused_processes": 0}),
        lambda d: d.pop("provider_limit"), lambda d: d.update(end="cancelled"),
        lambda d: d.update(exit_code=0), lambda d: d.update(oom_kills=1), lambda d: d.update(oom_kills=None),
        lambda d: d.update(provider_limit="timeout"), lambda d: d["gap_ms"].update(reason="missing"),
        lambda d: d["observed"].pop("model_release"), lambda d: d["observed"]["settings_digest"].pop("reason"),
        lambda d: d["calls"][-1].update(outcome="uncertain"), lambda d: d["calls"][0].pop("quota_units"),
        lambda d: d["calls"][0]["model"].update(reason="unavailable"),
        lambda d: d["calls"][0]["input_tokens"].update(value=0),
        # Only an answer, or a proof of a busy model, lets an attempt with an open call count.
        *(lambda d, change=change: (d.update(dict(provider_limit=None, **change)),
                                    d["calls"][-1].update(outcome="uncertain")) for change in [
            dict(end="exited", exit_code=1), dict(end="out_of_memory", oom_kills=1),
            dict(end="protocol"), dict(end="refused")]),
        lambda d: d["calls"][1]["model"].update(value="bad model"),
        lambda d: d["calls"][1]["output_tokens"].update(value=-1),
        lambda d: d["calls"][1].update(summary=None), lambda d: d["calls"][1].update(summary=1)],
    "run-setup-2": [
        lambda d: d["setup"]["limits"].pop("inference"),
        lambda d: d["setup"]["limits"]["inference"].update(requests=10001),
        lambda d: d["setup"]["limits"]["inference"].update(units=0),
        lambda d: d["setup"]["limits"]["inference"].update(units_per_request=0),
        lambda d: d["setup"].pop("worker_digest"), lambda d: d["setup"]["limits"].update(tasks=0),
        lambda d: d["setup"]["limits"].pop("memory_bytes"), lambda d: d["setup"]["stamp"].update(namespace="d")],
    "trial-1": [
        lambda d: d.update(omitted_reason="legacy_plan"),
        lambda d: d.update(omitted=dict(files=0, bytes=0)),
        lambda d: d.update(paused_ms=0), lambda d: d.update(pause_reason=None),
        lambda d: d.update(end="passed"), lambda d: d.update(end="timeout"), lambda d: d.update(edit_digest=None),
        lambda d: d.update(answer_digest=None), lambda d: d.update(proof="assumed"), lambda d: d.update(cell=-1),
        lambda d: d.update(duration_ms=-1), lambda d: d.update(operations=["1"]),
        lambda d: d.update(managed=["../a"]), lambda d: d.update(attempt="1"), lambda d: d.pop("marked"),
        lambda d: d.update(exit_code=-1), lambda d: d.update(exit_code=256), lambda d: d.update(oom_kills="1"),
        lambda d: d.update(operations=["1" * 64] * 10001),
        # Contradictions between how a trial ended and what was seen.
        *(lambda d, change=change: d.update({**empty, "exit_code": None, "oom_kills": 0, **change})
          for change in [
            dict(end="exited"), dict(end="exited", exit_code=127), dict(end="exited", exit_code=129),
            dict(end="exited", exit_code=192), dict(end="exited", exit_code=1, oom_kills=1),
            dict(end="exited", exit_code=1, oom_kills=None), dict(end="out_of_memory"),
            dict(end="timeout", oom_kills=1), dict(end="timeout", oom_kills=None),
            dict(end="timeout", exit_code=127), dict(end="timeout", exit_code=129),
            dict(end="unsettled", operations=[]), dict(end="unusable"),
            dict(end="protocol", duration_ms=None, oom_kills=None), dict(end="refused", proof="absent"),
            dict(end="cancelled", answer_digest="0" * 64), dict(end="interrupted", duration_ms=None),
            dict(end="not_started"), dict(end="not_started", duration_ms=None, oom_kills=None)])],
    "trial-2": [
        lambda d: d.update(omitted_reason="legacy_plan"),
        lambda d: (d.pop("omitted"), d.update(omitted_reason="no_capture")),
        lambda d: (d.pop("omitted"), d.update(omitted_reason="unavailable")),
        lambda d: (d.pop("omitted"), d.update(**empty, end="interrupted", omitted_reason="legacy_plan")),
        lambda d: d.update(omitted=None), lambda d: d["omitted"].pop("bytes"), lambda d: d.update(refused_processes=0),
        lambda d: d["omitted"].update(files=0), lambda d: d["omitted"].update(bytes=-1),
        lambda d: d["omitted"].update(files=-1), lambda d: d["omitted"].update(files=100001),
        lambda d: d["omitted"].update(paths=[]),
        *(lambda d, change=change: change(d["omitted"]["folders"]) for change in [
            lambda f: f.pop("unlisted"), lambda f: f.update(unlisted=-1),
            lambda f: f.update(paths={f"{i}/build": dict(files=1, bytes=1) for i in range(17)}),
            lambda f: f.update(caches={"build": dict(files=1, bytes=0)}),
            lambda f: f.update(paths={"build": dict(files=0, bytes=1)}),
            lambda f: f.update(paths={"build": dict(files=1, bytes=1, extra=True)}),
            *(lambda f, p=p: f.update(paths={p: dict(files=1, bytes=0)})
              for p in ["../dist", "dir/target/file", "dir/venv\n", ".git", "node_modules.bak"]) ]),
        lambda d: d.update(**empty, end="interrupted"),
        lambda d: d.pop("paused_ms"), lambda d: d.pop("pause_reason"), lambda d: d.update(paused_ms=-1),
        lambda d: d.update(paused_ms=None), lambda d: d.update(pause_reason="coordinator_lost"),
        lambda d: d.update(format="trial-1"), lambda d: d.update(format="trial-3"),
        *(lambda d, change=change: (d.pop("omitted"), d.update({
            **empty, "duration_ms": None, "exit_code": None, "oom_kills": None,
            "operations": [], "paused_ms": None, **change}))
          for change in [
            dict(end="interrupted", pause_reason="not_applicable"), dict(end="interrupted", pause_reason=None),
            dict(end="interrupted", paused_ms=0, pause_reason="coordinator_lost"),
            dict(end="not_started", pause_reason="coordinator_lost")])],
    "verifier-2": [
        lambda d: d.update(format="verifier-3"), lambda d: d.update(isolation="none"),
        lambda d: d.pop("prepared_digest"), lambda d: d.update(snapshot_digest="changed"),
        lambda d: d.update(question_timeout_seconds=0), lambda d: d.pop("question_timeout_seconds"),
        lambda d: d.update(probe="rust_function"), lambda d: d["probe"].update(rust_function="cost()"),
        lambda d: d["regression"].update(names=[]), lambda d: d["regression"].update(target="--all"),
        lambda d: d["regression"].update(names=["same", "same"]), lambda d: d.pop("regression"),
        lambda d: d["limits"].update(tasks=1025), lambda d: d["limits"].update(cpu_percent=99),
        lambda d: d["limits"].update(memory_bytes=500000000), lambda d: d["limits"].update(scratch_bytes=1048577),
        *(lambda d, k=k: d["limits"].update({k: 0}) for k in pin["limits"])],
    "verifier-1": [
        lambda d: d.update(recipe="shell"), lambda d: d.update(isolation="none"),
        lambda d: d.update(tasks=0), lambda d: d.pop("script_digest"), lambda d: d.update(toolchain_digest="")],
    "isolated-grade-evidence-1": [
        lambda d: d.update(format="isolated-grade-evidence-3"), lambda d: d.pop("attempt_digest"),
        lambda d: d["calls"].pop()],
    "isolated-grade-evidence-2": [
        lambda d: d.update(format="isolated-grade-evidence-3"), lambda d: d.pop("recheck_digest"),
        lambda d: d.update(calls=None), lambda d: d.update(calls=[]), lambda d: d["calls"].append(d["calls"][0])],
    "grade-evidence-1": [
        lambda d: d.update(format="grade-evidence-2"), lambda d: d.pop("original_digest"),
        lambda d: d.update(original_digest="1"), lambda d: d.update(attempt_digest=None),
        lambda d: d.update(recheck_digest=""), lambda d: d["calls"].pop(),
        lambda d: d.update(calls=d["calls"] * 3), lambda d: d["calls"][0].update(seen_digest="")],
    "edit-2": [
        lambda d: d.update(format="edit-1"), lambda d: d.update(format="edit-3"),
        lambda d: d["files"].pop("rates"), lambda d: d["files"].update(rates="link text"),
        lambda d: d["files"].update(a="2 " + "0" * 64), lambda d: d["files"].update({"/a": None})],
    "edit-1": [
        lambda d: d["files"].update(alias="link " + "0" * 64),
        lambda d: d["files"].update(a="2 " + "0" * 64), lambda d: d["files"].update(a="text"),
        lambda d: d["files"].update({"/a": None})],
}
assert invalid.keys() == samples.keys()
for name, changes in invalid.items():
    for n, change in enumerate(changes):
        document = deepcopy(samples[name])
        change(document)
        assert not is_valid(document), f"{name} accepted change {n}"
    assert not private.is_valid({**samples[name], "extra": 1}), name
print("Every object of the suite, five plans, two runs and the grades agrees with an independent derivation.")

# Exercise the installed parser separately from the independent derivation.
parse_response = runpy.run_path(str(ROOT / "crates/bench-cli/src/verifier/services.py"))["parse_response"]
reply = "HTTP/1.0 503 Unavailable\r\n\r\n0\n"
assert parse_response(reply) == (503, 0)
assert parse_response("HTTP/1.0 200 OK\r\n\r\n11\n") == (200, 11)
for malformed in [None, reply.replace("1.0", "1x0"), reply.replace("\r", ""), reply + "PASS", reply[:-1],
                  reply.replace("0\n", "0000\n"), reply.replace("0\n", "[[503,0,10,0]]\n")]:
    assert parse_response(malformed) is None, "malformed HTTP response accepted"

runpy.run_path(str(ROOT / "scripts/check-verifier.py"))
