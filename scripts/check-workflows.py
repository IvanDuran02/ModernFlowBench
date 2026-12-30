#!/usr/bin/env python3
"""Keep pull requests away from keys, from write access and from our own computers.

Only what is listed here is allowed. A pull request can change a workflow and this
file too, so this makes a change visible and is no barrier. The barrier is that
GitHub holds no key and that none of our own computers is a runner."""

import re
from pathlib import Path

import yaml

FOLDER = Path(__file__).resolve().parents[1] / ".github/workflows"
EVENTS = {"push", "pull_request", "schedule", "workflow_dispatch", "workflow_call"}
READ = {"contents": "read", "actions": "read"}
LOCAL = "./.github/workflows/"
# The only job on rented machines, and the only label it may use.
RENTED = {("ci.yml", "shards"): "namespace-profile-modernflowbench"}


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
        if extra := events[name] - EVENTS:
            found.append(f"{name}: event {', '.join(sorted(extra))}")
        if re.search(r"\bsecrets\b", sources[name], re.I):
            found.append(f"{name}: secrets")
        if extra := uses[name] - flows.keys():
            found.append(f"{name}: workflow from elsewhere, {', '.join(sorted(extra))}")
        if flow.get("permissions") != {"contents": "read"}:
            found.append(f"{name}: permissions of the whole workflow")
        for title, job in flow["jobs"].items():
            runner, rented = job.get("runs-on"), RENTED.get((name, title))
            allowed = re.fullmatch(r"ubuntu-\d\d\.\d\d", str(runner)) or rented and runner == rented
            if "uses" not in job and not allowed:
                found.append(f"{name}: {title} runs on {runner}")
            if "environment" in job:
                found.append(f"{name}: {title} uses an environment")
            rights = job.get("permissions", {})
            if name in open_to_all and not (isinstance(rights, dict) and rights.items() <= READ.items()):
                found.append(f"{name}: {title} can write")
    return found


def check():
    sources = {path.name: path.read_text() for path in sorted(FOLDER.iterdir())}
    assert problems(sources) == [], problems(sources)
    hosted = "    runs-on: ubuntu-24.04\n"
    rented = "    runs-on: namespace-profile-modernflowbench\n"
    # The shares may use either line, so that going back to GitHub changes nothing else.
    # The examples start from the rented one, whichever the workflow has now.
    assert sources["ci.yml"].count(rented) <= 1, "More than one job on rented machines"
    head, shares = sources["ci.yml"].replace(rented, hosted).split("\n  shards:\n")
    assert problems(sources | {"ci.yml": f"{head}\n  shards:\n{shares}"}) == []
    sources["ci.yml"] = f"{head}\n  shards:\n{shares.replace(hosted, rented, 1)}"
    assert problems(sources) == []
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
        ("setup.yml", hosted, "", "setup runs on None"),
        # The rented machines are for one job, with one label.
        ("setup.yml", hosted, rented, "setup runs on namespace-profile-modernflowbench"),
        ("ci.yml", hosted, rented, "selection runs on namespace-profile-modernflowbench"),
        ("setup.yml", "  setup:\n    name: Rust, frozen contracts and offline demo\n" + hosted,
         "  shards:\n" + rented, "shards runs on namespace-profile-modernflowbench"),
        ("ci.yml", rented, "    runs-on: namespace-profile-modernflowbench-2\n",
         "shards runs on namespace-profile-modernflowbench-2"),
        ("ci.yml", rented, "    runs-on: namespace-profile-modernflowbench;container.privileged=true\n",
         "shards runs on namespace-profile-modernflowbench;container.privileged=true"),
        ("ci.yml", rented, "    runs-on: nscloud-ubuntu-24.04-amd64-32x64\n", "shards runs on nscloud"),
        ("ci.yml", rented, "    runs-on: [namespace-profile-modernflowbench, self-hosted]\n",
         "shards runs on ['namespace-profile-modernflowbench', 'self-hosted']"),
        ("ci.yml", rented, "    runs-on: self-hosted\n", "shards runs on self-hosted"),
        ("setup.yml", hosted, hosted + "    environment: live\n", "uses an environment"),
        # Reached only through ci.yml.
        ("setup.yml", hosted, hosted + "    permissions:\n      contents: write\n", "setup can write"),
        ("setup.yml", hosted, hosted + "    permissions: write-all\n", "setup can write"),
        ("setup.yml", hosted, hosted + "    permissions:\n      id-token: write\n", "setup can write"),
        ("setup.yml", "permissions:\n  contents: read\n", "", "permissions of the whole workflow"),
        ("release.yml", "permissions:\n  contents: read\n\n", "permissions: write-all\n\n",
         "permissions of the whole workflow"),
    ]:
        assert old in sources[name], f"Update the example for {name}: {answer}"
        found = problems(sources | {name: sources[name].replace(old, new, 1)})
        assert len(found) == 1 and answer in found[0], f"{answer}: {found}"
    print(f"No pull request can reach a secret, write access or a computer of ours in {len(sources)} workflows.")


if __name__ == "__main__":
    check()
