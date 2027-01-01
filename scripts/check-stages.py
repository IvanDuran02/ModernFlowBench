#!/usr/bin/env python3
"""Compute a private discovery binding independently of the stage store."""
from hashlib import sha256
import json
from pathlib import Path

from jsonschema import Draft202012Validator as Validator
from referencing import Registry, Resource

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
    ("plan_" + "b" * 32, "b783e532f2ca617ae1d93c56079fb45d116515f6629bcff0abb6c569278c7c3d"),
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


def check(schema_file, example_file, record, invalid, registry=Registry()):
    """Compare an example with values computed here, then break every field."""
    schema = json.loads(schema_file.read_text())
    Validator.check_schema(schema)
    validator = Validator(schema, registry=registry)
    encoded = json.dumps(record, sort_keys=True, separators=(",", ":")).encode()
    entry = dict(record=record, digest=sha256(encoded).hexdigest())
    assert entry == json.loads(example_file.read_text()), f"wrong {example_file.name}"
    validator.validate(entry)
    for field in record:
        incomplete = record.copy()
        del incomplete[field]
        assert not validator.is_valid(dict(entry, record=incomplete)), f"missing {field}"
    for field, value in invalid:
        assert not validator.is_valid(dict(entry, record={**record, field: value})), f"invalid {field}"
    assert not validator.is_valid(dict(entry, approved=True)), "extra field"


root = folder.parents[2]
prepared = json.loads((root / "bench-core/src/suite/prepared/example.json").read_text())["record"]
pinned = sha256(json.dumps(prepared, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
digits = "0123456789abcdef" * 2
check(folder / "environment.schema.json", folder / "environment.example.json", dict(
    format="environment-stage-1", id="environment_" + digits, inventory_id="inventory_" + digits,
    prepared_digest=pinned, prepared=prepared, service=None, toolchain=list(b"/opt/rust"),
    artifact_digest=sha256(b"synthetic library").hexdigest(),
), [
    ("format", "environment-stage-2"), ("id", "inventory_" + digits), ("inventory_id", "../inventory"),
    ("prepared_digest", "F" * 64), ("prepared", {}), ("service", []), ("toolchain", [46]),
    ("toolchain", [47, 0]), ("artifact_digest", None), ("approved", True),
])
check(folder / "cases.schema.json", folder / "cases.example.json", dict(
    format="cases-stage-1", id="cases_" + digits, environment_id="environment_" + digits,
    cases=json.loads((root / "bench-core/src/suite/authored.example.json").read_text()),
), [
    ("format", "cases-stage-2"), ("id", "candidate1_" + digits), ("environment_id", "../environment"),
    ("cases", []), ("cases", {"format": "authored-cases-2"}), ("validated", True),
])
# The suite is the frozen one from above, before somebody registers it.
check(folder / "validation.schema.json", folder / "validation.example.json", dict(
    format="validation-stage-1", id=suite_id.replace("suite", "validation"), environment_id="environment_" + digits,
    cases_id="cases_" + digits, positions=[1, 3], subject=sha256(b"synthetic check").hexdigest(),
    object_digest=objects[0][1],
), [
    ("format", "validation-stage-2"), ("id", "validation1_" + digits), ("environment_id", "../environment"),
    ("cases_id", "candidate1_" + digits), ("positions", []), ("positions", [0]), ("positions", [1, 1]),
    ("positions", "1"), ("subject", None), ("object_digest", "a" * 63), ("suite_id", suite_id),
])
# The file that a person writes, and the record that keeps it for a plan.
agent = json.loads((folder.parent / "preset.example.json").read_text())
schema = json.loads((folder.parent / "preset.schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
validator.validate(agent)
validator.validate(dict(agent, effort=None, model="vendor/a.b:c"))
for part, name in [(agent, name) for name in agent] + [(agent[part], name) for part in ["subscription", "limits"] for name in agent[part]]:
    kept = part.pop(name)
    assert not validator.is_valid(agent), f"missing {name}"
    part[name] = kept
for field, value in [
    ("format", "agent-preset-2"), ("harness", "codex"), ("program", "opencode"), ("model", "two words"), ("model", ".5"),
    ("model", "name#high"),
    ("effort", ""), ("output_tokens", 0), ("context_tokens", 1), ("context_tokens", None), ("context_tokens", 1 << 32), ("calls_per_attempt", 10_001), ("max_retries", 2), ("api_key", "secret"),
    *[("subscription", dict(agent["subscription"], destination=place)) for place in [
        "http://example.com", "https://", "https:///v1", "https://key@example.com", "https://example.com/?key=1"]],
    ("subscription", dict(agent["subscription"], account=" ")), ("limits", dict(agent["limits"], memory_mib=0)),
]:
    assert not validator.is_valid({**agent, field: value}), f"accepts {field}: {value}"
presets = Registry().with_resource("../preset.schema.json", Resource.from_contents(schema))
launched = dict(
    format="launch-stage-1", id="launch_" + digits, environment_id="environment_" + digits,
    plan_digest=sha256(b"synthetic plan").hexdigest(), agent=agent,
)
check(folder / "launch.schema.json", folder / "launch.example.json", launched, [
    ("format", "launch-stage-2"), ("id", "plan_" + digits), ("environment_id", "../environment"),
    ("plan_digest", "a" * 63), ("agent", dict(agent, api_key="secret")), ("allowed", True),
], presets)
# An earlier version did not ask for the window. Its records stay readable.
del launched["agent"]["context_tokens"]
schema = json.loads((folder / "launch.schema.json").read_text())
Validator(schema, registry=presets).validate(dict(record=launched, digest="a" * 64))
grants = folder.parent / "permission"
check(grants / "schema.json", grants / "example.json", dict(
    format="grant-1", id="grant_" + digits, operation="build", subject=pinned,
    user=1000, granted_ms=1767225600000,
), [
    ("format", "grant-2"), ("id", "stage_" + digits), ("operation", "send"), ("subject", "*"),
    ("user", -1), ("granted_ms", 1.5), ("until", "forever"),
])
print("Private discovery, environment, cases, validation, suite, plan, launch and permission records match their independent examples.")
