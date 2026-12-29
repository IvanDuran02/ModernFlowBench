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
print("Private stage matches the original path bytes, inventory ID and manifest.")
