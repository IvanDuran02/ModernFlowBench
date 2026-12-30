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

# Tests often start a server at this name. The same as in every other sandbox.
HOSTS = b"127.0.0.1 localhost\n::1 localhost\n"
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
    # libtest annotates a successful #[should_panic] on the test line.
    normal = output.replace(" - should panic ... ok\n", " ... ok\n")
    return re.fullmatch(re.escape(head + end) + r"[0-9]+\.[0-9]+s", normal.strip("\n")) is not None


def counter(group, file, field):
    fields = dict(line.split() for line in (group / file).read_text().splitlines())
    return int(fields[field])


def deadline(*_):
    raise TimeoutError()


class Stopped(RuntimeError):
    """A limit on time, memory or processes ended a program early."""


def prefer_sandbox():
    # Run in the forked child of this single-threaded observer. Even when
    # most memory is in shared files, keep the outside observer alive to
    # read the cgroup's evidence. The entire sandbox inherits this setting.
    Path("/proc/self/oom_score_adj").write_text("1000")


def launch_target(group, args, until, command, data, bound, binary=None, manifest=None):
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
        inherited = [writer, payload(HOSTS)]
        names = ["--ro-bind-data", str(inherited[1]), "/etc/hosts"]
        options = ["--json-status-fd", str(writer), "--perms", "0444", *names]
        if binary is not None:
            inherited.append(payload(binary))
            options += ["--perms", "0555", "--ro-bind-data", str(inherited[-1]), "/probe"]
        if manifest is not None:
            path, content = manifest
            inherited.append(payload(content))
            # The source tree is already mounted at /work.
            args = [*args, "--perms", "0444", "--ro-bind-data", str(inherited[-1]), path]
        before = counter(group, "pids.events", "max"), counter(group, "memory.events", "oom_kill")
        try:
            child = stack.enter_context(subprocess.Popen(
                ["/usr/bin/bwrap", *options, *args, *command], pass_fds=inherited,
                stdin=payload(data), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                preexec_fn=prefer_sandbox))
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
            raise Stopped() from None
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
        after = counter(group, "pids.events", "max"), counter(group, "memory.events", "oom_kill")
        # An OOM kill can take Bubblewrap itself after a successful launch.
        # Without that evidence, a missing exit report is a verifier fault.
        if after[1] > before[1]:
            raise Stopped()
        code, = [r["exit-code"] for r in map(json.loads, report) if "exit-code" in r]
        if before != after:
            raise Stopped()
        return output if code == 0 else None


def regressions(job, profile, run):
    recipe = job["recipe"]
    root = Path("/work") / recipe["root"]
    inside = ["--chdir", str(root)]
    helper = [*inside, "/usr/bin/python3", "-I", "-S", "-c", MANIFEST]
    overlay = None
    if "qualify" in job:
        if run([*helper, "check"], b"", 6) != b"parsed":
            return "manifest_syntax"
    elif "manifest" in job:
        source = job["manifest"]
        content = run(helper, source["original"].encode(), 16 << 20)
        if content is None:
            raise RuntimeError("cannot restore the test declarations")
        if content:
            overlay = source["path"], content

    config = []
    for index, arg in enumerate(recipe["argv"]):
        if arg == "--config":
            config += [arg, recipe["argv"][index + 1]]
    # Ask Cargo itself, before any build script or test. Do not invoke a
    # project's compiler wrappers while resolving the package graph.
    metadata = [*inside, "--setenv", "RUSTC", "/tools/bin/rustc",
                "--setenv", "RUSTC_WRAPPER", "", "--setenv", "RUSTC_WORKSPACE_WRAPPER", "",
                "/tools/bin/cargo", "metadata", "--frozen", "--format-version", "1",
                "--manifest-path", "Cargo.toml", *config, *profile]
    graph = run(metadata, b"", 16 << 20, manifest=overlay)
    if graph is None:
        raise RuntimeError("cannot load the regression project")
    packages = json.loads(graph)["packages"]
    folder = root / "tests"
    if any(Path(pkg["manifest_path"]).is_relative_to(folder) for pkg in packages):
        return "test_package"
    package = next((pkg for pkg in packages if Path(pkg["manifest_path"]) == root / "Cargo.toml"), None)
    target = job["qualify"] if "qualify" in job else job["tests"]["target"]
    if not package or not any(t["name"] == target and "test" in t["kind"]
                              and Path(os.path.normpath(t["src_path"])).is_relative_to(folder)
                              for t in package["targets"]):
        return "test_target"
    if "qualify" in job:
        return "ready"

    command = ["/tools/bin/cargo", "test", "--frozen", "--jobs", "1", "--target-dir", "/tmp/out",
               "--package", package["id"], "--test", target, *config, *profile,
               "--", "--test-threads=1", "--color", "never", "--format", "pretty"]
    output = run([*inside, *command], b"", 1 << 20, manifest=overlay)
    return {"tests": output is not None and checked_tests(output.decode(errors="replace"), job["tests"]["names"])}


def collect(job, run):
    recipe = job["recipe"]
    # The probe is a separate Rust consumer. Its dependency must supply
    # linkable object code and use the same panic strategy as rustc.
    profile = [arg for name in ("dev", "release")
               for setting in ('panic="unwind"', 'lto="off"')
               for arg in ("--config", f"profile.{name}.{setting}")]
    if "tests" in job or "qualify" in job:
        return regressions(job, profile, run)

    inputs = job.pop("inputs")
    command = ["/usr/bin/python3", "-I", "-S", "-c", BUILD]
    if not inputs:
        # The new interface might not exist on the original project.
        # Health is a build check. Both solution controls must still link.
        built = run(command, json.dumps({"recipe": recipe}).encode(), 5)
        return {"answers": []} if built == b"built" else "broken"
    if job["probe"] != "executable":
        job["recipe"] = dict(recipe, argv=recipe["argv"] + profile)
    binary = run(command, json.dumps(job).encode(), BINARY)
    if binary == b"probe-unavailable" and job["probe"] != "executable":
        return {"answers": [None] * len(inputs)}
    if not binary or not binary.startswith(b"\x7fELF"):
        return "broken"
    answers = []
    # No question can displace the answer to another, even when a response
    # requires escaping in JSON. Leave room for the envelope and check IDs.
    share = (7 << 20) // max(1, len(inputs))
    for question in inputs:
        output = run(["/probe"], question.encode(), ANSWER, binary)
        try:
            answer = None if output is None else output.decode()
        except UnicodeDecodeError:
            answer = None
        length = len(json.dumps(answer))
        if length > share:
            answer = None
        answers.append(answer)
    return {"answers": answers}


def observe(group, args, job, seconds, per_question, strict=False):
    """In a grade, a program that a limit stops gives no answer. When examples
    show what the checks can do, it shows nothing, so a strict run is lost."""
    # The manifest helper shares the regression build's deadline.
    build_end = time.monotonic() + seconds

    def run(command, data, bound, binary=None, manifest=None):
        until = build_end if binary is None else time.monotonic() + per_question
        try:
            if time.monotonic() >= until:
                raise Stopped()
            result = launch_target(group, args, until, command, data, bound, binary, manifest)
        except Stopped:
            if strict:
                raise
            result = None
        # Reaping Bubblewrap can precede the last task in its namespace.
        # Only this observer should remain in the service between launches.
        cleanup = min(until, time.monotonic()) + 5
        while True:
            remaining = int((group / "pids.current").read_text())
            if time.monotonic() > cleanup:
                raise RuntimeError("sandbox teardown exceeded the service allowance")
            if remaining == 1:
                return result
            time.sleep(0.01)

    return collect(job, run)


def main():
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    limits = json.loads(sys.argv[1])
    if not enforced(group, limits):
        sys.exit(1)
    signal.signal(signal.SIGALRM, deadline)
    job = json.load(sys.stdin)
    seconds = job.pop("stage_seconds")
    per_question = job.pop("question_seconds")
    strict = job.pop("strict")
    json.dump(observe(group, sys.argv[2:], job, seconds, per_question, strict), sys.stdout)
