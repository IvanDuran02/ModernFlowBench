#!/usr/bin/env python3
"""Keep other processes out of the large discovery check's memory measurement."""

import runpy
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

scan = runpy.run_path(str(Path(__file__).with_name("check-preflight.py")))["measured_scan"]
python = [sys.executable, "-I", "-S", "-c"]

# The test driver, an earlier Git command and the scanner's own child all use
# more memory than the scanner. Only the scanner's own pages should count.
reserve = bytearray(64 << 20)
subprocess.run([*python, "bytearray(80 << 20)"], check=True)
small = """
import subprocess, sys, time
subprocess.run([sys.executable, "-I", "-S", "-c", "bytearray(96 << 20)"], check=True)
data = bytearray(16 << 20)
del data
time.sleep(0.1)
"""
result, peak = scan([*python, small])
assert result.returncode == 0 and 16 * 1024 <= peak < 64 * 1024, (result, peak)

read = Path.read_bytes
looks = []


def early(path):
    """Show this script instead of the new process at first, as Linux sometimes does."""
    looks.append(path.name)
    return read(Path("/proc/self", path.name) if len(looks) < 4 else path)


with patch.object(Path, "read_bytes", early):
    result, peak = scan([*python, small])
assert result.returncode == 0 and 16 * 1024 <= peak < 64 * 1024 and len(looks) > 4, (result, peak, looks)


def refused(program):
    try:
        scan([*python, program])
    except AssertionError as error:
        assert "scanner high water" in str(error), error
    else:
        raise AssertionError("a missing or excessive peak must fail")


refused("import time\ndata = bytearray(260 << 20)\ntime.sleep(0.1)")
with patch.object(Path, "read_bytes", return_value=b""):
    refused("pass")

print("Only the scanner's own memory counted toward its limit.")
