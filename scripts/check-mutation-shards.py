#!/usr/bin/env python3
"""Check the CI split without rebuilding any of the mutated projects."""

import json
import os
import runpy
import subprocess
import tempfile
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


workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
assert workflow.get("concurrency") == {
    "group": "ci-${{ github.event_name }}-${{ github.event.pull_request.number || github.run_id }}",
    "cancel-in-progress": "${{ github.event_name == 'pull_request' }}",
}, "only supersede earlier runs of the same pull request"
jobs = workflow["jobs"]
shards = jobs["shards"]["strategy"]["matrix"]["shard"]
assert shards == list(runner["SHARDS"]) == list(range(1, 13)), "start one job for each of the twelve shares"
assert jobs["shards"]["timeout-minutes"] == 20, "keep the time limit per share"
check = jobs["shards"]["steps"][-1]
assert check["id"] == "check" and check["run"] == (
    ".venv/bin/python -I scripts/check-mutations.py --shard ${{ matrix.shard }}"
), "run the assigned share and publish its results"
gate = jobs["regressions"]
assert gate["name"] == "Detection of known mistakes", "preserve the required check name"
assert gate["needs"] == "shards" and gate["if"] == "${{ always() }}", "the final check must always run"
step = gate["steps"][-1]
assert step["run"] == "python3 -I scripts/check-mutations.py --verify-shards", "run the final check"
assert step["env"]["MUTATION_JOBS"] == "${{ toJSON(needs.shards) }}", "pass the actual job results"
assert "if" not in step, "the final command must run"
assert not step.get("continue-on-error") and not gate.get("continue-on-error"), "failures must fail CI"
assert cases[-len(runner["GRADING"]):] == runner["GRADING"], "include grading in the full list"

all_indices = list(range(len(cases)))
assert select(cases, None) == all_indices, "a local run covers the whole list"
parts = [select(cases, n) for n in shards]
assert sorted(i for part in parts for i in part) == all_indices, "every index must appear exactly once"
assert max(map(len, parts)) - min(map(len, parts)) <= 1, "balance the shares"

outputs = {}
for n, part in zip(shards, parts):
    for workers in range(1, 5):
        # Each worker may replay its entries in a different order.
        results = [list(reversed(part[i::workers])) for i in range(workers)]
        outputs[f"shard_{n}"] = completed(part, reversed(results))
        rejected(completed, part, results[:-1])
        rejected(completed, part, results + [results[0]])
assert jobs["shards"]["outputs"] == {
    key: "${{ steps.check.outputs." + key + " }}" for key in outputs
}, "each job must publish its own completion output"
verify({"result": "success", "outputs": outputs})
swapped = outputs.copy()
swapped["shard_1"], swapped["shard_12"] = outputs["shard_12"], outputs["shard_1"]
rejected(verify, {"result": "success", "outputs": swapped})
for result in ["cancelled", "skipped", "failure"]:
    rejected(verify, {"result": result, "outputs": outputs})
for key, value in outputs.items():
    missing = outputs.copy()
    del missing[key]
    rejected(verify, {"result": "success", "outputs": missing})
    entries = value.split(",")
    for wrong in ["", ",".join(entries[:-1]), ",".join(entries[:-1] + entries[:1])]:
        rejected(verify, {"result": "success", "outputs": {**outputs, key: wrong}})

# Run the checked workflow command. A successful matrix can still be missing a share.
incomplete = outputs.copy()
incomplete.popitem()
# Mark each invocation, then let the caller's first python3 handle it.
with tempfile.TemporaryDirectory() as directory:
    python = Path(directory, "python3")
    python.write_text("""#!/bin/sh
echo 'python3 from PATH' >&2
PATH=${PATH#*:}
exec python3 "$@"
""")
    python.chmod(0o700)
    path = directory + os.pathsep + os.environ["PATH"]
    for status, reports, message in [
        ("success", outputs, f"All {len(cases)} regressions were caught across {len(shards)} jobs"),
        ("success", incomplete, "Missing or incorrect mutation results"),
        ("cancelled", outputs, "Mutation jobs did not succeed: cancelled"),
    ]:
        jobs_json = json.dumps({"result": status, "outputs": reports})
        env = {"MUTATION_JOBS": jobs_json, "PATH": path}
        result = subprocess.run(step["run"].split(), cwd=ROOT, env=env, capture_output=True, text=True, timeout=10)
        assert "python3 from PATH" in result.stderr, "the workflow command ignored PATH"
        if status == "success" and reports == outputs:
            assert result.returncode == 0 and message in result.stdout, result
        else:
            assert result.returncode != 0 and message in result.stderr, result

print(f"All {len(cases)} mutations covered exactly once in shares of {list(map(len, parts))}.")
