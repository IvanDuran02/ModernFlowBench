#!/usr/bin/env python3
"""Check the CI split without rebuilding any of the mutated projects."""

import json
import os
import runpy
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path
from unittest.mock import patch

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


def check_selection(root):
    # Real commits, including a base-only change to the second source. No remote.
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, text=True, timeout=5,
                                       env={"PATH": os.environ["PATH"], "HOME": str(root)}).strip()

    def commit(*parents):
        git("add", "-A")
        tree = git("write-tree")
        sha = git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                  "commit-tree", tree, "-m", "fixture", *[x for p in parents for x in ("-p", p)])
        git("update-ref", "HEAD", sha)
        return sha

    def write(path, text):
        path = root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def entry(name):
        return "core", f"{name}.rs", name, "wrong", f"tests_{name}"

    a, b, c = map(entry, "abc")
    script = ("repo", "setup-helper", "sample", "bad", "example.py")
    integration = ("core", "d.rs", "literal", "miss", "memory.rs")
    rows = [a, b, script, integration]
    source = "crates/bench-core/src/"
    path = runner["RUNNER"]

    def program(entries):
        return f"CASES = {entries[:1]!r}\nCASES += {entries[1:-1]!r}\nGRADING = {entries[-1:]!r}\nCASES += GRADING\n"

    def expect(want):
        got, why = runner["selection"]("pull_request", False, root, rows)
        assert got == want, (got, want, why)

    def change(filename, text, want):
        path = root / filename
        saved = path.read_text() if path.exists() else None
        write(filename, text)
        commit(base, head)
        expect(want)
        if saved is None:
            path.unlink()
        else:
            path.write_text(saved)

    git("init", "-q")
    write(path, program(rows))
    write("setup-helper", "sample")
    write("scripts/example.py", "assert True")
    write("crates/bench-core/tests/memory.rs", "#[test] fn measures() {}")
    write(source + "d.rs", "literal")
    for name in "abc":
        write(source + name + ".rs", name)
        write(source + f"check_{name}.rs", f"#[test]\nfn tests_{name}() {{}}")
    write("fixtures/shared.txt", "old")
    head = commit()
    write(source + "b.rs", "b!")
    base = commit(head)
    all_rows = list(range(len(rows)))
    expect(all_rows)  # No merge base.
    change("README.md", "docs", [])
    for event in ("push", "workflow_dispatch"):
        assert runner["selection"](event, False, root, rows)[0] == all_rows, "main, tags and manual need all"
    change(source + "a.rs", "a!", [0])
    change(source + "check_b.rs", "#[test] fn tests_b() { check(); }", [1])
    change("scripts/example.py", "assert 1", [2])
    change("crates/bench-core/tests/memory.rs", "#[test] fn measures() { changed(); }", [3])
    for shared in ("Cargo.toml", "crates/bench-core/Cargo.toml", "Cargo.lock", "setup",
                   ".github/workflows/ci.yml", "rust-toolchain.toml", "fixtures/shared.txt",
                   source + "test_support.rs", "crates/bench-cli/src/broker/tests.rs"):
        change(shared, "global", all_rows)
    change(path, program(rows) + "def replay(): pass\n", all_rows)
    change(path, program(rows).replace("CASES += GRADING", "CASES += []"), all_rows)
    (root / "fixtures/shared.txt").rename(root / "moved.txt")
    commit(base, head)
    expect(all_rows)
    (root / "moved.txt").rename(root / "fixtures/shared.txt")
    (root / "fixtures/shared.txt").unlink()
    commit(base, head)
    expect(all_rows)
    write("fixtures/shared.txt", "old")
    # A new section may append a list of its own.
    rows.append(c)
    change(path, program(rows[:-1]) + f"CASES += {[c]!r}\n", [4])
    rows.pop()
    # Insertion shifts the indices of unchanged entries. Change one old entry too.
    rows.insert(0, c)
    rows[2] = (*b[:3], "changed", b[-1])
    change(path, program(rows), [0, 2])
    rows.pop(0)
    rows[1] = b
    # Exercise planning and the independent gate on a small merge with no
    # replay work, then on one with a single assigned test. Neither command
    # should need Cargo or job outputs from the selector to derive the indices.
    prefix, _, rest = (ROOT / path).read_text().partition("\nCASES = [")
    def install(entries):
        write(path, prefix + "\n" + program(entries) + rest.split("CASES += GRADING\n", 1)[1])

    install(rows)
    base = commit(head)
    output = root / ".git/output"
    try:
        for name, expected, jobs in [
            ("README.md", [], {"result": "skipped", "outputs": {}}),
            ("scripts/example.py", [1], {"result": "success", "outputs": {"shard_1": "2"}}),
        ]:
            write(name, "updated")
            commit(base, head)
            env = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_OUTPUT": str(output),
                   "PATH": os.environ["PATH"], "MUTATION_SELECTION": "success", "MUTATION_JOBS": json.dumps(jobs)}
            output.write_text("")
            cmd = [sys.executable, "-I", path]
            subprocess.run([*cmd, "--matrix"], cwd=root, env=env, stdout=subprocess.PIPE, check=True, timeout=10)
            assert output.read_text() == f"shards={expected}\n", "publish the exact matrix"
            result = subprocess.run([*cmd, "--verify-shards"], cwd=root, env=env, capture_output=True,
                                    text=True, timeout=10)
            assert result.returncode == 0 and f"Selected {len(expected)} of 4" in result.stdout, result
            if not expected:
                assert "No known mistakes selected" in result.stdout, "explain a skipped matrix"
        # Turn one mutation into a no-op and drop another. The final job
        # still has to identify both old entries when a helper changed too.
        install([(*a[:3], a[2], a[-1]), script, integration])
        write(source + "test_support.rs", "shared")
        commit(base, head)
        env["MUTATION_JOBS"] = json.dumps({"result": "success", "outputs": {"shard_1": "0,1,2"}})
        result = subprocess.run([*cmd, "--verify-shards"], cwd=root, env=env, capture_output=True,
                                text=True, timeout=10)
        assert result.returncode == 0 and "Selected 3 of 3" in result.stdout, result
        assert json.dumps(a) in result.stdout and json.dumps(b) in result.stdout, "show removed or changed entries"
        assert json.dumps(script) not in result.stdout, "omit unchanged entries"
    finally:
        output.unlink(missing_ok=True)

    validate = runner["check_catalog"]
    files = runner["test_files"](root, rows)
    validate(root, rows, files)
    write(source + "a.rs", "aa")
    rejected(validate, root, rows, files)
    write(source + "a.rs", "z")
    rejected(validate, root, rows, files)
    write(source + "a.rs", "a")
    (root / "scripts/example.py").unlink()
    rejected(validate, root, rows, files)
    write("scripts/example.py", "pass")
    write(source + "check_b.rs", "fn tests_b() {}")
    missing = runner["test_files"](root, rows)
    assert not missing[1], "an ordinary function is not a Rust test"
    rejected(validate, root, rows, missing)


with tempfile.TemporaryDirectory() as directory:
    check_selection(Path(directory))

_, actual = runner["catalog"]((ROOT / runner["RUNNER"]).read_text())
assert actual == Counter(cases), "read the full list, including grading, as data"

for listed, ignored in [("tests_a: test\n", "tests_a: test\n"), ("tests_other: test\n", "")]:
    with patch.object(subprocess, "check_output", side_effect=[listed, ignored]):
        rejected(runner["check_compiled"], [("core", "a.rs", "a", "b", "tests_a")])

workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
assert workflow.get("concurrency") == {
    "group": "ci-${{ github.event_name }}-${{ github.event.pull_request.number || "
             "(github.event_name == 'push' && github.ref == 'refs/heads/main' && 'main') || github.run_id }}",
    "cancel-in-progress": "${{ github.event_name == 'pull_request' }}",
}, "only queue main pushes together and supersede earlier runs of the same PR"
jobs = workflow["jobs"]
assert jobs["setup"] == {
    "if": "github.event_name != 'push' || github.ref != 'refs/heads/main'",
    "uses": "./.github/workflows/setup.yml",
}, "include setup unless it runs separately on main"
setup = yaml.load((ROOT / ".github/workflows/setup.yml").read_text(), Loader=yaml.BaseLoader)
assert setup["on"] == {"push": {"branches": ["main"]}, "workflow_call": ""}, "run setup on every merge"
assert "concurrency" not in setup and "concurrency" not in setup["jobs"]["setup"], "never coalesce setup"
assert "scripts/check-mutations.py --check-catalog" in (ROOT / "setup").read_text(), "validate all entries"
for job in ("selection", "shards", "regressions"):
    checkout = jobs[job]["steps"][0]
    assert checkout["with"] == {"persist-credentials": False, "fetch-depth": 2}, "fetch the merge parents"
assert jobs["selection"]["steps"][-1] == {
    "id": "select", "run": "python3 -I scripts/check-mutations.py --matrix",
}, "compute matrix from the tested merge"
assert jobs["selection"]["outputs"] == {"shards": "${{ steps.select.outputs.shards }}"}, "publish matrix"
assert jobs["shards"]["needs"] == "selection", "wait for the selection"
assert jobs["shards"]["if"] == "needs.selection.outputs.shards != '[]'", "skip only the empty matrix"
assert jobs["shards"]["strategy"]["matrix"]["shard"] == (
    "${{ fromJSON(needs.selection.outputs.shards) }}"
), "start only the selected jobs"
assert jobs["shards"]["timeout-minutes"] == 20, "keep the time limit per share"
check = jobs["shards"]["steps"][-1]
assert check["id"] == "check" and check["run"] == (
    ".venv/bin/python -I scripts/check-mutations.py --shard ${{ matrix.shard }}"
), "run the assigned share and publish its results"
gate = jobs["regressions"]
assert gate["name"] == "Detection of known mistakes", "preserve the required check name"
assert gate["needs"] == ["selection", "shards"] and gate["if"] == "${{ always() }}", "the final check must always run"
step = gate["steps"][-1]
assert step["run"] == "python3 -I scripts/check-mutations.py --verify-shards", "run the final check"
assert step["env"]["MUTATION_JOBS"] == "${{ toJSON(needs.shards) }}", "pass the actual job results"
assert step["env"]["MUTATION_SELECTION"] == "${{ needs.selection.result }}", "require a successful selection"
assert "if" not in step, "the final command must run"
assert not step.get("continue-on-error") and not gate.get("continue-on-error"), "failures must fail CI"
assert cases[-len(runner["GRADING"]):] == runner["GRADING"], "include grading in the full list"

all_indices = list(range(len(cases)))
shard_numbers = runner["shards"]
shards = list(runner["SHARDS"])
assert shards == list(range(1, 13)), "at most 12 shares"
assert shard_numbers([]) == [], "no jobs for an empty selection"
verify({"result": "skipped", "outputs": {}}, [])
for status in ("success", "failure", "cancelled"):
    rejected(verify, {"result": status, "outputs": {}}, [])
rejected(verify, {"result": "skipped", "outputs": {"shard_1": "0"}}, [])
for count, expected in [(1, 1), (64, 1), (65, 2), (769, 12)]:
    sparse = list(range(2, 3 * count + 2, 3))
    assert shard_numbers(sparse) == shards[:expected], "scale jobs with selected entries"
    assert select(sparse, 1) == sparse[::expected], "start with the first selected entry"
    reports = {f"shard_{n}": ",".join(map(str, select(sparse, n))) for n in shards[:expected]}
    verify({"result": "success", "outputs": reports}, sparse)
    rejected(verify, {"result": "success", "outputs": {**reports, "shard_1": "1"}}, sparse)
    rejected(select, sparse, expected + 1)
parts = [select(all_indices, n) for n in shards]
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
verify({"result": "success", "outputs": outputs}, all_indices)
swapped = outputs.copy()
swapped["shard_1"], swapped["shard_12"] = outputs["shard_12"], outputs["shard_1"]
rejected(verify, {"result": "success", "outputs": swapped}, all_indices)
for result in ["cancelled", "skipped", "failure"]:
    rejected(verify, {"result": result, "outputs": outputs}, all_indices)
for key, value in outputs.items():
    missing = outputs.copy()
    del missing[key]
    rejected(verify, {"result": "success", "outputs": missing}, all_indices)
    entries = value.split(",")
    for wrong in ["", ",".join(entries[:-1]), ",".join(entries[:-1] + entries[:1])]:
        rejected(verify, {"result": "success", "outputs": {**outputs, key: wrong}}, all_indices)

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
    for selection, status, reports, message in [
        ("success", "success", outputs, f"All {len(cases)} selected regressions were caught across {len(shards)} jobs"),
        ("success", "success", incomplete, "Missing or incorrect mutation results"),
        ("failure", "success", outputs, "Selection job did not succeed"),
        ("success", "cancelled", outputs, "Mutation jobs did not succeed: cancelled"),
    ]:
        jobs_json = json.dumps({"result": status, "outputs": reports})
        env = {"MUTATION_SELECTION": selection, "MUTATION_JOBS": jobs_json, "PATH": path}
        result = subprocess.run(step["run"].split(), cwd=ROOT, env=env, capture_output=True, text=True, timeout=10)
        assert "python3 from PATH" in result.stderr, "the workflow command ignored PATH"
        if selection == status == "success" and reports == outputs:
            assert result.returncode == 0 and message in result.stdout, result
        else:
            assert result.returncode != 0 and message in result.stderr, result

print(f"All {len(cases)} mutations covered exactly once in shares of {list(map(len, parts))}.")
