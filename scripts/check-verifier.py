#!/usr/bin/env python3
"""Check the service protocol with synthetic subprocesses, never project code."""
import io
import json
import os
import runpy
import subprocess
import time
from pathlib import Path
from unittest.mock import patch

if not __debug__:
    raise SystemExit("Assertions required")

helpers = Path(__file__).resolve().parents[1] / "crates/bench-cli/src/verifier"
observer = runpy.run_path(str(helpers / "collect.py"), init_globals={"BUILD": "trusted helper"})
collect = observer["collect"]
check = observer["checked_tests"]
tests = dict(target="rates", names=["small", "zero"])
summary = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
body = "\nrunning 2 tests\ntest small ... ok\ntest zero ... ok\n\n" + summary + "\n\n"
assert check(body, tests["names"]), "exact test inventory"
for bad in ["", "PASS", summary, body + "PASS", body.replace("zero", "small"), body.replace("zero", "other"),
            body.replace(" ... ok", " ... ignored"), body.replace("2 passed", "1 passed"), body.replace(summary, "")]:
    assert not check(bad, tests["names"]), "missing, extra, duplicate or ignored test"
assert not check(body, []), "empty test inventory"

recipe = dict(root="sub", argv=["/tools/bin/cargo", "build", "--config", "setting"])
job = dict(recipe=recipe, tests=tests)


def regression(command, data, bound):
    assert command == ["--chdir", "/work/sub", "/tools/bin/cargo", "test", "--frozen", "--jobs", "1",
                       "--target-dir", "/tmp/out", "--test", "rates", "--config", "setting",
                       "--", "--test-threads=1", "--color", "never", "--format", "pretty"], "fixed test runner"
    assert data == b"" and bound == 1 << 20, "test process has no question"
    return body.encode()


assert collect(job, regression) == {"tests": True}, "named project tests"
assert collect(job, lambda *_: None) == {"tests": False}, "unsuccessful runner"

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
large = dict(hidden(), inputs=["x"] * 112)
full = b"x" * 65536
rows = collect(large, lambda *args: full if len(args) == 4 else binary)["answers"]
assert all(rows[:-1]) and rows[-1] is None, "total encoded answers stop at seven MiB"


def simulate(status=0, output=b"answer", tasks=0, oom=0, timeout=False, launched=1, report=True):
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
            assert os.read(kwargs["stdin"], 100) == b"question", "single target input"
            assert kwargs["stderr"] == subprocess.DEVNULL, "discard diagnostics"
            os.write(int(argv[2]), json.dumps({"child-pid": launched}).encode() + b"\n")
            if report:
                os.write(int(argv[2]), json.dumps({"exit-code": status}).encode() + b"\n")
            return start.return_value

        start.side_effect = spawn
        return launch(None, [], time.monotonic() + 30, ["/probe"], b"question", 6, binary)


assert simulate() == b"answer", "observed response"
for bad in [dict(status=1), dict(tasks=1), dict(oom=1), dict(timeout=True), dict(output=b"answer!")]:
    assert simulate(**bad) is None, "crash, denied resources, timeout or extra output"
for bad in [dict(launched=0), dict(report=False)]:
    try:
        simulate(**bad)
    except (RuntimeError, ValueError):
        continue
    raise AssertionError("lost sandbox evidence must stop the verifier")
