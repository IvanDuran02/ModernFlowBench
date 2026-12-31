"""Only the trusted launcher's own arguments are visible here."""
import json
import os
import subprocess
import sys
from pathlib import Path

# Tests often start a server at this name. The same as in every other sandbox.
HOSTS = b"127.0.0.1 localhost\n::1 localhost\n"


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
    hosts = os.memfd_create("hosts")
    os.write(hosts, HOSTS)
    os.lseek(hosts, 0, os.SEEK_SET)
    options = ["--perms", "0444", "--ro-bind-data", str(hosts), "/etc/hosts"]
    with subprocess.Popen(["/usr/bin/bwrap", *options, *args], stdout=subprocess.PIPE, pass_fds=[hosts]) as child:
        answer = child.stdout.read(65)
        if len(answer) > 64 or child.wait() != 0:
            return None
    events = dict(line.split() for line in (group / "pids.events").read_text().splitlines())
    if int(events["max"]):
        return b"tasks"
    return answer


def stream(group, limits, args):
    """The host reads the output itself, up to its own limits. Without the
    exit status 0 it does not count."""
    return subprocess.run(["/usr/bin/bwrap", *args]).returncode if enforced(group, limits) else 1


def main(run):
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    return run(group, json.loads(sys.argv[1]), sys.argv[2:])


if __name__ == "__main__":
    answer = main(launch)
    if answer is None:
        sys.exit(1)
    sys.stdout.buffer.write(answer)
