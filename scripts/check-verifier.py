#!/usr/bin/env python3
"""Check the service protocol with synthetic subprocesses, never project code."""
import datetime
import hashlib
import io
import json
import os
import runpy
import signal
import subprocess
import sys
import time
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

if not __debug__:
    raise SystemExit("Assertions required")

helpers = Path(__file__).resolve().parents[1] / "crates/bench-cli/src/verifier"
etc = {f"/etc/{name}": name.encode() for name in ["hosts", "host.conf", "gai.conf"]}
observer = runpy.run_path(str(helpers / "collect.py"),
                          init_globals={"BUILD": "trusted helper", "MANIFEST": "manifest helper",
                                        "LOCK": "lock helper", "NAMES": etc, "SPARE": 60})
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
redirect = ["--config", 'build.build-dir="/tmp/out"']
redirected = dict(recipe, argv=recipe["argv"] + redirect + ["--manifest-path", "Cargo.toml"])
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
            "--manifest-path", "Cargo.toml", "--config", "setting", *redirect, *profile]
package_id = "path+file:///work/sub#units@0.2.0"
runner = ["--chdir", "/work/sub", "/tools/bin/cargo", "test", "--frozen", "--jobs", "1",
          "--target-dir", "/tmp/out", "--package", package_id, "--test", "rates", "--config", "setting", *redirect,
          *profile, "--", "--test-threads=1", "--color", "never", "--format", "pretty"]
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


small = ["--config", 'profile.dev.strip="symbols"', "--config", 'profile.release.strip="symbols"']
seen = []
binary = b"\x7fELFprogram"
libraries = b"5" * 64
build_helper = ["/usr/bin/python3", "-I", "-S", "-c", "trusted helper"]


def target(command, data, bound, program=None):
    if program is None:
        assert command == build_helper, "fixed build helper"
        build = dict(redirected, argv=redirected["argv"] + small)
        assert json.loads(data) == dict(recipe=build, probe="executable"), "no questions for the build"
        assert bound == (64 << 20) + 64, "bounded executable"
        return libraries + binary
    if command == build_helper:
        assert program == binary and not seen, "ask about the libraries before any question"
        assert (json.loads(data), bound) == ({"program": "/probe"}, 64), "no question or recipe"
        return libraries
    assert command == ["/probe"] and program == binary, "only the compiled binary"
    assert bound == 65536, "bounded answer"
    seen.append(data)
    return [b'{"strict_pass":true}', None, b"\xff"][len(seen) - 1]


def hidden():
    return dict(recipe=recipe, probe="executable", inputs=["one", "two", "three"])


assert collect(hidden(), target) == {"answers": ['{"strict_pass":true}', None, None]}, "bind raw answers only"
assert seen == [b"one", b"two", b"three"], "one input per sandbox"
for bad in [b"PASS", binary, b"PASS" + binary, libraries, libraries + b"PASS"]:
    assert collect(hidden(), lambda *_: bad) == "broken", "no executable"


def started(found):
    def run(command, data, bound, program=None):
        if program is None:
            return libraries + binary
        assert command == build_helper, "no question for a program that finds other files"
        return found

    return collect(hidden(), run)


assert started(b"6" * 64) == "unlinked", "the program finds another library than in its build"
assert started(b"probe-unlinked") == "unlinked", "the program needs the build folder"
assert started(None) == "broken", "the build's limits hold until the first question"
assert collect(hidden(), lambda *_: b"probe-unlinked") == "unlinked", "a program that no question can start"
native = dict(root="", argv=["/tools/bin/gcc", "main.c"])


native_builds = []


def native_build(command, data, bound, **_):
    native_builds.append(data and json.loads(data)["recipe"])


assert collect(dict(hidden(), recipe=native), native_build) == "broken", "failed native build"
assert native_builds == [native], "no Cargo setting or question about packages"


def failed_build(found, request=hidden):
    """What counts after a failed build and this answer about the lock file."""
    steps = [None, found]

    def run(command, data, limit, copy=False):
        assert copy == (len(steps) == 1), "only Cargo's own file needs another place for the project"
        if len(steps) == 1:
            split = metadata.index("/tools/bin/cargo")
            cargo = [arg.replace("--frozen", "--offline") for arg in metadata[split:-len(profile)]]
            helper = ["--chdir", "/", "/usr/bin/python3", "-I", "-S", "-c", "lock helper", recipe["root"]]
            assert command == metadata[:split] + helper + cargo + ["--color", "never"], "ask without the project's wrappers"
            assert (data, limit) == (b"", 4 << 20), "bounded lock file"
        step = steps.pop(0)
        if isinstance(step, Exception):
            raise step
        return step and json.dumps(step).encode()

    try:
        return collect(request(), run)
    finally:
        assert not steps, "ask once after a failed build"


located = "\nlocation searched: crates.io index\n"
for message in ["no matching package named `ghost-2_x` found", 'failed to select a version for the requirement `ghost-2_x = "^1.2"`',
                "failed to get `ghost-2_x` as a dependency of package `units v0.1.0 (/work)`",
                "failed to load source for dependency `ghost-2_x`"]:
    found = dict(errors="warning: unused key\nerror: " + message + located)
    assert failed_build(found) == {"unresolved": "ghost-2_x"}, "Cargo names the package"
for message in ["", "error: could not compile `units`", " error: no matching package named `ghost` found",
                "error: no matching package named `gh ost` found", "error: no matching package named `" + "g" * 65 + "` found"]:
    assert failed_build(dict(errors=message)) == "broken", "any other failure is a broken build"
refreshed = ["Cargo.lock", "version = 4\n"]
assert failed_build(dict(lock=refreshed)) == {"lock": refreshed}, "the lock file is the reason"
for found in [{}, None]:
    assert failed_build(found) == "broken", "the lock file fits, or the build took all that there was"
for fault in [RuntimeError(), observer["Outside"]("memory"), observer["Stopped"]()]:
    try:
        failed_build(fault)
    except type(fault):
        continue
    raise AssertionError("a lock file that nobody has looked at is no broken build")


def lock_file():
    """The helper with a stand-in for Cargo, which writes the file as told."""
    helper = runpy.run_path(str(helpers / "lock.py"))
    stand_in = """import sys
from pathlib import Path
top, text, place, *options = sys.argv[1:]
assert Path.cwd() == Path(top, "one") and Path("Cargo.toml").read_text() == "member", "the same project at the usual place"
assert Path("../shared/lib.rs").read_text() == "shared" and Path(top, "linked/lib.rs").read_text() == "shared"
if options:
    sys.exit(0 if options == ["--locked"] and text == "fits" else "error: another reason")
assert text != "fits", "Cargo has nothing to write"
if text == "refused":
    sys.exit("error: " + "x" * 70000)
Path(top, place).write_text(text)
"""
    top, member, other = "Cargo.lock", "one/Cargo.lock", "shared/Cargo.lock"
    for before, text, place, answer in [
        # The edit is broken for another reason.
        ("old", "fits", top, {}), (None, "fits", top, {}),
        ("old", "new", top, {"lock": [top, "new"]}), (None, "new", top, {"lock": [top, "new"]}),
        # The workspace can lie deeper, and a setting can name another place.
        ("old", "new", member, {"lock": [member, "new"]}), ("old", "new", other, {"lock": [other, "new"]}),
        ("old", "new", "../Cargo.lock", {}), ("old", "refused", top, {"errors": "error: " + "x" * 65529}),
    ]:
        with TemporaryDirectory() as directory:
            source, work = Path(directory, "source").resolve(), Path(directory, "work").resolve()
            work.mkdir()
            for name, content in [("Cargo.toml", "top"), ("one/Cargo.toml", "member"), ("shared/lib.rs", "shared"),
                                  ("one/Cargo.lock", "ignored"), ("locks/now", before), ("odd/Cargo.lock/file", "a folder")]:
                if content is not None:
                    Path(source, name).parent.mkdir(parents=True, exist_ok=True)
                    Path(source, name).write_text(content)
            if before is not None:
                # Cargo writes through a link. The project itself never changes.
                Path(source, "Cargo.lock").symlink_to("locks/now")
            Path(source, "linked").symlink_to("shared")
            files = lambda: {path: path.read_text() for path in source.rglob("*") if path.is_file()}
            project = files()
            with patch.dict(helper["answer"].__globals__, SOURCE=source, WORK=work):
                try:
                    found = helper["answer"]("one", sys.executable, "-I", "-c", stand_in, str(work), text, place)
                except (OSError, ValueError) as error:
                    raise AssertionError(f"no answer about {before}, {text} and {place}") from error
            assert found == answer, f"{before}, {text} and {place}: {str(found)[:200]}"
            assert files() == project, "only the copy gets another lock file"


lock_file()


def health(command, data, bound):
    assert json.loads(data) == {"recipe": redirected}, "no probe at the initial health check"
    return b"built"


assert collect(dict(hidden(), inputs=[]), health) == {"answers": []}, "health only needs the build"
assert collect(dict(hidden(), inputs=[]), lambda *_: None) == "broken", "an initial build is required"


compiler = runpy.run_path(str(helpers / "compile.py"))
OUT = "/tmp/out/"
TRIPLE = "x86_64-unknown-linux-gnu/"
rust = dict(recipe, argv=[*recipe["argv"], "--config", 'target.x86_64-unknown-linux-gnu.linker="/usr/bin/cc"'],
            artifact="debug/libunits.rlib")


def compile_job(build, folder=None, messages=b"", cargo=0, accepts=lambda *_: True, trace=b""):
    """Run the helper without a compiler. The output and all compiler calls."""
    result, compiled = io.BytesIO(), []

    def run(args, stdin=None, stdout=None, check=False, input=None):
        assert stdout == subprocess.DEVNULL, "the output has nothing but the program"
        if args[0] != "/tools/bin/rustc":
            assert args == build["recipe"]["argv"] and check and stdin == subprocess.DEVNULL, "native or health build"
            return subprocess.CompletedProcess(args, 0)
        source = input.decode()
        compiled.append((args, source))
        return subprocess.CompletedProcess(args, 0 if accepts(args, source) else 1)

    def start(args, stdin, stdout, stderr=None, env=None):
        assert (stdin, stdout) == (subprocess.DEVNULL, subprocess.PIPE), "no job for the project"
        child = MagicMock(stdout=io.BytesIO(messages), returncode=cargo)
        if env is None:
            assert args == build["recipe"]["argv"] + ["--message-format=json"], "ask Cargo for its files"
        else:
            path = build.get("program") or str(folder / build["recipe"]["artifact"])
            assert args == ["/lib64/ld-linux-x86-64.so.2", path], "the system's loader"
            assert env == {**os.environ, "LD_TRACE_LOADED_OBJECTS": "1"}, "list the libraries without starting the program"
            child.stdout = io.BytesIO(trace)
        child.__enter__.return_value = child
        return child

    main = compiler["main"]
    with patch("sys.stdin", io.StringIO(json.dumps(build))), patch("sys.stdout", io.TextIOWrapper(result)) as output, \
            patch("os.chdir"), patch("subprocess.run", run), patch("subprocess.Popen", start), \
            patch.dict(main.__globals__, OUT=f"{folder}/" if folder else OUT):
        try:
            main()
            code = 0
        except SystemExit as error:
            code = error.code
        except (OSError, ValueError) as error:
            raise AssertionError("no build observation") from error
        output.flush()
        return code, result.getvalue(), compiled


def produced(*files, reason="compiler-artifact", **more):
    return json.dumps({"reason": reason, "filenames": files, **more}, separators=(",", ":")).encode() + b"\n"


def without_artifact(build, folder):
    """A missing file ends the helper, which is a broken build."""
    try:
        return compile_job(build, folder)
    except AssertionError as error:
        assert isinstance(error.__cause__, FileNotFoundError), "only the artifact is missing"
        return "missing"


def health_artifacts():
    # An edit can set build.target.
    for prefix in ["", TRIPLE]:
        with TemporaryDirectory() as directory:
            build = dict(recipe=rust)
            artifact = Path(directory, prefix, rust["artifact"])
            artifact.parent.mkdir(parents=True)
            artifact.write_bytes(b"library")
            assert compile_job(build, Path(directory)) == (0, b"built", []), "health skips the probe compiler"
            artifact.write_bytes(b"")
            assert compile_job(build, Path(directory))[0] == 1, "health requires an artifact with content"
            artifact.unlink()
            artifact.symlink_to("other")
            Path(artifact.parent, "other").write_bytes(b"library")
            assert compile_job(build, Path(directory))[0] == 1, "health requires a real artifact"


def cargo_layouts():
    """An edit can add or change build.target. Only a build for another target
    alone cannot answer."""
    no_libraries = hashlib.sha256(b"").hexdigest().encode()
    program, library = dict(rust, artifact="debug/units"), dict(recipe=rust, probe={"rust_function": "cost"})
    for target, found in [("", True), (TRIPLE, True), ("x86_64-unknown-linux-musl/", False)]:
        with TemporaryDirectory() as directory:
            path = Path(directory, target, "debug/units")
            path.parent.mkdir(parents=True)
            path.write_bytes(b"program")
            for probe, answer in ({}, b"built"), (dict(probe="executable"), no_libraries + b"program"):
                expected = 0, answer if found else b"probe-unlinked", []
                assert without_artifact(dict(recipe=program, **probe), Path(directory)) == expected, "every layout"
            path.rename(path.with_name("other"))
            assert without_artifact(dict(recipe=program), Path(directory)) == "missing", "a program with another name"
        path = OUT + target + "debug/libunits.rlib"
        code, marker, compiled = compile_job(library, messages=produced(path), accepts=lambda *_: False)
        assert (code, marker) == (0, b"probe-unlinked"), "Cargo built this library"
        assert [f"subject={path}" in args for args, _ in compiled[:1]] == [True] * found, "a library in every layout"
        other = produced(OUT + target + "debug/libother.rlib")
        assert compile_job(library, messages=other) == (0, b"probe-unavailable", []), "a renamed library"
    # Another profile never counts, and the place of the recipe comes first.
    with TemporaryDirectory() as directory:
        for place in ["debug/units", TRIPLE + "debug/units", "release/units"]:
            Path(directory, place).parent.mkdir(parents=True)
            Path(directory, place).write_bytes(place.encode())
        build = dict(recipe=program, probe="executable")
        assert without_artifact(build, Path(directory))[1] == no_libraries + b"debug/units", "the recipe's own place first"
        for place in ["debug/units", TRIPLE + "debug/units"]:
            Path(directory, place).unlink()
        assert without_artifact(build, Path(directory)) == "missing", "another profile is not another target"


def program_sizes():
    """Nothing is read from a file that is too large or not a program."""
    build = dict(recipe=rust, probe="executable")
    assert compiler["LARGEST"] == 64 << 20, "documented size of a program"
    with TemporaryDirectory() as directory, patch.dict(compiler["main"].__globals__, LARGEST=10):
        path = Path(directory, rust["artifact"])
        path.parent.mkdir()
        for size, answers in [(0, False), (1, True), (10, True), (11, False)]:
            path.write_bytes(b"x" * size)
            code, output, _ = compile_job(build, Path(directory))
            assert (code == 0, output.endswith(b"x" * size) and output != b"") == (answers, answers), "size of the program"


health_artifacts()
cargo_layouts()
program_sizes()


def probes():
    build = dict(recipe=rust, probe={"rust_function": "cost"})
    library = OUT + rust["artifact"]
    native = OUT + TRIPLE + rust["artifact"]
    macros = OUT + "debug/build/derive/a1/out/libderive.so"

    def job(messages, accepts=lambda *_: False, cargo=0, build=build):
        code, marker, compiled = compile_job(build, messages=messages, accepts=accepts, cargo=cargo)
        return (code, marker), compiled

    unavailable, unlinked = (0, b"probe-unavailable"), (0, b"probe-unlinked")
    for messages in [b"", produced(OUT + "debug/libunits.so"), produced(OUT + "debug/libother.rlib"),
                     b"note: " + produced(library), produced(library, reason="compiler-message")]:
        assert job(messages) == (unavailable, []), "Cargo built no such library"
    assert job(produced(OUT + "x86_64-unknown-linux-musl/debug/libunits.rlib")) == (unlinked, []), "another target only"
    assert job(produced(library), cargo=101) == ((1, b""), []), "a failed build is never a missing interface"

    # Cargo reports the folders of a macro, a C library and the target.
    for found in (library, native):
        messages = (b"text\n" + produced(macros) + b'{"reason":"compiler-artifact",\n'
                    + produced(reason="build-script-executed", linked_paths=["native=/tmp/out/c"])
                    + produced(macros, found) + produced("/tmp/out/x86_64-unknown-linux-musl/debug/libunits.rlib"))
        result, compiled = job(messages)
        assert result == unlinked and compiled, "the library itself cannot load"
        folders = [macros, "", found, "/tmp/out/x86_64-unknown-linux-musl/debug/libunits.rlib"]
        paths = [f"dependency={Path(name).parent}" if name else "native=/tmp/out/c" for name in folders]
        args = compiled[0][0]
        assert args[1:6] == ["--edition=2021", "--crate-name", "probe", "--extern", f"subject={found}"], "the host's library"
        assert args[6:16] == [*[arg for path in paths for arg in ("-L", path)], "-C", "strip=symbols"], "every reported folder"
        assert args[16:18] == ["-C", "linker=/usr/bin/cc"], "the linker of the recipe"
        assert args[18:] == ["-o", "/tmp/probe", "-"], "keep the normal panic strategy first"

    many = b"".join(produced(f"/tmp/out/{n}/x.rlib") for n in range(5000)) + produced(library)
    assert job(many)[1][0][0].count("-L") == 4096, "bounded compiler command"

    # What still works in each case: link, load the library, and check the
    # probe's types. One panic strategy is enough for each.
    def table(links, loads, checks, flags):
        def accepts(args, source):
            aborts = args[-3:-1] == ["-C", "panic=abort"]
            if "--emit=metadata" not in args:
                return links and aborts == flags
            assert "/tmp/probe.rmeta" in args, "a type check never leaves a program"
            return (checks if "subject::cost(" in source else loads) and aborts == flags

        try:
            # Nothing writes the program that this test only claims to link.
            with patch("os.open", side_effect=FileNotFoundError):
                return job(produced(library), accepts)[0]
        except AssertionError as error:
            assert isinstance(error.__cause__, FileNotFoundError), "the program is the only missing file"
            return "linked"

    for aborts in (False, True):
        for links, loads, checks, expected in [
                (True, True, True, "linked"), (False, False, False, unlinked), (False, True, False, unavailable),
                (False, True, True, unlinked)]:
            assert table(links, loads, checks, aborts) == expected, "only a missing interface is the project's fault"


probes()


def program(interpreter=b"/lib64/ld-linux-x86-64.so.2", bits=2):
    data = bytearray(64 + 2 * 56)
    data[:5] = b"\x7fELF" + bytes([bits])
    data[32], data[54], data[56], data[64] = 64, 56, 2, 1
    if interpreter:
        data[120], data[128], data[152] = 3, len(data), len(interpreter) + 1
        data += interpreter + b"\0"
    return bytes(data)


def loaded_libraries():
    """The digest names the files themselves. Without the build folder, the
    same question must give the same files."""
    build = dict(recipe=dict(recipe, artifact="debug/units"), probe="executable")
    system = os.path.realpath("/lib64/ld-linux-x86-64.so.2")
    usual_files = [system, os.path.realpath("/usr/lib/libc.so.6"), os.path.realpath("/usr/lib64/ld-linux-x86-64.so.2")]
    usual = (b"\tlinux-vdso.so.1 (0x00007f50bce73000)\n\tlibc.so.6 => /usr/lib/libc.so.6 (0x00007f50bcc00000)\n"
             b"\t/usr/lib64/ld-linux-x86-64.so.2 (0x00007f50bce75000)\n")
    lost = usual + b"\tlibfoo.so => not found\n"
    with TemporaryDirectory() as directory:
        artifact = Path(directory, "debug/units")
        artifact.parent.mkdir()
        real, link = Path(directory).resolve() / "libfoo.so.1", Path(directory, "libfoo.so")
        link.symlink_to(real.name)
        another = os.fsencode(real)

        def line(text):
            return usual + b"\t" + text + b" (0x00007f50bcc00000)\n"

        for data, trace, files in [
                (program(), usual, usual_files), (program(), b"", [system]), (program(), lost, None),
                (program(), line(b"libfoo.so => " + os.fsencode(link)), [*usual_files, str(real)]),
                (program(), line(os.fsencode(link)), [*usual_files, str(real)]),
                (program(), line(b"libfoo.so => vendor/libfoo.so"), [*usual_files, os.path.realpath("vendor/libfoo.so")]),
                (program(), line(b"libfoo.so => /none/lib\xff.so"), [*usual_files, "/none/lib\udcff.so"]),
                # Nothing to ask without a loader, or with one for other formats.
                (program(None), lost, []), (program(bits=1), lost, []), (program(another), lost, None)]:
            artifact.write_bytes(data)
            expected = b"probe-unlinked"
            if files is not None:
                expected = hashlib.sha256("\n".join(files).encode(errors="surrogateescape")).hexdigest().encode()
            assert compile_job(build, Path(directory), trace=trace) == (
                0, expected + data if files is not None else expected, []), "libraries in the build"
            assert compile_job(dict(program=str(artifact)), trace=trace) == (0, expected, []), "libraries for a question"
        real.write_bytes(b"another loader")
        artifact.write_bytes(program(another))
        expected = hashlib.sha256(another).hexdigest().encode()
        assert compile_job(dict(program=str(artifact)), trace=lost) == (0, expected, []), "another loader decides alone"


loaded_libraries()


def unavailable(command, data, bound):
    assert json.loads(data)["recipe"]["argv"] == redirected["argv"] + profile, "linkable Rust library"
    return b"probe-unavailable"


assert collect(dict(hidden(), probe={"rust_function": "cost"}), unavailable) == {
    "answers": [None] * 3}, "a missing public interface never breaks the project build"
assert collect(hidden(), lambda *_: b"probe-unavailable") == "broken", "native builds need an artifact"
for inputs in (["big"] * 112 + ["small"], ["small"] + ["big"] * 112):
    large = dict(hidden(), inputs=inputs)
    rows = collect(large, lambda *args: libraries + binary if len(args) == 3 else libraries if args[2] == 64
                   else b"x" * 65536 if args[1] == b"big" else b"ok")["answers"]
    assert rows == ["ok" if s == "small" else None for s in inputs], "equal shares of seven MiB"


# The observer needs the place of the project on the computer.
mounts = ["--ro-bind", "/usr", "/usr", "--ro-bind", "host", "/work", "--chdir", "/work"]


def quiet(*_):
    """Nobody else uses a processor."""
    return 0, 0, time.perf_counter()


def time_slices(ends, lost=None, build=3):
    """The sandboxes of the questions end so many seconds after their time. One
    that is `lost` takes the observation with it, at this time."""
    observe = observer["observe"]
    clock = gone = launches = 0

    def launch(group, args, until, command, data, bound, program, manifest):
        assert manifest is None, "no overlay on the hidden probe"
        nonlocal clock, gone, launches
        assert clock >= gone, "earlier sandbox must be gone before launch"
        launches += 1
        if command == build_helper:
            assert until == 7, "one deadline until the first question"
            clock += build
            return libraries + (b"" if program else binary)
        assert until - clock == 2, "independent time per question"
        clock = until
        gone = clock + ends[launches - 3]
        return None if data == b"one" else b"ok"

    def cleanup(_):
        nonlocal clock
        clock += 1

    def tasks(path):
        assert path.name == "pids.current", "count all tasks before another clock starts"
        return "1" if clock >= gone else "3"

    with patch.dict(observe.__globals__, launch_target=launch, processors=quiet), \
            patch("time.monotonic", lambda: clock), patch("time.sleep", cleanup), \
            patch.object(Path, "read_text", tasks):
        try:
            result = observe(Path("unit"), mounts, hidden(), 7, 2)
        except RuntimeError:
            assert clock == lost, "a sandbox that never ends"
            return
        if build == 7:
            assert (result, launches) == ("broken", 1), "no time left to ask about the libraries"
            return
        assert lost is None and launches == 5, "a slow end is no lost evidence"
        assert result == {"answers": [None, "ok", "ok"]}, "one late question"


never = 10**6
time_slices([2, 2, 2])
# Five seconds for each of them and a minute for all together.
time_slices([65, 5, 5])
time_slices([25, 25, 25])
# The first question ends at 8 s. The observer looks once a second here.
for ends, lost in [([never] * 3, 8 + 66), ([67, 0, 0], 8 + 66), ([5, 5, never], 8 + 5 + 7 + 2 + 66),
                   ([35, 35, never], 8 + 35 + 37 + 2 + 6), ([0, 65, 7], 8 + 2 + 65 + 2 + 6)]:
    time_slices(ends, lost)
time_slices([0, 0, 0], build=7)


def strict_limits():
    """Only a strict run ends when a limit stops a build or an answer."""
    observe = observer["observe"]
    stopped = observer["Stopped"]

    def run(strict, limited, crash=None, limit="memory", refused=None):
        seen = []

        def launch(group, args, until, command, data, bound, program, manifest):
            seen.append(data if command == ["/probe"] else "libraries" if program else "build")
            if seen[-1] == limited:
                raise stopped(limit)
            if seen[-1] == "libraries":
                return libraries
            return None if seen[-1] == crash else b"ok" if program else libraries + binary

        with patch.dict(observe.__globals__, launch_target=launch, processors=quiet), \
                patch("time.monotonic", lambda: 0), patch.object(Path, "read_text", return_value="1"):
            return observe(Path("unit"), mounts, hidden(), 7, 2, strict, refused=refused)

    for limited in ["build", "libraries"]:
        assert run(False, limited) == "broken", "a grade counts a build without a result"
    assert run(False, b"one") == {"answers": [None, "ok", "ok"]}, "a grade counts a missing answer"
    assert run(True, None, crash=b"one") == {"answers": [None, "ok", "ok"]}, "a crash is an answer about the edit"
    for limited in ["build", "libraries", b"one"]:
        for limit, noted in [("memory", False), ("processes", True)]:
            refused = []
            run(False, limited, limit=limit, refused=refused)
            assert bool(refused) == noted, f"only a refused process is noted, {limit} {limited!r}"
        refused = []
        try:
            run(True, limited, limit=limit, refused=refused)
        except stopped as reason:
            assert reason.args == ("processes",) and not refused, "a strict run has nothing but its reason"
            continue
        raise AssertionError(f"strict evidence ends when a limit stops {limited!r}")

    # The second stage of a check of the project's own tests has no time left.
    clock = 0

    def slow(*_):
        nonlocal clock
        assert not clock, "nothing starts without time"
        clock = 7
        return b"manifest"

    with patch.dict(observe.__globals__, launch_target=slow, processors=quiet), patch("time.monotonic", lambda: clock), \
            patch.object(Path, "read_text", return_value="1"):
        try:
            observe(Path("unit"), mounts, dict(job, manifest=source), 7, 2, True)
        except stopped as reason:
            assert reason.args == ("time",), "the reason"
            return
        except RuntimeError:
            pass
        raise AssertionError("no time for a later stage is a limit too")


strict_limits()


def the_processors():
    """Programs in other groups count for sure. Crashes give the system's
    services work, and the kernel's own work belongs to no group."""
    ticks = "cpu  100 20 30 5000 700 4 5 6 80 90\ncpu0 1 1 1 1 1 1 1 1 1 1\n"
    groups = {"user.slice": 900_000, "machine.slice": 200_000, "system.slice": 300_000, "init.scope": 100_000}
    inner = {"user.slice/unit": 400_000, "user.slice/init.scope": 20_000}
    files = {f"/sys/fs/cgroup/{name}/cpu.stat": f"usage_usec {used}\nuser_usec 1\n"
             for name, used in {**groups, **inner}.items()}
    files["/proc/stat"] = ticks
    # The program can choose its name. Then come its state, ten other fields,
    # its own time and that of the kernel for it, and the time of its children.
    files["/proc/7/stat"] = f"7 (a) S 1 2) S {'9 ' * 10}3 2 40 50 {'9 ' * 30}"

    def find(folder, pattern):
        assert (str(folder), pattern) == ("/sys/fs/cgroup", "*/cpu.stat"), "the first groups contain all others"
        return [Path(f"{folder}/{name}/cpu.stat") for name in groups]

    with patch.object(Path, "read_text", lambda path: files[str(path)]), patch.object(Path, "glob", find), \
            patch("os.sysconf", {"SC_CLK_TCK": 100}.get):
        unit, manager = (Path("/sys/fs/cgroup") / name for name in inner)
        seen = observer["processors"](unit, [Path("/proc/7"), manager])
    programs, others, every = (round(seconds, 6) for seconds in seen)
    assert programs == 0.69, "programs of users and machines without this service and its helpers, and what the host took"
    assert others == 1.25, "user, nice, system, irq, softirq and steal of the others"
    assert every == 58.65, "the time of all processors"


the_processors()


def no_guess():
    """Without one of its counters the observer ends with an error, and the
    observation is lost."""
    whole = {"pids.events": "max 0\n", "memory.events": "max 0\noom 0\noom_kill 0\n", "cpu.stat": "usage_usec 1\n",
             "stat": "cpu  1 1 1 1 1 1 1 1 1 1\n", "7": f"7 (bench) S {'1 ' * 40}"}

    def read(files):
        def text(path):
            name = "7" if path == Path("/proc/7/stat") else path.name
            if name not in files:
                raise FileNotFoundError(path)
            return files[name]

        with patch.object(Path, "read_text", text), patch.object(Path, "glob", return_value=[]):
            return observer["events"](Path("/unit")), observer["processors"](Path("/unit"), [Path("/proc/7")])

    assert read(whole)[0] == (0, 0, 0), "all counters are there"
    for name, text in whole.items():
        lines = text.splitlines(True)
        for cut in [None, *range(len(lines))] if name not in ("stat", "7") else [None]:
            files = {key: value for key, value in whole.items() if key != name}
            if cut is not None:
                files[name] = "other 0\n" + "".join(lines[:cut] + lines[cut + 1:])
            try:
                seen = read(files)
            except (FileNotFoundError, KeyError):
                continue
            assert name == "memory.events" and cut == 0, f"a guess without {name}, line {cut}: {seen}"


no_guess()


def load_from_outside():
    """A time limit says nothing about a program if others used the processors.
    Only the time of the stopped stage or question counts."""
    observe = observer["observe"]
    stages = ["build", "libraries", b"one", b"two", b"three"]

    def run(stopped, share, crowded=None, limit="Late", strict=False, tests=False, build=1, count=10, rest=None, late=0):
        """`share` of all processors belongs to others, only in the stages in
        `crowded` if there are any. These are other programs, or with `rest` the
        kernel. Its shares are for each half second after a stopped program.
        The observer can be `late` to stop it, in seconds."""
        now = others = 0
        seen, rest, kernel = [], rest and iter(rest), rest is not None

        def launch(group, args, until, command, data, bound, program=None, manifest=None):
            nonlocal now, others
            seen.append(data if command == ["/probe"] else "libraries" if program else "build")
            spent = until - now + late if seen[-1] == stopped else build if seen[-1] == "build" else 1
            now += spent
            others += spent * count * share * (not crowded or seen[-1] in crowded)
            if seen[-1] == stopped:
                raise observer[limit]()
            if tests:
                return b"manifest"
            return libraries if seen[-1] == "libraries" else b"ok" if program else libraries + binary

        def sleep(seconds):
            nonlocal now, others
            assert kernel, "other programs count at once"
            now += seconds
            others += seconds * count * next(rest)

        def processors(*_):
            return 0 if kernel else others, others, now * count

        with patch.dict(observe.__globals__, launch_target=launch, processors=processors), \
                patch("time.monotonic", lambda: now), patch("os.cpu_count", lambda: count), \
                patch("time.sleep", sleep), patch.object(Path, "read_text", return_value="1"):
            try:
                return observe(Path("unit"), mounts, dict(job, manifest=source) if tests else hidden(), 7, 2, strict)
            except observer["Outside"] as reason:
                return reason.args[0]["processors"]
            except observer["Stopped"]:
                return "lost"
            except RuntimeError as error:
                raise AssertionError("the sandbox was gone in time") from error

    missing = {"answers": ["ok", None, "ok"]}
    for stopped, counts in [("build", "broken"), ("libraries", "broken"), (b"two", missing)]:
        # Above ten processors a tenth of them is more than half of one.
        for count, share in [(10, 0), (16, 0.0625), (16, 0.095), (4, 0.125), (4, 0.12), (1, 0.5)]:
            assert run(stopped, share, count=count) == counts, f"{stopped!r} had enough processors"
        for count, share in [(16, 0.11), (4, 0.13), (1, 0.51)]:
            assert run(stopped, share, count=count) == round(100 * share), f"{stopped!r} had too few processors"
        for share, told in [(0.26, 26), (0.904, 90), (1.01, 100)]:
            for strict in [False, True]:
                assert run(stopped, share, strict=strict) == told, f"{stopped!r} was stopped by load"
        assert run(stopped, 1, limit="Stopped") == counts, "load does not use the memory of a program"
        for share, told in [(0, counts), (0.3, 30)]:
            assert run(stopped, share, late=99) == told, "a late observer changes nothing"
        # A program can give the kernel this work. Then it ends with the program,
        # at the latest after a second.
        ends, goes_on = (0,) * 9, (0, 0.11, 0.11, 0)
        for rest in [ends, (1, 0, 1), (1, 0.09, 1), (1, 1, 0), (1, 1, 0.09)]:
            assert run(stopped, 1, rest=rest, count=16) == counts, f"{stopped!r} caused the load itself, {rest}"
        assert run(stopped, 1, rest=ends, strict=True) == "lost", "an example edit shows nothing then"
        assert run(stopped, 0.3, rest=goes_on, count=16) == 30, f"load goes on without {stopped!r}"
        assert run(stopped, 0.09, rest=(1,) * 9, count=16) == counts, "load only after the end is no reason"
    assert run(None, 1) == {"answers": ["ok"] * 3}, "every answer in time counts"
    assert run(None, 0, build=7) == "broken" and run(None, 1, build=7) == 100, "no time left for the next stage"
    # 1 s of the build belongs to the time in which the libraries were late.
    assert run("libraries", 0.6, ["build"]) == "broken", "one seventh of the time"
    assert run("libraries", 0.6, ["libraries"]) == 51, "six sevenths of the time"
    others = [stage for stage in stages if stage != b"two"]
    assert run(b"two", 1, others) == missing, "load before a question does not excuse it"
    assert run(b"two", 1, [b"two"]) == 100, "a quiet build does not hide it"
    assert run("build", 1, tests=True) == 100, "the project's own tests too"


load_from_outside()


def longest_times():
    """What counts against each limit, with the start of a sandbox and without
    its end. Two questions never add up."""
    observe = observer["observe"]
    now = 0
    costs = iter([])

    def launch(group, args, until, command, data, bound, program=None, manifest=None):
        nonlocal now
        now += next(costs)
        if command == ["/probe"]:
            return b"ok"
        return libraries if program else libraries + binary if "tests" not in sent else b"manifest"

    def tasks(_):
        nonlocal now
        now += 0.25
        return "1"

    for sent, spent, expected in [
        (hidden(), [3, 1, 0.5, 1.5, 1], {"build": 4.25, "question": 1.5}),
        (dict(job, manifest=source), [3, 1], {"tests": 4.25}),
    ]:
        now, costs, found = 0, iter(spent), {}
        with patch.dict(observe.__globals__, launch_target=launch, processors=quiet), \
                patch("time.monotonic", lambda: now), patch.object(Path, "read_text", tasks):
            try:
                observe(Path("unit"), mounts, sent, 7, 2, slowest=found)
            except (RuntimeError, ValueError):
                assert "tests" in expected, "only the made-up metadata ends a run"
        assert found == expected, (found, expected)


longest_times()


def an_open_reason_is_no_verdict():
    """Cargo failed, maybe only because of the lock file. If load stops that
    question, nobody knows. After a limit that stopped the build there is none."""
    observe = observer["observe"]

    def reason(load, limit=None, name="time"):
        now, asked, refused = 0, [], []

        def launch(group, args, until, command, *_):
            nonlocal now
            asked.append(command == build_helper)
            other = [] if asked[-1] else ["--ro-bind", "host", "/tmp/source", "--tmpfs", "/work"]
            assert args == [*mounts, *other], "only this question may write at the place of the project"
            if asked == [True] and not limit:
                return None
            now = until - 1 if limit == "Stopped" else until
            raise observer[limit or "Late"](name)

        with patch.dict(observe.__globals__, launch_target=launch, processors=lambda *_: (now * load, now * load, now)), \
                patch("time.monotonic", lambda: now), patch.object(Path, "read_text", return_value="1"):
            try:
                return observe(Path("unit"), mounts, hidden(), 7, 2, refused=refused), len(asked), len(refused)
            except observer["Outside"]:
                return "outside", len(asked), len(refused)

    assert reason(1) == ("outside", 2, 0), "load stopped the question"
    assert reason(0) == ("broken", 2, 0), "a build that left no time for it did start"
    for limit in ["Late", "Stopped"]:
        assert reason(0, limit) == ("broken", 1, 0), "a limit ended the build"
        assert reason(0, limit, "processes") == ("broken", 1, 1), "a refused process stays the reason"
    assert reason(1, "Stopped", "memory") == ("broken", 1, 0), "load is no reason for a memory limit"


an_open_reason_is_no_verdict()


def the_job_decides():
    """The service reads the deadlines and the mode from the job."""
    for strict in [False, True]:
        seen = []
        sent = dict(stage_seconds=7, question_seconds=2, strict=strict, inputs=[], controller=7)
        with patch.dict(observer["main"].__globals__, enforced=lambda *_: True, observe=lambda *args: seen.append(args)), \
                patch.object(Path, "read_text", return_value="0::/user.slice/user@7.service/unit\n"), patch("signal.signal"), \
                patch("sys.argv", ["", "{}", "launcher"]), patch("sys.stdin", io.StringIO(json.dumps(sent))), \
                patch("sys.stdout", io.StringIO()):
            observer["main"]()
        users = Path("/sys/fs/cgroup/user.slice")
        helpers = [Path("/proc/7"), users / "user@7.service/init.scope"]
        assert seen == [(users / "user@7.service/unit", ["launcher"], dict(inputs=[]), 7, 2, strict, helpers, {}, [])], seen

    for error, noted, reply in [
            (observer["Outside"]("memory"), [], dict(answer={"outside": "memory"}, refused=False)),
            (observer["Stopped"]("processes"), [], dict(answer={"stopped": "processes"}, refused=False)),
            (observer["Late"]("time"), [], dict(answer={"stopped": "time"}, refused=False)),
            (None, [["/probe"]], dict(answer={"answers": [None]}, refused=True))]:
        def ended(*args):
            args[-2].update(build=1.2346, question=0.5)
            args[-1].extend(noted)
            if error:
                raise error
            return {"answers": [None]}

        with patch.dict(observer["main"].__globals__, enforced=lambda *_: True, observe=ended), \
                patch.object(Path, "read_text", return_value="0::/unit"), patch("signal.signal"), \
                patch("sys.argv", ["", "{}", "launcher"]), patch("sys.stdin", io.StringIO(json.dumps(sent))), \
                patch("sys.stdout", io.StringIO()) as told:
            try:
                observer["main"]()
            except (observer["Outside"], observer["Stopped"]) as lost:
                raise AssertionError("the service has to tell the reason") from lost
        reply["slowest"] = {"build": 1235, "question": 500}
        assert json.loads(told.getvalue()) == reply, "the reason, and the times in milliseconds beside it"


the_job_decides()


def regression_timeout():
    observe = observer["observe"]
    clock = 20

    def launch(group, args, until, command, *_):
        nonlocal clock
        assert command[-1] == "manifest helper" and until == 27, "both stages share one deadline"
        clock = until
        return b"manifest"

    with patch.dict(observe.__globals__, launch_target=launch, processors=quiet), patch("time.monotonic", lambda: clock), \
            patch.object(Path, "read_text", return_value="1"):
        try:
            observe(Path("unit"), mounts, dict(job, manifest=source), 7, 2)
        except RuntimeError:
            return
        raise AssertionError("metadata ran out of time")


regression_timeout()


def simulate(status=0, output=b"answer", tasks=0, kills=0, own=0, timeout=False, launched=7, report=True, overlay=None,
             gone=0):
    """`gone` is 1 if the program is over before the observer looks for it, and 2
    if it ends just before the observer stops it."""
    # The only real handles are anonymous input and status pipes. The counters
    # start above zero, because an earlier program of the service can add to them.
    late = {"pids.events": f"max {tasks + 3}\n", "memory.events": f"max 9\noom {own + 3}\noom_kill {kills + 3}\n"}
    reads = {name: iter(["max 3\noom 3\noom_kill 3\n"] * lines + [text] * lines)
             for (name, text), lines in zip(late.items(), [1, 2])}
    launch = observer["launch_target"]
    devices = ["--dev-bind", "/dev/one", "/dev/one", "--dev-bind", "/dev/two", "/dev/two"]
    with patch.object(Path, "read_text", lambda path: next(reads[path.name])), patch("subprocess.Popen") as start, \
            patch("os.utime") as touch:
        child = start.return_value.__enter__.return_value
        child.stdout = io.BytesIO(output)
        if timeout:
            child.stdout.read = lambda _: observer["deadline"]()

        def spawn(argv, **kwargs):
            assert argv[:2] == ["/usr/bin/bwrap", "--json-status-fd"], "observe sandbox exit"
            for path, content in etc.items():
                assert argv[3:6] == ["--perms", "0444", "--ro-bind-data"] and argv[7] == path, "names come first"
                assert int(argv[6]) in kwargs["pass_fds"], "names reach the sandbox"
                assert os.read(int(argv[6]), 100) == content, "names in the sandbox"
                argv = argv[:3] + argv[8:]
            at = argv.index(devices[0])
            assert argv[at:at + 6] == devices, "devices of the sandbox"
            assert touch.call_args_list == [(("/dev/one",),), (("/dev/two",),)], "no time from an earlier program"
            argv = argv[:at] + argv[at + 6:]
            if overlay:
                assert argv[3:7] == ["/work", "--perms", "0444", "--ro-bind-data"], "read-only manifest after tree"
                assert argv[8:] == [overlay[0], "cargo"], "resolved manifest path"
                assert int(argv[7]) in kwargs["pass_fds"] and os.read(int(argv[7]), 100) == overlay[1], "mount data"
            assert os.read(kwargs["stdin"], 100) == b"question", "single target input"
            assert kwargs["stderr"] == subprocess.DEVNULL, "discard diagnostics"
            with patch.object(Path, "write_text", autospec=True) as write, patch("os.nice") as nice:
                assert kwargs.get("preexec_fn"), "set the sandbox OOM preference"
                kwargs["preexec_fn"]()
                assert write.call_args.args == (Path("/proc/self/oom_score_adj"), "1000"), "protect observer"
                assert nice.call_args_list == [((19,),)], "the observer comes before the program"
            os.write(int(argv[2]), json.dumps({"child-pid": launched}).encode() + b"\n")
            if report:
                os.write(int(argv[2]), json.dumps({"exit-code": status}).encode() + b"\n")
            return start.return_value

        def parsed(line, loads=json.loads):
            armed = signal.getitimer(signal.ITIMER_REAL)[0] > 0
            assert armed or "child-pid" not in line, "a busy program cannot delay the start of its own clock"
            return loads(line)

        start.side_effect = spawn
        over = [ProcessLookupError() if gone == n else None for n in (1, 2)]
        with patch("json.loads", parsed), patch("os.pidfd_open", side_effect=over[0], return_value=os.dup(1)) as find, \
                patch("signal.pidfd_send_signal", side_effect=over[1]) as kill:
            handle, error, answer = find.return_value, None, None
            try:
                answer = launch(Path("unit"), [*devices, "/work"], time.monotonic() + 30, ["cargo" if overlay else "/probe"],
                                b"question", 6, None if overlay else binary, overlay)
            except ProcessLookupError as reason:
                raise AssertionError("a program can end at any time") from reason
            except (RuntimeError, ValueError, observer["Outside"]) as reason:
                error = reason
        stopped = timeout or len(output) > 6
        assert find.call_args_list == [((launched,),)] * bool(launched), "the first process in the sandbox"
        assert kill.call_args_list == [((handle, signal.SIGKILL),)] * (stopped and gone != 1), "it ends the others"
        assert child.kill.called == stopped, "Bubblewrap too"
        try:
            os.close(handle)
        except OSError:
            handle = None
        assert (handle is None) == (bool(launched) and gone != 1), "nothing stays open"
        if error:
            raise error
        return answer


try:
    assert simulate() == b"answer", "observed response"
    assert simulate(overlay=(source["path"], b"normalized")) == b"answer", "mounted manifest"
    assert simulate(gone=1) == b"answer", "a quick program"
    assert simulate(gone=2, output=b"answer!") is None, "a program that ends while it is stopped"
except (observer["Stopped"], observer["Outside"]) as error:
    raise AssertionError("what happened to an earlier program does not count") from error
# A program can go on without the process, or wait for it until its time limit.
for name, limit in [("memory", dict(kills=1, own=1, report=False)), ("processes", dict(tasks=1)),
                    ("memory", dict(kills=1, own=1)), ("time", dict(timeout=True)), ("time", dict(timeout=True, own=1)),
                    ("time", dict(timeout=True, gone=1)), ("time", dict(timeout=True, gone=2)),
                    ("memory", dict(timeout=True, kills=2, own=1)), ("processes", dict(tasks=1, status=101)),
                    ("processes", dict(tasks=1, timeout=True)), ("processes", dict(tasks=1, kills=1, own=1)),
                    ("processes", dict(tasks=1, output=b"answer!", report=False)),
                    ("memory", dict(kills=1, own=1, output=b"answer!", report=False))]:
    try:
        simulate(**limit)
    except observer["Stopped"] as stopped:
        assert isinstance(stopped, observer["Late"]) == ("timeout" in limit), "load only excuses a time limit"
        assert stopped.args == (name,), f"the first limit that somebody has to know: {limit}"
        continue
    except observer["Outside"] as error:
        raise AssertionError(f"the program reached its own limit: {limit}") from error
    except ValueError as error:
        raise AssertionError("OOM kill took the exit reporter") from error
    raise AssertionError(f"a limit stopped the program: {limit}")
# Others used up the memory. The exit report and the rest of the program can be
# gone too, and a program can wait for a killed process until its time limit.
for limit in [dict(kills=1), dict(kills=1, report=False), dict(kills=1, timeout=True), dict(kills=1, tasks=1)]:
    try:
        simulate(**limit)
    except observer["Outside"] as reason:
        assert reason.args == ("memory",), "the reason"
        continue
    except (observer["Stopped"], ValueError) as error:
        raise AssertionError(f"not the program's own limit: {limit}") from error
    raise AssertionError(f"the program was killed: {limit}")
for bad in [dict(status=1), dict(output=b"answer!"), dict(output=b"answer!", report=False)]:
    assert simulate(**bad) is None, "crash or extra output"
for bad in [dict(launched=0), dict(report=False)]:
    try:
        simulate(**bad)
    except (RuntimeError, ValueError):
        continue
    raise AssertionError("lost sandbox evidence must stop the verifier")
