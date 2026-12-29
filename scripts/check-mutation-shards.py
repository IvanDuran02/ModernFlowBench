#!/usr/bin/env python3
"""Check the CI split without rebuilding any of the mutated projects."""

import json
import runpy
import subprocess
import sys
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


def check_failures():
    def caught(output, code=101, test="parent"):
        return runner["caught_failure"](subprocess.CompletedProcess([], code, output), test)

    status = "test admission::tests::parent ... FAILED\n"
    split = "test admission::tests::parent ... thread 'child' panicked\nFAILED\n"
    failures = "\nfailures:\n    admission::tests::parent\n\ntest result: FAILED. 0 passed; 1 failed\n"
    assert caught(status + failures), "ordinary Rust failure"
    assert caught(split + failures), "child output can split the status line"
    assert not caught(status + failures, code=0), "require a nonzero exit"
    assert not caught("error: could not compile"), "build failure"
    assert not caught("running 0 tests\n\ntest result: ok. 0 passed"), "no matching tests"
    assert not caught("test tests::parent ... FAILED\n\ntest result: FAILED."), "no final failure list"
    assert not caught(status + failures + "\ntest result: ok. 1 passed"), "child failure only"
    assert not caught(status + failures + failures.replace("parent", "parent_child")), "wrong parent"
    assert caught(failures, test="memory.rs"), "integration test binary"
    assert caught("\nAssertionError: incorrect result", test="check.py"), "Python failure"


check_failures()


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
step = gate["steps"][-1]
assert step["run"] == "python3 -I scripts/check-mutations.py --verify-shards", "run the final check"
assert step["env"]["MUTATION_JOBS"] == "${{ toJSON(needs.shards) }}", "pass the actual job results"
assert "if" not in step, "the final command must run"
assert not step.get("continue-on-error") and not gate.get("continue-on-error"), "failures must fail CI"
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

# Exercise the real entry point too. A missing share must fail even with a successful matrix.
incomplete = outputs.copy()
incomplete.popitem()
for reports, success in [(outputs, True), (incomplete, False)]:
    jobs_json = json.dumps({"result": "success", "outputs": reports})
    result = subprocess.run([sys.executable, "-I", "scripts/check-mutations.py", "--verify-shards"],
                            cwd=ROOT, env={"MUTATION_JOBS": jobs_json}, capture_output=True, timeout=10)
    assert (result.returncode == 0) == success, "the command must enforce complete coverage"

print(f"All {len(cases)} mutations covered exactly once in shares of {list(map(len, parts))}.")
