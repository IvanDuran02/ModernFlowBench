#!/usr/bin/env python3
"""Offline CLI acceptance checks. Use --large for the opt-in scale fixture."""

import hashlib
import json
import os
import pty
import resource
import select
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
args = [a for a in sys.argv[1:] if a != "--large"]
BENCH = Path(args[0]).resolve() if args else ROOT / "target/release/bench"


def validator(name):
    return Draft202012Validator(json.loads((ROOT / f"plan/m0/schemas/{name}.schema.json").read_bytes()))


cli, local = validator("cli-result"), validator("local")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check(base):
    repo, home = base / "repo", base / "home"
    state = home / ".local/state/modernflowbench"
    env = {"HOME": str(home), "PATH": str(repo), "CI": "true"}
    repo.mkdir()
    home.mkdir()

    def invoke(cmd, *flags, root=repo, reason="ok", overrides=None):
        proc = subprocess.run([BENCH, "--ci", "--format", "json", cmd, "--repo", root, *flags],
                              env=env | (overrides or {}), stdin=subprocess.DEVNULL,
                              cwd=repo, capture_output=True, timeout=130)
        assert proc.stdout.count(b"\n") == 1, proc
        result = json.loads(proc.stdout)
        cli.validate(result)
        assert result["reason"] == reason, proc
        assert proc.returncode == result["exit_code"] == (0 if reason == "ok" else 2), proc
        assert b"TEST_SENTINEL" not in proc.stdout + proc.stderr
        if reason != "ok" or cmd == "doctor":
            assert result["refs"] == {}
            return
        path = state / result["refs"]["inventory_id"]
        assert path.stat().st_mode & 0o777 == 0o700
        assert all(p.stat().st_mode & 0o777 == 0o600 for p in path.iterdir())
        inv = json.loads((path / "inventory.json").read_bytes())
        manifest = json.loads((path / "manifest.json").read_bytes())
        for item in (inv, manifest):
            local.validate(item)
        assert manifest["artifact_digest"] == sha(path / "inventory.json")
        assert manifest["blobs"] == sorted({sha(path / name) for name in (
            "context.json", "snapshot.json", "exclusions.json", "discovery.json")})
        for field, name in [("context_index", "context"), ("exclusions", "exclusions"), ("snapshot", "snapshot")]:
            assert inv[field + "_digest"] == sha(path / (name + ".json"))
        assert not any(b"TEST_SENTINEL" in p.read_bytes() for p in path.iterdir())
        return inv, json.loads((path / "discovery.json").read_bytes())

    for exe in ("git", "cargo", "codex", "docker"):
        script = repo / exe
        script.write_text(f'#!/bin/sh\n/usr/bin/touch "{base}/executed"\n')
        script.chmod(0o755)
    (repo / "rust-toolchain.toml").write_text('[toolchain]\nchannel="missing"')
    (repo / "Cargo.toml").touch()
    (repo / "AGENTS.md").write_text("TEST_SENTINEL")
    (repo / ".env").write_text("TEST_SENTINEL")
    (repo / "backend").mkdir()
    (repo / "backend/go.mod").touch()
    (repo / "backend/compose.yml").touch()
    (repo / "pubspec.yaml").write_text("dependencies:\n  flutter:\n    sdk: flutter\n")
    invoke("doctor")
    invoke("doctor", "--install", reason="unsupported")
    invoke("discover", reason="approval_required")
    invoke("discover", "--working-tree", "--revision", "HEAD", reason="usage")
    invoke("discover", "--repo", repo, reason="usage")
    assert not list(home.iterdir())
    working = "--working-tree"
    invoke("discover", working, overrides={"XDG_STATE_HOME": str(repo)}, reason="scope_denied")
    inv, detail = invoke("discover", working)
    assert inv["stack"] == ["compose", "dart", "flutter", "go", "rust"]
    assert inv["vcs"] == "plain" and detail["indicators"]["sensitive_candidates"] == 1
    bad = repo / "bad"
    bad.symlink_to(home)
    invoke("discover", working, reason="scope_denied")
    bad.unlink()
    os.mkfifo(bad)
    invoke("discover", working, reason="scope_denied")
    bad.unlink()
    with bad.open("wb") as f:
        f.truncate(17 << 20)
    invoke("discover", working, reason="unsupported")
    bad.unlink()

    def git(*argv):
        return subprocess.check_output(["/usr/bin/git", *argv], cwd=repo, text=True,
                                       env={"HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1",
                                            "PATH": "/usr/bin:/bin"}).strip()

    git("init", "-q", "-b", "main")
    git("add", ".")
    git("-c", "user.email=test@example.org", "-c", "user.name=Test", "commit", "-qm", "initial")
    head = git("rev-parse", "HEAD")
    linked = base / "linked"
    git("worktree", "add", "-q", "--detach", str(linked))
    git("config", "core.fsmonitor", str(repo / "git"))
    before = sha(repo / ".git/index")
    (repo / "AGENTS.md").write_text("changed")
    invoke("doctor")
    first, fields = invoke("discover")
    assert fields["selection"]["revision"] == head
    assert first["snapshot_digest"] == inv["snapshot_digest"]
    assert invoke("discover", working)[0]["snapshot_digest"] != first["snapshot_digest"]
    assert sha(repo / ".git/index") == before
    assert not (base / "executed").exists()
    git("config", "--unset", "core.fsmonitor")
    git("gc", "--quiet")
    assert invoke("discover", "--revision", head)[0]["snapshot_digest"] == first["snapshot_digest"]
    assert invoke("discover", "--revision", "refs/heads/main")[0]["source"] == "commit"
    invoke("discover", "--revision", "--help", reason="usage")
    invoke("discover", root=linked, reason="approval_required")
    # A real terminal must confirm the first external worktree binding.
    master, slave = pty.openpty()
    try:
        with subprocess.Popen([BENCH, "discover", "--repo", linked], stdin=slave, stderr=slave,
                              stdout=subprocess.PIPE, env={"HOME": str(home)}) as p:
            assert select.select([master], [], [], 5)[0]
            assert b"Trust" in os.read(master, 4096)
            os.write(master, b"y\n")
            p.communicate(timeout=10)
            assert p.returncode == 0
    finally:
        os.close(master)
        os.close(slave)
    (linked / "AGENTS.md").unlink()
    assert invoke("discover", root=linked)[0]["snapshot_digest"] == first["snapshot_digest"]
    forged = base / "forged"
    forged.mkdir()
    (forged / ".git").write_bytes((linked / ".git").read_bytes())
    invoke("discover", root=forged, reason="approval_required")
    (repo / ".git/objects/info/alternates").write_text("/invalid")
    invoke("discover", reason="invalid_artifact")
    (repo / ".git/objects/info/alternates").unlink()
    (repo / ".git/objects/pack/bad.promisor").touch()
    invoke("discover", reason="invalid_artifact")
    assert not list(state.glob(".inventory_*"))
    assert not (base / "executed").exists()
    print("Preflight schemas, Git isolation, linked worktrees, hostile input and private storage passed.")

    if "--large" in sys.argv:
        large = base / "large"
        large.mkdir()
        payload = b"x" * 1024
        for group in range(100):
            d = large / str(group) / ("deep/" * 6)
            d.mkdir(parents=True)
            for i in range(1000):
                (d / str(i)).write_bytes(payload)
        start = time.monotonic()
        _, detail = invoke("discover", working, root=large)
        elapsed = time.monotonic() - start
        rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
        print(f"100k files including inventory checks: {elapsed:.2f}s, child high water {rss} KiB")
        assert detail["files"] == 100000 and elapsed <= 120 and rss < 256 * 1024


with tempfile.TemporaryDirectory() as tmp:
    check(Path(tmp))
