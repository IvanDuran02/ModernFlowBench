"""Opt-in verifier for the synthetic C projects, inside a transient systemd user service.

Project code runs in sandboxes that this process controls from the outside. One
sandbox compiles. Every question gets a new one, so nothing carries over."""
import json
import os
import resource
import signal
import subprocess
import sys
import threading
from pathlib import Path

if not __debug__:
    sys.exit("lab requires assertions")
ANSWER = 65536  # Same limit as the planner.
BINARY = 4 << 20
MEMORY = 256 << 20

# Check the actual limits before touching the project.
group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
assert int((group / "memory.max").read_text()) == MEMORY
assert int((group / "memory.swap.max").read_text()) == 0
assert int((group / "pids.max").read_text()) == 32
# With one of these, GCC would end as if the project had a mistake.
for name in ["RLIMIT_AS", "RLIMIT_DATA", "RLIMIT_FSIZE", "RLIMIT_CPU"]:
    assert resource.getrlimit(getattr(resource, name))[0] == resource.RLIM_INFINITY
job = json.load(sys.stdin)
# The same as in every other sandbox.
NAMES = {"/etc/hosts": b"127.0.0.1 localhost\n::1 localhost\n", "/etc/host.conf": b"multi on\n"}


def sandbox(command, files, stdin, seconds, limit, scratch, database=None):
    """Return the exit status and at most `limit` + 1 bytes of output. The
    command can write `scratch` bytes of files.

    Fails unless Bubblewrap reports that it really started the command. Its own
    errors look like a failed build or a crash, and would count against an edit."""
    args = [
        "/usr/bin/bwrap", "--die-with-parent", "--new-session", "--unshare-all",
        "--unshare-user", "--disable-userns", "--clearenv", "--setenv", "PATH", "/usr/bin",
        "--setenv", "TMPDIR", "/work", "--ro-bind", "/usr", "/usr",
        "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
        "--symlink", "usr/lib64", "/lib64", "--dev-bind", "/dev/null", "/dev/null",
        "--size", str(scratch), "--tmpfs", "/work",
    ]
    if command[0] == "/parcel":
        args[:0] = ["/usr/bin/prlimit", "--as=100663296", "--"]
    handles = []

    def handle(data):
        handles.append(os.memfd_create("input", os.MFD_CLOEXEC))
        with open(handles[-1], "wb", closefd=False) as file:
            file.write(data)
        os.lseek(handles[-1], 0, os.SEEK_SET)
        return handles[-1]

    def stop(pid):
        # End the sandbox from inside. Bubblewrap itself has to stay alive to report.
        if pid is not None:
            try:
                signal.pidfd_send_signal(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    try:
        for path, content in NAMES.items():
            args += ["--perms", "0444", "--ro-bind-data", str(handle(content)), path]
        for path, (mode, data) in files.items():
            args += ["--perms", mode, "--ro-bind-data", str(handle(data)), path]
        reader, writer = os.pipe2(os.O_CLOEXEC)
        # Bubblewrap closes these before it starts the command.
        inherited = [*handles, writer]
        with open(reader) as report:
            args += ["--json-status-fd", str(writer), "--remount-ro", "/", "--chdir", "/work", *command]
            child = subprocess.Popen(args, stdin=handle(stdin), stdout=subprocess.PIPE,
                                     stderr=database or subprocess.DEVNULL, pass_fds=inherited)
            os.close(writer)
            pid = json.loads(report.readline())["child-pid"]
            try:
                handles.append(pid := os.pidfd_open(pid))
            except ProcessLookupError:
                pid = None  # It already ended.
            timer = threading.Timer(seconds, stop, [pid])
            timer.start()
            output = child.stdout.read(limit + 1)
            if len(output) > limit:
                stop(pid)
            child.wait()
            timer.cancel()
            # Missing if the command was never executed or Bubblewrap itself died.
            status, = [row["exit-code"] for row in map(json.loads, report) if "exit-code" in row]
            return status, output
    finally:
        for fd in handles:
            os.close(fd)


source = {f"/src/{path}": ("0555" if file["exec"] else "0444", bytes.fromhex(file["data"]))
          for path, file in job["files"].items()}
entry = "/src/src/parcel.c" if mode == "parcel" else "/src/src/rewards.c"
compiler = ["/usr/bin/gcc", "-std=c23", "-Wall", "-Wextra", "-Werror", "-O1",
            f"-frandom-seed={job['seed']}", "-o", "parcel", entry]
status, binary = sandbox(["/usr/bin/sh", "-c", '"$@" || exit; cat parcel || exit 3', "sh", *compiler],
                         source, b"", 20, BINARY, 2 * MEMORY)
# GCC reports errors with 1. Anything else says nothing about the project,
# including 3, which means that a finished program could not be collected. A full
# disk would also end with 1, so the memory has to run out before the disk does.
events = dict(line.split() for line in (group / "memory.events").read_text().splitlines())
assert events["oom_kill"] == "0"
assert status == 1 or (status == 0 and binary.startswith(b"\x7fELF") and len(binary) <= BINARY)


def execute(question, database=None):
    code, output = sandbox(["/parcel"], {"/parcel": ("0555", binary)}, question.encode(), 2, ANSWER, 16 << 20, database)
    try:
        usable = code == 0 and len(output) <= ANSWER
        return output.decode() if usable else None
    except UnicodeDecodeError:
        return None


answers = []
if status == 0:
    for question in job["inputs"]:
        answers.append(execute(question) if mode == "parcel" else rewards(question, execute))
json.dump({"built": status == 0, "answers": answers}, sys.stdout)
