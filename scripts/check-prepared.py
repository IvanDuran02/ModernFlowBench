#!/usr/bin/env python3
"""Derive the private preparation example without the Rust library."""
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import runpy
import tempfile

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

root = Path(__file__).resolve().parents[1] / "crates/bench-core/src/suite/prepared"


def digest(text):
    if not isinstance(text, str):
        text = json.dumps(text, sort_keys=True, separators=(",", ":"))
    return sha256(text.encode()).hexdigest()


schema = json.loads((root / "schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
fixture = json.loads((root / "example.json").read_text())
tools = fixture["tool"]
files = fixture["source"]
expected = dict(
    format="prepared-environment-1", platform="linux-x86_64",
    manifest_digest=digest("manifest"), driver_digest=digest("driver"),
    snapshot_digest=digest({digest(path): "0 " + digest(data) for path, data in files.items()}),
    lockfiles={"Cargo.lock": digest(files["Cargo.lock"])},
    tools={"/tools/bin/cargo": dict(sha256=digest(tools), bytes=len(tools.encode()), executable=True)},
    unpinned=["/usr"],
    recipe=dict(root="", argv=["/tools/bin/cargo", "build", "--frozen"], artifact="debug/libunit.rlib",
                packages_digest=None, services_digest=None),
    limits=dict(memory_bytes=512 << 20, scratch_bytes=256 << 20, tasks=48, cpu_percent=100, timeout_seconds=30),
)
validator.validate(expected)
assert expected == fixture["record"] and digest(expected) == fixture["digest"], "wrong preparation example"
for name in expected:
    bad = expected.copy()
    del bad[name]
    assert not validator.is_valid(bad), f"missing {name}"
for name, value in [("format", "future"), ("unpinned", []), ("host", "/host"), ("driver_digest", "x" * 64)]:
    assert not validator.is_valid({**expected, name: value}), f"invalid {name}"
for name, value in [("argv", []), ("root", ".."), ("artifact", "/tmp/file"), ("services_digest", "1")]:
    bad = deepcopy(expected)
    bad["recipe"][name] = value
    assert not validator.is_valid(bad), f"invalid recipe {name}"

# Check the trusted helpers with plain files. No sandbox or project process.
helpers = root.parents[3] / "bench-cli/src/prepare"
enforced = runpy.run_path(str(helpers / "limits.py"))["enforced"]
artifact = runpy.run_path(str(helpers / "build.py"))["artifact"]
with tempfile.TemporaryDirectory() as folder:
    group = Path(folder)
    controls = {"cpu.max": "100 100", "memory.max": str(512 << 20), "memory.swap.max": "0", "pids.max": "48"}
    for name, value in controls.items():
        (group / name).write_text(value)
    assert enforced(group, expected["limits"]), "matching limits"
    for name, value in controls.items():
        (group / name).write_text("1 2" if name == "cpu.max" else "1")
        assert not enforced(group, expected["limits"]), f"changed {name}"
        (group / name).write_text(value)

    output = group / "output"
    assert artifact(output) is None, "missing output"
    # A link named below has the same length as the target's contents.
    # Only the regular-file check should reject it.
    output.write_text("output")
    assert artifact(output) == digest("output"), "wrong artifact"
    link = group / "link"
    link.symlink_to("output")
    assert artifact(link) is None, "linked output"
    with output.open("wb") as target:
        target.truncate((16 << 20) + 1)
    assert artifact(output) is None, "oversized output"
    output.write_bytes(b"")
    assert artifact(output) is None, "empty output"
print("Private preparation record, build limits and output checks passed.")
