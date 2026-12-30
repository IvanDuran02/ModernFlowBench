#!/usr/bin/env python3
"""Compute a private discovery binding independently of the stage store."""
from hashlib import sha256
import json
from pathlib import Path

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

folder = Path(__file__).resolve().parents[1] / "crates/bench-cli/src/stages"
schema = json.loads((folder / "schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
record = dict(
    format="inventory-stage-1",
    inventory_id="inventory_" + "0123456789abcdef" * 2,
    root=list(b"/work/\xff"),
    manifest_digest=sha256(b'{"artifact_kind":"inventory"}\n').hexdigest(),
)
encoded = json.dumps(record, sort_keys=True, separators=(",", ":")).encode()
entry = dict(record=record, digest=sha256(encoded).hexdigest())
validator.validate(entry)
assert entry == json.loads((folder / "example.json").read_text()), "wrong discovery binding"
for field in record:
    incomplete = record.copy()
    del incomplete[field]
    assert not validator.is_valid(dict(entry, record=incomplete)), f"missing {field}"
for field, value in [
    ("format", "inventory-stage-2"), ("inventory_id", "../inventory"),
    ("manifest_digest", "F" * 64), ("root", [46]), ("root", [47, 0]),
    ("root", [47, 256]), ("root", [47] * 4096), ("grant", True),
]:
    changed = {**record, field: value}
    assert not validator.is_valid(dict(entry, record=changed)), f"invalid {field}"
assert not validator.is_valid(dict(entry, grant=True)), "extra field"
assert not validator.is_valid(dict(entry, digest="")), "missing checksum"

schema = json.loads((folder / "frozen.schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
examples = json.loads((folder / "frozen.example.json").read_text())
suite_id = "suite_" + "0" * 31 + "a"
# From check-suite.py's derive(fixture, request) with the default one round.
objects = [
    (suite_id, "f5f23bb08bc9f75146d034abd7aa8e437cbe1eef413e457b17faff7d2879512f"),
    ("plan_" + "b" * 32, "1a8609fe0c530003fc3f048599a690d33b26255bca74dfbab6a5f67f8e3c0311"),
]
for (stage, key), sample in zip(objects, examples, strict=True):
    record = dict(format="frozen-stage-1", id=stage, suite_id=suite_id, object_digest=key)
    encoded = json.dumps(record, sort_keys=True, separators=(",", ":")).encode()
    entry = dict(record=record, digest=sha256(encoded).hexdigest())
    assert entry == sample, f"wrong lookup for {stage}"
    validator.validate(entry)
    for field in record:
        incomplete = record.copy()
        del incomplete[field]
        assert not validator.is_valid(dict(entry, record=incomplete)), f"missing {field}"
    for field, value in [
        ("format", "frozen-stage-2"), ("id", "plan_/other"), ("suite_id", "plan_" + "b" * 32),
        ("object_digest", "a" * 63), ("approval", True),
    ]:
        changed = {**record, field: value}
        assert not validator.is_valid(dict(entry, record=changed)), f"invalid {field}"
print("Private discovery, suite and plan records match their independent examples.")
