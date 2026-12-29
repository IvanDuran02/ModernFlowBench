#!/usr/bin/env python3
"""Check sandbox paths on hosts where /usr/lib64 and /usr/lib are the same directory."""

import re
from pathlib import Path

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
for name in [
    "crates/bench-cli/src/verifier/sandbox.py",
    "crates/bench-cli/src/supervisor/lab.py",
    "crates/bench-cli/src/broker/tests.rs",
    "scripts/lab/probe-codex.py",
]:
    links = re.findall(r'"--symlink",\s*"([^"]+)",\s*"(/lib(?:64)?)"', (ROOT / name).read_text())
    assert links == [("usr/lib", "/lib"), ("usr/lib64", "/lib64")], f"wrong loader links in {name}"

print("Sandbox loader links checked.")
