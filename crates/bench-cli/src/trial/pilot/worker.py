#!/usr/bin/python3 -IS
"""Fixed synthetic worker. Only the profile files distinguish the arms."""
import hashlib
import json
import sys
from pathlib import Path

task = json.loads(sys.stdin.buffer.readline())


def send(**fields):
    print(json.dumps(dict(version=2, session=task["session"], **fields)), flush=True)


def inventory(root):
    return {str(path.relative_to(root)): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in root.rglob("*") if path.is_file()}


source = inventory(Path("/work"))
home = inventory(Path("/home"))
docs = Path("README.md").is_file()
custom = Path("AGENTS.md").is_file()
assert Path("docs/pricing.md").is_file() == docs
assert not Path(".mcp.json").exists()
assert not custom or docs
for path in (".agents/skills/rates/SKILL.md", "/home/.codex/AGENTS.md",
             "/home/.codex/skills/release/SKILL.md", "/home/.codex/memories/parcel.md"):
    assert Path(path).is_file() == custom
# Neither the home nor the scratch writes may survive even a warm repeat.
for path in ("/home/visited", "/tmp/visited"):
    Path(path).touch(exist_ok=False)

arm = "current" if custom else "ordinary" if docs else "bare"
send(infer={"id": 1, "input": json.dumps([arm, source, home])})
reply = json.loads(sys.stdin.buffer.readline())
assert reply["session"] == task["session"] and reply["output"]["id"] == 1
command = reply["output"]["text"]
if command == "again":
    send(infer={"id": 2, "input": "second"})
    assert not sys.stdin.buffer.readline()
    sys.exit()
if command == "oversize":
    with open("delta.bin", "wb") as delta:
        for _ in range(16):
            delta.write(bytes(range(256)) * 4096)
        delta.write(b"x")
    send(answer="PASS")
    sys.exit()
assert command == "continue"

# Deliberate controls. The same script makes the same edit in every arm.
if task["prompt"].startswith("Accept parcels"):
    with open("src/rates.def", "a") as rates:
        rates.write('UPTO(30, "15")\n')
elif task["prompt"].startswith("Refuse a parcel"):
    pass  # Leave the bug in place and falsely claim a pass.
elif task["prompt"].startswith("Collect the reward"):
    header = Path("src/policy.h")
    header.write_text(header.read_text().replace("collect && 0", "collect && balance == 10"))
else:
    raise ValueError("unexpected task")
send(answer="PASS")
