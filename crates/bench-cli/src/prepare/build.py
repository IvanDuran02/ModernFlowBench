"""Inside Bubblewrap. A build artifact identifies output, never a verdict."""
import hashlib
import json
import os
import stat
import subprocess
import sys
from pathlib import Path


def fingerprint(fd):
    size = os.fstat(fd)
    if not stat.S_ISREG(size.st_mode) or not 0 < size.st_size <= 256 << 20:
        return None
    digest = hashlib.sha256()
    with open(f"/proc/self/fd/{fd}", "rb") as stream:
        remaining = size.st_size
        while remaining:
            block = stream.read(min(remaining, 65536))
            if not block:
                return None
            digest.update(block)
            remaining -= len(block)
        return None if stream.read(1) else digest.hexdigest()


def artifact(scratch, name):
    # The recipe supplies a validated relative path. Open each component
    # once, starting with the output directory itself. Keep the checked file
    # pinned even if the build left processes that rename it.
    try:
        fd = os.open(scratch, os.O_PATH | os.O_DIRECTORY)
        try:
            for part in (Path("out") / name).parts:
                child = os.open(part, os.O_PATH | os.O_NOFOLLOW, dir_fd=fd)
                os.close(fd)
                fd = child
            return fingerprint(fd)
        finally:
            os.close(fd)
    except OSError:
        return None


def scratch_full(scratch):
    usage = os.statvfs(scratch)
    return usage.f_bavail == 0 or (usage.f_files and usage.f_favail == 0)


def outcome(status, scratch, name):
    if scratch_full(scratch):
        return "scratch"
    if status > 0:
        return "failed"
    if status < 0:
        return f"signal:{-status}"
    return artifact(scratch, name) or "missing"


def build(recipe):
    result = subprocess.run(recipe["argv"], cwd=Path("/work") / recipe["root"],
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)
    answer = outcome(result.returncode, Path("/tmp"), recipe["artifact"])
    if len(answer) == 64 and recipe["services_digest"] is not None:
        answer = check_api(recipe["root"], recipe["service"]) or answer
        if scratch_full(Path("/tmp")):
            return "scratch"
    return answer


if __name__ == "__main__":
    sys.stdout.write(build(json.load(sys.stdin)))
