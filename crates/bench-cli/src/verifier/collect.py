"""Trusted observer in the limited service, outside every project process."""
import json
import os
import re
import signal
import subprocess
import sys
import time
from contextlib import ExitStack
from pathlib import Path

ANSWER = 65536
BINARY = 16 << 20


def checked_tests(output, expected):
    """Only a complete libtest run counts. Still co-resident evidence."""
    names = sorted(expected)
    if not names:
        return False
    count = len(names)
    noun = "test" if count == 1 else "tests"
    lines = [f"running {count} {noun}", *(f"test {name} ... ok" for name in names)]
    head = "\n".join(lines) + "\n\n"
    end = f"test result: ok. {count} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in "
    return re.fullmatch(re.escape(head + end) + r"[0-9]+\.[0-9]+s", output.strip("\n")) is not None


def counter(group, file, field):
    fields = dict(line.split() for line in (group / file).read_text().splitlines())
    return int(fields[field])


def deadline(*_):
    raise TimeoutError()


def launch_target(group, args, until, command, data, bound, binary=None):
    """Give a single sandbox a single input. Require Bubblewrap's own report
    of launch and exit. Missing service evidence is never a project failure."""
    with ExitStack() as stack:
        def payload(content):
            file = stack.enter_context(os.fdopen(os.memfd_create("input"), "w+b"))
            file.write(content)
            file.seek(0)
            return file.fileno()

        reader, writer = os.pipe2(os.O_CLOEXEC)
        report = stack.enter_context(os.fdopen(reader))
        options = ["--json-status-fd", str(writer)]
        inherited = [writer]
        if binary is not None:
            inherited.append(payload(binary))
            options += ["--perms", "0555", "--ro-bind-data", str(inherited[-1]), "/probe"]
        before = counter(group, "pids.events", "max"), counter(group, "memory.events", "oom_kill")
        try:
            child = stack.enter_context(subprocess.Popen(
                ["/usr/bin/bwrap", *options, *args, *command], pass_fds=inherited,
                stdin=payload(data), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL))
        finally:
            os.close(writer)
        if not json.loads(report.readline())["child-pid"]:
            raise RuntimeError()
        try:
            signal.setitimer(signal.ITIMER_REAL, max(0.001, until - time.monotonic()))
            output = child.stdout.read(bound + 1)
            if len(output) > bound:
                child.kill()
                return None
            child.wait()
        except TimeoutError:
            child.kill()
            return None
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
        code, = [r["exit-code"] for r in map(json.loads, report) if "exit-code" in r]
        after = counter(group, "pids.events", "max"), counter(group, "memory.events", "oom_kill")
        return output if code == 0 and before == after else None


def collect(job, run):
    recipe = job["recipe"]
    if "tests" in job:
        tests = job["tests"]
        command = ["/tools/bin/cargo", "test", "--frozen", "--jobs", "1", "--target-dir", "/tmp/out",
                   "--test", tests["target"]]
        for index, arg in enumerate(recipe["argv"]):
            if arg == "--config":
                command += [arg, recipe["argv"][index + 1]]
        command += ["--", "--test-threads=1", "--color", "never", "--format", "pretty"]
        root = str(Path("/work") / recipe["root"])
        output = run(["--chdir", root, *command], b"", 1 << 20)
        return {"tests": output is not None and checked_tests(output.decode(errors="replace"), tests["names"])}

    inputs = job.pop("inputs")
    command = ["/usr/bin/python3", "-I", "-S", "-c", BUILD]
    binary = run(command, json.dumps(job).encode(), BINARY)
    if not binary or not binary.startswith(b"\x7fELF"):
        return "broken"
    answers = []
    size = 0
    for question in inputs:
        output = run(["/probe"], question.encode(), ANSWER, binary)
        try:
            answer = None if output is None else output.decode()
        except UnicodeDecodeError:
            answer = None
        length = len(json.dumps(answer))
        if size + length > 7 << 20:
            # This is candidate output. Require a healthy baseline before
            # treating it as a missing response, as for the per-answer cap.
            answer = None
        else:
            size += length
        answers.append(answer)
    return {"answers": answers}


def main():
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    limits = json.loads(sys.argv[1])
    if not enforced(group, limits):
        sys.exit(1)
    signal.signal(signal.SIGALRM, deadline)
    job = json.load(sys.stdin)
    until = time.monotonic() + limits["timeout_seconds"] - 5

    def run(*args):
        if time.monotonic() >= until:
            return None
        return launch_target(group, sys.argv[2:], until, *args)

    json.dump(collect(job, run), sys.stdout)
