#!/usr/bin/env python3
"""Offline CLI acceptance checks. Use --large for the opt-in scale fixture."""

import hashlib
import json
import os
import pty
import select
import signal
import zlib
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
args = [a for a in sys.argv[1:] if a != "--large"]
BENCH = Path(args[0]).resolve() if args else ROOT / "target/release/bench"


# Mutations run in disposable source copies with no release binary.
if not args and "--large" not in sys.argv and not BENCH.exists():
    subprocess.run(["cargo", "build", "--offline", "--locked", "--bin", "bench"], cwd=ROOT, check=True)
    BENCH = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "debug/bench"

schema = json.loads((ROOT / "crates/bench-cli/src/preflight/schema.json").read_bytes())
Draft202012Validator.check_schema(schema)
private = Draft202012Validator(schema)


def validator(name):
    return Draft202012Validator(json.loads((ROOT / f"plan/m0/schemas/{name}.schema.json").read_bytes()))


cli, local = validator("cli-result"), validator("local")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def measured_scan(command, **options):
    """Read only this scanner's high-water mark after exec, while it is alive."""
    deadline = time.monotonic() + 130
    arguments = b"".join(os.fsencode(argument) + b"\0" for argument in command)
    started, peak = False, 0
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **options) as scan:
        status = Path(f"/proc/{scan.pid}/status")
        try:
            while True:
                # Right after its start, the process can still show the memory of this script.
                started = started or status.with_name("cmdline").read_bytes() == arguments
                # An exiting process can lose its memory map before it is reaped.
                for line in status.read_bytes().splitlines() if started else []:
                    if line.startswith(b"VmHWM:"):
                        peak = max(peak, int(line.split()[1]))
                        break
                try:
                    out, err = scan.communicate(timeout=0.005)
                    break
                except subprocess.TimeoutExpired:
                    if time.monotonic() >= deadline:
                        raise
        except BaseException:
            scan.kill()
            raise
    assert 0 < peak < 256 * 1024, f"scanner high water {peak} KiB"
    return subprocess.CompletedProcess(command, scan.returncode, out, err), peak


def check(base):
    # Shell background jobs can start with SIGINT ignored. Ensure exec
    # gives the CLI the same default signal disposition as a foreground run.
    if signal.getsignal(signal.SIGINT) == signal.SIG_IGN:
        signal.signal(signal.SIGINT, signal.default_int_handler)
    repo, home = base / "repo", base / "home"
    state = home / ".local/state/modernflowbench"
    env = {"HOME": str(home), "PATH": str(repo), "CI": "true"}
    repo.mkdir()
    home.mkdir()

    def invoke(cmd, *flags, root=repo, reason="ok", overrides=None, measure=False):
        command = [BENCH, "--ci", "--format", "json", cmd, "--repo", root, *flags]
        options = dict(env=env | (overrides or {}), stdin=subprocess.DEVNULL, cwd=repo)
        if measure:
            proc, peak = measured_scan(command, **options)
            print(f"Scanner high water {peak} KiB")
        else:
            proc = subprocess.run(command, capture_output=True, timeout=130, **options)
        assert proc.stdout.count(b"\n") == 1, proc
        result = json.loads(proc.stdout)
        cli.validate(result)
        assert result["reason"] == reason, proc
        assert proc.returncode == result["exit_code"] == (0 if reason == "ok" else 2), proc
        assert b"TEST_SENTINEL" not in proc.stdout + proc.stderr
        if reason != "ok" or cmd == "doctor":
            assert result["refs"] == {}
            return proc.stderr + proc.stdout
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
        detail = json.loads((path / "discovery.json").read_bytes())
        for exceeded, limit in [(detail["files"] > 20_000, b"20,000 files and links"),
                                (detail["bytes"] > 96 << 20, b"96 MiB")]:
            if exceeded:
                assert limit in proc.stderr and b"smaller project root" in proc.stderr, proc
                break
        if detail["version"] == 3:
            assert manifest["producer"] == "preflight_4", manifest
            missing = any(row["missing"] for row in detail["links"].values())
            assert (b"Some link targets are missing" in proc.stderr) == missing, proc
            private.validate(detail)
            private.validate(json.loads((path / "snapshot.json").read_bytes()))
        else:
            assert detail["version"] == 2 and "links" not in detail and manifest["producer"] == "preflight_3", detail
        return inv, detail

    for exe in ("git", "cargo", "codex", "docker"):
        script = repo / exe
        script.write_text(f'#!/bin/sh\n/usr/bin/touch "{base}/executed"\n')
        script.chmod(0o755)
    (repo / "rust-toolchain.toml").write_text('[toolchain]\nchannel="missing"')
    (repo / "Cargo.toml").write_text("[workspace]\n")
    (repo / "Makefile").write_text("run: TEST_SENTINEL\n")
    (repo / "AGENTS.md").write_text("TEST_SENTINEL")
    (repo / "Readme.rst").write_text("TEST_SENTINEL")
    (repo / ".kiro").mkdir()
    (repo / ".kiro/product.md").write_text("TEST_SENTINEL")
    (repo / ".env").write_text("TEST_SENTINEL")
    (repo / "backend").mkdir()
    (repo / "backend/go.mod").touch()
    (repo / "backend/compose.yml").write_text("services:\n  api: {}\n")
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
    assert inv["stack"] == ["compose", "dart", "flutter", "go", "make", "rust"]
    assert inv["vcs"] == "plain" and detail["indicators"]["sensitive_candidates"] == 1
    context = sorted(hashlib.sha256(name).hexdigest() for name in (b"AGENTS.md", b"Readme.rst", b".kiro/product.md"))
    assert inv["context_index_digest"] == hashlib.sha256(
        json.dumps(context, separators=(",", ":")).encode()).hexdigest()
    assert detail["version"] == 2 and not detail["eligible_for_execution"]
    for key in ("service_declarations", "make_targets", "runtime_pins", "workspaces", "flutter_sdk"):
        assert detail["indicators"][key] == 1
    assert detail["indicator_examples"]["make_targets"] == hashlib.sha256(b"Makefile").hexdigest()
    finding, = detail["sensitive_review"]["open"]
    assert finding["content"] == sha(repo / ".env") and finding["scope"] == detail["scope"]
    policy = state / "preflight.json"

    def configure(**fields):
        policy.write_text(json.dumps(dict(version=1) | fields))
        policy.chmod(0o600)

    def interactive_doctor():
        master, slave = pty.openpty()
        try:
            subprocess.run([BENCH, "doctor", "--repo", repo], env={"HOME": str(home)},
                           stdin=slave, stdout=slave, stderr=slave, timeout=5, check=True)
            assert select.select([master], [], [], 2)[0]
            chunks = []
            while select.select([master], [], [], 0)[0]:
                chunks.append(os.read(master, 4096))
            return b"".join(chunks)
        finally:
            os.close(master)
            os.close(slave)

    assert b"selection   unknown" in invoke("doctor")
    declaration = dict(provider="fixture", harness="example", model="TEST_SENTINEL")
    configure(selections=[declaration])
    before = set(state.iterdir())
    assert b"declared only" in invoke("doctor")
    assert b"TEST_SENTINEL   effort unknown   tier unknown" in interactive_doctor()
    configure(selections=[declaration, declaration | dict(model="other")])
    assert b"ambiguous" in invoke("doctor")
    assert b"TEST_SENTINEL" not in interactive_doctor()
    assert set(state.iterdir()) == before
    limits = dict(entries=120000, bytes=512 << 20, seconds=120)
    for fields in (dict(version=2), dict(grant=True), dict(limits=[2, 3, 4]),
                   dict(limits=limits | dict(entries=120001)), dict(limits=limits | dict(seconds=0)),
                   dict(selections=[declaration | dict(model="../other")]), dict(selections=[declaration]*17),
                   dict(false_positives=[finding, finding]), dict(packages=[{"tool": "git"}])):
        configure(**fields)
        invoke("doctor", reason="config")
    for data in ('{"version":1,"version":1}', ' '*65537, '[1]'):
        policy.write_text(data)
        invoke("discover", working, reason="config")
    configure()
    policy.chmod(0o644)
    invoke("doctor", reason="config")
    policy.unlink()
    policy.symlink_to(repo / ".env")
    invoke("doctor", reason="config")
    policy.unlink()
    assert set(state.iterdir()) == before - {policy}
    for key, value in (("path", "0"*64), ("scope", "0"*64), ("rule", "private_key")):
        configure(false_positives=[finding | {key: value}])
        assert invoke("discover", working)[1]["sensitive_review"]["open"] == [finding]
    configure(false_positives=[finding])
    reviewed = invoke("discover", working)[1]
    assert reviewed["sensitive_review"] == dict(open=[], false_positives=[finding])
    assert reviewed["policy_digest"] == sha(policy) and not reviewed["eligible_for_execution"]
    (repo / ".env").write_bytes(b"-----BEGIN PRIVATE KEY-----\r\nTEST_SENTINEL")
    changed = invoke("discover", working)[1]["sensitive_review"]
    assert not changed["false_positives"]
    assert {m["rule"] for m in changed["open"]} == {"sensitive_name", "private_key"}
    (repo / ".env").write_text("TEST_SENTINEL")
    policy.unlink()
    # Failed diagnostic writes must never hide the published inventory ID.
    with open("/dev/full", "wb") as full:
        for cmd, flags in (("doctor", []), ("discover", [working])):
            proc = subprocess.run([BENCH, "--ci", "--format", "json", cmd, "--repo", repo, *flags],
                                  env=env, stdout=subprocess.PIPE, stderr=full, timeout=10, check=True)
            result = json.loads(proc.stdout)
            cli.validate(result)
            assert result["reason"] == "ok"
            if cmd == "discover":
                assert (state / result["refs"]["inventory_id"] / "manifest.json").exists()
        configure(limits=limits | dict(entries=1))
        proc = subprocess.run([BENCH, "--ci", "--format", "json", "discover", "--repo", repo, working],
                              env=env, stdout=subprocess.PIPE, stderr=full, timeout=10)
        assert proc.returncode == 2 and json.loads(proc.stdout)["reason"] == "unsupported"
        policy.unlink()

    key_samples = base / "headers"
    key_samples.mkdir()
    for i, sample in enumerate([
        "-----BEGIN PGP PRIVATE KEY BLOCK-----",
        json.dumps({"private_key": "-----BEGIN PRIVATE KEY-----\nTEST_SENTINEL"}),
        "key = '-----BEGIN OPENSSH PRIVATE KEY-----'",
        "K=-----BEGIN PRIVATE KEY-----",
        "start\r-----BEGIN RSA PRIVATE KEY-----\rTEST_SENTINEL",
    ]):
        (key_samples / str(i)).write_text(sample)
    (key_samples / "public").write_text("-----BEGIN PUBLIC KEY-----")
    (key_samples / "long").write_text("-----BEGIN " + "A"*65 + " PRIVATE KEY-----")
    found = invoke("discover", working, root=key_samples)[1]["sensitive_review"]["open"]
    assert len(found) == 5 and all(m["rule"] == "private_key" for m in found)
    assert {m["path"] for m in found} == {hashlib.sha256(str(i).encode()).hexdigest() for i in range(5)}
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

    def git(*argv, data=None):
        return subprocess.check_output(["/usr/bin/git", *argv], cwd=repo, text=True, input=data,
                                       env={"HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1",
                                            # A commit must not leave maintenance running behind it.
                                            "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "maintenance.auto",
                                            "GIT_CONFIG_VALUE_0": "false",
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
    configure(false_positives=[finding])
    first, fields = invoke("discover")
    assert fields["sensitive_review"]["open"][0]["scope"] != finding["scope"]
    policy.unlink()
    assert fields["selection"]["revision"] == head
    assert first["snapshot_digest"] == inv["snapshot_digest"]
    assert invoke("discover", working)[0]["snapshot_digest"] != first["snapshot_digest"]
    assert sha(repo / ".git/index") == before
    assert not (base / "executed").exists()
    git("config", "--unset", "core.fsmonitor")
    # The wrong bytes under a valid object name must never be recorded
    # as coming from the selected revision, even if Git returns success.
    for oid in (head, git("rev-parse", "HEAD^{tree}"), git("rev-parse", "HEAD:AGENTS.md")):
        path = repo / ".git/objects" / oid[:2] / oid[2:]
        original = path.read_bytes()
        path.chmod(0o600)
        raw = zlib.decompress(original)
        before = set(state.iterdir())
        path.write_bytes(zlib.compress(raw[:-1] + bytes([raw[-1] ^ 1])))
        invoke("discover", reason="invalid_artifact")
        assert set(state.iterdir()) == before
        path.write_bytes(original)
    git("-c", "user.name=Test", "-c", "user.email=test@example.org",
        "tag", "-a", "annotated", "-m", "test")
    invoke("discover", "--revision", "refs/tags/annotated", reason="invalid_artifact")
    git("gc", "--quiet")
    pack, = (repo / ".git/objects/pack").glob("*.pack")
    original = pack.read_bytes()
    pack.chmod(0o600)
    # Make the pack unreadable while leaving its index and refs intact.
    before = set(state.iterdir())
    pack.write_bytes(original[:12])
    invoke("discover", reason="invalid_artifact")
    assert set(state.iterdir()) == before
    pack.write_bytes(original)
    # In a v2 index, redirect a selected blob to another real blob of the
    # same type. The Git reader must verify bytes even when Git succeeds.
    idx = pack.with_suffix(".idx")
    idx.chmod(0o600)
    index = idx.read_bytes()
    assert index[:8] == bytes.fromhex("ff744f6300000002")
    count = int.from_bytes(index[1028:1032], "big")
    names = [index[1032 + i*20:1052 + i*20].hex() for i in range(count)]
    offsets = 1032 + count * 24
    a, b = [offsets + 4 * names.index(git("rev-parse", "HEAD:" + name))
            for name in ("AGENTS.md", "Cargo.toml")]
    wrong = bytearray(index)
    wrong[a:a+4], wrong[b:b+4] = index[b:b+4], index[a:a+4]
    wrong[-20:] = hashlib.sha1(wrong[:-20]).digest()
    idx.write_bytes(wrong)
    invoke("discover", reason="invalid_artifact")
    assert set(state.iterdir()) == before
    idx.write_bytes(index)
    # Exercise the pack naming convention used by Git maintenance.
    for part in (pack, idx):
        part.rename(part.with_name(part.name.replace("pack-", "loose-")))
    assert invoke("discover")[0]["snapshot_digest"] == first["snapshot_digest"]
    for part in (pack, idx):
        part.with_name(part.name.replace("pack-", "loose-")).rename(part)
    replace = repo / ".git/refs/replace"
    replace.mkdir(exist_ok=True)
    assert invoke("discover")[0]["snapshot_digest"] == first["snapshot_digest"]
    (replace / head).write_text(head)
    invoke("discover", reason="invalid_artifact")
    (replace / head).unlink()
    loose_dir = repo / ".git/refs/heads/main"
    loose_dir.mkdir()
    assert invoke("discover")[0]["snapshot_digest"] == first["snapshot_digest"]
    loose_dir.rmdir()
    shallow = base / "shallow"
    git("clone", "-q", "--depth=1", repo.as_uri(), str(shallow))
    assert invoke("discover", root=shallow)[0]["history"] == "shallow"
    os.link(pack, base / "another-name")
    invoke("discover", reason="scope_denied")
    (base / "another-name").unlink()
    assert invoke("discover", "--revision", head)[0]["snapshot_digest"] == first["snapshot_digest"]
    assert invoke("discover", "--revision", "refs/heads/main")[0]["source"] == "commit"
    invoke("discover", "--revision", "--help", reason="usage")
    invoke("discover", root=linked, reason="approval_required")
    # A real terminal must confirm the first external worktree binding.
    def confirm(action):
        master, slave = pty.openpty()
        pointer = linked / ".git"
        saved = pointer.read_bytes()
        try:
            with subprocess.Popen([BENCH, "discover", "--repo", linked], stdin=slave, stderr=slave,
                                  stdout=subprocess.PIPE, env={"HOME": str(home)}) as p:
                assert select.select([master], [], [], 5)[0]
                assert b"Trust" in os.read(master, 4096)
                assert not list(state.glob(".inventory_*"))
                if action == "interrupt":
                    p.send_signal(signal.SIGINT)
                else:
                    if action == "swap":
                        pointer.write_bytes(b"gitdir: /invalid\n")
                    os.write(master, b"y\n")
                try:
                    p.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    p.kill()
                    p.wait()
                    raise
                assert (p.returncode == 0) == (action == "approve")
        finally:
            os.close(master)
            os.close(slave)
            if pointer.read_bytes() != saved:
                pointer.write_bytes(saved)

    confirm("interrupt")
    confirm("swap")
    confirm("approve")
    binding, = state.glob("binding_*")
    binding.write_bytes(b"")
    invoke("discover", root=linked, reason="approval_required")
    confirm("approve")
    (linked / "AGENTS.md").unlink()
    assert invoke("discover", root=linked)[0]["snapshot_digest"] == first["snapshot_digest"]
    forged = base / "forged"
    forged.mkdir()
    (forged / ".git").write_bytes((linked / ".git").read_bytes())
    invoke("discover", root=forged, reason="approval_required")
    git("update-index", "--add", "--cacheinfo", "160000," + head + ",external")
    git("-c", "user.email=test@example.org", "-c", "user.name=Test", "commit", "-qm", "gitlink")
    invoke("discover", reason="unsupported")
    git("update-index", "--force-remove", "external")
    (repo / "context-link").symlink_to("AGENTS.md")
    git("add", "context-link")
    git("-c", "user.email=test@example.org", "-c", "user.name=Test", "commit", "-qm", "link")
    assert len(invoke("discover")[1].get("links", {})) == 1, "commit link missing"
    (repo / ".git/objects/info/alternates").write_text("/invalid")
    invoke("discover", reason="invalid_artifact")
    (repo / ".git/objects/info/alternates").unlink()
    (repo / ".git/objects/pack/bad.promisor").touch()
    invoke("discover", reason="invalid_artifact")
    assert not list(state.glob(".inventory_*"))
    assert not (base / "executed").exists()
    # The two names in #20, independently hashed. A link is its exact text,
    # even if another spelling reaches the same entry.
    project = base / "project"
    project.mkdir()
    git("-C", str(project), "init", "-q")
    (project / "AGENTS.md").write_text("# Notes\n")
    alias = project / "CLAUDE.md"
    alias.symlink_to("AGENTS.md")

    def save():
        git("-C", str(project), "add", ".")
        git("-C", str(project), "-c", "user.email=test@example.org", "-c", "user.name=Test",
            "commit", "-qm", "links")

    def key(text):
        return hashlib.sha256(text.encode()).hexdigest()

    def digest(value):
        return key(json.dumps(value, separators=(",", ":"), sort_keys=True))

    save()
    source, link = key("AGENTS.md"), key("CLAUDE.md")
    rows = {source: "0 " + key("# Notes\n"), link: "link " + source}
    expected = digest(dict(format="tree-2", files=rows))
    for flags in ([], [working]):
        inventory, detail = invoke("discover", *flags, root=project)
        assert detail["files"] == 2 and detail["bytes"] == 17, detail
        assert detail["links"] == {link: dict(target="AGENTS.md", missing=False)}, detail
        assert inventory["context_index_digest"] == digest(sorted(rows)), inventory
        assert inventory["snapshot_digest"] == expected, inventory
    assert not private.is_valid(dict(format="tree-3", files=rows))
    assert not private.is_valid(dict(format="tree-2", files={link: "x " + source}))
    assert not private.is_valid(dict(detail, version=4))
    assert not private.is_valid(dict(detail, links={link: dict(target="/outside", missing=False)}))
    alias.unlink()
    alias.symlink_to("./AGENTS.md")
    assert invoke("discover", working, root=project)[0]["snapshot_digest"] != expected
    assert invoke("discover", root=project)[0]["snapshot_digest"] == expected
    (project / "bin").mkdir()
    (project / "bin/tool").symlink_to("../target/debug/tool")
    (project / "tool").symlink_to("bin/tool")
    save()
    (project / "target/debug").mkdir(parents=True)
    (project / "target/debug/tool").write_text("TEST_SENTINEL")
    for flags in ([], [working]):
        found = invoke("discover", *flags, root=project)[1]["links"]
        assert found[key("bin/tool")] == dict(target="../target/debug/tool", missing=True), found
        assert found[key("tool")]["missing"], found
    # Empty and excluded directories are still known to be directories.
    for folder in ("empty", "node_modules"):
        (project / folder).mkdir()
        (project / "alias").symlink_to(folder)
        refusal = invoke("discover", working, root=project, reason="scope_denied")
        assert b"Directory links" in refusal, refusal
        (project / "alias").unlink()

    # A Git tree can explicitly include a directory with no file entries.
    def revision(entries):
        tree = git("-C", project, "mktree", data=entries)
        return git("-C", project, "-c", "user.email=test@example.org", "-c", "user.name=Test",
                   "commit-tree", tree, "-m", "synthetic")

    empty = git("-C", project, "mktree", data="")
    target = git("-C", project, "hash-object", "-w", "--stdin", data="empty")
    ref = revision(f"040000 tree {empty}\tempty\n120000 blob {target}\talias\n")
    refusal = invoke("discover", "--revision", ref, root=project, reason="scope_denied")
    assert b"Directory links" in refusal, refusal

    # Reusing one Git blob keeps the fixture small. Its target counts once
    # per path, so these names and targets exceed 24 MiB together.
    target = git("-C", project, "hash-object", "-w", "--stdin", data="./" * 1023 + "aa")
    ref = revision("".join(f"120000 blob {target}\tl{i}\n" for i in range(12 * 1024)))
    refusal = invoke("discover", "--revision", ref, root=project, reason="unsupported")
    assert b"Inventory limit" in refusal, refusal

    # A pinned fd is readable as target text, never as the contents of the
    # destination. Links in Git metadata and multiply linked entries stay out.
    os.link(alias, project / "second", follow_symlinks=False)
    invoke("discover", working, root=project, reason="scope_denied")
    (project / "second").unlink()
    (project / ".git/objects/alias").symlink_to("pack")
    invoke("discover", root=project, reason="scope_denied")
    (project / ".git/objects/alias").unlink()
    (project / "other").symlink_to("CLAUDE.md")
    for target in ("/etc/passwd", "../outside", "other", "CLAUDE.md", "bin", "other/../AGENTS.md", "bad\udcff"):
        alias.unlink()
        alias.symlink_to(target)
        save()
        before = set(state.iterdir())
        for flags in ([], [working]):
            invoke("discover", *flags, root=project, reason="scope_denied")
        assert set(state.iterdir()) == before, "unsafe snapshot published"
    print("Preflight schemas, Git isolation, linked worktrees, symbolic links, hostile input and private storage passed.")

    if "--large" in sys.argv:
        many = base / "many"
        many.mkdir()
        for i in range(4096):
            (many / f".env.{i}").touch()
        findings = invoke("discover", working, root=many)[1]["sensitive_review"]["open"]
        assert len(findings) == 4096
        configure(false_positives=findings[:128])
        reviewed = invoke("discover", working, root=many)[1]["sensitive_review"]
        assert len(reviewed["false_positives"]) == 128 and len(reviewed["open"]) == 3968
        configure(false_positives=findings[:129])
        invoke("doctor", reason="config")
        policy.unlink()
        (many / ".env.extra").touch()
        before = set(state.iterdir())
        assert b"finding limit" in invoke("discover", working, root=many, reason="unsupported")
        assert set(state.iterdir()) == before
        # The suite byte limit is independent of its entry limit. Discovery
        # can save a complete inventory in either case and warns about scope.
        bulky = base / "bulky"
        bulky.mkdir()
        for n in range(6):
            with (bulky / str(n)).open("wb") as file:
                file.truncate(16 << 20)
        (bulky / "one-more").symlink_to("0")
        assert invoke("discover", working, root=bulky)[1]["bytes"] == (96 << 20) + 1
        large = base / "large"
        large.mkdir()
        payload = b"x" * 1024
        for group in range(100):
            d = large / str(group) / ("deep/" * 6)
            d.mkdir(parents=True)
            for i in range(1000):
                (d / str(i)).write_bytes(payload)
        def interrupt(sig, *flags):
            before = set(state.iterdir())
            with subprocess.Popen([BENCH, "--format", "json", "discover", "--repo", large, *flags],
                                  env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
                until = time.monotonic() + 10
                while not list(state.glob(".inventory_*")) and time.monotonic() < until:
                    time.sleep(0.002)
                p.send_signal(sig)
                out, _ = p.communicate(timeout=10)
                assert p.returncode == 3 and json.loads(out)["reason"] == "cancelled"
            assert set(state.iterdir()) == before
        for sig in (signal.SIGINT, signal.SIGTERM):
            interrupt(sig, working)
        start = time.monotonic()
        _, detail = invoke("discover", working, root=large, measure=True)
        elapsed = time.monotonic() - start
        print(f"100k files including inventory checks: {elapsed:.2f}s")
        assert detail["files"] == 100000 and elapsed <= 120
        git("-C", str(large), "init", "-q", "-b", "main")
        git("-C", str(large), "add", ".")
        git("-C", str(large), "-c", "user.email=test@example.org", "-c", "user.name=Test",
            "commit", "-qm", "large")
        for sig in (signal.SIGINT, signal.SIGTERM):
            interrupt(sig)
        start = time.monotonic()
        assert invoke("discover", root=large, measure=True)[1]["files"] == 100000
        elapsed = time.monotonic() - start
        print(f"100k Git files including inventory checks: {elapsed:.2f}s")
        assert elapsed <= 120
        for cap, message in ((dict(entries=10000), b"entry limit"), (dict(bytes=8 << 20), b"byte limit")):
            configure(limits=limits | cap)
            before = set(state.iterdir())
            for flags in ([], [working]):
                diagnostics = invoke("discover", *flags, root=large, reason="unsupported")
                assert message in diagnostics and b"Remaining scope unverified" in diagnostics
                assert set(state.iterdir()) == before
        # Pause a real scan after staging so the clock case works even on fast machines.
        configure(limits=limits | dict(seconds=1))
        with subprocess.Popen([BENCH, "--format", "json", "discover", "--repo", large, working],
                              env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
            until = time.monotonic() + 5
            while not list(state.glob(".inventory_*")) and time.monotonic() < until:
                time.sleep(0.002)
            time.sleep(0.02)
            p.send_signal(signal.SIGSTOP)
            try:
                time.sleep(1.1)
            finally:
                p.send_signal(signal.SIGCONT)
            out, _ = p.communicate(timeout=10)
            assert p.returncode == 2 and b"time limit" in out
        assert set(state.iterdir()) == before
        print("Independent entry, byte and elapsed-time refusals left no partial inventory.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
