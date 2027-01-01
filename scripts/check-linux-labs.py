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
LABS = {
    "others": [
        "--exact admission::output::tests::four_giant_lines",
        "--exact admission::tests::real_measurements",
        "--exact admission::worker::tests::quotas_and_tree_shutdown",
        "--exact admission::worker::tests::real_crashes",
        "--exact broker::tests::separate_worker_namespace",
        "--exact remote::lab::real_curl_against_a_fake_provider",
        "--exact supervisor::tests::isolated_cold_warm_build",
        "--exact prepare::tests::rust_library",
        "--exact prepare::tests::packages::archives_are_unpacked_in_the_sandbox",
        "--exact prepare::tests::http::python_api",
        "trial::lab::",
        "suite::lab:: --skip suite::lab::a_mounted_folder_is_never_emptied",
        "trial::pilot::",
        "--exact workflow::run::tests::power::a_power_loss_neither_forgets_nor_repeats_a_call",
    ],
    "grading": [
        "verifier::tests::",
        "--exact verifier::project::tests::only_the_own_memory_limit_counts_against_a_program",
        "trial::grading::",
    ],
}

for name in [
    "crates/bench-cli/src/prepare/linux.rs",
    "crates/bench-cli/src/verifier/sandbox.py",
    "crates/bench-cli/src/supervisor/lab.py",
    "crates/bench-cli/src/broker/tests.rs",
    "crates/bench-cli/src/admission/worker.rs",
    "crates/bench-cli/src/trial/sandbox.rs",
    "scripts/lab/pilot-library.py",
    "scripts/lab/probe-codex.py",
]:
    source = (ROOT / name).read_text()
    prefix = r'"--symlink",\s*'
    if name.endswith("trial/sandbox.rs"):
        assert '["--symlink", target, link]' in source, "use the trial links in order"
        prefix = r'\('
    links = re.findall(prefix + r'"([^"]+)",\s*"(/lib(?:64)?)"', source)
    assert links == [("usr/lib", "/lib"), ("usr/lib64", "/lib64")], f"wrong loader links in {name}"

workflow = (ROOT / ".github/workflows/labs.yml").read_text()
config = yaml.load(workflow, Loader=yaml.BaseLoader)
events = config["on"]
assert set(events) == {"schedule", "workflow_dispatch"}, "run labs separately"
assert events["schedule"] == [{"cron": "27 4 * * *"}], "run labs daily at 04:27 UTC"
assert config["permissions"] == {"contents": "read"}, "read-only labs"
assert "secrets" not in workflow.lower(), "no workflow secrets"
job, = config["jobs"].values()
assert job["if"] == "github.ref == 'refs/heads/main'", "only run the labs on main"
assert job["timeout-minutes"] == "45", "leave the labs time on a slow machine"
assert job["strategy"] == {"fail-fast": "false", "matrix": {"part": sorted(LABS)}}, "run every part to its end"
assert "permissions" not in job and "continue-on-error" not in job, "use workflow permissions and propagate failure"
probe, checkout, labs = job["steps"]
assert re.fullmatch(r"actions/checkout@[0-9a-f]{40}", checkout["uses"]), "pin checkout"
assert checkout["with"]["persist-credentials"] == "false", "remove checkout credentials"
assert labs["run"].splitlines()[-1] == 'PATH="$PWD/.venv/bin:$PATH" bash scripts/lab/linux.sh ${{ matrix.part }}', "run the Linux labs"
assert "if" not in labs and "continue-on-error" not in labs, "propagate lab failures"
assert 'test "$(/usr/bin/gcc -dumpversion)" -ge 15' in probe["run"], "require GCC 15 or newer"

# Simulate Cargo and Python so ordinary CI never starts the opt-in labs.
with tempfile.TemporaryDirectory() as directory:
    cargo = Path(directory, "cargo")
    cargo.write_text("""#!/bin/sh
echo "$@" >> "$CALLS"
count=1
status=0
case "$*" in
    *"$BROKEN"*) count=$COUNT; status=$STATUS ;;
esac
echo "test result: ok. $count passed; 0 failed"
exit "$status"
""")
    cargo.chmod(0o700)
    python = Path(directory, "python3")
    python.write_text('#!/bin/sh\necho "python3 $@" >> "$CALLS"\nexit "$PYTHON"\n')
    python.chmod(0o700)
    terminal = ["build --locked --release -p modernflowbench --bin bench",
                *(f"python3 -I scripts/check-prepare-command.py --lab{kind} target/release/bench" for kind in ["", " --packages"])]
    required = {"--ignored", "--locked", "--release", "--test-threads=1"}
    for part, broken in [([], "trial::lab::"), (["others"], "trial::lab::"), (["grading"], "verifier::tests::")]:
        for count, status, prepare in [("1", "0", "0"), ("0", "0", "0"), ("1", "1", "0"), ("1", "0", "1")]:
            calls = Path(directory, "calls")
            calls.write_text("")
            result = subprocess.run(["bash", "scripts/lab/linux.sh", *part], cwd=ROOT, capture_output=True,
                                    env={"PATH": directory + ":/usr/bin", "TMPDIR": directory, "CALLS": str(calls), "BROKEN": broken,
                                         "COUNT": count, "STATUS": status, "PYTHON": prepare}, timeout=15)
            asks = part != ["grading"]
            passed = (count, status) == ("1", "0") and not (asks and int(prepare))
            assert (result.returncode == 0) == passed, "empty or failed labs must fail"
            commands = calls.read_text().splitlines()
            labs = [cmd for cmd in commands if "--ignored" in cmd]
            # After a question that failed, the second one is not asked.
            assert [cmd for cmd in commands if cmd not in labs] == terminal[:asks * (3 - int(prepare))], (
                "ask in a terminal, with and without registry packages")
            assert all(required.issubset(cmd.split()) for cmd in labs), "run locked release labs one at a time"
            assert [cmd.split("--test-threads=1 ")[1] for cmd in labs] == [
                lab for name in part or LABS for lab in LABS[name]], "run exactly the documented labs"
    for words in [["other"], ["grading", "others"]]:
        unknown = subprocess.run(["bash", "scripts/lab/linux.sh", *words], cwd=ROOT, capture_output=True,
                                 env={"PATH": directory + ":/usr/bin", "TMPDIR": directory, "CALLS": str(calls)}, timeout=15)
        assert unknown.returncode == 2, "what is not one part must not seem to pass"


def ignored_tests(*targets):
    # --list never runs the tests. Lab filters only apply to the CLI library.
    listing = subprocess.run(["cargo", "test", "--locked", "--offline", *targets, "--", "--ignored", "--list"],
                             cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE, timeout=120)
    return re.findall(r"^(.+): test$", listing.stdout, re.MULTILINE)


workspace = ignored_tests("--workspace", "--all-targets", "--features", "fixture-tests")
ignored = set(workspace)
assert len(workspace) == len(ignored), "give each opt-in test a distinct path"
cli = set(ignored_tests("-p", "modernflowbench", "--lib"))
hosted = set()
for command in [*LABS["others"], *LABS["grading"]]:
    pattern, *skips = command.split(" --skip ")
    if pattern.startswith("--exact "):
        matches = {pattern.removeprefix("--exact ")} & cli
    else:
        matches = {name for name in cli if name.startswith(pattern)}
    matches -= set(skips)
    assert matches, f"no ignored tests for {command}"
    assert not matches & hosted, f"run these labs once: {matches & hosted}"
    hosted.update(matches)

# One helper only runs as a subprocess. The browser runs in ordinary CI.
child = "admission::worker::tests::crash_child"
worker = (ROOT / "crates/bench-cli/src/admission/worker.rs").read_text()
assert re.search(rf'"--exact",\s*"{child}",\s*"--ignored"', worker), "real_crashes starts its child"
browser = "render::instrumented_hostile_report"
assert f"{browser} -- --ignored --exact" in (ROOT / ".github/workflows/setup.yml").read_text(), "run the browser"
hosted.update([child, browser])

section = (ROOT / "CONTRIBUTING.md").read_text().split("### Linux labs")[1].split("### ")[0]
manual = {name for line in section.splitlines() if line.startswith("| `")
          for name in re.findall(r"`([\w:]+)`", line.split("|")[1])}
assert manual == ignored - hosted, f"update Linux labs or its table for {manual ^ (ignored - hosted)}"
assert hosted <= cli, f"stale lab names: {hosted - cli}"
print(f"Sandbox loader links, lab workflow and coverage of {len(ignored)} opt-in tests passed.")
