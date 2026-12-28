"""Check independent protocol examples without generating them from Rust."""
import json
from pathlib import Path

from jsonschema import Draft202012Validator

FIXTURES = Path(__file__).resolve().parents[1] / "crates/bench-cli/src/adapters/fixtures"


def load(name):
    return json.loads((FIXTURES / name).read_text(encoding="utf-8"))


schema = load("executable-v1.schema.json")
Draft202012Validator.check_schema(schema)
validator = Draft202012Validator(schema)
request, reply = load("request.json"), load("reply.json")
validator.validate(request)
validator.validate(reply)
if request["session"] != reply["session"]:
    raise ValueError("cross-session reply")
for invalid in load("invalid.json") + [
    {**request, "model": "--resume"},
    {**request, "answer": "mixed"},
    {**request, "prompt": ""},
    {**request, "version": 0},
    {**request, "credential": "canary"},
]:
    if validator.is_valid(invalid):
        raise ValueError("schema accepted invalid frame")
print("Private executable v1 fixtures passed.")
