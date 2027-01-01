"""Trusted observer in the limited service, outside every project process."""
import json
import os
import re
import signal
import subprocess
import sys
import time
from contextlib import ExitStack, suppress
from pathlib import Path

ANSWER = 65536
# The build helper sends a digest of the program's libraries, then the program.
LIBRARIES = 64
BINARY = LIBRARIES + (64 << 20)
# A lock file in JSON.
LOCKED = 4 << 20
PYTHON = ["/usr/bin/python3", "-I", "-S", "-c"]
# How Cargo names a package that it could not get. Builds are offline.
UNRESOLVED = re.compile(r"^error: (?:no matching package named|failed to select a version for the requirement|"
                        r"failed to get|failed to load source for dependency) `([A-Za-z0-9_-]{1,64})(?:`| = )", re.M)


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
    """A limit ended a program early: "time", "memory" or "processes"."""


class Late(Stopped):
    """It was the time limit."""


class Outside(Exception):
    """Others on the computer can be the reason. They had this share of all
    processors until a time limit, or the memory."""


def events(group):
    """Refused processes, kills for lack of memory, and how often this service
    itself had none left. Only a kill without the last one comes from outside."""
    return (counter(group, "pids.events", "max"), counter(group, "memory.events", "oom_kill"),
            counter(group, "memory.events", "oom"))


def spent(place):
    """Processor time in seconds of a control group, or of one process in /proc."""
    if place.parent == Path("/proc"):
        # The name of the program is in brackets and can contain anything.
        user, system = (place / "stat").read_text().rpartition(")")[2].split()[11:13]
        return (int(user) + int(system)) / os.sysconf("SC_CLK_TCK")
    return counter(place, "cpu.stat", "usage_usec") / 1e6


def processors(group, helpers):
    """Seconds since the start of the computer: what other programs used, what
    everything but this service used, and what all processors had. What this
    service waits for is no evidence, because two of its own threads on one
    processor look the same."""
    # user, nice, system, idle, iowait, irq, softirq and steal
    ticks = [int(n) for n in Path("/proc/stat").read_text().split(maxsplit=9)[1:9]]
    ticks = [n / os.sysconf("SC_CLK_TCK") for n in ticks]
    own, helping = spent(group), sum(map(spent, helpers))
    # Nothing in the sandbox can start or ask a program in these groups. But it
    # makes work for the helpers, a crash keeps the system's services busy, and
    # packets the kernel, which charges them to nobody.
    groups = [path.parent for path in Path("/sys/fs/cgroup").glob("*/cpu.stat")]
    programs = sum(spent(other) for other in groups if other.name not in ("init.scope", "system.slice"))
    return programs - own - helping + ticks[7], sum(ticks) - ticks[3] - ticks[4] - own, sum(ticks)


def crowded(used, every):
    """Below a tenth, others hardly slow a program down. And on a small computer,
    half a processor can be the usual work of the system."""
    return used > max(every / 10, every / os.cpu_count() / 2)


def outside(used, every):
    return Outside({"processors": min(100, round(100 * used / every))})


def prefer_sandbox():
    # Run in the forked child of this single-threaded observer. Even when
    # most memory is in shared files, keep the outside observer alive to
    # read the cgroup's evidence. The entire sandbox inherits this setting.
    Path("/proc/self/oom_score_adj").write_text("1000")
    # Both share the processor time of the service. Without this, the observer
    # waits behind up to a thousand busy threads until it is too late.
    os.nice(19)


def writable(args):
    """The project in another place, and an empty /work for a copy of it."""
    source = args[args.index("/work") - 1]
    return [*args, "--ro-bind", source, "/tmp/source", "--tmpfs", "/work"]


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
        inherited = [writer]
        options = ["--json-status-fd", str(writer)]
        for path, content in NAMES.items():  # From names.rs.
            inherited.append(payload(content))
            options += ["--perms", "0444", "--ro-bind-data", str(inherited[-1]), path]
        if binary is not None:
            inherited.append(payload(binary))
            options += ["--perms", "0555", "--ro-bind-data", str(inherited[-1]), "/probe"]
        if manifest is not None:
            path, content = manifest
            inherited.append(payload(content))
            # The source tree is already mounted at /work.
            args = [*args, "--perms", "0444", "--ro-bind-data", str(inherited[-1]), path]
        # These files belong to the computer. A program can touch one, and the
        # next would see when. So each program finds all of them just touched.
        for option, device in zip(args, args[1:]):
            if option == "--dev-bind":
                os.utime(device)
        before = events(group)
        late, first = False, None

        def stop():
            # The first process in there takes all others with it. Bubblewrap waits
            # for it outside, and would first need processor time itself.
            if first is not None:
                with suppress(ProcessLookupError):
                    signal.pidfd_send_signal(first, signal.SIGKILL)
            child.kill()

        try:
            child = stack.enter_context(subprocess.Popen(
                ["/usr/bin/bwrap", *options, *args, *command], pass_fds=inherited,
                stdin=payload(data), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                preexec_fn=prefer_sandbox))
        finally:
            os.close(writer)
        try:
            # Before the program runs. A busy one can keep this observer waiting,
            # and its answer after the limit must not look like one in time.
            signal.setitimer(signal.ITIMER_REAL, max(0.001, until - time.monotonic()))
            launched = json.loads(report.readline())["child-pid"]
            if not launched:
                raise RuntimeError()
            with suppress(ProcessLookupError):  # It can be over already.
                first = os.pidfd_open(launched)
                stack.callback(os.close, first)
            output = child.stdout.read(bound + 1)
            if len(output) > bound:
                output = None
                stop()
            else:
                child.wait()
        except TimeoutError:
            stop()
            late = True
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
        refused, killed, own = (now - then for now, then in zip(events(group), before))
        # A program can also wait for a process that is gone.
        if killed and not own:
            raise Outside("memory")
        # A program can wait for a process that it never got.
        limit = "processes" if refused else "memory" if killed else "time"
        if late:
            raise Late(limit)
        # An OOM kill can take Bubblewrap itself after a successful launch.
        # Without that evidence, a missing exit report is a verifier fault.
        if killed:
            raise Stopped(limit)
        # Nothing reports the end of a program that printed too much.
        code, = [None] if output is None else [r["exit-code"] for r in map(json.loads, report) if "exit-code" in r]
        # It counts even if the program goes on without this process.
        if refused:
            raise Stopped(limit)
        return output if code == 0 else None


def settings(recipe):
    argv = recipe["argv"]
    return [arg for i, name in enumerate(argv) if name == "--config" for arg in (name, argv[i + 1])]


def overrides(*values):
    return [arg for name in ("dev", "release") for value in values
            for arg in ("--config", f"profile.{name}.{value}")]


def metadata(recipe, *options, lock="--frozen"):
    # Ask Cargo itself, before any build script or test. Do not invoke a
    # project's compiler wrappers while resolving the package graph.
    return (["--chdir", str(Path("/work") / recipe["root"]), "--setenv", "RUSTC", "/tools/bin/rustc",
             "--setenv", "RUSTC_WRAPPER", "", "--setenv", "RUSTC_WORKSPACE_WRAPPER", ""],
            ["/tools/bin/cargo", "metadata", lock, "--format-version", "1",
             "--manifest-path", "Cargo.toml", *settings(recipe), *options])


def unbuilt(recipe, run):
    """Why Cargo built nothing, if its packages or the lock file are the reason.
    With `--offline` alone it writes the lock file, as in a trial."""
    inside, cargo = metadata(recipe, "--color", "never", lock="--offline")
    # The folder is there only after the helper has made its copy.
    helper = [*inside, "--chdir", "/", *PYTHON, LOCK, recipe["root"], *cargo]
    found = json.loads(run(helper, b"", LOCKED, copy=True) or b"{}")
    if "lock" in found:
        return {"lock": found["lock"]}
    name = UNRESOLVED.search(found.get("errors", ""))
    return {"unresolved": name[1]} if name else "broken"


def regressions(job, profile, run):
    recipe = job["recipe"]
    root = Path("/work") / recipe["root"]
    inside = ["--chdir", str(root)]
    helper = [*inside, *PYTHON, MANIFEST]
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

    environment, cargo = metadata(recipe, *profile)
    graph = run([*environment, *cargo], b"", 16 << 20, manifest=overlay)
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
               "--package", package["id"], "--test", target, *settings(recipe), *profile,
               "--", "--test-threads=1", "--color", "never", "--format", "pretty"]
    output = run([*inside, *command], b"", 1 << 20, manifest=overlay)
    return {"tests": output is not None and checked_tests(output.decode(errors="replace"), job["tests"]["names"])}


def collect(job, run):
    recipe = job["recipe"]
    cargo = recipe["argv"][0] == "/tools/bin/cargo"
    if cargo:
        # A project can move this folder, even into its read-only source. And
        # if an edit deletes the manifest, Cargo would build a parent folder.
        redirect = ["--config", 'build.build-dir="/tmp/out"', "--manifest-path", "Cargo.toml"]
        recipe = dict(recipe, argv=recipe["argv"] + redirect)
        job = dict(job, recipe=recipe)
    # The probe is a separate Rust consumer. Its dependency must supply
    # linkable object code and use the same panic strategy as rustc.
    profile = overrides('panic="unwind"', 'lto="off"')
    if "tests" in job or "qualify" in job:
        return regressions(job, profile, run)

    inputs = job.pop("inputs")
    command = [*PYTHON, BUILD]
    if not inputs:
        # The new interface might not exist on the original project.
        # Health is a build check. Both solution controls must still link.
        built = run(command, json.dumps({"recipe": recipe}).encode(), 5)
        return {"answers": []} if built == b"built" else "broken"
    if job["probe"] != "executable":
        job["recipe"] = dict(recipe, argv=recipe["argv"] + profile)
    elif cargo:
        # Most of a debug program describes its source code, above all that
        # of its packages. No answer needs it.
        job["recipe"] = dict(recipe, argv=recipe["argv"] + overrides('strip="symbols"'))
    built = run(command, json.dumps(job).encode(), BINARY)
    if built == b"probe-unavailable" and job["probe"] != "executable":
        return {"answers": [None] * len(inputs)}
    if built == b"probe-unlinked":
        return "unlinked"
    if not built:
        return unbuilt(recipe, run) if cargo else "broken"
    libraries, binary = built[:LIBRARIES], built[LIBRARIES:]
    if not binary.startswith(b"\x7fELF"):
        return "broken"
    # Only this sandbox can show what the program finds without the build
    # folder. It gets no question. Both answers must be the same files.
    found = run(command, b'{"program": "/probe"}', LIBRARIES, binary)
    if found != libraries:
        return "unlinked" if found else "broken"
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


def observe(group, args, job, seconds, per_question, strict=False, helpers=(), slowest=None, refused=None):
    """In a grade, a program that a limit stops gives no answer. `refused` gets
    its command if the limit was the one on processes. When examples show what
    the checks can do, it shows nothing, so a strict run is lost.
    Every run is lost if others on the computer can be the reason. These are
    not the `helpers`, which work for this service. `slowest` gets the longest
    time in seconds that counted against each kind of limit."""
    def since(start):
        return [now - then for now, then in zip(processors(group, helpers), start)]

    # The manifest helper shares the regression build's deadline.
    build_end = time.monotonic() + seconds
    build_start = processors(group, helpers)
    stage = "tests" if "tests" in job else "build"
    spare = SPARE  # From project.rs. All sandboxes of this service share it.
    stopped = False

    def run(command, data, bound, binary=None, manifest=None, copy=False):
        nonlocal spare, stopped
        if stopped and command != ["/probe"]:
            # A limit ended the build. Nobody has to look for another reason.
            return None
        # Everything before the first question shares the build's deadline.
        until = time.monotonic() + per_question if command == ["/probe"] else build_end
        start = processors(group, helpers) if command == ["/probe"] else build_start
        doubt = None
        try:
            if time.monotonic() >= until:
                raise Late("time")
            result = launch_target(group, writable(args) if copy else args, until, command, data, bound, binary, manifest)
            if slowest is not None:
                kind, limit = ("question", per_question) if command == ["/probe"] else (stage, seconds)
                slowest[kind] = max(slowest.get(kind, 0), limit - (until - time.monotonic()))
        except Stopped as limit:
            if isinstance(limit, Late):
                programs, others, every = since(start)
                if crowded(programs, every):
                    raise outside(programs, every) from None
                if crowded(others, every):
                    doubt = outside(others, every)
            if strict:
                raise
            if refused is not None and limit.args == ("processes",):
                refused.append(command)
            result, stopped = None, command != ["/probe"]
        # Reaping Bubblewrap can precede the last task in its namespace.
        # Only this observer should remain in the service between launches.
        # The program can be the reason why this takes long, and then it still
        # had its time. So only an end that never comes loses the observation.
        end = until + 5
        while int((group / "pids.current").read_text()) != 1:
            if time.monotonic() > end + spare:
                raise RuntimeError("the sandbox does not end")
            time.sleep(0.01)
        spare -= max(0, time.monotonic() - end)
        if doubt:
            # The program can have caused this load itself. Then it ends with it,
            # but a crash with a lot of memory keeps the system busy for about a
            # second more. Only load that goes on is from outside.
            time.sleep(0.5)
            for _ in range(2):
                start = processors(group, helpers)
                time.sleep(0.5)
                _, others, every = since(start)
                if not crowded(others, every):
                    break
            else:
                raise doubt
        return result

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
    # The process that asked for this, but nothing that runs beside it, and the
    # user's service manager.
    helpers = [Path("/proc") / str(job.pop("controller")),
               *(parent / "init.scope" for parent in group.parents if parent.name.startswith("user@"))]
    slowest, refused = {}, []
    try:
        answer = observe(group, sys.argv[2:], job, seconds, per_question, strict, helpers, slowest, refused)
    except Outside as reason:
        answer = {"outside": reason.args[0]}
    except Stopped as limit:  # Only in a strict run.
        answer = {"stopped": limit.args[0]}
    # The times are no evidence, because they are others in every run.
    json.dump({"answer": answer, "refused": bool(refused),
               "slowest": {kind: round(1000 * took) for kind, took in slowest.items()}}, sys.stdout)
