#!/usr/bin/env python3
"""Check sandbox paths and the lab workflow without starting any lab."""

import re
import subprocess
import tempfile
from pathlib import Path

import yaml

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
# CONTRIBUTING.md explains every lab that is missing here.
LABS = [
    "--exact admission::output::tests::four_giant_lines",
    "--exact admission::tests::real_measurements",
    "--exact admission::worker::tests::quotas_and_tree_shutdown",
    "--exact admission::worker::tests::real_crashes",
    "--exact broker::tests::separate_worker_namespace",
    "--exact supervisor::tests::isolated_cold_warm_build",
    "--exact prepare::tests::rust_library",
    "trial::lab::",
    "verifier::tests::",
    "trial::grading::",
    "suite::lab:: --skip suite::lab::a_mounted_folder_is_never_emptied",
    "trial::pilot::",
]

for name in [
    "crates/bench-cli/src/prepare/linux.rs",
    "crates/bench-cli/src/verifier/sandbox.py",
    "crates/bench-cli/src/supervisor/lab.py",
    "crates/bench-cli/src/broker/tests.rs",
    "scripts/lab/probe-codex.py",
]:
    links = re.findall(r'"--symlink",\s*"([^"]+)",\s*"(/lib(?:64)?)"', (ROOT / name).read_text())
    assert links == [("usr/lib", "/lib"), ("usr/lib64", "/lib64")], f"wrong loader links in {name}"

workflow = (ROOT / ".github/workflows/labs.yml").read_text()
config = yaml.load(workflow, Loader=yaml.BaseLoader)
events = config["on"]
assert set(events) == {"schedule", "workflow_dispatch"} and events["schedule"][0]["cron"], "run labs separately"
assert config["permissions"] == {"contents": "read"}, "read-only labs"
assert "secrets" not in workflow.lower(), "no workflow secrets"
job, = config["jobs"].values()
assert job["if"] == "github.ref == 'refs/heads/main'", "only run the labs on main"
assert "permissions" not in job and "continue-on-error" not in job, "use workflow permissions and propagate failure"
probe, checkout, labs = job["steps"]
assert re.fullmatch(r"actions/checkout@[0-9a-f]{40}", checkout["uses"]), "pin checkout"
assert checkout["with"]["persist-credentials"] == "false", "remove checkout credentials"
assert labs["run"] == "bash scripts/lab/linux.sh", "run the Linux labs"
assert "if" not in labs and "continue-on-error" not in labs, "propagate lab failures"
assert 'test "$(/usr/bin/gcc -dumpversion)" -ge 15' in probe["run"], "require GCC 15 or newer"

# Simulate Cargo so ordinary CI never starts the opt-in labs.
with tempfile.TemporaryDirectory() as directory:
    cargo = Path(directory, "cargo")
    cargo.write_text("""#!/bin/sh
echo "$@" >> "$CALLS"
count=1
status=0
case "$*" in
    *trial::lab::*) count=$COUNT; status=$STATUS ;;
esac
echo "test result: ok. $count passed; 0 failed"
exit "$status"
""")
    cargo.chmod(0o700)
    for count, status in [("1", "0"), ("0", "0"), ("1", "1")]:
        calls = Path(directory, "calls")
        calls.write_text("")
        result = subprocess.run(["bash", "scripts/lab/linux.sh"], cwd=ROOT, capture_output=True,
                                env={"PATH": directory + ":/usr/bin", "TMPDIR": directory, "CALLS": str(calls),
                                     "COUNT": count, "STATUS": status}, timeout=15)
        assert (result.returncode == 0) == (count == "1" and status == "0"), "empty or failed labs must fail"
        commands = calls.read_text().splitlines()
        required = {"--ignored", "--locked", "--release", "--test-threads=1"}
        assert all(required.issubset(cmd.split()) for cmd in commands), "run locked release labs one at a time"
        assert [cmd.split("--test-threads=1 ")[1] for cmd in commands] == LABS, "run exactly the documented labs"

print("Sandbox loader links, lab workflow and failure checks passed.")
