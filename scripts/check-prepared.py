#!/usr/bin/env python3
"""Derive the private preparation example without the Rust library."""
from copy import deepcopy
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import runpy
import tarfile
import tempfile
from types import SimpleNamespace
from unittest.mock import patch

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
launch = runpy.run_path(str(helpers / "limits.py"))["launch"]
outcome = runpy.run_path(str(helpers / "build.py"))["outcome"]
with tempfile.TemporaryDirectory() as folder:
    group = Path(folder)
    controls = {"cpu.max": "100 100", "memory.max": str(512 << 20), "memory.swap.max": "0", "pids.max": "48"}
    for name, value in controls.items():
        (group / name).write_text(value)
    events = group / "pids.events"
    events.write_text("max 0\n")
    with patch("subprocess.Popen") as start:
        child = start.return_value.__enter__.return_value
        child.wait.return_value = 0
        child.stdout.read.return_value = b"failed"
        for name, value in controls.items():
            (group / name).write_text("1 2" if name == "cpu.max" else "1")
            assert launch(group, expected["limits"], []) is None, f"changed {name}"
            assert not start.called, f"launched with changed {name}"
            (group / name).write_text(value)
        assert launch(group, expected["limits"], []) == b"failed", "matching limits"
        assert start.call_args.args[0] == ["/usr/bin/bwrap"], "wrong launcher"
        events.write_text("max 1\n")
        assert launch(group, expected["limits"], []) == b"tasks", "denied fork"
        child.wait.return_value = 1
        assert launch(group, expected["limits"], []) is None, "sandbox failure"
        child.wait.return_value = 0
        child.stdout.read.return_value = b"1" * 65
        assert launch(group, expected["limits"], []) is None, "long response"

    out = group / "out"
    out.mkdir()
    output = out / "output"
    assert outcome(0, group, "output") == "missing", "missing output"
    output.write_text("output")
    assert outcome(0, group, "output") == digest("output"), "wrong artifact"
    assert outcome(1, group, "output") == "failed", "project failure"
    assert outcome(-9, group, "output") == "signal:9", "killed program"
    with patch("stat.S_ISREG", return_value=False):
        assert outcome(0, group, "output") == "missing", "irregular output"
    (out / "link").symlink_to("output")
    assert outcome(0, group, "link") == "missing", "linked output"
    (out / "sub").symlink_to(".")
    assert outcome(0, group, "sub/output") == "missing", "linked folder"
    with patch.object(os, "statvfs") as space:
        for blocks, files in [(0, 1), (1, 0)]:
            space.return_value = SimpleNamespace(f_bavail=blocks, f_files=2, f_favail=files)
            assert outcome(1, group, "output") == "scratch", "full scratch space"
    with output.open("wb") as target:
        target.truncate((16 << 20) + 1)
    assert outcome(0, group, "output") == "missing", "oversized output"
    output.write_bytes(b"")
    assert outcome(0, group, "output") == "missing", "empty output"
    output.write_text("output")
    out.rename(group / "elsewhere")
    out.symlink_to("elsewhere")
    assert outcome(0, group, "output") == "missing", "linked output root"
# Archive checks use only a marker file. Never launch Cargo or package code.
vendor = runpy.run_path(str(helpers / "rust/vendor.py"))["vendor"]


def check_archive(names, kind=tarfile.REGTYPE):
    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder)
        source, home = tmp / "archives", tmp / "home"
        source.mkdir()
        home.mkdir()
        package = source / "unit-1.crate"
        with tarfile.open(package, "w:gz") as archive:
            for name in names:
                member = tarfile.TarInfo(name)
                member.type = kind
                member.size = 4
                archive.addfile(member, io.BytesIO(b"unit"))
        try:
            vendor(source, home)
        except (ValueError, FileExistsError):
            return False
        except (tarfile.TarError, KeyError) as error:
            raise AssertionError("invalid archive reached extraction") from error
        dest = home / "vendor/unit-1"
        checks = json.loads((dest / ".cargo-checksum.json").read_text())
        assert checks == dict(files={"marker": digest("unit")}, package=sha256(package.read_bytes()).hexdigest()), "wrong vendor checksum"
        assert (dest / "marker").read_bytes() == b"unit", "missing marker"
        config = (home / ".cargo/config.toml").read_text()
        assert 'directory = "/tmp/vendor"' in config and 'replace-with = "prepared"' in config, "wrong Cargo source"
        return True


assert check_archive(["unit-1/marker"]), "valid archive"
assert not check_archive(["unit-1/marker"] * 2), "duplicate entry"
assert not check_archive(["unit-1/../marker"]), "escaping file"
assert not check_archive(["other/marker"]), "wrong package directory"
assert not check_archive(["unit-1/marker"], tarfile.SYMTYPE), "archive link"
for limit in ["MAX_BYTES", "MAX_FILES", "MAX_FILE"]:
    with patch.dict(vendor.__globals__, {limit: 0}):
        assert not check_archive(["unit-1/marker"]), f"ignored {limit}"
print("Private preparation record, package archives, build limits and output checks passed.")
