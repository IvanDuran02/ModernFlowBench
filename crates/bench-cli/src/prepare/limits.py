"""Only the trusted launcher's own arguments are visible here."""
import json
import os
import sys
from pathlib import Path


def enforced(group, limits):
    quota, period = map(int, (group / "cpu.max").read_text().split())
    return (0 < quota * 100 == period * limits["cpu_percent"]
            and int((group / "memory.max").read_text()) == limits["memory_bytes"]
            and int((group / "memory.swap.max").read_text()) == 0
            and int((group / "pids.max").read_text()) == limits["tasks"])


if __name__ == "__main__":
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    if not enforced(group, json.loads(sys.argv[1])):
        sys.exit(1)
    os.execv("/usr/bin/bwrap", sys.argv[2:])
