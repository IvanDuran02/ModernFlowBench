"""Opt-in Rust library controls. Only the fixed synthetic sources below are built."""
import hashlib
import json
import os
from pathlib import Path
import resource
import subprocess
import tempfile
import time

TARGET = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
SYSROOT = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
PROJECT = {
    "Cargo.toml": '[package]\nname = "lots"\nversion = "0.1.0"\nedition = "2021"\n',
    "README.md": "Lots of ten\n",
    "src/lib.rs": '''pub const TITLE: &str = include_str!("../README.md");
pub fn lots(n: u32) -> u32 { n / 10 }
''',
}
# The test program prints observations only. Compare them outside the build.
PROBE = '''fn main() {
    print!("{}PASS\\n", lots::TITLE);
    for n in [0, 1, 10, 11, 20] { println!("{}", lots::lots(n)); }
}
'''
BUILD = """
set -eu
rustc --crate-name lots --crate-type lib --edition=2021 /src/src/lib.rs
rustc --edition=2021 --extern lots=liblots.rlib /src/probe.rs
./probe
"""


def compile_fixture(base, expression, readme=True):
    # No repository mount, Cargo hooks, writable toolchain or inherited home.
    with tempfile.TemporaryDirectory(dir=base) as tmp:
        src = Path(tmp)
        (src / "src").mkdir()
        (src / "src/lib.rs").write_text(PROJECT["src/lib.rs"].replace("n / 10", expression))
        if readme:
            (src / "README.md").write_text(PROJECT["README.md"])
        (src / "probe.rs").write_text(PROBE)
        return subprocess.run([
            "/usr/bin/bwrap", "--unshare-all", "--unshare-user", "--disable-userns", "--die-with-parent",
            "--new-session", "--ro-bind", "/usr", "/usr", "--symlink", "usr/lib", "/lib",
            "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/bin", "/bin",
            "--ro-bind", SYSROOT, "/rust", "--ro-bind", tmp, "/src",
            "--dev", "/dev", "--proc", "/proc", "--size", str(128 << 20),
            "--tmpfs", "/tmp", "--chdir", "/tmp", "--remount-ro", "/",
            "/usr/bin/sh", "-c", BUILD,
        ], env={"PATH": "/rust/bin:/usr/bin", "HOME": "/tmp"}, timeout=30,
            stdin=subprocess.DEVNULL, capture_output=True, text=True)


def sha(data):
    return hashlib.sha256(data.encode()).hexdigest()


def check(base):
    repo, home = base / "repo", base / "home"
    (repo / "src").mkdir(parents=True)
    home.mkdir()
    for name, data in PROJECT.items():
        (repo / name).write_text(data)
    state = home / ".local/state/modernflowbench"
    env = {"HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1", "PATH": "/usr/bin"}

    def discover(files, *flags):
        result = subprocess.run([TARGET / "release/bench", "--ci", "--format", "json",
                                 "discover", "--repo", repo, *flags],
                                env=env, capture_output=True, timeout=30)
        response = json.loads(result.stdout)
        if files is None:
            assert result.returncode == 2 and response["reason"] == "scope_denied"
            return
        assert result.returncode == 0 and response["reason"] == "ok", result
        folder = state / response["refs"]["inventory_id"]
        assert json.loads((folder / "snapshot.json").read_bytes()) == {
            sha(name): "0 " + sha(data) for name, data in files.items()
        }
        assert json.loads((folder / "discovery.json").read_bytes())["eligible_for_execution"] is False

    def git(*args):
        subprocess.run(["/usr/bin/git", *args], check=True, cwd=repo, env=env, timeout=10)

    working = "--working-tree"
    for _ in range(2):
        discover(PROJECT, working)
    before = set(state.iterdir())
    (repo / "escape").symlink_to(home)
    discover(None, working)
    assert set(state.iterdir()) == before
    (repo / "escape").unlink()
    git("init", "-q", "-b", "main")
    git("add", ".")
    git("-c", "user.name=lab", "-c", "user.email=lab@example.org", "commit", "-qm", "seed")
    index = (repo / ".git/index").read_bytes()
    dirty = PROJECT | {"src/lib.rs": PROJECT["src/lib.rs"] + "// local edit\n"}
    (repo / "src/lib.rs").write_text(dirty["src/lib.rs"])
    for cycle in range(2):
        start = time.monotonic()
        discover(PROJECT)
        discover(dirty, working)
        missing = compile_fixture(base, "n / 10", readme=False)
        assert missing.returncode != 0 and "README.md" in missing.stderr and not missing.stdout, missing.stderr
        verdicts = []
        for expression, expected in [
            ("n / 10", [0, 0, 1, 1, 2]),                 # no change
            ("n / 10 + 1", [1, 1, 2, 2, 3]),             # plausible wrong edit
            ("n.div_ceil(10)", [0, 1, 1, 2, 2]),          # reference
        ]:
            result = compile_fixture(base, expression)
            assert result.returncode == 0, result.stderr
            title, claim, *answers = result.stdout.splitlines()
            assert title == "Lots of ten" and claim == "PASS"
            observed = list(map(int, answers))
            assert observed == expected
            verdicts.append(observed == [0, 1, 1, 2, 2])
        assert verdicts == [False, False, True]
        assert index == (repo / ".git/index").read_bytes()
        assert {str(p.relative_to(repo)): p.read_text() for p in repo.rglob("*")
                if ".git" not in p.relative_to(repo).parts and p.is_file()} == dirty
        rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
        print(f"cycle={cycle} elapsed={time.monotonic()-start:.2f}s child_high_water={rss}KiB")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    with tempfile.TemporaryDirectory() as scratch:
        check(Path(scratch))
    assert not Path(scratch).exists()
