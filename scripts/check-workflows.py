#!/usr/bin/env python3
"""Keep pull requests away from keys, from write access and from our own computers.

Only what is listed here is allowed. A pull request can change a workflow and this
file too, so this makes a change visible and is no barrier. The barrier is that
GitHub holds no key and no runner of ours."""

import re
import subprocess
import tempfile
from pathlib import Path

import yaml

FOLDER = Path(__file__).resolve().parents[1] / ".github/workflows"
EVENTS = {"push", "pull_request", "schedule", "workflow_dispatch", "workflow_call"}
READ = {"contents": "read", "actions": "read"}
LOCAL = "./.github/workflows/"
# The only workflow that can follow a run of a pull request with the right to write. Its job has to skip such a
# run, may write nothing but issues, and can neither use an action or a container nor get more than this of a run.
ALERT = "alert.yml"
ALERT_JOB = {"name", "if", "runs-on", "timeout-minutes", "permissions", "steps"}
ALERT_ENV = {"GH_TOKEN": "${{ github.token }}", "NAME": "${{ github.event.workflow_run.name }}",
             "RUN": "${{ github.event.workflow_run.html_url }}"}
OWN_RUNS = ("contains(fromJSON('[\"schedule\", \"workflow_dispatch\"]'), github.event.workflow_run.event)"
            " && github.event.workflow_run.conclusion != 'success'")


def problems(sources):
    """Take the text of every workflow by file name, and list what breaks the rule."""
    found = []
    flows = {name: yaml.safe_load(text) for name, text in sources.items()}
    # YAML 1.1 reads the word on as true.
    events = {name: flow.get("on", flow.get(True)) for name, flow in flows.items()}
    events = {name: {listed} if isinstance(listed, str) else set(listed) for name, listed in events.items()}
    uses = {
        name: {str(job["uses"]).removeprefix(LOCAL) for job in flow["jobs"].values() if "uses" in job}
        for name, flow in flows.items()
    }
    # A called workflow runs for the event of its caller.
    open_to_all = {name for name in flows if "pull_request" in events[name]}
    while more := {called for name in open_to_all for called in uses[name] & flows.keys()} - open_to_all:
        open_to_all |= more
    for name, flow in flows.items():
        if extra := events[name] - EVENTS - ({"workflow_run"} if name == ALERT else set()):
            found.append(f"{name}: event {', '.join(sorted(extra))}")
        if re.search(r"\bsecrets\b", sources[name], re.I):
            found.append(f"{name}: secrets")
        if extra := uses[name] - flows.keys():
            found.append(f"{name}: workflow from elsewhere, {', '.join(sorted(extra))}")
        if flow.get("permissions") != {"contents": "read"}:
            found.append(f"{name}: permissions of the whole workflow")
        for title, job in flow["jobs"].items():
            if "uses" not in job and not re.fullmatch(r"ubuntu-\d\d\.\d\d", str(job.get("runs-on"))):
                found.append(f"{name}: {title} runs on {job.get('runs-on')}")
            if "environment" in job:
                found.append(f"{name}: {title} uses an environment")
            rights = job.get("permissions", {})
            if name in open_to_all and not (isinstance(rights, dict) and rights.items() <= READ.items()):
                found.append(f"{name}: {title} can write")
            if name == ALERT:
                if job.get("if") != OWN_RUNS:
                    found.append(f"{name}: {title} does not skip pull requests")
                if rights != {"issues": "write"}:
                    found.append(f"{name}: {title} needs issues only")
                only = all(step.keys() == {"env", "run"} and step["env"] == ALERT_ENV and "${{" not in step["run"]
                           for step in job["steps"])
                if flow.keys() - {"name", True, "permissions", "jobs"} or job.keys() - ALERT_JOB or not only:
                    found.append(f"{name}: {title} uses more than the name and the link of the run")
    return found


def check_alert(sources):
    """Run the commands of the alert with a stand-in for gh."""
    flow = yaml.safe_load(sources[ALERT])
    watched = [yaml.safe_load(sources[name])["name"] for name in ("ci.yml", "labs.yml")]
    assert flow[True] == {"workflow_run": {"workflows": watched, "types": ["completed"], "branches": ["main"]}}, (
        "follow the full list and the labs on main"
    )
    [job] = flow["jobs"].values()
    [step] = job["steps"]
    with tempfile.TemporaryDirectory() as folder:
        gh = Path(folder, "gh")
        gh.write_text('#!/bin/sh\ncase "$*" in *--jq*) printf "%s\\n" "$@" > "$0.asked"; echo "$OPEN" ;; '
                      '*) printf "%s\\n" "$@" ;; esac\n')
        gh.chmod(0o700)
        for number, called in [("", ["repos/some/project/issues", "-f", "title=CI failed on main"]),
                               ("7", ["repos/some/project/issues/7/comments"])]:
            env = {"PATH": f"{folder}:/usr/bin:/bin", "OPEN": number, "NAME": "CI", "RUN": "https://github.com/run/1",
                   "GITHUB_REPOSITORY": "some/project", "GITHUB_SERVER_URL": "https://github.com"}
            shown = subprocess.run(["bash", "-e", "-c", step["run"]], env=env, stdout=subprocess.PIPE, text=True,
                                   check=True, timeout=10).stdout.split("\n")
            want = ["api", "--silent", *called, "-f", "body=https://github.com/run/1 did not pass. Its page names what failed."]
            assert shown[:len(want)] == want, shown
            # Every page of the open issues, and only one of ours with this title.
            ours = '.[] | select(.title == "CI failed on main" and .user.login == "github-actions[bot]") | .number'
            asked = Path(folder, "gh.asked").read_text().splitlines()
            assert asked == ["api", "--paginate", "repos/some/project/issues?state=open&per_page=100", "--jq", ours], asked


def check():
    sources = {path.name: path.read_text() for path in sorted(FOLDER.iterdir())}
    assert problems(sources) == [], problems(sources)
    hosted = "    runs-on: ubuntu-24.04\n"
    # One change each, and a part of the only answer.
    for name, old, new, answer in [
        ("ci.yml", "  pull_request:\n", "  pull_request_target:\n", "event pull_request_target"),
        ("ci.yml", "  workflow_call:\n", "  workflow_call:\n  issue_comment:\n", "event issue_comment"),
        ("labs.yml", "  workflow_dispatch:\n", "  workflow_run:\n    workflows: [CI]\n", "event workflow_run"),
        ("setup.yml", "          RUSTUP_TOOLCHAIN: stable\n",
         "          RUSTUP_TOOLCHAIN: stable\n          KEY: ${{ secrets.KEY }}\n", "secrets"),
        ("setup.yml", "          RUSTUP_TOOLCHAIN: stable\n",
         "          RUSTUP_TOOLCHAIN: stable\n          KEY: ${{ toJSON(Secrets) }}\n", "secrets"),
        ("ci.yml", "    uses: ./.github/workflows/setup.yml\n",
         "    uses: ./.github/workflows/setup.yml\n    secrets: inherit\n", "secrets"),
        ("ci.yml", "    uses: ./.github/workflows/setup.yml\n",
         "    uses: someone/else/.github/workflows/setup.yml@main\n", "workflow from elsewhere"),
        ("setup.yml", hosted, "    runs-on: self-hosted\n", "runs on self-hosted"),
        ("setup.yml", hosted, "    runs-on: [self-hosted, linux]\n", "runs on ['self-hosted', 'linux']"),
        ("setup.yml", hosted, "    runs-on: {group: ours}\n", "runs on {'group': 'ours'}"),
        ("setup.yml", hosted, "    runs-on: ${{ vars.RUNNER }}\n", "runs on ${{ vars.RUNNER }}"),
        ("setup.yml", hosted, hosted + "    environment: live\n", "uses an environment"),
        # Reached only through ci.yml.
        ("setup.yml", hosted, hosted + "    permissions:\n      contents: write\n", "setup can write"),
        ("setup.yml", hosted, hosted + "    permissions: write-all\n", "setup can write"),
        ("setup.yml", hosted, hosted + "    permissions:\n      id-token: write\n", "setup can write"),
        ("setup.yml", "permissions:\n  contents: read\n", "", "permissions of the whole workflow"),
        ("release.yml", "permissions:\n  contents: read\n\n", "permissions: write-all\n\n",
         "permissions of the whole workflow"),
        ("alert.yml", '["schedule", "workflow_dispatch"]', '["schedule", "pull_request"]', "does not skip pull requests"),
        ("alert.yml", "      issues: write\n", "      issues: write\n      contents: write\n", "needs issues only"),
        ("alert.yml", "    permissions:\n      issues: write\n", "", "needs issues only"),
        ("alert.yml", "    steps:\n", "    steps:\n      - uses: actions/checkout@v7\n", "uses more than the name"),
        ("alert.yml", 'title="$NAME', 'title="${{ github.event.workflow_run.display_title }}', "uses more than the name"),
        ("alert.yml", "workflow_run.name }}", "workflow_run.display_title }}", "uses more than the name"),
        ("alert.yml", hosted, hosted + "    container: someone/image\n", "uses more than the name"),
        ("alert.yml", "jobs:\n", "env:\n  WORDS: ${{ github.event.workflow_run.head_commit.message }}\njobs:\n",
         "uses more than the name"),
        ("alert.yml", "  workflow_run:\n", "  issue_comment:\n  workflow_run:\n", "event issue_comment"),
    ]:
        assert old in sources[name], f"Update the example for {name}: {answer}"
        found = problems(sources | {name: sources[name].replace(old, new, 1)})
        assert len(found) == 1 and answer in found[0], f"{answer}: {found}"
    check_alert(sources)
    print(f"No pull request can reach a secret, write access or a runner of ours in {len(sources)} workflows.")


if __name__ == "__main__":
    check()
