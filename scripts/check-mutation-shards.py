#!/usr/bin/env python3
"""Check the CI split without rebuilding any of the mutated projects."""

import json
import os
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from unittest.mock import Mock, patch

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
    def caught(output, errors="", code=101, test="parent"):
        return runner["caught_failure"](subprocess.CompletedProcess([], code, output, errors), test)

    status = "test admission::tests::parent ... FAILED\n"
    split = "test admission::tests::parent ... thread 'child' panicked\nFAILED\n"
    failures = "\nfailures:\n    admission::tests::parent\n\ntest result: FAILED. 0 passed; 1 failed\n"
    assert caught(status + failures), "ordinary Rust failure"
    assert caught(split + failures), "child output can split the status line"
    assert not caught(status + failures, code=0), "require a nonzero exit"
    assert not caught("", "error: could not compile"), "build failure"
    assert not caught("running 0 tests\n\ntest result: ok. 0 passed"), "no matching tests"
    assert not caught("test tests::parent ... FAILED\n\ntest result: FAILED."), "no final failure list"
    assert not caught(status + failures + "\ntest result: ok. 1 passed"), "child failure only"
    assert not caught(status + failures + failures.replace("parent", "parent_child")), "wrong parent"
    assert caught(failures, test="memory.rs"), "integration test binary"
    assert not caught("", status + failures), "a child's report on stderr"
    assert caught("", "\nAssertionError: incorrect result", test="check.py"), "Python failure"
    assert not caught("\nAssertionError: incorrect result", test="check.py"), "a child's error on stdout"


check_failures()


def rejected(check, *args):
    try:
        check(*args)
    except RuntimeError as error:
        return str(error)
    raise AssertionError(f"{check.__name__} accepted incomplete or failed work")


def check_streams(work):
    """The children of a test share its stderr and can write into libtest's last line."""
    # From a full run on main, shortened. The test had failed as it should.
    script = r"""
import os
os.write(1, b"running 1 test\ntest tests::parent ... FAILED\n\nfailures:\n\nfailures:\n    tests::parent\n\ntest result: FAILED")
os.write(2, b"error: io error when listing tests: Os { code: 32, kind: BrokenPipe }\n")
os.write(1, b". 0 passed; 1 failed; 0 ignored\n")
raise SystemExit(101)
"""
    (work / "sample").write_text("right")
    run, replay = runner["run"], runner["replay"]
    names = replay.__globals__
    case = ("repo", "sample", "right", "wrong", "parent")
    with patch.dict(names, {"command": lambda *_: [sys.executable, "-I", "-c", script]}):
        result = run(work, "core", "parent")
    assert runner["caught_failure"](result, "parent"), "child output inside the summary"
    assert not runner["caught_failure"](result, "other"), "a failure of a different test"
    # One that escapes or hangs must not hide the next ones.
    passed = subprocess.CompletedProcess([], 0, "from libtest", "from a child")
    runs = Mock(side_effect=[passed, subprocess.TimeoutExpired("cargo", 180), result])
    with patch.dict(names, {"run": runs}), redirect_stdout(StringIO()) as shown:
        assert replay(work, [case] * 3, [0, 1, 2]) == [2], "only the last one was caught"
    shown = shown.getvalue()
    assert "from libtest\nfrom a child\n" in shown and "Stopped after 180 seconds" in shown, "show why a mistake escapes"
    assert shown.count("::error title=Known mistakes::Mutation escaped parent: right\n") == 2, "name each on the page"
    assert (work / "sample").read_text() == "right", "take each mistake out again"


with tempfile.TemporaryDirectory() as directory:
    check_streams(Path(directory))


def check_unmodified(root):
    """Run what the entries need, all of it and nothing else, on the sources without a mistake.

    A test that fails, hangs or is missing there would seem to catch every mistake."""
    entries = [(crate, "file", "right", "wrong", test) for crate, test in [
        ("cli", "second"), ("cli", "first"), ("cli", "second"), ("core", "third"), ("core", "memory.rs"),
        ("core", "check-suite.py"), ("repo", "check-suite.py"),
    ]]
    cargo = ["cargo", "test", "--offline", "--locked", "-p"]
    library = [*cargo, "modernflowbench", "--lib", "--", "first", "second"]
    core = [*cargo, "modernflowbench-core", "--lib", "--", "third"]
    memory = [*cargo, "modernflowbench-core", "--features", "fixture-tests", "--test", "memory", "--"]
    script = [sys.executable, "-I", "scripts/check-suite.py"]
    names = {"first": "tests::first: test\ntests::second: test\n", "third": "third: test\n", "--list": "measures: test\n"}
    ran = []

    def prepared(entries, broken=None, slow=None, ignored="", names=names):
        work = root / "base"
        ran.clear()

        def start(command, *, cwd, env, timeout, **_):
            assert (cwd, env["CARGO_TARGET_DIR"]) == (work, str(work / "target")), "use the copy that the replays get"
            if "--list" in command:
                listed = names[command[command.index("--") + 1]]
                return subprocess.CompletedProcess(command, 0, ignored if "--ignored" in command else listed)
            ran.append((command, timeout))
            if command == slow:
                raise subprocess.TimeoutExpired(command, timeout)
            return subprocess.CompletedProcess(command, int(command == broken), "output", "reason")

        try:
            with patch.object(subprocess, "run", start):
                runner["prepare"](work, entries)
        except Exception as error:
            return str(error)
        finally:
            shutil.rmtree(work)

    assert prepared(entries) is None, "accept tests that pass"
    commands = {"cli": library, "core": core, "memory.rs": memory, "check-suite.py": script}
    assert ran == [(command, 600) for command in commands.values()], f"each needed test once: {ran}"
    assert prepared([]) is None and not ran, "nothing to run without entries"
    for name, command in commands.items():
        error = prepared(entries, broken=command)
        assert error == f"{name} fails without a mistake\noutput\nreason", error
        error = prepared(entries, slow=command)
        assert error == f"{name} needs over 600 seconds without a mistake", error
    # Cargo also succeeds if a name matches nothing, only a longer name or an ignored test.
    error = prepared(entries, names={**names, "first": "tests::first: test\ntests::second_half: test\n"})
    assert error == "Missing tests in cli : ['second']", error
    error = prepared(entries, ignored="tests::first: test\n")
    assert error == "Missing tests in cli : ['first']", error
    error = prepared(entries, names={**names, "--list": ""})
    assert error == "Missing tests in core memory.rs: ['memory.rs']", error


with tempfile.TemporaryDirectory() as directory:
    check_unmodified(Path(directory))


def check_limits(root):
    """A mistake that hangs is stopped much earlier than the first run, and the reason stays readable."""
    limits = []

    def start(command, timeout=None, **_):
        limits.append(timeout)
        return subprocess.CompletedProcess(command, 101, "\nfailures:\n    tests::parent\n\ntest result: FAILED.", "")

    (root / "sample").write_text("right")
    with patch.object(subprocess, "run", start), redirect_stdout(None):
        runner["replay"](root, [("repo", "sample", "right", "wrong", "parent")], [0])
    assert limits == [180], f"limit of one mistake: {limits}"

    # Children of Cargo outlive a time limit and can write while their folder is deleted.
    main, reason = runner["main"], "cli needs over 600 seconds without a mistake"
    busy, first = OSError(39, "Directory not empty"), Mock(side_effect=RuntimeError(reason))
    with patch.dict(os.environ, TMPDIR=str(root), GITHUB_EVENT_NAME="schedule"), redirect_stdout(None), \
            patch.object(sys, "argv", ["check-mutations.py", "--shard", "2"]), \
            patch.dict(main.__globals__, prepare=first), patch.object(os, "rmdir", side_effect=busy):
        try:
            main()
            error = None
        except Exception as raised:
            error = str(raised)
    assert error == reason, error
    assert first.call_args.args[1] == cases[1::12], "check the tests of this share without a mistake"


with tempfile.TemporaryDirectory() as directory:
    check_limits(Path(directory))


def check_items():
    """Find what differs between two versions, and count what could reach further as the whole file."""
    everything = "everything"

    def differing(path, old, new):
        places = runner["changed"](path, old, new)
        if places == [(0, len(new), False)]:
            return everything
        return [(new[start:end].split("\n")[0].strip(), test) for start, end, test in places]

    sources = {"a.rs": """use std::io;
const LIMIT: u8 = 1;
/// Words
fn first() { let quote = '"'; }
#[cfg(unix)]
fn second() { /* } /* */ */ }
impl Thing {
    fn third(&self) -> [u8; 2] { r#"  } "# }
    fn fourth(&self) {} // "
}
struct Thing { field: u8 }
mod inner {
    use super::Thing;
    #[test]
    fn fifth() {}
    fn helper() {}
}
mod elsewhere;
impl Thing {
    fn sixth(&self) {}
}
""", "a.py": """import os
LIMIT = 1
SECOND = 2
class Thing:
    def third(self): return 1
    def fourth(self): return 2
@cached
def first():
    pass  # Words
"""}
    for path, old, new, want in [
        ("a.rs", "/// Words", "/// Other } words", []),
        ("a.rs", "fn first() { let", "fn first()\n{\n    let", []),
        ("a.rs", "/* } /* */ */", "/* /* */ { \" */", []),
        ("a.rs", "fn first() {", "fn first() { check();", [("fn first() { check(); let quote = '\"'; }", False)]),
        ("a.rs", "#[cfg(unix)]\n", "", [("fn second() { /* } /* */ */ }", False)]),
        ("a.rs", '"  } "', '" }  "', [('fn third(&self) -> [u8; 2] { r#" }  "# }', False)]),
        ("a.rs", "field: u8", "field: u16", [("struct Thing { field: u16 }", False)]),
        # What is gone counts for the item that it was in.
        ("a.rs", '    fn third(&self) -> [u8; 2] { r#"  } "# }\n', "", [("impl Thing {", False)]),
        ("a.rs", "#[cfg(unix)]\nfn second() { /* } /* */ */ }\n", "", everything),
        # Items can have the same name, as the blocks of one type do.
        ("a.rs", "fn sixth(&self) {}", "fn sixth(&self) { check(); }", [("fn sixth(&self) { check(); }", False)]),
        ("a.rs", "impl Thing {\n    fn sixth(&self) {}\n}\n", "", everything),
        ("a.rs", "fn fifth() {}", "fn fifth() { check(); }", [("#[test]", True)]),
        ("a.rs", "    #[test]\n", "", [("fn fifth() {}", False)]),
        ("a.rs", "fn helper() {}", "fn helper() { check(); }", [("fn helper() { check(); }", False)]),
        ("a.rs", "mod inner {", "#[cfg(test)]\nmod inner {", [("#[cfg(test)]", False)]),
        # Anything in the file can depend on these.
        ("a.rs", "use std::io;", "use std::fs;", everything),
        ("a.rs", "use super::Thing;", "use super::*;", everything),
        ("a.rs", "LIMIT: u8 = 1", "LIMIT: u8 = 2", everything),
        ("a.rs", "const LIMIT: u8 = 1;", "static LIMIT: u8 = 1;", everything),
        ("a.rs", "struct Thing {", "type Other = u8;\nstruct Thing {", everything),
        ("a.rs", "struct Thing {", "macro_rules! check { () => {} }\nstruct Thing {", everything),
        ("a.rs", "struct Thing {", "thread_local! { static A: u8 = 1; }\nstruct Thing {", everything),
        ("a.rs", "use std::io;", "#![allow(unused)]\nuse std::io;", everything),
        ("a.rs", "struct Thing {", "struct_of! { u8 }\nstruct Thing {", everything),
        ("a.rs", "mod elsewhere;\n", "", everything),
        ("a.rs", "mod elsewhere;\n", "mod elsewhere;\nmod another;\n", everything),
        # So does a file that this cannot read.
        ("a.rs", "struct Thing {", "struct Thing", everything),
        ("a.rs", "/* */ */", "/* */", everything),
        ("a.rs", "struct Thing", "strange Thing", everything),
        ("a.py", "# Words", "# Other words", []),
        ("a.py", "return 2", "return 3", [("def fourth(self): return 3", False)]),
        ("a.py", "    def third(self): return 1\n", "", [("class Thing:", False)]),
        ("a.py", "class Thing:", "class Thing(Other):", [("class Thing(Other):", False)]),
        ("a.py", "@cached\n", "@cached\n@other\n", [("@cached", False)]),
        ("a.py", "@cached\ndef first():\n    pass  # Words\n", "", everything),
        ("a.py", "import os", "import sys", everything),
        ("a.py", "LIMIT = 1", "LIMIT = 2", everything),
        ("a.py", "LIMIT = 1\nSECOND = 2\n", "SECOND = 2\nLIMIT = 1\n", everything),
        ("a.py", "def first():", "def first(:", everything),
    ]:
        text = sources[path]
        assert text.count(old) == 1, old
        found = differing(path, text, text.replace(old, new))
        assert found == want, (old, new, found)
    assert differing("a.rs", None, sources["a.rs"]) == everything, "a new file"
    assert differing("setup", "a", "b") == everything, "neither Rust nor Python"


check_items()


def check_connections(root):
    """Pick the mistakes whose own place or test changed, and name each test file that can be blinded."""
    source = "crates/bench-core/src/"
    text = """fn one() { 1; 11 }
fn two() { 2 }
mod tests {
    #[test]
    fn checks_one() {}
    #[test]
    fn checks_two() {}
    fn helper() {}
}
"""
    near = "#[test]\nfn checks_near() {}\n"
    far = "#[test]\nfn checks_far() {}\n"
    for path, written in [("a.rs", text), ("near.rs", near), ("other/far.rs", far)]:
        (root / source / path).parent.mkdir(parents=True, exist_ok=True)
        (root / source / path).write_text(written)
    entries = [("core", "a.rs", "1; 11", "0", "checks_one"), ("core", "a.rs", "{ 2 }", "{ 0 }", "checks_two"),
               ("core", "near.rs", "checks_near", "", "checks_near"), ("core", "other/far.rs", "checks_far", "", "checks_far")]
    files = runner["test_files"](root, entries)
    none = [None] * 4
    for now, old, want, blinded in [
        ("1; 11", "1; 11; 111", ["source", *none[1:]], "a.rs other/far.rs"),  # Something is gone.
        ("fn two", "fn more() {}\nfn two", ["source", "source", None, None], "a.rs other/far.rs"),
        ("{ 2 }", "{ 3 }", [None, "source", None, None], "a.rs other/far.rs"),
        ("fn two", "#[cfg(unix)]\nfn two", [None, "source", None, None], "a.rs other/far.rs"),
        ("checks_two() {}", "checks_two() { check(); }", [None, "test", None, None], "a.rs"),
        ("fn checks_two", "#[ignore]\n    fn checks_two", [None, "test", None, None], "a.rs"),
        ("helper() {}", "helper() { check(); }", none, "a.rs other/far.rs"),
        ("{ 2 }", "{ 2 } // Words", none, "a.rs"),
    ]:
        before = {source + "a.rs": text.replace(now, old)}
        why, found, _ = runner["connections"](root, {source + "a.rs"}, entries, files, (), before.get)
        assert why == want, (old, why)
        assert found == {source + name for name in blinded.split()}, (old, found)
    why, found, _ = runner["connections"](root, {source + "a.rs"}, entries, files, {entries[3]}, {source + "a.rs": text}.get)
    assert why == [None, None, None, "entry"], "a new entry"


with tempfile.TemporaryDirectory() as directory:
    with patch.dict(runner["TEST_USERS"], {"crates/bench-core/src/a.rs": ("crates/bench-core/src/other/",)}):
        check_connections(Path(directory))


def check_draw():
    """Draw from what the change does not reach. The same seed gives the same entries."""
    drawn = runner["drawn"]
    rows = [("core", "a.rs", str(i), "", "test") for i in range(400)]
    files = [{"large"}] * 390 + [{"small"}] * 5 + [{"last"}] * 5
    why = ["entry"] * 50 + [None] * 350
    draws = [drawn(rows, files, why, {"small"}, seed) for seed in range(20)]
    for seed, draw in enumerate(draws):
        assert draw == drawn(rows, files, why, {"small"}, seed), "repeat the draw with its seed"
        assert len(draw) == len(set(draw)) and min(draw) >= 50, "draw each entry once, and only from the rest"
        assert any(files[i] == {"small"} for i in draw), "reach each test file that can be blinded"
        assert len(draw) in {64, 65} and len(set(draw[:64])) == 64, f"no more than needed: {len(draw)}"
    assert len(set().union(*draws)) > 300, "another seed draws others"
    assert drawn(rows, files, ["entry"] * 400, {"small"}, 1) == [], "nothing is left"


check_draw()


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
    script = ("repo", "setup", "sample", "bad", "example.py")
    integration = ("core", "d.rs", "literal", "miss", "memory.rs")
    rows = [a, b, script, integration]
    source = "crates/bench-core/src/"
    path = runner["RUNNER"]

    def program(entries):
        return (f"CASES = {entries[:1]!r}\nCASES += {entries[1:-1]!r}\nGRADING = {entries[-1:]!r}\nCASES += GRADING\n"
                "TEST_USERS = {'helper': ('user',)}\n")

    def expect(want, reason=""):
        got, why = runner["selection"]("pull_request", False, root, rows, seed="7")
        assert got == want and reason in why, (got, want, reason, why)

    def change(filename, text, want, reason=""):
        path = root / filename
        saved = path.read_text() if path.exists() else None
        write(filename, text)
        commit(base, head)
        expect(want, reason)
        if saved is None:
            path.unlink()
        else:
            path.write_text(saved)

    git("init", "-q")
    write(path, program(rows))
    write("setup", "sample")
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
    expect(all_rows, "merge base or selection unavailable")
    change("README.md", "docs", [], "0 at random with seed 7; 4 left to the full list on main")
    change("setup", "sample!", [2])
    for event in ("push", "workflow_dispatch"):
        assert runner["selection"](event, False, root, rows)[0] == all_rows, "main, tags and manual need all"
    change(source + "a.rs", "a!", [0], "0 new or changed entries, 1 source, 0 test, 0 for a")
    change(source + "check_b.rs", "#[test] fn tests_b() { check(); }", [1],
           "0 new or changed entries, 0 source, 1 test, 0 for a")
    change(source + "check_b.rs", "fn tests_b() {}", all_rows, "could not locate every test")
    change("scripts/example.py", "assert 1", [2], "1 test")
    change("crates/bench-core/tests/memory.rs", "#[test] fn measures() { changed(); }", [3])
    # Three of each test file are all entries here.
    for shared in ("Cargo.toml", "crates/bench-core/Cargo.toml", "Cargo.lock", "build.rs",
                   "requirements-dev.txt", ".cargo/config.toml", "rust-toolchain", "rust-toolchain.toml",
                   ".github/workflows/labs.yml", ".github/actions/build/action.yml", "plan/m0/answer.json",
                   "fixtures/shared.txt", "tests/check.sh"):
        change(shared, "global", all_rows, "4 for a change that can reach everything, 0 at random")
    for shared in ("test_support.rs", "suite/fixture.rs"):
        change(source + shared, "global", all_rows, "4 for a change that can reach everything, 0 at random")
    # Only a change to the check itself needs the full list.
    for check in (".github/workflows/ci.yml", "scripts/check-mutation-shards.py", "scripts/changed_items.py"):
        change(check, "changed", all_rows, "check of the mutation runner changed")
    code = "mutation runner changed"
    change(path, program(rows) + "def replay(): pass\n", all_rows, code)
    change(path, program(rows).replace("CASES += GRADING", "CASES += []"), all_rows, code)
    change(path, program(rows).replace("('user',)", "('user', 'src/' + 'other')"), all_rows, "4 for a change that")
    change(path, program(rows).replace("('user',)", "tuple('user')"), all_rows, code)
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
    # Both sides count. A function of a.rs lost a line, and the entry is in another one.
    write(source + "a.rs", "fn a() {}\nfn other() {\n    line();\n}\n")
    base = commit(head)
    change(source + "a.rs", "fn a() {}\nfn other() {}\n", [], "0 source")
    change(source + "a.rs", "fn a() {}\n", [0], "1 source")
    write(source + "a.rs", "a")
    base = commit(head)
    # Insertion shifts the indices of unchanged entries. Change one old entry too.
    rows.insert(0, c)
    rows[2] = (*b[:3], "changed", b[-1])
    change(path, program(rows), [0, 2], "2 new or changed entries, 0 source, 0 test, 0 for a")
    rows.pop(0)
    rows[1] = b
    # Exercise planning and the independent gate on a small merge with no
    # replay work, then on one with a single assigned test. Neither command
    # should need Cargo or job outputs from the selector to derive the indices.
    prefix, _, rest = (ROOT / path).read_text().partition("\nCASES = [")
    assert rest.count("SAMPLE = 64\n") == 1, "draw 64 entries at random"
    def install(entries, sample=0):
        code = rest.split("CASES += GRADING\n", 1)[1].replace("SAMPLE = 64\n", f"SAMPLE = {sample}\n")
        write(path, prefix + "\n" + program(entries) + code)

    shutil.copy(ROOT / "scripts/changed_items.py", root / "scripts")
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
        # All jobs of a run draw the same entry, from the number of the run.
        install(rows, 1)
        base = commit(head)
        write("README.md", "drawn")
        commit(base, head)
        drawn = set()
        for number in "123456":
            with patch.dict(runner["selection"].__globals__, SAMPLE=1):
                [index], _ = runner["selection"]("pull_request", False, root, rows, seed=number)
            drawn.add(index)
            jobs = {"result": "success", "outputs": {"shard_1": str(index)}}
            env |= {"GITHUB_RUN_ID": number, "MUTATION_JOBS": json.dumps(jobs)}
            result = subprocess.run([*cmd, "--verify-shards"], cwd=root, env=env, capture_output=True,
                                    text=True, timeout=10)
            assert result.returncode == 0 and f"1 at random with seed {number};" in result.stdout, result
        assert len(drawn) > 1, "another run draws another entry"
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
    main = runner["main"]
    with patch.object(sys, "argv", [path, "--check-catalog"]), patch.dict(main.__globals__, ROOT=root, CASES=[a]):
        def listed(output):
            return patch.object(subprocess, "check_output", side_effect=[output, ""])

        with listed("tests_a: test\n"), patch("builtins.print"):
            main()
        with listed("tests_other: test\n"):
            rejected(main)
        write(source + "a.rs", "aa")
        with listed("tests_a: test\n"):
            rejected(main)
    rejected(runner["selection"], "pull_request", True, root, rows)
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


def check_related(root):
    """Find every test file that can depend on a file which no entry names, and run one entry for each."""
    cli, core = "crates/bench-cli/src/", "crates/bench-core/src/"
    entries = []
    for crate, source, test, name in [
        ("cli", "broker/mod.rs", "broker/tests.rs", "receipts"),
        ("cli", "broker/storage.rs", "broker/tests/concurrent.rs", "replies"),
        ("cli", "trial/mod.rs", "trial/tests.rs", "pauses"),
        ("cli", "report/mod.rs", "report/mod.rs", "totals"),
        ("core", "suite/activity/mod.rs", "suite/activity/tests.rs", "labels"),
        ("core", "suite/plan.rs", "suite/plan.rs", "plans"),
        ("core", "suite/plan.rs", None, "check-suite.py"),
        ("core", "suite/plan.rs", "../tests/memory.rs", "memory.rs"),
        *[("core", "suite/plan.rs", None, "plans")] * 4,
    ]:
        entries.append((crate, source, "old", "new", name))
        if test:
            path = root / f"crates/bench-{crate}/src" / test
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"#[test]\nfn {name.removesuffix('.rs')}() {{}}\n")
    for path in (cli + "broker/mod.rs", cli + "broker/storage.rs", cli + "trial/mod.rs", core + "suite/activity/mod.rs"):
        (root / path).touch()
    with (root / cli / "report/mod.rs").open("a") as file:
        file.write('const _: &str = include_str!(\n    "../../../bench-core/src/suite/activity/examples.json"\n);\n')
        file.write('const _: &[u8] = include_bytes!("../../../bench-core/src/suite/activity/examples.bin");\n')

    plans = [5, 6, 7, 8, 9, 10, 11]
    sample = {0, 1, 2, 3, 4, 5, 6, 7, 8, 10}  # Three of the five entries that plan.rs tests.
    files = runner["test_files"](root, entries)
    for path, connected, everywhere in [
        (cli + "broker/tests.rs", [0, 1, 2, 3], False),
        (cli + "broker/tests/concurrent.rs", [0, 1, 2], False),
        (cli + "broker/tests/adapters.rs", [0, 1], False),  # Tests in the same module.
        (cli + "broker/tests/wire/tests.rs", [0, 1], False),
        (cli + "trial/tests.rs", [2], False),  # Its only test. No other file uses its helpers.
        (cli + "trial/tests/limits.rs", [2], False),
        (cli + "admission/tests.rs", [2], False),
        (cli + "admission/worker.rs", [2], False),
        (cli + "suite/tests.rs", [2], False),
        (cli + "trial/lab.py", [2], False),
        (cli + "trial/pilot/data/worker.py", [2], False),  # The closest folder above.
        (core + "suite/activity/rules.json", [4], False),
        (core + "suite/activity/examples.json", [3, 4], False),  # The report includes it.
        (core + "suite/activity/examples.bin", [3, 4], False),
        (core + "suite/schema.json", plans, False),
        (core + "suite/fixture.rs", plans, True),
        (core + "suite/tests.rs", plans, False),
        ("crates/bench-core/tests/data/rules.json", [7], False),
        ("crates/bench-core/examples/lock_suite.rs", [6], False),
        # Nothing in the list is known to depend on these.
        ("crates/bench-core/examples/other.rs", [], True),
        ("crates/bench-cli/tests/http/api/app.py", [], True),
        ("crates/bench-environment/src/lib.rs", [], True),
        ("crates/bench-environment/src/tests.rs", [], True),
        ("crates/bench-cli/Cargo.toml", [], True),
        ("scripts/lab/storage.py", [], False),
    ]:
        why, blinded, _ = runner["connections"](root, {path}, entries, files, (), lambda _: None)
        found = [i for i, reason in enumerate(why) if reason or files[i] & blinded]
        assert found == connected, (path, found, connected, why)

        def git(command, **_):
            if "show" in command:
                raise subprocess.CalledProcessError(128, command)  # A new file.
            return path.encode() + b"\0" if "diff" in command else b""

        with patch.object(subprocess, "check_output", git):
            got, why = runner["selection"]("pull_request", False, root, entries)
        if everywhere:
            assert sample <= set(got) <= sample | set(connected), (path, got, why)
        else:  # One entry for each test file, however many it tests.
            assert set(got) <= set(connected), (path, got, why)
            reached = sorted(min(files[i]) for i in got)
            assert reached == sorted({min(files[i]) for i in connected}), (path, got, why)
        # Name what did not run, and do not count an entry twice.
        for name, report in [
            ("broker/tests.rs", "0 source, 1 test, 0 for a change that can reach everything, 3 at random with seed ; "
                                "8 left to the full list on main"),
            ("core/src/suite/fixture.rs", "0 source, 0 test, 10 for a change that can reach everything, "
                                          "1 at random with seed ; 1 left to the full list on main"),
        ]:
            assert not path.endswith(name) or report in why, (path, why)


def check_sample():
    # One area per test file, however long. A test name can exist in two files.
    files = [{"a"}] * 7 + [{"b"}] + [{"c"}] * 2 + [{"c", "d"}]
    assert runner["sampled"](files) == {0, 2, 4, 7, 8, 9, 10}, "three evenly spaced entries of each test file"
    files = runner["test_files"](ROOT, cases)
    sample = runner["sampled"](files)
    assert set().union(*(files[i] for i in sample)) == set().union(*files), "reach every test file"


def test_paths(root, src):
    """Follow every path through a Rust tests module to the files that define it."""
    texts = {str(file.relative_to(root)): file.read_text() for file in sorted((root / src).rglob("*.rs"))}

    def module(file):
        *parents, name = file.removeprefix(src + "/").removesuffix(".rs").split("/")
        return (*parents,) if name in {"mod", "lib", "main"} else (*parents, name)

    def expand(imports):
        # Write a::{b, c::{d}} as a::b, a::c::d, starting with the inner braces.
        while True:
            imports, count = re.subn(
                r"\b([\w:]+)::\{([^{}]*)\}",
                lambda m: ", ".join(f"{m[1]}::{name.strip()}" for name in m[2].split(",") if name.strip()), imports)
            if not count:
                return imports

    homes = {module(file): file for file in texts}
    for file, text in texts.items():
        if re.search(r"^(?:pub.* )?mod tests \{$", text, re.M):
            homes.setdefault((*module(file), "tests"), file)
    for file, text in texts.items():
        # Inline modules change the meaning of super. Rustfmt aligns their braces.
        inline = [(m.start(), text.index(f"\n{m[1]}}}\n", m.start()), m[2])
                  for m in re.finditer(r"^( *)(?:pub.* )?mod (\w+) \{$", text, re.M)]
        statements = list(re.finditer(r"^ *(pub(?:\([^)]*\))? )?use\s[^;]+;", text, re.M))
        found = [(m, path) for m in statements for path in re.findall(r"\b(?:\w+::)*tests\b(?:::\w+)?", expand(m[0]))]
        found += [(m, m[0]) for m in re.finditer(r"\b(?:\w+::)*tests::\w+", text)
                  if not any(s.start() < m.start() < s.end() for s in statements)]
        for match, path in found:
            line = 1 + text.count("\n", 0, match.start())
            exported = match.re.groups and match[1]
            assert not exported, f"Do not re-export test helpers. Setup cannot follow them: {file}:{line}"
            scope = module(file) + tuple(name for start, end, name in inline if start < match.start() < end)
            names = path.split("::")
            end = names.index("tests") + 1
            names, member = names[:end], names[end:]
            if names[0] in {"crate", "self", "super"}:
                scope = () if names[0] == "crate" else scope
                while names[0] in {"crate", "self", "super"}:
                    scope = scope[:-1] if names.pop(0) == "super" else scope
                scopes = [scope]
            else:  # An imported or a local name. Take the closest match.
                scopes = [scope[:n] for n in range(len(scope), -1, -1)]
            target = next(((*s, *names) for s in scopes if (*s, *names) in homes), None)
            assert target, f"Cannot find {path}, used in {file}:{line}"
            yield file, line, homes[target]
            if member and (*target, *member) in homes:
                yield file, line, homes[(*target, *member)]


def check_test_users(root, src):
    users = runner["test_users"]
    for file, line, helper in test_paths(root, src):
        # Whoever uses this file's own helpers also depends on the one it uses.
        for user in (file, *users(file)) if file != helper else ():
            assert user.startswith(users(helper)), f"Add {user} to TEST_USERS for {helper}, used in {file}:{line}"


def check_references(root):
    src = "crates/bench-cli/src"

    def write(path, text):
        path = root / src / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    for path in ("lib.rs", "suite/mod.rs", "suite/tests.rs", "trial/mod.rs", "trial/tests.rs", "trial/grading/mod.rs",
                 "trial/grading/tests.rs", "broker/mod.rs", "broker/tests.rs", "broker/tests/concurrent.rs"):
        write(path, "")
    write("prepare/tools.rs", "mod tests {\n    pub(crate) fn tool() {}\n}\n")
    write("trial/pooled.rs", "use crate::{\n    suite::{Suite, tests::ran},\n};\nmod tests {\n"
                             "    use super::super::tests::Fake;\n}\nfn wait() { crate::broker::tests::concurrent::reply() }\n")
    write("suite/lab.rs", '// Runs "suite::tests::child".\nuse super::tests::ran;\nuse crate::broker::tests;\n')
    write("verifier/tests.rs", "")
    write("verifier/tests/project.rs", "use super::super::tests::scratch;")  # One module needs no entry.
    write("verifier/mod.rs", "// Hidden checks can use projects\nfn qualify(tests: bool) {\n    let _ = tests;\n}\n")
    write("stages/store.rs", "mod tests {\n}\n")
    check_test_users(root, src)
    for path, text, helper in [
        ("report/mod.rs", "fn new() { crate::suite::tests::ran() }", "suite/tests.rs"),
        ("report/mod.rs", "use crate::{\n    suite::{Suite, tests::{ran, other}},\n};", "suite/tests.rs"),
        ("report/mod.rs", "use crate::suite;\nfn new() { suite::tests::ran() }", "suite/tests.rs"),
        ("report/mod.rs", "use crate::broker::tests::concurrent::reply;", "broker/tests/concurrent.rs"),
        ("report/mod.rs", "use crate::trial::tests;", "trial/tests.rs"),
        # A use in the same top folder counts as well, with and without inline modules.
        ("trial/files.rs", "use super::grading::tests::store;", "trial/grading/tests.rs"),
        ("trial/grading/cells.rs", "mod tests {\n    use super::super::tests::store;\n}\n", "trial/grading/tests.rs"),
        ("trial/files.rs", "use crate::prepare::tools::tests::tool;", "prepare/tools.rs"),
        # The stages may use their store's helpers, but the report uses the stages.
        ("stages/tests.rs", "use super::store::tests::open;", "stages/store.rs"),
        ("trial/new.rs", "pub(crate) use super::tests::Fake;", "Do not re-export"),
        ("trial/new.rs", "use super::missing::tests::Fake;", "Cannot find super::missing::tests"),
    ]:
        file = root / src / path
        saved = file.read_text() if file.exists() else ""
        write(path, text)
        want = helper if " " in helper else f"to TEST_USERS for {src}/{helper}, used in {src}/{path}:"
        result = "accepted"
        try:
            check_test_users(root, src)
        except AssertionError as error:
            result = str(error)
        assert want in result, (path, text, want, result)
        write(path, saved)


# Show what belongs to a change, without what is drawn at random as well.
with patch.dict(runner["selection"].__globals__, SAMPLE=0):
    with tempfile.TemporaryDirectory() as directory:
        check_selection(Path(directory))
    with tempfile.TemporaryDirectory() as directory:
        source = "crates/bench-core/src/suite/"
        with patch.dict(runner["TEST_USERS"], {source + "tests.rs": (source + "plan.rs",)}):
            check_related(Path(directory))
check_sample()
with tempfile.TemporaryDirectory() as directory:
    source = "crates/bench-cli/src/"
    with patch.dict(runner["TEST_USERS"], {source + "stages/tests.rs": (source + "report/",),
                                           source + "stages/store.rs": (source + "stages/",)}):
        check_references(Path(directory))
for crate in sorted((ROOT / "crates").iterdir()):
    check_test_users(ROOT, f"crates/{crate.name}/src")
for script in sorted((ROOT / "scripts").glob("*.py")):
    if script.name not in {"check-mutations.py", "check-mutation-shards.py"} and "lock_suite" in script.read_text():
        users = runner["test_users"]("crates/bench-core/examples/lock_suite.rs")
        assert f"scripts/{script.name}" in users, f"Add {script.name} to TEST_USERS for lock_suite.rs"

_, actual, _ = runner["catalog"]((ROOT / runner["RUNNER"]).read_text())
assert actual == Counter(cases), "read the full list, including grading, as data"

for listed, ignored in [("tests_a: test\n", "tests_a: test\n"), ("tests_other: test\n", "")]:
    with patch.object(subprocess, "check_output", side_effect=[listed, ignored]):
        rejected(runner["check_compiled"], [("core", "a.rs", "a", "b", "tests_a")])

workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
assert workflow.get("concurrency") == {
    "group": "ci-${{ github.event_name }}-${{ github.event.pull_request.number || github.run_id }}",
    "cancel-in-progress": "${{ github.event_name == 'pull_request' }}",
}, "supersede only earlier runs of the same PR"
# YAML 1.1 reads the word on as true.
assert workflow[True] == {
    "schedule": [{"cron": "17 10,22 * * *"}], "pull_request": None, "workflow_dispatch": None, "workflow_call": None,
}, "run the full list on main twice a day and by hand, not after every merge"
jobs = workflow["jobs"]
assert jobs["setup"] == {
    "if": "github.event_name != 'schedule'",
    "uses": "./.github/workflows/setup.yml",
}, "include setup unless every merge has run it"
setup = yaml.load((ROOT / ".github/workflows/setup.yml").read_text(), Loader=yaml.BaseLoader)
assert setup["on"] == {"push": {"branches": ["main"]}, "workflow_call": ""}, "run setup on every merge"
# Nothing here may skip a check or forgive its failure: no condition, no other shell, no default.
assert set(setup) == {"name", "on", "permissions", "jobs"}, "never coalesce setup or change its shell"
toolchain = "rustup toolchain install stable --profile minimal"
commands = {
    "setup": [f"{toolchain} --component rustfmt,clippy", "./setup --without-tests",
              ".venv/bin/python -I scripts/check-preflight.py --large",
              'mkdir ModernFlowBench\nif bash < "$GITHUB_WORKSPACE/setup" 2>setup-error; then\n  exit 1\nfi\n'
              "grep -F 'ModernFlowBench already exists' setup-error\n"],
    "tests": [toolchain, "cargo test --locked --workspace",
              "cargo test --locked --lib -p modernflowbench render::instrumented_hostile_report -- --ignored --exact"],
}
assert set(setup["jobs"]) == set(commands), "setup is these two jobs"
for name, job in setup["jobs"].items():
    assert set(job) == {"name", "runs-on", "timeout-minutes", "steps"}, "both jobs run on every merge"
    assert [step["run"] for step in job["steps"] if "run" in step] == commands[name], f"{name} must run every check"
    for step in job["steps"]:
        assert set(step) <= {"uses", "with", "name", "env", "working-directory", "run"}, "a failure must count"
# The shares run only what they need, so a test that fails beside others shows up only here.
# Compare whole lines. One that is commented out or ignores a failure checks nothing.
steps = {line.strip() for file in ("setup", "scripts/check-suite.py")
         for line in (ROOT / file).read_text().splitlines()}
python = ".venv/bin/python3 -I scripts/"
needed = {'./scripts/check-rust.sh "$@"', 'main "$@"', f"{python}check-mutations.py --check-catalog",
          'runpy.run_path(str(ROOT / "scripts/check-verifier.py"))'}
assert needed <= steps, f"setup must run {needed - steps}"
for script in sorted({case[4] for case in cases if case[4].endswith(".py")} - {"check-verifier.py"}):
    lines = {f"{python}{script}", f'{python}{script} "${{CARGO_TARGET_DIR:-target}}/release/bench"'}
    assert not lines.isdisjoint(steps), f"setup must run {script}"
script = (ROOT / "setup").read_text()
assert "\nset -euo pipefail\n" in script, "the first failure ends setup"
checks = script.split("    prepare_python\n")[1].split("    local checks=")[0].splitlines()
spec = '    PATH="$PWD/.venv/bin:$PATH" ./scripts/check-spec.sh'
assert checks[:2] == ['    ./scripts/check-rust.sh "$@"', spec], "setup checks the code and the specification"
for line in checks[2:]:
    assert re.fullmatch(r' {4}\.venv/bin/python3 -I scripts/check-[a-z-]+\.py( --check-catalog| "[^"]+")?', line), (
        f"setup only runs checks here and never ends early: {line}")
with tempfile.TemporaryDirectory() as directory:
    cargo = Path(directory, "cargo")
    cargo.write_text('#!/bin/sh\necho "$@" >> "$CALLS"\n[ "$1" != "$BROKEN" ]\n')
    cargo.chmod(0o700)
    rust = ["fmt --all -- --check", "clippy --locked --workspace --all-targets --all-features -- -D warnings",
            "test --locked --workspace", "build --locked --workspace --release"]
    for option, expected in [([], rust), (["--without-tests"], rust[:2] + rust[3:]), (["--without-tests-too"], rust)]:
        for broken in [None, *expected]:
            calls = Path(directory, "calls")
            calls.write_text("")
            result = subprocess.run(["bash", "scripts/check-rust.sh", *option], cwd=ROOT, timeout=15, env={
                "PATH": directory + ":/usr/bin:/bin", "CI": "true", "CALLS": str(calls), "BROKEN": (broken or "nothing").split()[0]})
            assert (result.returncode == 0) == (broken is None), f"a failure of {broken} must count"
            last = expected.index(broken) + 1 if broken else None
            assert calls.read_text().splitlines() == expected[:last], "only the tests are left out, and only if asked"
release = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
allowed = {"contents": "read", "actions": "read"}
assert jobs["regressions"]["permissions"] == release["jobs"]["checks"]["permissions"] == allowed, (
    "GitHub refuses to start a release whose CI job asks for more than the caller grants"
)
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
assert jobs["shards"]["timeout-minutes"] == 120, "keep the time limit per share"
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
covers = gate["steps"][-2]
assert covers["if"] == "github.ref == 'refs/heads/main'", "only main has earlier full runs"
assert covers["continue-on-error"] is True, "an unavailable list of merges says nothing about the mistakes"
assert covers["env"] == {"GH_TOKEN": "${{ github.token }}"}, "read earlier runs"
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
for count, expected in [(1, 1), (32, 1), (33, 2), (385, 12)]:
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
        env = {"MUTATION_SELECTION": selection, "MUTATION_JOBS": jobs_json, "PATH": path, "GITHUB_ACTIONS": "true"}
        result = subprocess.run(step["run"].split(), cwd=ROOT, env=env, capture_output=True, text=True, timeout=10)
        assert "python3 from PATH" in result.stderr, "the workflow command ignored PATH"
        if selection == status == "success" and reports == outputs:
            assert result.returncode == 0 and message in result.stdout, result
        else:
            assert result.returncode != 0 and message in result.stderr, result
            assert f"::error title=Known mistakes::{message}" in result.stdout, "show the reason on the page of the run"

    # A failure on main can come from any merge since the last full run that passed.
    program = Path(directory, "bin/gh")
    program.parent.mkdir()
    program.write_text(r"""#!/bin/sh
case "$1 $2" in
    "api repos/some/project/actions/workflows/ci.yml/runs?branch=main&event=$NEWER&status=success&per_page=1")
        printf '%s\n' "{\"workflow_runs\": [$LAST]}" ;;
    "api repos/some/project/actions/workflows/ci.yml/runs?branch=main&event=$OLDER&status=success&per_page=1")
        printf '%s\n' "{\"workflow_runs\": [$RUN]}" ;;
    "api repos/some/project/compare/0123456789...abcdef")
        printf '%s\n' '{"commits": [{"commit": {"message": "Use 100% (#1)\n\nDetails"}}, {"commit": {"message": "Next (#2)"}}]}' ;;
    *) exit 1 ;;
esac
""")
    program.chmod(0o700)
    env = {"GITHUB_REPOSITORY": "some/project", "GITHUB_SHA": "abcdef",
           "PATH": f"{program.parent}{os.pathsep}{os.environ['PATH']}"}
    # The last full run can be a scheduled or a manual one. There may be none of the other kind, or none at all.
    last = '{"head_sha": "0123456789", "created_at": "2026-12-30T22:17:00Z"}'
    earlier = '{"head_sha": "9876543210", "created_at": "2026-12-30T10:17:00Z"}'
    title = "Merges since the last full run that passed"
    merged = f"::notice title={title} (0123456)::Use 100%25 (#1)%0ANext (#2)\n"
    for newer, older, runs, notice in [
        ("schedule", "workflow_dispatch", (last, earlier), merged),
        ("workflow_dispatch", "schedule", (last, earlier), merged),
        ("schedule", "workflow_dispatch", (last, ""), merged),
        ("schedule", "workflow_dispatch", ("", ""), f"::notice title={title}::No full run has passed yet\n"),
    ]:
        kinds = {"NEWER": newer, "OLDER": older, "LAST": runs[0], "RUN": runs[1]}
        result = subprocess.run(covers["run"].split(), cwd=ROOT, env={**env, **kinds},
                                capture_output=True, text=True, timeout=10)
        assert result.stdout == notice, result

print(f"All {len(cases)} mutations covered exactly once in shares of {list(map(len, parts))}.")
