"""Inside Bubblewrap. A build artifact identifies output, never a verdict."""
import hashlib
import json
import stat
import subprocess
import sys
from pathlib import Path


def fingerprint(output):
    size = output.lstat()
    if not stat.S_ISREG(size.st_mode) or not 0 < size.st_size <= 16 << 20:
        return None
    digest = hashlib.sha256()
    with output.open("rb") as stream:
        remaining = size.st_size
        while remaining:
            block = stream.read(min(remaining, 65536))
            if not block:
                return None
            digest.update(block)
            remaining -= len(block)
        return None if stream.read(1) else digest.hexdigest()


def artifact(output):
    try:
        return fingerprint(output)
    except OSError:
        return None


if __name__ == "__main__":
    recipe = json.load(sys.stdin)
    result = subprocess.run(recipe["argv"], cwd=Path("/work") / recipe["root"],
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)
    if result.returncode > 0:
        sys.stdout.write("failed")
    elif result.returncode == 0:
        sys.stdout.write(artifact(Path("/tmp/out") / recipe["artifact"]) or "missing")
