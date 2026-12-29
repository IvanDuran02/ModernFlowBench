#!/usr/bin/env python3
"""Check the CI split without rebuilding any of the mutated projects."""

import runpy
from pathlib import Path

import yaml

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
runner = runpy.run_path(str(ROOT / "scripts/check-mutations.py"))
cases = runner["CASES"]
select = runner["select"]
completed = runner["completed"]
verify = runner["verify_shards"]


def rejected(check, *args):
    try:
        check(*args)
    except RuntimeError:
        return
    raise AssertionError(f"{check.__name__} accepted incomplete or failed work")


jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]
shards = jobs["shards"]["strategy"]["matrix"]["shard"]
gate = jobs["regressions"]
assert gate["needs"] == "shards" and gate["if"] == "${{ always() }}", "the final check must always run"
assert shards == list(runner["SHARDS"]), "the matrix must start exactly one job per share"
assert cases[-len(runner["GRADING"]):] == runner["GRADING"], "include grading in the full list"

all_indices = list(range(len(cases)))
assert select(cases, None) == all_indices, "a local run covers the whole list"
parts = [select(cases, n) for n in shards]
assert sorted(i for part in parts for i in part) == all_indices, "every index must appear exactly once"
assert max(map(len, parts)) - min(map(len, parts)) <= 1, "balance the shares"

outputs = {}
for n, part in zip(shards, parts):
    for workers in range(1, 5):
        results = [part[i::workers] for i in range(workers)]
        outputs[f"shard_{n}"] = completed(part, reversed(results))
        rejected(completed, part, results[:-1])
        rejected(completed, part, results + [results[0]])
assert set(outputs) == jobs["shards"]["outputs"].keys(), "declare all completion outputs"
verify({"result": "success", "outputs": outputs})
for result in ["cancelled", "skipped", "failure"]:
    rejected(verify, {"result": result, "outputs": outputs})
for key, value in outputs.items():
    missing = outputs.copy()
    del missing[key]
    rejected(verify, {"result": "success", "outputs": missing})
    entries = value.split(",")
    for wrong in ["", ",".join(entries[:-1]), ",".join(entries[:-1] + entries[:1])]:
        rejected(verify, {"result": "success", "outputs": {**outputs, key: wrong}})

print(f"All {len(cases)} mutations covered exactly once in shares of {list(map(len, parts))}.")
