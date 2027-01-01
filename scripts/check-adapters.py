"""Check independent protocol examples without generating them from Rust."""
import json
from pathlib import Path

from jsonschema import Draft202012Validator

SOURCES = Path(__file__).resolve().parents[1] / "crates/bench-cli/src"
FIXTURES = SOURCES / "adapters/fixtures"


def load(name, folder=FIXTURES):
    return json.loads((folder / name).read_text(encoding="utf-8"))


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

# Version 2 has more than one message in each direction.
folder = SOURCES / "trial/fixtures"
schema = load("executable-v2.schema.json", folder)
Draft202012Validator.check_schema(schema)
validator = Draft202012Validator(schema)
session = [json.loads(line) for line in (folder / "session.jsonl").read_text(encoding="utf-8").splitlines()]
kinds = [{"model", "prompt"}, {"infer"}, {"output"}, {"answer"}]
if [message.keys() - {"version", "session"} for message in session] != kinds:
    raise ValueError("a message of version 2 has no example")
for message in session:
    validator.validate(message)
    if validator.is_valid({**message, "credential": "canary"}):
        raise ValueError("schema accepted an extra field")
task, _, output, _ = session
for invalid in load("invalid.json", folder) + [
    {**task, "prompt": ""},
    {**task, "model": "--resume"},
    {**task, "answer": "mixed"},
    {**output, "output": {"id": 0, "text": "a"}},
]:
    if validator.is_valid(invalid):
        raise ValueError(f"schema accepted an invalid message: {invalid}")
installed = load("executable-v3.schema.json", folder)
Draft202012Validator.check_schema(installed)
v3 = Draft202012Validator(installed)
messages = [json.loads(line) for line in (folder / "installed.jsonl").read_text(encoding="utf-8").splitlines()]
if [message.keys() - {"version", "session"} for message in messages] != kinds + [{"error"}, {"answer", "dropped"}]:
    raise ValueError("a message of version 3 has no example")
for message in messages:
    v3.validate(message)
    if validator.is_valid(message) or v3.is_valid({**message, "headers": {}}):
        raise ValueError("a version 3 message escaped its contract")
for invalid in session + [{**messages[0], "model": None},
                          {**messages[4], "error": "retry"},
                          {**messages[4], "error": "request_too_large"},
                          {**messages[4], "answer": "mixed"},
                          {**messages[4], "dropped": "left"},
                          {**messages[-1], "dropped": ""}]:
    if v3.is_valid(invalid):
        raise ValueError("version 3 accepted an invalid message")
print("Private executable v1, v2 and v3 fixtures passed.")
