"""Only the trusted launcher's own arguments are visible here."""
import json
import os
import subprocess
import sys
from pathlib import Path


def enforced(group, limits):
    quota, period = map(int, (group / "cpu.max").read_text().split())
    return (0 < quota * 100 == period * limits["cpu_percent"]
            and int((group / "memory.max").read_text()) == limits["memory_bytes"]
            and int((group / "memory.swap.max").read_text()) == 0
            and int((group / "pids.max").read_text()) == limits["tasks"])


def launch(group, limits, args):
    if not enforced(group, limits):
        return None
    # Keep one observer outside the sandbox. A denied fork can look like
    # an ordinary build failure, even when the command handles the error.
    options, files = [], []
    for path, content in NAMES.items():  # From names.rs.
        files.append(os.memfd_create("names"))
        os.write(files[-1], content)
        os.lseek(files[-1], 0, os.SEEK_SET)
        options += ["--perms", "0444", "--ro-bind-data", str(files[-1]), path]
    with subprocess.Popen(["/usr/bin/bwrap", *options, *args], stdout=subprocess.PIPE, pass_fds=files) as child:
        answer = child.stdout.read(65)
        if len(answer) > 64 or child.wait() != 0:
            return None
    events = dict(line.split() for line in (group / "pids.events").read_text().splitlines())
    if int(events["max"]):
        return b"tasks"
    return answer


def stream(group, limits, args):
    """The host reads the output itself, up to its own limits. Without the
    exit status 0 it does not count. Only our own helper runs here, so it
    needs no NAMES."""
    return subprocess.run(["/usr/bin/bwrap", *args]).returncode if enforced(group, limits) else 1


def main(run):
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    return run(group, json.loads(sys.argv[1]), sys.argv[2:])


if __name__ == "__main__":
    answer = main(launch)
    if answer is None:
        sys.exit(1)
    sys.stdout.buffer.write(answer)
