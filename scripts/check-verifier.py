#!/usr/bin/env python3
"""Check the service protocol with synthetic subprocesses, never project code."""
import datetime
import io
import json
import os
import runpy
import stat
import subprocess
import sys
import time
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

if not __debug__:
    raise SystemExit("Assertions required")

helpers = Path(__file__).resolve().parents[1] / "crates/bench-cli/src/verifier"
observer = runpy.run_path(str(helpers / "collect.py"),
                          init_globals={"BUILD": "trusted helper", "MANIFEST": "manifest helper"})
collect = observer["collect"]
check = observer["checked_tests"]
tests = dict(target="rates", names=["small", "zero"])
summary = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
body = "\nrunning 2 tests\ntest small ... ok\ntest zero ... ok\n\n" + summary + "\n\n"
assert check(body, tests["names"]), "exact test inventory"
assert check(body.replace("small ...", "small - should panic ..."), tests["names"]), "expected panic"
for bad in ["", "PASS", summary, body + "PASS", body.replace("zero", "small"), body.replace("zero", "other"),
            body.replace(" ... ok", " ... ignored"), body.replace("2 passed", "1 passed"), body.replace(summary, "")]:
    assert not check(bad, tests["names"]), "missing, extra, duplicate or ignored test"
assert not check(body, []), "empty test inventory"

recipe = dict(root="sub", argv=["/tools/bin/cargo", "build", "--config", "setting"])
job = dict(recipe=recipe, tests=tests)
profile = ["--config", 'profile.dev.panic="unwind"', "--config", 'profile.dev.lto="off"',
           "--config", 'profile.release.panic="unwind"', "--config", 'profile.release.lto="off"']


def manifests():
    helper = runpy.run_path(str(helpers / "manifest.py"))
    effective = helper["effective"]
    toml = helper["toml"]
    assert toml(datetime.date(2020, 7, 1)) == "2020-07-01", "date metadata"
    assert toml(datetime.time(14, 20)) == "14:20:00", "time metadata"
    assert toml(float("inf")) == "inf" and toml(float("nan")) == "nan", "special float metadata"
    assert toml("\x7f") == r'"\u007f"', "escape DEL"
    old = dict(project=dict(autotests=False))
    assert effective(old, {"project": {}}) == b'"project" = {"autotests" = false}\n', "old package spelling"
    original = dict(package=dict(autotests=False), test=[dict(name="rates", path="tests/rates.rs")],
                    bin=[dict(name="helper", path="tests/helpers/helper.rs")])
    edited = deepcopy(original)
    edited["package"].update(version="2.0.0", metadata={"a.b": [True, 2, "α\n\"β\""]})
    edited["bin"].insert(0, dict(name="server", path="src/tests/server.rs"))
    edited["bin"].insert(1, dict(name="tools", path="tests_tools/main.rs"))
    expected = deepcopy(edited)
    assert effective(original, edited) == b"", "no overlay for unrelated edits"
    del edited["package"]["autotests"]
    edited["test"] = [dict(name="rates", path="tests/rates/main.rs"), dict(name="extra")]
    edited["bin"][-1]["path"] = "tests/bin/helper.rs"
    for key, path in [("bin", "tests/tools/main.rs"), ("example", "./tests/ex.rs"), ("bench", "src/../tests/b.rs")]:
        edited.setdefault(key, []).append(dict(name="added", path=path))
    result = effective(original, edited)
    assert result and edited == expected, "restore test declarations, keep versions and unrelated targets"
    if sys.version_info >= (3, 11):
        import tomllib
        assert tomllib.loads(result.decode()) == expected, "round trip nested Cargo metadata"
    assert effective({}, edited) and "test" not in edited and "autotests" not in edited["package"], "restore defaults"
    for kind in ("bin", "example", "bench"):
        original = {kind: [dict(name="helper", path="tests/helper.rs")]}
        edited = {}
        assert effective(original, edited) and edited == original, "reinstate removed helper"

    # Inspect the text passed to the parser, including on Python 3.10.
    with TemporaryDirectory() as directory:
        manifest = Path(directory) / "Cargo.toml"
        manifest.write_bytes("[package]".encode("utf-8-sig"))
        original = io.BytesIO("[project]".encode("utf-8-sig"))
        parsed = []
        parser = SimpleNamespace(loads=lambda text: parsed.append(text) or {})
        with patch.dict(sys.modules, tomllib=parser), patch("pathlib.Path", return_value=manifest), \
                patch("sys.stdin", SimpleNamespace(buffer=original)), patch("sys.stdout", SimpleNamespace(buffer=io.BytesIO())):
            runpy.run_path(str(helpers / "manifest.py"), run_name="__main__")
        assert parsed == ["[package]", "[project]"], "strip the byte-order mark on each manifest"


manifests()
source = dict(original="old", path="/work/edited")
helper = ["--chdir", "/work/sub", "/usr/bin/python3", "-I", "-S", "-c", "manifest helper"]
metadata = ["--chdir", "/work/sub", "--setenv", "RUSTC", "/tools/bin/rustc",
            "--setenv", "RUSTC_WRAPPER", "", "--setenv", "RUSTC_WORKSPACE_WRAPPER", "",
            "/tools/bin/cargo", "metadata", "--frozen", "--format-version", "1",
            "--manifest-path", "Cargo.toml", "--config", "setting", *profile]
package_id = "path+file:///work/sub#units@0.2.0"
runner = ["--chdir", "/work/sub", "/tools/bin/cargo", "test", "--frozen", "--jobs", "1",
          "--target-dir", "/tmp/out", "--package", package_id, "--test", "rates", "--config", "setting", *profile,
          "--", "--test-threads=1", "--color", "never", "--format", "pretty"]
package = dict(id=package_id, name="units", manifest_path="/work/sub/Cargo.toml",
               targets=[dict(name="rates", kind=["test"], src_path="/work/sub/tests/rates.rs")])
member = dict(name="other", manifest_path="/work/member/tests/kit/Cargo.toml", targets=[])
graph = json.dumps(dict(packages=[member, package])).encode()


def regression(request, steps):
    def run(command, data, bound, manifest=None):
        assert steps, "unexpected build after a verifier fault"
        args, stdin, limit, overlay, output = steps.pop(0)
        assert command == args, "fixed runner, metadata or manifest command"
        assert data == stdin and bound == limit, "bounded helper or test with no hidden question"
        assert manifest == overlay, "mount the same manifest for metadata and test"
        return output

    try:
        result = collect(request, run)
    except RuntimeError:
        result = "lost"
    assert not steps, "each required phase executes"
    return result


qualify = dict(recipe=recipe, qualify="rates")
parse = (helper + ["check"], b"", 6, None, b"parsed")
assert regression(qualify, [(*parse[:-1], None)]) == "manifest_syntax", "refuse unreadable original manifest"
for pkgs, result in [
        ([member, package], "ready"),
        ([package, dict(manifest_path="/work/sub/tests/kit/Cargo.toml")], "test_package"),
        ([member], "test_target"),
        ([dict(package, targets=[dict(package["targets"][0], name="other")])], "test_target"),
        ([dict(package, targets=[dict(package["targets"][0], kind=["bin"])])], "test_target"),
        ([dict(package, targets=[dict(package["targets"][0], src_path="/work/sub/tests/../other.rs")])], "test_target")]:
    encoded = json.dumps(dict(packages=pkgs)).encode()
    assert regression(qualify, [parse, (metadata, b"", 16 << 20, None, encoded)]) == result, "original package graph"

load = (metadata, b"", 16 << 20, None, graph)
assert regression(job, [load, (runner, b"", 1 << 20, None, None)]) == {"tests": False}, "unsuccessful test"
assert regression(job, [(*load[:-1], None)]) == "lost", "cannot load restored tree"
changed = dict(job, manifest=source)
assert regression(changed, [(helper, b"old", 16 << 20, None, None)]) == "lost", "cannot parse changed manifest"
for content in [b"", b"normalized"]:
    overlay = (source["path"], content) if content else None
    assert regression(changed, [(helper, b"old", 16 << 20, None, content),
                                (metadata, b"", 16 << 20, overlay, graph),
                                (runner, b"", 1 << 20, overlay, body.encode())]) == {"tests": True}, "named project tests"


seen = []
binary = b"\x7fELFprogram"


def target(command, data, bound, program=None):
    if program is None:
        assert command == ["/usr/bin/python3", "-I", "-S", "-c", "trusted helper"], "fixed build helper"
        assert json.loads(data) == dict(recipe=recipe, probe="executable"), "no questions for the build"
        assert bound == 16 << 20, "bounded executable"
        return binary
    assert command == ["/probe"] and program == binary, "only the compiled binary"
    assert bound == 65536, "bounded answer"
    seen.append(data)
    return [b'{"strict_pass":true}', None, b"\xff"][len(seen) - 1]


def hidden():
    return dict(recipe=recipe, probe="executable", inputs=["one", "two", "three"])


assert collect(hidden(), target) == {"answers": ['{"strict_pass":true}', None, None]}, "bind raw answers only"
assert seen == [b"one", b"two", b"three"], "one input per sandbox"
assert collect(hidden(), lambda *_: b"PASS") == "broken", "no executable"


def health(command, data, bound):
    assert json.loads(data) == {"recipe": recipe}, "no probe at the initial health check"
    return b"built"


assert collect(dict(hidden(), inputs=[]), health) == {"answers": []}, "health only needs the build"
assert collect(dict(hidden(), inputs=[]), lambda *_: None) == "broken", "an initial build is required"


def dependency_paths():
    compile_probe = runpy.run_path(str(helpers / "compile.py"))["compile_probe"]
    with TemporaryDirectory() as directory:
        profile = Path(directory) / "debug"
        for names in [["deps"], ["build/inner/a1/out", "build/nested/b2/out"]]:
            for name in names:
                (profile / name).mkdir(parents=True)
                (profile / name / "libinner.rlib").touch()
            with patch("subprocess.run", return_value=subprocess.CompletedProcess([], 0)) as run:
                compile_probe(recipe, {"rust_function": "cost"}, profile / "libunits.rlib")
            args = run.call_args.args[0]
            paths = [value for i, value in enumerate(args) if i and args[i - 1] == "-L"]
            assert paths == [f"dependency={profile / name}" for name in names], "all Cargo dependency folders"
            if names == ["deps"]:
                (profile / "deps/libinner.rlib").unlink()
                (profile / "deps").rmdir()


dependency_paths()


def compile_job(build, mode=stat.S_IFREG, size=8, explicit_target=False):
    build["recipe"]["artifact"] = "debug/libunits.rlib"
    result = io.BytesIO()
    artifact = SimpleNamespace(st_mode=mode, st_size=size)
    with patch("sys.stdin", io.StringIO(json.dumps(build))), patch("sys.stdout", io.TextIOWrapper(result)), \
            patch("os.chdir"), patch.object(Path, "exists", return_value=not explicit_target), \
            patch.object(Path, "lstat", return_value=artifact), patch("subprocess.run") as run:
        run.side_effect = [subprocess.CompletedProcess([], code) for code in (0, 1, 1)]
        try:
            runpy.run_path(str(helpers / "compile.py"), run_name="__main__")
        except SystemExit as error:
            if "probe" in build:
                commands = [call.args[0] for call in run.call_args_list[1:]]
                assert len(commands) == 2, "retry a failed link with abort"
                first, retry = commands
                assert retry == first + ["-C", "panic=abort"], "keep the same flags on retry"
                target = "x86_64-unknown-linux-gnu/" if explicit_target else ""
                folder = f"/tmp/out/{target}debug"
                assert f"subject={folder}/libunits.rlib" in first, "link the native artifact"
            return error.code, result.getvalue(), run.call_count
        except OSError as error:
            raise AssertionError("probe output unavailable") from error
        raise AssertionError("no build observation")


assert compile_job(dict(recipe=recipe.copy())) == (0, b"built", 1), "health skips the probe compiler"
for mode, size in [(stat.S_IFLNK, 4), (stat.S_IFREG, 0)]:
    assert compile_job(dict(recipe=recipe.copy()), mode, size)[0] == 1, "health requires a real artifact"


def unavailable(command, data, bound):
    build = json.loads(data)
    assert build["recipe"]["argv"] == recipe["argv"] + profile, "linkable Rust library"
    code, result, calls = compile_job(build)
    assert code == 0 and calls == 3, "only the separate probe failed"
    assert compile_job(build, explicit_target=True) == (code, result, calls), "explicit native target"
    return result


assert collect(dict(hidden(), probe={"rust_function": "cost"}), unavailable) == {
    "answers": [None] * 3}, "a missing public interface never breaks the project build"
assert collect(hidden(), lambda *_: b"probe-unavailable") == "broken", "native builds need an artifact"
for inputs in (["big"] * 112 + ["small"], ["small"] + ["big"] * 112):
    large = dict(hidden(), inputs=inputs)
    rows = collect(large, lambda *args: (b"x" * 65536 if args[1] == b"big" else b"ok")
                   if len(args) == 4 else binary)["answers"]
    assert rows == ["ok" if s == "small" else None for s in inputs], "equal shares of seven MiB"


def time_slices(stuck):
    observe = observer["observe"]
    clock = 0
    remaining = 1
    launches = 0

    def launch(group, args, until, command, data, bound, program, manifest):
        assert manifest is None, "no overlay on the hidden probe"
        nonlocal clock, remaining, launches
        assert remaining == 1, "earlier sandbox must be gone before launch"
        assert until - clock == (7 if program is None else 2), "independent time per question"
        launches += 1
        clock = until
        if program is None:
            return binary
        remaining = 3
        return None if data == b"one" else b"ok"

    def cleanup(_):
        nonlocal remaining, clock
        clock += 1
        assert clock <= 15 or not stuck, "bounded cleanup wait"
        if not stuck:
            remaining -= 1

    def tasks(path):
        assert path.name == "pids.current", "count all tasks before another clock starts"
        return str(remaining)

    with patch.dict(observe.__globals__, launch_target=launch), patch("time.monotonic", lambda: clock), \
            patch("time.sleep", cleanup), patch.object(Path, "read_text", tasks):
        try:
            result = observe(Path("unit"), [], hidden(), 7, 2)
        except RuntimeError:
            assert stuck and launches == 2 and clock == 15, "five seconds to reap the first target"
            return
        assert not stuck and launches == 4, "stuck cleanup loses evidence"
        assert result == {"answers": [None, "ok", "ok"]}, "one late question"


time_slices(False)
time_slices(True)


def strict_limits():
    """Only a strict run ends when a limit stops a build or an answer."""
    observe = observer["observe"]
    stopped = observer["Stopped"]

    def run(strict, limited, crash=None):
        seen = []

        def launch(group, args, until, command, data, bound, program, manifest):
            seen.append(data if program else "build")
            if seen[-1] == limited:
                raise stopped()
            return None if seen[-1] == crash else b"ok" if program else binary

        with patch.dict(observe.__globals__, launch_target=launch), patch("time.monotonic", lambda: 0), \
                patch.object(Path, "read_text", return_value="1"):
            return observe(Path("unit"), [], hidden(), 7, 2, strict)

    assert run(False, "build") == "broken", "a grade counts a build without a result"
    assert run(False, b"one") == {"answers": [None, "ok", "ok"]}, "a grade counts a missing answer"
    assert run(True, None, crash=b"one") == {"answers": [None, "ok", "ok"]}, "a crash is an answer about the edit"
    for limited in ["build", b"one"]:
        try:
            run(True, limited)
        except stopped:
            continue
        raise AssertionError(f"strict evidence ends when a limit stops {limited!r}")

    # The second stage of a check of the project's own tests has no time left.
    clock = 0

    def slow(*_):
        nonlocal clock
        assert not clock, "nothing starts without time"
        clock = 7
        return b"manifest"

    with patch.dict(observe.__globals__, launch_target=slow), patch("time.monotonic", lambda: clock), \
            patch.object(Path, "read_text", return_value="1"):
        try:
            observe(Path("unit"), [], dict(job, manifest=source), 7, 2, True)
        except stopped:
            return
        except RuntimeError:
            pass
        raise AssertionError("no time for a later stage is a limit too")


strict_limits()


def the_job_decides():
    """The service reads the deadlines and the mode from the job."""
    for strict in [False, True]:
        seen = []
        sent = dict(stage_seconds=7, question_seconds=2, strict=strict, inputs=[])
        with patch.dict(observer["main"].__globals__, enforced=lambda *_: True, observe=lambda *args: seen.append(args)), \
                patch.object(Path, "read_text", return_value="0::/unit"), patch("signal.signal"), \
                patch("sys.argv", ["", "{}", "launcher"]), patch("sys.stdin", io.StringIO(json.dumps(sent))), \
                patch("sys.stdout", io.StringIO()):
            observer["main"]()
        assert seen == [(Path("/sys/fs/cgroup/unit"), ["launcher"], dict(inputs=[]), 7, 2, strict)], seen


the_job_decides()


def regression_timeout():
    observe = observer["observe"]
    clock = 20

    def launch(group, args, until, command, *_):
        nonlocal clock
        assert command[-1] == "manifest helper" and until == 27, "both stages share one deadline"
        clock = until
        return b"manifest"

    with patch.dict(observe.__globals__, launch_target=launch), patch("time.monotonic", lambda: clock), \
            patch.object(Path, "read_text", return_value="1"):
        try:
            observe(Path("unit"), [], dict(job, manifest=source), 7, 2)
        except RuntimeError:
            return
        raise AssertionError("metadata ran out of time")


regression_timeout()


def simulate(status=0, output=b"answer", tasks=0, oom=0, timeout=False, launched=1, report=True, overlay=None):
    # The only real handles are anonymous input and status pipes.
    events = iter([0, 0, tasks, oom])
    launch = observer["launch_target"]
    with patch.dict(launch.__globals__, counter=lambda *_: next(events)), patch("subprocess.Popen") as start:
        child = start.return_value.__enter__.return_value
        child.stdout = io.BytesIO(output)
        if timeout:
            child.stdout.read = lambda _: observer["deadline"]()

        def spawn(argv, **kwargs):
            assert argv[:2] == ["/usr/bin/bwrap", "--json-status-fd"], "observe sandbox exit"
            if overlay:
                assert argv[3:7] == ["/work", "--perms", "0444", "--ro-bind-data"], "read-only manifest after tree"
                assert argv[8:] == [overlay[0], "cargo"], "resolved manifest path"
                assert int(argv[7]) in kwargs["pass_fds"] and os.read(int(argv[7]), 100) == overlay[1], "mount data"
            assert os.read(kwargs["stdin"], 100) == b"question", "single target input"
            assert kwargs["stderr"] == subprocess.DEVNULL, "discard diagnostics"
            with patch.object(Path, "write_text", autospec=True) as write:
                assert kwargs.get("preexec_fn"), "set the sandbox OOM preference"
                kwargs["preexec_fn"]()
                assert write.call_args.args == (Path("/proc/self/oom_score_adj"), "1000"), "protect observer"
            os.write(int(argv[2]), json.dumps({"child-pid": launched}).encode() + b"\n")
            if report:
                os.write(int(argv[2]), json.dumps({"exit-code": status}).encode() + b"\n")
            return start.return_value

        start.side_effect = spawn
        return launch(None, ["/work"], time.monotonic() + 30, ["cargo" if overlay else "/probe"],
                      b"question", 6, None if overlay else binary, overlay)


assert simulate() == b"answer", "observed response"
assert simulate(overlay=(source["path"], b"normalized")) == b"answer", "mounted manifest"
for limit in [dict(oom=1, report=False), dict(tasks=1), dict(oom=1), dict(timeout=True)]:
    try:
        simulate(**limit)
    except observer["Stopped"]:
        continue
    except ValueError as error:
        raise AssertionError("OOM kill took the exit reporter") from error
    raise AssertionError(f"a limit stopped the program: {limit}")
for bad in [dict(status=1), dict(output=b"answer!")]:
    assert simulate(**bad) is None, "crash or extra output"
for bad in [dict(launched=0), dict(report=False)]:
    try:
        simulate(**bad)
    except (RuntimeError, ValueError):
        continue
    raise AssertionError("lost sandbox evidence must stop the verifier")
