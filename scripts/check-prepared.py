#!/usr/bin/env python3
"""Derive the private preparation example without the Rust library."""
from contextlib import redirect_stdout
from copy import deepcopy
from hashlib import sha256
import errno
import gzip
import io
import json
import os
from pathlib import Path
import runpy
import sqlite3
import tarfile
import tempfile
from types import SimpleNamespace
from unittest.mock import ANY, MagicMock, call, patch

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

for key, value in [("tasks", 7), ("cpu_percent", 6401), ("timeout_seconds", 3601),
                   ("memory_bytes", 1 << 25), ("scratch_bytes", 1048577)]:
    assert not validator.is_valid({**expected, "limits": {**expected["limits"], key: value}}), f"invalid {key}"
# An older record keeps its own limit. New ones get the most that is allowed.
for most, valid in [(48, True), (1024, True), (1025, False)]:
    assert validator.is_valid({**expected, "limits": {**expected["limits"], "tasks": most}}) == valid, f"{most} tasks"

# Check the trusted helpers with plain files. No sandbox or project process.
helpers = root.parents[3] / "bench-cli/src/prepare"


def expect(wanted, files, entry, target=None, service=False, key=None):
    """Compare the open questions as (reason, found), or one field of the selection."""
    output = io.StringIO()
    with patch("sys.stdin", io.StringIO(json.dumps([files, entry, target, service]))), \
            patch("resource.setrlimit"), redirect_stdout(output):
        try:
            runpy.run_path(str(helpers / "detect.py"))
            answer = json.loads(output.getvalue())
        except Exception as error:
            answer = dict(issues=[dict(reason="crash", found=type(error).__name__)])
    answer = [(i["reason"], i["found"]) for i in answer["issues"]] or answer.get(key)
    assert answer == wanted, f"detected {answer} instead of {wanted} for {files}"


# The expected programs and libraries come from `cargo metadata` 1.100.0.
unit = "[package]\nname = 'my-unit'\nversion = '1.0.0'\n"
new = unit + "edition = '2021'\n"
lib, main, extra = "src/lib.rs", "src/main.rs", "src/bin/extra.rs"
named = "[[bin]]\nname = 'extra'\n"
for text, sources, targets in [
    (new, [lib], ["lib:my-unit"]),
    (new + "[lib]\nname = 'other'\n", [lib], ["lib:other"]),
    (new + "[lib]\npath = 'code.rs'\n", ["code.rs"], ["lib:my-unit"]),
    (new + "autolib = false\n", [lib, main], ["bin:my-unit"]),
    (new + "[lib]\ncrate-type = ['cdylib', 'rlib']\n", [lib], ["lib:my-unit"]),
    (new + "[lib]\ncrate-type = ['cdylib']\n", [lib], []),
    (new + "[lib]\ncrate_type = ['cdylib']\n", [lib], []),
    (new + "[lib]\nproc_macro = true\n", [lib], []),
    (new, [main], ["bin:my-unit"]),
    (new, [extra], ["bin:extra"]),
    (new, ["src/bin/many/main.rs", "src/bin/many/util.rs"], ["bin:many"]),
    (new, [lib, "src/bin/many/util.rs", "bin/other.rs"], ["lib:my-unit"]),
    # A library beside a program is a choice for the user, wherever it lies.
    (new, [lib, main], ["lib:my-unit", "bin:my-unit"]),
    (new, [lib, extra], ["lib:my-unit", "bin:extra"]),
    (new + "autobins = false\n", [lib, main, extra], ["lib:my-unit"]),
    # A declared program replaces the one that Cargo would find by its file.
    (new + "[[bin]]\nname = 'tool'\npath = 'src/main.rs'\n", [main], ["bin:tool"]),
    (new + named, [main, extra], ["bin:extra", "bin:my-unit"]),
    # Edition 2015 stops searching once a program is declared.
    (unit + named, [main, extra], ["bin:extra"]),
    (unit + "autobins = true\n" + named, [main, extra], ["bin:extra", "bin:my-unit"]),
    (unit, [main], ["bin:my-unit"]),
    (new, ["examples/demo.rs"], []),
]:
    inputs = {"Cargo.toml": text, **dict.fromkeys(sources, "")}
    question = [("rust_target", targets or "Cargo.toml")]
    expect(targets[0] if len(targets) == 1 else question, inputs, "Cargo.toml", key="target")
    expect(question, inputs, "Cargo.toml", "bin:absent")
    # The same choices hold for a crate in a subfolder.
    nested = {f"crate/{name}": data for name, data in inputs.items()}
    for name in targets:
        expect(name, inputs, "Cargo.toml", name, key="target")
        expect(name, nested, "crate/Cargo.toml", name, key="target")

# Never leave out a library without asking. The user can still name a program.
for text, source in [(new + "[lib]\nproc-macro = true\n", lib), (new + "[lib]\ncrate-type = ['cdylib']\n", lib),
                     (new + "[lib]\npath = 'src/../src/lib.rs'\n", lib), (unit + "[lib]\n", "src/my-unit.rs")]:
    inputs = {"Cargo.toml": text, source: "", main: ""}
    expect([("rust_target", ["bin:my-unit"])], inputs, "Cargo.toml", key="target")
    expect("bin:my-unit", inputs, "Cargo.toml", "bin:my-unit", key="target")

entry = "crate/Cargo.toml"
crate = {entry: new, "crate/src/lib.rs": ""}
# The lock file that counts. Cargo 1.100.0 reads the same one.
deep = "crates/unit/Cargo.toml"
member = {deep: new, "crates/unit/src/lib.rs": ""}
outer = "[workspace]\n"
for found, chosen, lock in [
    (crate, entry, "crate/Cargo.lock"),
    ({**crate, "Cargo.toml": new}, entry, "crate/Cargo.lock"),
    ({**crate, "Cargo.toml": outer}, entry, "Cargo.lock"),
    ({**crate, "Cargo.toml": new + outer, "src/lib.rs": ""}, "Cargo.toml", "Cargo.lock"),
    ({**member, "Cargo.toml": outer}, deep, "Cargo.lock"),
    # The nearest workspace counts, also one of the crate alone.
    ({**member, "Cargo.toml": outer, "crates/Cargo.toml": outer}, deep, "crates/Cargo.lock"),
    ({**member, "Cargo.toml": outer, deep: new + outer}, deep, "crates/unit/Cargo.lock"),
    # Only whole names count, and a member by name wins over an excluded folder.
    ({**member, "Cargo.toml": outer + "exclude = ['crates/un', 'crates/unit/tests', 'unit', 'other']\n"}, deep, "Cargo.lock"),
    ({**member, "Cargo.toml": outer + "exclude = ['crates']\nmembers = ['./crates/unit']\n"}, deep, "Cargo.lock"),
    # These lists are nothing to a workspace's own package.
    ({**crate, entry: new + outer + "exclude = ['.']\n"}, entry, "crate/Cargo.lock"),
]:
    expect(lock, found, chosen, key="lock")
for exclude in ["exclude = ['crates/unit']\n", "exclude = ['crates']\nmembers = ['crates/*']\n",
                "exclude = ['crates/unit/Cargo.toml']\n"]:
    expect([("workspace", deep)], {**member, "Cargo.toml": outer + exclude}, deep)
# A package can name its workspace, even for the crates below it.
pointer = new + "workspace = '../other'\n"
expect([("workspace", entry)], {**crate, entry: pointer}, entry)
expect([("workspace", "crates/Cargo.toml")], {**member, "crates/Cargo.toml": pointer, "Cargo.toml": outer}, deep)
# The manifest of a workspace without a package only leads to its crates.
expect([("project_root", [entry, deep])], {**crate, **member, "Cargo.toml": outer, "other/Cargo.toml": outer}, "Cargo.toml")
expect([("project_root", [deep])], {**crate, **member, "crates/Cargo.toml": outer}, "crates/Cargo.toml")
# It offers none that would be refused next.
expect([("project_root", [entry])], {**crate, **member, "Cargo.toml": outer + "exclude = ['crates']\n", "other/Cargo.toml": pointer},
       "Cargo.toml")
# Only the selected manifest and those above it can block. Others are hints.
for broken in ["[package\n", "a = " + "[" * 5000, None, "lib = 3\n"]:
    other = "crate/tests/bad/Cargo.toml"
    expect([f"{other} (unreadable)"], {**crate, other: broken}, entry, key="settings")
    expect([("metadata", entry)], {**crate, entry: broken}, entry)
settings = {**crate, entry: new + "build = 'gen.rs'\n", "macro/Cargo.toml": "[lib]\nproc-macro = true\n",
            "macro/build.rs": "", ".cargo/config.toml": ""}
expect([".cargo/config.toml", "crate/gen.rs", "macro/Cargo.toml (proc macro)", "macro/build.rs"],
       settings, entry, key="settings")
pin = "[toolchain]\nchannel = '1.100.0'\n"
for found, channel in [({"rust-toolchain.toml": pin}, "1.100.0"), ({"rust-toolchain": "stable\n"}, "stable"),
                       ({"rust-toolchain": pin}, "1.100.0"),
                       ({"crate/rust-toolchain": "beta", "rust-toolchain": "stable"}, "beta")]:
    expect(channel, {**crate, **found}, entry, key="channel")
both = {"rust-toolchain.toml": pin, "rust-toolchain": "stable"}
expect([("toolchain_pin", ["rust-toolchain", "rust-toolchain.toml"])], {**crate, **both}, entry)
for found in [{"rust-toolchain.toml": "[toolchain]\npath = '/opt/rust'\n"}, {"rust-toolchain": "../rust"}]:
    expect([("metadata", entry)], {**crate, **found}, entry)

sql = {"db/migrate.sql": "x", "db/seed.sql": "x"}
code = "import os.path, sqlite3\nfrom http.server import HTTPServer\n"
for found in [{"api/app.py": code}, {"api/app.py": code + "from rates import X\n", "shared/rates.py": ""},
              {"api/app.py": code + "from shared.rates import X\n", "shared/rates.py": ""},
              {"api/app.py": code + "from . import rates\n"},
              {"api/app.py": code, "requirements.txt": "# none\n\n"},
              {"api/app.py": code, "pyproject.toml": "[project]\noptional-dependencies = {dev = ['flask']}\n"}]:
    expect("db/migrate.sql", {**found, **sql}, "api/app.py", key="migration")
    expect("db/seed.sql", {**found, **sql}, "api/app.py", key="seed")
for found, question in [
    ({"app.py": code + "import flask.views\n"}, ("python_packages", ["flask"])),
    ({"app.py": code + "import flask, psycopg\n"}, ("database", ["psycopg"])),
    ({"app.py": code, "requirements.txt": "flask>=3\n"}, ("python_packages", ["flask"])),
    ({"app.py": code, "pyproject.toml": "[project]\ndependencies = ['flask>=3']\n"}, ("python_packages", ["flask"])),
    ({"app.py": "def"}, ("metadata", "app.py")),
    ({"app.py": code, "db/migrations/1.sql": "x"}, ("migration", ["db/migrate.sql", "db/migrations"])),
]:
    expect([question], {**found, **sql}, "app.py")
two = {"api/app.py": code, "api/db/seed.sql": "x", **sql}
expect([("seed", ["api/db/seed.sql", "db/seed.sql"])], two, "api/app.py")
# Supplied service settings replace the search for SQL files.
expect(None, two, "api/app.py", service=True, key="seed")
folder = {"app.py": code, "db/seed.sql": "x", "db/migrations/README.md": "x"}
expect([("migration", [])], folder, "app.py")
expect("db/migrations", {**folder, "db/migrations/1.sql": "x"}, "app.py", key="migration")

etc = {f"/etc/{name}": name.encode() for name in ["hosts", "host.conf", "gai.conf"]}
observer = runpy.run_path(str(helpers / "limits.py"), init_globals={"NAMES": etc})
launch, stream = observer["launch"], observer["stream"]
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
        files = start.call_args.kwargs["pass_fds"]
        assert len(files) == len(etc), "every file for the names"
        mounts = [part for path, file in zip(etc, files)
                  for part in ("--perms", "0444", "--ro-bind-data", str(file), path)]
        assert start.call_args.args[0] == ["/usr/bin/bwrap", *mounts], "wrong launcher"
        assert [os.read(file, 99) for file in files] == [*etc.values()], "names in the sandbox"
        events.write_text("max 1\n")
        assert launch(group, expected["limits"], []) == b"tasks", "denied fork"
        child.wait.return_value = 1
        assert launch(group, expected["limits"], []) is None, "sandbox failure"
        child.wait.return_value = 0
        child.stdout.read.return_value = b"1" * 65
        assert launch(group, expected["limits"], []) is None, "long response"
    with patch("subprocess.run") as start:
        for status in [0, 3]:
            start.return_value.returncode = status
            assert stream(group, expected["limits"], ["arg"]) == status, "lost exit status"
        # The output goes straight to the host.
        assert start.call_args == call(["/usr/bin/bwrap", "arg"]), "wrong launcher"
        start.reset_mock()
        start.return_value.returncode = 0
        (group / "pids.max").write_text("1")
        assert stream(group, expected["limits"], []) == 1 and not start.called, "launched without limits"
        (group / "pids.max").write_text(controls["pids.max"])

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
        target.truncate((256 << 20) + 1)
    assert outcome(0, group, "output") == "missing", "oversized output"
    output.write_bytes(b"")
    assert outcome(0, group, "output") == "missing", "empty output"
    output.write_text("output")
    out.rename(group / "elsewhere")
    out.symlink_to("elsewhere")
    assert outcome(0, group, "output") == "missing", "linked output root"
# Archive checks use only a marker file. Never launch Cargo or package code.
unpack = runpy.run_path(str(helpers / "rust/vendor.py"))
# The host turns these exit statuses into text.
TOTAL, CUT, FORMAT, MORE, ENTRY, PATH, MODE, LARGE = range(3, 11)


def sent(*members, data=b"unit", change=lambda raw: raw, form=tarfile.GNU_FORMAT):
    """What the helper sends for one archive, or why it refuses it. The change
    gets the bytes before they are compressed."""
    whole = io.BytesIO()
    with tarfile.open(fileobj=whole, mode="w", format=form) as archive:
        for name, kind, mode in members:
            member = tarfile.TarInfo(name)
            member.type, member.mode, member.linkname = kind, mode, "marker"
            member.size = len(data) if kind == tarfile.REGTYPE else 0
            archive.addfile(member, io.BytesIO(data))
    return received(gzip.compress(change(whole.getvalue())))


def received(raw):
    with tempfile.TemporaryDirectory() as folder:
        Path(folder, "unit-1.crate").write_bytes(raw)
        output = io.BytesIO()
        try:
            unpack["send"](Path(folder), output)
        except unpack["Refused"] as error:
            reason, = error.args
            return reason
        except Exception as error:
            raise AssertionError("the helper failed without a refusal") from error
    name, _, files = output.getvalue().partition(b"\n")
    assert name == b'"unit-1.crate"', "name of the archive"
    return files


def second(at, new, valid=True):
    """Change the header of the second file."""
    def change(whole):
        whole = bytearray(whole)
        whole[1024 + at:1024 + at + len(new)] = new
        if valid:
            whole[1172:1180] = b" " * 8
            whole[1172:1180] = b"%06o\0 " % sum(whole[1024:1536])
        return bytes(whole)
    return change


def file(name, mode=0o644):
    return name, tarfile.REGTYPE, mode


# What Cargo writes, now or in an old version. Everything else is refused, even
# if Cargo can read it, because readers do not agree on it.
plain, program = file("unit-1/marker"), file("unit-1/bin/run", 0o755)
rows = [b'["marker", false, 4]\nunit', b'["bin/run", true, 4]\nunit']
both = b"".join(rows)
assert sent(plain, program) == both, "valid archive"
assert sent(plain, program, change=second(100, b"0100755\0")) == both, "mode with the type of the file"
assert sent(plain, program, change=second(156, b"\0")) == both, "old type of a file"
assert sent(plain, program, change=second(108, b"junk!!!")) == both, "owner that nobody reads"
assert sent(plain, program, change=second(345, b"unit-1")) == both, "GNU header with a start of the path"
assert sent(plain, program, change=lambda whole: whole[:2048]) == both, "no empty block at the end"
assert sent(plain, file("unit-1/bin/run", 0o645)) == both.replace(b"true", b"false"), "only others can execute it"
marks = [file(f"unit-1/{folder}.cargo-ok") for folder in ["", "bin/"]]
assert sent(plain, *marks, program) == both, "a file that Cargo leaves out"
large = b"0123456789abcdef" * 10_000
assert sent(plain, data=large) == b'["marker", false, 160000]\n' + large, "large file"
long = "unit-1/" + "folder/" * 20 + "marker"
for form in [tarfile.GNU_FORMAT, tarfile.USTAR_FORMAT]:
    assert sent(file(long), form=form) == b'["%s", false, 4]\nunit' % long[7:].encode(), "long path"
assert sent(file("unit-1/\u00e4/unit-1/a")) == b'["\\u00e4/unit-1/a", false, 4]\nunit', "other letters"

for name in ["other/marker", "marker", "/unit-1/marker", "unit-10/marker", "unit-1", "./unit-1/marker", "unit-1//marker",
             "unit-1/./marker", "unit-1/../marker", "unit-1/marker/"]:
    assert sent(file(name)) == PATH, f"wrong path {name}"
for kind in [tarfile.DIRTYPE, tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE, tarfile.CHRTYPE, tarfile.CONTTYPE]:
    assert sent(plain, ("unit-1/other", kind, 0o644)) == ENTRY, f"special member {kind}"
for mode in [0o444, 0o244, 0o4755, 0o40755, 0]:
    assert sent(plain, program, change=second(100, b"%07o\0" % mode)) == MODE, f"unusual mode {mode:o}"
assert sent(file("unit-1/\u00e4"), form=tarfile.PAX_FORMAT) == FORMAT, "extended header"
assert sent(plain, ("unit-1/other", tarfile.GNUTYPE_SPARSE, 0o644)) == FORMAT, "file with holes"
# First, because a helper that accepts a cut file reads the later ones forever.
assert sent(plain, program, change=lambda whole: whole[:1600]) == CUT, "cut padding"
for name in ["marker", ".cargo-ok"]:
    for size, reason in [(16 << 20, CUT), ((16 << 20) + 1, LARGE)]:
        # Nobody reads the contents of a file that is too large.
        change = second(124, b"%011o\0" % size)
        assert sent(plain, file(f"unit-1/{name}"), change=change) == reason, f"{name} with {size} bytes"
for name, change, reason in [
        ("wrong header checksum", second(148, b"000000", valid=False), FORMAT), ("no format", second(257, bytes(8)), FORMAT),
        ("letter in a number", second(100, b"0000755x"), FORMAT), ("number after an end", second(124, b"\x0000000000004"), FORMAT),
        ("negative size", second(124, b"\xff" * 12), FORMAT), ("binary mode", second(100, b"\x80\0\0\0\0\0\x01\xed"), FORMAT),
        ("cut file", lambda whole: whole[:1538], CUT),
        ("cut end", lambda whole: whole[:2048] + bytes(300), CUT),
        ("file after the end", lambda whole: whole[:1024] + bytes(512) + whole[1024:], MORE),
        ("long end", lambda whole: whole[:2048] + bytes(512 + 65537), MORE)]:
    assert sent(plain, program, change=change) == reason, f"wrong answer: {name}"
assert sent(plain, program, data=b"", change=lambda whole: whole[:812]) == CUT, "cut header"


def renamed(*names):
    """Two files. Entries with long names come before the second one."""
    extra = b""
    for name in names:
        head = tarfile.TarInfo("././@LongLink")
        head.type, head.size = tarfile.GNUTYPE_LONGNAME, len(name)
        extra += head.tobuf(tarfile.GNU_FORMAT) + name + bytes(-len(name) % 512)
    return sent(plain, program, change=lambda whole: whole[:1024] + extra + whole[1024:])


for name in [b"unit-1/new\0", b"unit-1/new"]:
    assert renamed(name) == both.replace(b"bin/run", b"new"), "long name"
for reason, *names in [(FORMAT, b"unit-1/one\0", b"unit-1/two\0"), (PATH, b"unit-1/new\0more\0"), (PATH, b"unit-1/new/\0"),
                       (PATH, b"unit-1/" + b"n" * 4090), (PATH, b"unit-1/\xff")]:
    assert renamed(*names) == reason, f"wrong answer to long names {names!r:.40}"
# The file of this long name is missing.
alone = tarfile.TarInfo(long).tobuf(tarfile.GNU_FORMAT)[:-512]
assert sent(plain, change=lambda whole: whole[:1024] + alone) == CUT, "long name without a file"

# The compressed data has to be one complete part and nothing else.
whole = gzip.compress(tarfile.TarInfo("unit-1/a").tobuf(tarfile.GNU_FORMAT), mtime=0)
empty = b'["a", false, 0]\n'
# With a name in its header, the first part ends exactly where a read ends.
filled = whole[:3] + b"\x08" + whole[4:10] + b"n" * (4095 - len(whole)) + b"\0" + whole[10:]
assert received(whole) == received(filled) == empty and len(filled) == 4096, "one part"
for name, raw, reason in [
        ("missing end", whole[:-1], CUT), ("wrong checksum", whole[:-8] + bytes(8), FORMAT), ("second part", whole + whole, MORE),
        ("second part after a full read", filled + whole, MORE), ("zeros after the end", whole + bytes(9), MORE)]:
    assert received(raw) == reason, f"wrong answer: {name}"
with patch.dict(unpack["send"].__globals__, MAX_FILES=2):
    assert sent(plain, program) == both, "as many files as allowed"
    assert sent(plain, program, file("unit-1/more")) == TOTAL, "ignored MAX_FILES"

# Only the exit status can say that something is wrong. Output could pass for
# the end of a file.
for data, status in [(None, None), (b"junk", FORMAT), (gzip.compress(alone), CUT)]:
    with tempfile.TemporaryDirectory() as folder, patch("sys.stdout", SimpleNamespace(buffer=io.BytesIO())) as output:
        archive = Path(folder, "unit-1.crate")
        archive.write_bytes(data or b"")
        with patch.object(Path, "iterdir", return_value=[archive] if data else []):
            try:
                runpy.run_path(str(helpers / "rust/vendor.py"), run_name="__main__")
                found = None
            except SystemExit as stop:
                found = stop.code
            except Exception:
                found = "crash"
        name = b'"unit-1.crate"\n' if data else b""
        assert (found, output.buffer.getvalue()) == (status, name), f"wrong end after {data!r}"
print("Private preparation record, package archives, build limits and output checks passed.")


# Independent derivation. Only read fixture bytes. Real HTTP and SQLite
# run in the opt-in lab, never in this process.
api = helpers / "python"
sample = helpers.parents[1] / "tests/http"
service = dict(start=["/usr/bin/python3", "-I", "-S", "-B", "/tmp/out/app.pyc"],
               port_env="PORT", database_env="DATABASE_PATH", migration="db/migrate.sql",
               seed="db/seed.sql", ready_path="/health", ready_status=200)
document = dict(format="http-sqlite-1", service=service,
                startup=[["migration", 3000], ["seed", 3000], ["ready", 4000]],
                migration_digests={service["migration"]: sha256((sample / service["migration"]).read_bytes()).hexdigest()},
                seed_digest=sha256((sample / service["seed"]).read_bytes()).hexdigest())
schema = json.loads((api / "schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
validator.validate(document)
assert json.loads((api / "example.json").read_text()) == dict(document=document, digest=digest(document)), "service example"
for name in document:
    bad = document.copy()
    del bad[name]
    assert not validator.is_valid(bad), f"missing {name}"
for key, value in [("format", "http-sqlite-2"), ("startup", []), ("migration_digests", {}), ("host", "/")]:
    assert not validator.is_valid({**document, key: value}), f"invalid service {key}"
for key, value in [("start", ["/bin/sh"]), ("database_env", "LD_PRELOAD"), ("port_env", "DB=1"),
                   ("ready_path", "http://other"), ("ready_status", 600), ("seed", "../other")]:
    assert not validator.is_valid({**document, "service": {**service, key: value}}), f"invalid {key}"


def refused(exception, reason, function, *args):
    try:
        function(*args)
    except exception as error:
        assert str(error) == reason, f"wrong refusal for {reason}"
        return
    except (sqlite3.Error, controller["HTTPException"], controller["ProjectFailure"],
            controller["CapacityError"], RuntimeError) as error:
        raise AssertionError(f"wrong failure class for {reason}") from error
    raise AssertionError(f"accepted {reason}")


# The build helper must require startup after compilation and propagate
# failures. Standalone builds and failed compilation never start a service.
for pin, status, answer in [(digest(document), 0, "readiness"), (None, 0, digest("output")),
                             (digest(document), 1, "failed")]:
    job = dict(argv=["ignored"], root="api", artifact="output", services_digest=pin, service=document)
    check = MagicMock(return_value="readiness")
    build = runpy.run_path(str(helpers / "build.py"))["build"]
    result = "failed" if status else digest("output")
    with patch("subprocess.run"), patch.dict(build.__globals__, check_api=check,
                                             outcome=MagicMock(return_value=result)):
        assert build(job) == answer, "build and startup result"
        assert check.called == bool(pin and not status), "service requires successful build"
        if check.called:
            with patch("os.statvfs", return_value=SimpleNamespace(f_bavail=0)) as space:
                assert build(job) == "scratch", "service filled scratch"
                assert space.call_args == call(Path("/tmp")), "check service scratch"

controller = runpy.run_path(str(api / "service.py"))
run_api = controller["run_api"]
scope = run_api.__globals__
failure = controller["ProjectFailure"]
capacity = controller["CapacityError"]
headers = {"Content-Type": "application/json", "Authorization": "Fixture"}
post = ("POST", "/add", headers, b"item")
with patch.object(Path, "touch") as touch, patch.dict(scope, QUERY="reader"), \
        patch("os.kill") as kill, patch("os.getpid", return_value=2), patch("os.getppid", return_value=1), \
        patch.object(Path, "read_bytes", return_value=b"bwrap\n"), patch("os.listdir", return_value=["1", "2"]), \
        patch("subprocess.Popen") as start, patch("time.sleep") as sleep, \
        patch("signal.setitimer") as timer, patch.dict(os.environ, {"LANG": "C.UTF-8"}, clear=True):
    app = start.return_value.__enter__.return_value
    app.poll.return_value = None
    hooks = MagicMock()
    with patch.dict(scope, apply=hooks.apply, request=hooks.request):
        hooks.request.side_effect = [(503, b""), (200, b""), (201, b"one"), (409, b"two"), (500, b"three")]
        batch = {**document, "migration_digests": {"z.sql": digest("z"), "a.sql": digest("a")}}
        answers = run_api("api", batch, [post, post, ("GET", "/", {}, b"")])
        assert answers == [(201, b"one"), (409, b"two"), (500, b"three")], "ordered replies"
        assert hooks.mock_calls == [
            call.apply("a.sql", digest("a"), "migration", ANY),
            call.apply("z.sql", digest("z"), "migration", ANY),
            call.apply("db/seed.sql", document["seed_digest"], "seed", ANY),
            call.request("GET", "/health", {}, None), call.request("GET", "/health", {}, None),
            call.request(*post), call.request(*post), call.request("GET", "/", {}, b"")], "order and readiness"
        assert touch.call_args == call(exist_ok=False), "fresh database"
        assert sleep.call_count == 1, "readiness retry"
        assert timer.call_args_list == [call(controller["signal"].ITIMER_REAL, value)
                                        for seconds in [3, 3, 2, 2, 1.5, 1.5, 1.5] for value in (seconds, 0)], "stage and request timers"
        assert start.call_count == 1 and start.call_args.args == (service["start"],), "one start"
        launch = start.call_args.kwargs
        assert launch.get("cwd") == Path("/work/api"), "application directory"
        assert launch.get("env") == dict(LANG="C.UTF-8", PORT="8080", DATABASE_PATH="/tmp/service.sqlite3"), "service env"
        assert all(launch.get(fd) == -3 for fd in ("stdin", "stdout", "stderr")), "project streams"
        assert kill.call_args_list == [call(-1, controller["signal"].SIGKILL)], "kill all project processes"
        assert app.wait.call_args == call(timeout=1), "stop before query"
        hooks.request.side_effect = [TimeoutError(), controller["HTTPException"]("bad reply"), (200, b"")]
        try:
            assert run_api("api", document, []) == [], "start after transient errors"
        except (TimeoutError, controller["HTTPException"]) as error:
            raise AssertionError("retry readiness after timeout or malformed response") from error
        assert sleep.call_count == 3, "wait between readiness attempts"
        hooks.request.side_effect = [(200, b""), TimeoutError()]
        refused(failure, "late", run_api, "api", document, [post])
        hooks.request.side_effect = [(200, b""), controller["HTTPException"]("bad response")]
        refused(failure, "response", run_api, "api", document, [post])
        hooks.request.side_effect = [(200, b""), (200, b"")]
        app.poll.side_effect = [None, 1]
        refused(failure, "exited", run_api, "api", document, [post])
        app.poll.side_effect = None
        with patch("time.monotonic", return_value=0) as clock:
            attempts = []

            def advance(seconds):
                assert seconds >= 0, "negative delay after readiness timeout"
                clock.return_value += seconds

            def silent(*_):
                attempts.append(timer.call_args.args[1])
                assert len(attempts) <= 2, "readiness continued after the total deadline"
                advance(attempts[-1])
                if len(attempts) == 2:
                    advance(overrun)
                raise controller["Expired"]

            hooks.request.side_effect = silent
            sleep.side_effect = advance
            for seconds, overrun in [(2, 0.001), (2, 0), (1, 0)]:
                current = deepcopy(document)
                if seconds == 1:
                    current["service"]["readiness"] = dict(attempt_ms=1000, total_ms=2000)
                    current["startup"][2][1] = 2000
                    validator.validate(current)
                attempts.clear()
                clock.return_value = 0
                refused(failure, "readiness", run_api, "api", current, [])
                assert attempts == [seconds, 2 * seconds - (seconds + 0.025)], "clip retries to the readiness deadline"
                assert clock.return_value == seconds * 2 + overrun, "stop at the exact deadline"
            sleep.side_effect = None
        app.poll.return_value = 1
        refused(failure, "exited", run_api, "api", document, [])
        with patch.dict(scope, serve=MagicMock()):
            refused(ValueError, "request count", run_api, "api", document, [post] * 33)
            for bad in [("GET", "bad", {}, b""), ("GET", "/\n", {}, b""), ("POST", "/", {}, b"z" * 65537),
                        ("GET", "/" + "a" * 1024, {}, b""), ("X" * 17, "/", {}, b""),
                        ("GÉT", "/", {}, b""), ("G3T", "/", {}, b"")]:
                refused(ValueError, "request format or size", run_api, "api", document, [bad])
            for bad in [{"x": "a" * 16380}, {"X": "a", "x": "b"}, {"content-length": "42"},
                        {"Transfer-Encoding": "chunked"}, {"bad:": "x"}, {"x": "bad\n"},
                        {str(i): "a" for i in range(33)}]:
                refused(ValueError, "request headers", run_api, "api", document, [("GET", "/", bad, b"")])
            assert not scope["serve"].called, "request validation before launch"
            run_api("api", document, [("POST", "/", {"x": "a" * 16379}, b"x" * 65536)] * 32)
            assert scope["serve"].called, "maximum request"
            with patch.dict(scope, stop=MagicMock(), children=MagicMock(return_value=True)):
                run_api("api", document, [])
                assert scope["stop"].called, "stop remaining build processes"
    with patch("os.listdir", side_effect=[["1", "2", "3"], ["1", "2"]]), patch("time.sleep") as wait:
        controller["stop"]()
        assert wait.called, "allow namespace init to reap workers"
    with patch("os.listdir", return_value=["1", "2", "3"]), patch("time.monotonic", side_effect=[0, 1]):
        refused(RuntimeError, "live descendants", controller["stop"])
    kill.reset_mock()
    for changed in [patch("os.getpid", return_value=3), patch("os.getppid", return_value=2),
                    patch.object(Path, "read_bytes", return_value=b"init\n")]:
        with changed:
            refused(RuntimeError, "unexpected PID namespace", controller["stop"])
    assert not kill.called, "no broadcast outside the private namespace"

with patch.dict(scope, HTTPConnection=MagicMock()) as client:
    reply = client["HTTPConnection"].return_value.getresponse.return_value.__enter__.return_value
    reply.status, reply.length = 500, None
    reply.read.return_value = b"error"
    assert controller["request"](*post) == (500, b"error"), "status is an answer"
    assert client["HTTPConnection"].call_args == call("127.0.0.1", 8080, timeout=None), "loopback with only the outer deadline"
    assert client["HTTPConnection"].return_value.request.call_args == call("POST", "/add", body=b"item", headers=headers), "forward headers"
    assert reply.read.call_args == call(65537), "bounded HTTP read"
    reply.length = 1
    refused(failure, "truncated", controller["request"], *post)
    reply.read.return_value = b"x" * 65537
    refused(failure, "oversize", controller["request"], *post)

# All SQLite operations are mocked here. Exercise real SQL only in the lab.
# Setup also runs on Python 3.10, before the API runtime's extended error codes.
for name, code in dict(ERROR=1, CONSTRAINT=19, INTERRUPT=9, MISMATCH=20, TOOBIG=18,
                       CANTOPEN=14, READONLY=8, NOTADB=26, CORRUPT=11).items():
    if not hasattr(sqlite3, "SQLITE_" + name):
        setattr(sqlite3, "SQLITE_" + name, code)


def apply(data=b"fixture", expected=None):
    with patch.object(Path, "open", return_value=io.BytesIO(data)):
        controller["apply"]("seed", expected or sha256(data).hexdigest(), "seed", 10)


with patch("sqlite3.connect") as connect, patch("sqlite3.complete_statement", return_value=True) as complete:
    db = connect.return_value
    db.in_transaction = False
    refused(RuntimeError, "wrong SQL input", apply, b"other", document["seed_digest"])
    refused(RuntimeError, "wrong SQL input", apply, b"a" * 65537)
    assert not connect.called, "verify SQL bytes before opening database"
    apply()
    assert complete.call_args == call("fixture\n;"), "complete SQL input"
    assert db.executescript.call_args == call("fixture"), "execute the approved SQL"
    assert db.set_progress_handler.called, "interrupt a long SQL statement"
    expired, interval = db.set_progress_handler.call_args.args
    with patch("time.monotonic", side_effect=[9, 10]):
        assert interval == 10000 and not expired() and expired(), "SQL deadline"
    complete.return_value = False
    refused(failure, "seed", apply)
    complete.return_value = True
    db.in_transaction = True
    refused(failure, "seed-transaction", apply)
    db.in_transaction = False
    for code in [1, 1555, 9, 20, 18, 14, 8, 26, 11, 10, 13]:
        error = sqlite3.DatabaseError("fixture")
        error.sqlite_errorcode = code
        db.executescript.side_effect = error
        if code == 13:
            refused(capacity, "sqlite-full", apply)
        elif code == 10:
            refused(sqlite3.DatabaseError, "fixture", apply)
        else:
            refused(failure, "seed", apply)

with patch.dict(scope, run_api=MagicMock(), committed=MagicMock(side_effect=RuntimeError("missing evidence"))):
    refused(RuntimeError, "missing evidence", controller["check_api"], "api", document)
    scope["committed"].side_effect = failure("database")
    assert controller["check_api"]("api", document) == "database", "database failure"
    scope["run_api"].side_effect = failure("exited")
    assert controller["check_api"]("api", document) == "exited", "project failure"
    assert scope["committed"].call_count == 2, "do not query after failed start"
    scope["run_api"].side_effect = capacity("sqlite-full")
    try:
        assert controller["check_api"]("api", document) == "sqlite-full", "report storage limit"
    except capacity as error:
        raise AssertionError("lost storage limit") from error

with patch.dict(scope, QUERY="reader", children=MagicMock(return_value=False)), patch("subprocess.run") as child:
    child.return_value.stdout = b"[[10]]"
    assert controller["committed"]("query") == [[10]], "query result"
    scope["children"].return_value = True
    refused(RuntimeError, "query before teardown", controller["committed"], "query")
    scope["children"].return_value = False
    assert child.call_args.args[0][1:] == ["-I", "-S", "-c", "reader", controller["COUNT"]], "separate query process"
    assert child.call_args.kwargs["input"] == b"query" and child.call_args.kwargs["check"], "checked query"
    assert child.call_args.kwargs.get("timeout") == 2, "reader deadline"
    for reason in ["scratch", "sqlite-full"]:
        child.return_value.stdout = json.dumps(reason)
        refused(capacity, reason, controller["committed"], "query")
    for reason in ["database", "query", "query-size", "query-columns", "query-rows", "query-value"]:
        child.return_value.stdout = json.dumps(reason)
        refused(failure, reason, controller["committed"], "query")
    child.return_value.stdout = b'"query-format"'
    try:
        controller["committed"]("query")
    except ValueError as error:
        assert "3.53.2" in str(error), "missing SQLite version"
    except (RuntimeError, failure) as error:
        raise AssertionError("formatting needs a compatible reader") from error
    else:
        raise AssertionError("accepted unsafe formatting")
    child.return_value.stdout = b'"query-quotes"'
    refused(ValueError, "No double quotes in the supplied SELECT, even in text or comments. "
            "Use [order] for names, single quotes for text and char(34) for the character itself.",
            controller["committed"], 'SELECT "name"')
    child.return_value.stdout = "{}"
    refused(RuntimeError, "missing query evidence", controller["committed"], "query")
    child.return_value.stdout = "[]"
    refused(ValueError, "query limit", controller["committed"], "q" * 4097)

with patch("sqlite3.connect") as connect, patch("sys.stdin", io.StringIO("query")), patch("sys.stdout", io.StringIO()), \
        patch("sqlite3.SQLITE_LIMIT_LENGTH", 0, create=True), patch.object(Path, "lstat") as info, \
        patch("sqlite3.sqlite_version_info", (3, 53, 2)), \
        patch("tempfile.TemporaryDirectory") as folder, patch("shutil.copyfile") as copy:
    folder.return_value.__enter__.return_value = "/tmp/reader"
    target = "/tmp/reader/copy.sqlite3"
    regular = SimpleNamespace(st_mode=0o100600, st_size=1024)
    info.return_value = regular
    recovery, db = MagicMock(), MagicMock()
    connect.side_effect = lambda path, uri: recovery if path.endswith("mode=rw") else db
    cursor = db.execute.return_value
    cursor.description = ["value"]
    cursor.fetchmany.return_value = [(10,)]
    reader = runpy.run_path(str(api / "query.py"), run_name="__main__")
    assert folder.call_args == call(dir="/tmp"), "private scratch"
    assert copy.call_args_list == [call(Path("/tmp/service.sqlite3" + suffix), target + suffix)
                                   for suffix in ("", "-journal", "-wal")], "recovery files"
    assert connect.call_args_list == [call("file:" + target + "?mode=rw", uri=True),
                                      call("file:" + target + "?mode=ro", uri=True)], "recover then reopen read-only"
    assert recovery.execute.call_args_list == [call("PRAGMA trusted_schema=OFF"),
                                                call("SELECT count(*) FROM sqlite_schema")], "recover copy only"
    assert recovery.close.called, "close recovered copy"
    for path in range(4):
        info.side_effect = [regular] * path + [SimpleNamespace(st_mode=0o120777, st_size=1024)] + [regular] * (3 - path)
        assert not reader["snapshot"](target), "links in database, journal, WAL or SHM"
    info.side_effect = FileNotFoundError
    assert not reader["snapshot"](target), "missing database"
    info.side_effect = [regular, FileNotFoundError, FileNotFoundError, FileNotFoundError]
    assert reader["snapshot"](target), "no journal"
    info.side_effect = None
    info.return_value = SimpleNamespace(st_mode=0o100000, st_size=1024)
    assert reader["query"]("query") == '"database"', "unreadable database"
    info.return_value = SimpleNamespace(st_mode=0o100600, st_size=0)
    assert reader["query"]("query") == '"database"', "short database"
    info.return_value = regular
    assert db.execute.call_args_list == [call("PRAGMA trusted_schema=OFF"), call("PRAGMA query_only=ON"),
                                         call("query")], "read-only query"
    assert db.setlimit.call_args_list == [call(0, 65536)], "SQLite limits"
    sql = reader["sqlite3"]
    assert db.set_authorizer.called, "missing authorizer"
    authorize = db.set_authorizer.call_args.args[0]
    for action in [sql.SQLITE_SELECT, sql.SQLITE_READ, sql.SQLITE_FUNCTION]:
        assert authorize(action) == sql.SQLITE_OK, "safe query"
    for action in [sql.SQLITE_ATTACH, sql.SQLITE_DELETE, sql.SQLITE_PRAGMA, sql.SQLITE_RECURSIVE]:
        assert authorize(action) == sql.SQLITE_DENY, "unsafe query"
    assert cursor.fetchmany.call_args == call(17), "bounded row count"
    # Every call that SQLite accepts has to be found. Other matches only refuse.
    for text, found in [
        ("SELECT printf('%s', 1)", True),
        ("SELECT 1,FoRmAt\t\n('%s', 1)", True),
        ("SELECT [printf](1)", True),
        ('CREATE VIEW v AS SELECT "format" (1)', True),
        ("SELECT `printf`(1)", True),
        ("SELECT printf -- first (\n -- second\n (1)", True),
        ("SELECT [format]\n/*\n*/ (1) /* b */", True),
        ("SELECT\ufeffformat\n\ufeff(1)", True),
        ("SELECT format, printf(1)", True),
        ("SELECT 'format(-1)'", True),
        ("CREATE TABLE format (id)", True),
        ("SELECT format /* kind */ FROM labels", True),
        ("SELECT format, [printf] FROM labels WHERE (1)", False),
        ("SELECT information(1), [format] - 1, format / 2 FROM labels", False),
        ("SELECT sprintf(1), my_format(1), $printf(1), format_date(1)", False),
        ("SELECT count(*) FROM awards", False),
    ]:
        assert reader["formats"](text.encode()) == found, "formatter call in " + ascii(text)
    # A virtual table can name a function without calling it.
    for text, found in [
        ("CREATE VIRTUAL TABLE t USING fts4(body, uncompress=printf)", True),
        ("create/**/Virtual\ntable t using fts4(body, uncompress='FORMAT')", True),
        ("CREATE VIRTUAL TABLE t USING fts4(body, uncompress=[printf])", True),
        ("CREATE VIRTUAL TABLE t USING fts4(format)", True),
        ("CREATE VIRTUAL TABLE t USING fts4(information, format_date, sprintf)", False),
        ("CREATE TABLE t(format, body)", False),
    ]:
        assert reader["formats"](text.encode(), True) == found, "formatter option in " + ascii(text)
    schema = "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL"
    table, view = b"CREATE TABLE labels(format)", b"CREATE VIEW label AS SELECT printf('%s', 'ok')"
    for version, old in [((3, 53, 1), True), ((3, 53, 2), False)]:
        for text, stored, risky in [
            ("query", [table], False),
            ("query", [table, view], True),
            ("query", [table, b"CREATE VIRTUAL TABLE t USING fts4(body, uncompress=printf)"], True),
            ("SELECT format('%s', 'ok')", [table], True),
        ]:
            db.reset_mock()
            db.text_factory = None

            def execute(statement):
                if statement != schema:
                    return cursor
                assert db.text_factory is bytes, "read the schema without decoding it"
                assert db.setlimit.called and db.set_authorizer.called, "same limits for the schema"
                return [(row,) for row in stored]

            db.execute.side_effect = execute
            with patch.object(sql, "sqlite_version_info", version):
                answer = reader["rows"](db, text)
            blocked = old and risky
            assert answer == ('"query-format"' if blocked else "[[10]]"), "SQLite formatter limit"
            assert (call(schema) in db.execute.call_args_list) == old, "inspect the schema on older SQLite"
            assert (call(text) in db.execute.call_args_list) != blocked, "refuse before execution"
    # Preparation's own query is exempt, but only byte for byte.
    count, stored = controller["COUNT"], [view]
    with patch.object(sql, "sqlite_version_info", (3, 53, 1)):
        for text in [count, count + " ", count.lower(), count[:-1]]:
            with patch("sys.stdin", io.StringIO(text)), patch("sys.stdout", io.StringIO()) as answer, \
                    patch("sys.argv", ["reader", count]):
                runpy.run_path(str(api / "query.py"), run_name="__main__")
            assert answer.getvalue() == ("[[10]]" if text == count else '"query-format"'), "exempt query"
        assert reader["query"](count) == '"query-format"', "no exemption without the controller"
    connect.reset_mock()
    db.execute.side_effect = None
    for quoted in ('SELECT "order" FROM awards', "SELECT '\"'", 'SELECT 1 /* " */'):
        assert reader["query"](quoted) == '"query-quotes"', "double quote in supplied SELECT"
    assert not connect.called, "reject double quotes before database recovery"
    assert reader["query"]("SELECT [order] FROM awards") == "[[10]]", "bracketed identifiers"
    cursor.description = ["field"] * 17
    assert reader["rows"](db, "query") == '"query-columns"', "column limit"
    cursor.description = ["field"]
    cursor.fetchmany.return_value = [(0,)] * 17
    assert reader["rows"](db, "query") == '"query-rows"', "row limit"
    cursor.fetchmany.return_value = [("x" * 65530,)]
    assert len(reader["rows"](db, "query")) == 65536, "answer boundary"
    cursor.fetchmany.return_value = [("x" * 65531,)]
    assert reader["rows"](db, "query") == '"query-size"', "answer limit"
    for invalid in [float("nan"), b"blob"]:
        cursor.fetchmany.return_value = [(invalid,)]
        assert reader["rows"](db, "query") == '"query-value"', "non-JSON output"
    def checked_query():
        try:
            return json.loads(reader["query"]("query"))
        except (OSError, sql.Error, UnicodeDecodeError) as error:
            raise AssertionError("unclassified database failure") from error

    copy.side_effect = OSError(errno.ENOSPC, "full")
    assert checked_query() == "scratch", "no space to copy the database"
    copy.side_effect = PermissionError(errno.EACCES, "project changed scratch permissions")
    assert checked_query() == "database", "inaccessible scratch database"
    copy.side_effect = OSError(errno.EIO, "broken")
    refused(OSError, str(copy.side_effect), reader["query"], "query")
    copy.side_effect = None
    assert db.text_factory(b"abc") == "abc", "decode text"
    cursor.fetchmany.side_effect = lambda _: [(db.text_factory(b"\xff"),)]
    assert checked_query() == "query-value", "undecodable text"
    cursor.fetchmany.side_effect = None
    error = sql.DatabaseError("missing column")
    error.sqlite_errorcode = sql.SQLITE_ERROR
    recovery.execute.side_effect = error
    refused(sql.Error, "missing column", reader["query"], "query")
    recovery.execute.side_effect = None
    db.execute.side_effect = error
    refused(sql.Error, "missing column", reader["query"], "query")
    db.execute.side_effect = [None, None, error]
    assert checked_query() == "query", "missing column or table after recovery"
    error.sqlite_errorcode = 257  # SQLITE_ERROR_MISSING_COLLSEQ
    db.execute.side_effect = [None, None, error]
    assert checked_query() == "query", "extended query error"
    error.sqlite_errorcode = sql.SQLITE_IOERR
    db.execute.side_effect = [None, None, error]
    refused(sql.Error, "missing column", reader["query"], "query")
    for code, expected in [(11, "database"), (26, "database"), (14, "database"), (18, "query-size"),
                           (13, "sqlite-full"), (267, "database")]:  # SQLITE_CORRUPT_VTAB
        error = sql.DatabaseError()
        error.sqlite_errorcode = code
        db.execute.side_effect = error
        assert checked_query() == expected, "database failure classification"
print("HTTP service settings, startup, bounded replies and read-only query checks passed.")
