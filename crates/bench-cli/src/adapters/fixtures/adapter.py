"""Trusted test double. No network, model, project or user settings."""
import json
import os
from pathlib import Path
import sys

assert sys.argv[1:] == ["--mfb-v1"]
assert set(os.environ) <= {"HOME", "LC_CTYPE"}
assert Path.home() == Path.cwd()
assert not any(Path.cwd().iterdir())
# A second attempt in the same home would find this marker.
Path("memory").write_text("prior-session-canary")
request = json.load(sys.stdin)
assert set(request) == {"version", "session", "model", "prompt"}
assert request["version"] == 1 and request["model"] == "example"
assert request["prompt"] == "Read the fixture"
print(json.dumps({"version": 1, "session": request["session"], "answer": "done"}))
