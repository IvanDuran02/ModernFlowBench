#!/usr/bin/env python3
"""Give the suite commands and plan good and bad input for a synthetic library.

The saved environment is written here, independently of the prepare command.
Nothing is built, so no sandbox or toolchain is needed. Validate, freeze and
plan only refuse here. check-prepare-command.py --lab runs the whole sequence."""
import copy
from hashlib import sha256
import json
import os
from pathlib import Path
import pty
import re
import select
import subprocess
import sys
import tempfile
import time

from jsonschema import Draft202012Validator as Validator
from referencing import Registry, Resource

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
suite, commands = ROOT / "crates/bench-core/src/suite", ROOT / "crates/bench-cli/src/commands"


def load(path):
    return json.loads(path.read_text())


def compact(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()


def digest(data):
    return sha256(data if isinstance(data, bytes) else compact(data)).hexdigest()


# The format of the file that people write.
example = load(suite / "authored.example.json")
registry = Registry().with_resource("schema.json", Resource.from_contents(load(suite / "schema.json")))
schema = load(suite / "authored.schema.json")
Validator.check_schema(schema)
authored = Validator(schema, registry=registry)
authored.validate(example)


def changed(*path, value=None, drop=False):
    """The example with one field set or left out."""
    data = copy.deepcopy(example)
    *parents, name = path
    place = data
    for step in parents:
        place = place[step]
    if drop:
        del place[name]
    else:
        place[name] = value
    return data


CASE = ("cases", 0)
for path in [("format",), ("verifier",), ("verifier", "probe"), ("verifier", "question_timeout_seconds"),
             *[(*CASE, name) for name in example["cases"][0]]]:
    assert not authored.is_valid(changed(*path, drop=True)), f"{path} can be left out"
for path, value in [(("verifier", "memory_mib"), 63), (("verifier", "timeout_seconds"), 0), (("verifier", "limits"), {}),
                    (("verifier", "project_tests"), None), ((*CASE, "regression"), None), ((*CASE, "canary"), "secret"),
                    ((*CASE, "prompt"), ""), ((*CASE, "protected"), ["../other"]), ((*CASE, "task_id"), "No Name")]:
    assert not authored.is_valid(changed(*path, value=value)), f"{path} accepts {value}"
for path, value in [(("verifier", "probe"), {"rust_source": "fn main() {}"}), (("verifier", "memory_mib"), 1024),
                    (("verifier", "project_tests"), {"target": "prices", "names": ["small"]})]:
    authored.validate(changed(*path, value=value))

validators = {}
IDS = dict(environment_id="environment_" + "b" * 32, validation_ids=["validation1_" + "d" * 32])
ROW = dict(candidate_id="candidate1_" + "c" * 32, reason="unstable")
TIGHT = dict(candidate_id="candidate1_" + "c" * 32, kind="build", took_ms=900, limit_seconds=2, better_seconds=3)
for step, changes in dict(
    build=[dict(next=[]), dict(faults=[{"reason": "leak"}]), dict(refs={"candidate_ids": ["candidate1_" + "c" * 32]}),
           dict(refs={"environment_id": IDS["environment_id"]}), dict(exit_code=3)],
    validate=[dict(next=[]), dict(cases=[]), dict(cases=[ROW]), dict(refs={}), dict(refs=dict(IDS, suite_id="suite_1")),
              dict(rejected=[dict(ROW, task="price_cap")]), dict(rejected=[dict(ROW, reason="Not good")]),
              dict(tight=[dict(TIGHT, task="price_cap")]), dict(tight=[dict(TIGHT, kind="run")]), dict(tight=[dict(TIGHT, took_ms=0.4)])],
    freeze=[dict(next=["freeze_suite"]), dict(tight=[]), dict(refs=IDS), dict(exit_code=3), dict(rejected=[dict(ROW, detail="secret")])],
).items():
    schema = load(commands / f"suite-{step}-result.schema.json")
    Validator.check_schema(schema)
    validators[step] = Validator(schema)
    result = load(commands / f"suite-{step}-result.example.json")
    validators[step].validate(result)
    common = [dict(schema_version="1.0"), dict(command="prepare"), dict(files=["report.json"]), dict(path="/home")]
    for change in common + changes:
        assert not validators[step].is_valid({**result, **change}), f"the result of {step} accepts {change}"
    for name in ["refs", "next", "message"] + ([] if step == "build" else ["cases", "rejected"]) + (["tight"] if step == "validate" else []):
        assert not validators[step].is_valid({k: v for k, v in result.items() if k != name}), f"{step} without {name}"
refusal = dict(load(commands / "suite-validate-result.example.json"), exit_code=3, reason="incomplete", refs={}, next=[])
del refusal["cases"], refusal["tight"]
validators["validate"].validate(refusal)
for change in [dict(reason="config"), dict(reason="ok"), dict(refs=IDS), dict(next=["freeze_suite"])]:
    assert not validators["validate"].is_valid({**refusal, **change}), f"a refusal accepts {change}"

# Only a person can lock a plan, so its result is always a refusal.
schema = load(commands / "plan-result.schema.json")
Validator.check_schema(schema)
validators["plan"] = Validator(schema)
refusal = load(commands / "plan-result.example.json")
validators["plan"].validate(refusal)
FAULT = dict(file="agent", reason="model")
for change in [dict(exit_code=0, reason="ok"), dict(refs={"plan_id": "plan_" + "d" * 32}), dict(next=[]), dict(reason="incomplete"),
               dict(faults=[]), dict(faults=[FAULT, FAULT]), dict(faults=[dict(FAULT, detail="secret")]),
               dict(faults=[dict(FAULT, file="cases")]), dict(command="run"), dict(schema_version="1.0")]:
    assert not validators["plan"].is_valid({**refusal, **change}), f"the result of plan accepts {change}"
alone = dict(refusal, reason="approval_required", next=["authorize"])
assert not validators["plan"].is_valid(alone), "a question has no faults"
validators["plan"].validate({name: value for name, value in alone.items() if name != "faults"})

# Run and resume share one result. A refusal and an open run look different.
schema = load(commands / "run-result.schema.json")
Validator.check_schema(schema)
validators["run"] = validators["resume"] = Validator(schema)
halted = load(commands / "run-result.example.json")
done = dict(halted, exit_code=0, reason="ok", next=["inspect_report"])
no = dict({name: value for name, value in halted.items() if name != "progress"}, exit_code=2, reason="approval_required", refs={}, next=["authorize"])
for fine in [halted, done, dict(done, exit_code=1, reason="regression"), dict(done, exit_code=3, reason="incomplete"), no, dict(no, refs={"run_id": halted["refs"]["run_id"]}),
             dict(no, exit_code=3, reason="incomplete", next=[]), dict(no, exit_code=4, reason="internal", next=[]), dict(halted, exit_code=4, reason="internal", next=[]),
             dict(halted, reason="busy", progress={"places": 30})]:
    validators["run"].validate(fine)
for change in [dict(done, exit_code=1), dict(done, reason="regression"), dict(done, next=["resume"]), dict(done, refs={}), dict(halted, exit_code=2),
               dict(no, progress=halted["progress"]), dict(no, reason="provider"), dict(no, next=["resume"]), dict(halted, verdicts=[]), dict(halted, command="plan"),
               dict(done, progress={"places": 30}), dict(halted, progress={"places": 30, "graded": 1}),
               dict(halted, progress={"places": 0, "launched": 0, "graded": 0}), dict(halted, files=["report.json"])]:
    assert not validators["run"].is_valid(change), f"the result of run accepts {change}"

if len(sys.argv) > 1:
    bench = Path(sys.argv[1]).resolve()
else:
    subprocess.run(["cargo", "build", "--offline", "--locked", "--bin", "bench"], cwd=ROOT, check=True)
    bench = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "debug/bench").resolve()

with tempfile.TemporaryDirectory() as folder:
    tmp = Path(folder)
    home, project, cases = tmp / "modernflowbench", tmp / "source", tmp / "cases.json"
    env = {"XDG_STATE_HOME": folder, "PATH": ""}
    (project / "src").mkdir(parents=True)
    (project / "Cargo.toml").write_text('[package]\nname = "prices"\nversion = "0.1.0"\nedition = "2024"\n')
    (project / "Cargo.lock").write_text('version = 4\n\n[[package]]\nname = "prices"\nversion = "0.1.0"\n')
    library = project / "src/lib.rs"
    library.write_text("pub fn cost(n: usize) -> usize {\n    n * 7\n}\n")
    assert library.read_text() != example["cases"][0]["reference"]["src/lib.rs"]["data"], "each edit has to change it"

    def discover():
        out = subprocess.run([bench, "--ci", "--format", "json", "discover", "--repo", project, "--working-tree"],
                             env=env, capture_output=True, timeout=60)
        assert out.returncode == 0, out
        return json.loads(out.stdout)["refs"]["inventory_id"]

    def store(name, record):
        path = home / f"stage_{name}.json"
        path.write_bytes(compact(dict(record=record, digest=digest(record))))
        path.chmod(0o600)

    def prepare(number, program=None, toolchain=None, **change):
        """What bench prepare saves for the library or this program, without building it."""
        inventory = discover()
        manifest = (home / inventory / "manifest.json").read_bytes()
        snapshot = load(home / inventory / "inventory.json")["snapshot_digest"]
        prepared = load(suite / "prepared/example.json")["record"]
        prepared.update(manifest_digest=digest(manifest), snapshot_digest=snapshot,
                        lockfiles={"Cargo.lock": digest((project / "Cargo.lock").read_bytes())})
        prepared["recipe"].update(
            argv=["/tools/bin/cargo", "build", "--frozen", *(["--bin", program] if program else ["--lib"]),
                  "--config", "profile.dev.incremental=false", "--config",
                  'target.x86_64-unknown-linux-gnu.linker="/usr/bin/gcc"', "--jobs", "1", "--target-dir", "/tmp/out",
                  "--config", 'build.build-dir="/tmp/out"'],
            artifact="debug/" + (program or "libprices.rlib"))
        prepared["tools"].update({tool: prepared["tools"]["/tools/bin/cargo"]
                                  for tool in ["/tools/bin/rustc", "/tools/bin/rustdoc", "/usr/bin/gcc"]})
        service = change.pop("service", None)
        if service:
            prepared["recipe"]["services_digest"] = digest(service)
        if change.pop("packages", False):
            prepared["recipe"]["packages_digest"] = "c" * 64
        for tool in change.pop("without", []):
            del prepared["tools"][f"/tools/bin/{tool}"]
        prepared["recipe"].update(change.pop("recipe", {}))
        prepared.update(change)
        name = "environment_" + format(number, "032x")
        store(name, dict(format="environment-stage-1", id=name, inventory_id=inventory, prepared_digest=digest(prepared),
                         prepared=prepared, service=service, toolchain=toolchain, artifact_digest="a" * 64))
        return name

    def snapshot():
        return {path.name: path.read_bytes() for path in home.rglob("*") if path.is_file()}

    def public(output):
        """Neither the project's path nor anything that the author wrote."""
        for private in [folder, "src/lib.rs", "tenth unit", "mfb-canary-", "free_tenth"]:
            assert private.encode() not in output, f"{private} is in a log"

    def log(*args, options=("--ci",)):
        out = subprocess.run([bench, *options, "suite", "build", *args], env=env, cwd=tmp, stdin=subprocess.DEVNULL,
                             capture_output=True, timeout=30)
        public(out.stdout + out.stderr)
        return out

    def call(*args, code=2, reason, step="build"):
        before = snapshot()
        try:
            command = [step] if step in ("plan", "run", "resume") else ["suite", step]
            out = subprocess.run([bench, "--ci", "--format", "json", *command, *args], env=env, cwd=tmp,
                                 stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
        except subprocess.TimeoutExpired:
            raise AssertionError(f"still waiting: {args}") from None
        assert out.returncode == code, (out.returncode, out.stdout, out.stderr)
        data = json.loads(out.stdout)
        validators[step].validate(data)
        assert (data["exit_code"], data["reason"]) == (code, reason), data
        public(out.stdout + out.stderr)
        if code:
            assert snapshot() == before, "a refused command wrote something"
        return data

    def refused(data, *faults, text=None):
        cases.write_text(text or json.dumps(data))
        found = call(*use, reason="config")["faults"]
        assert found == [dict(case=n, reason=why) if n else dict(reason=why) for n, why in faults], found
        # The same without JSON, as in a log of CI.
        out = log(*use)
        expected = [f"  Case {n}: {why}" if n else f"  The file: {why}" for n, why in faults[:20]]
        assert out.returncode == 2 and out.stderr.decode().splitlines()[1:len(expected) + 1] == expected, out

    def person(*args, options=(), piped=False, step="build"):
        """What the author sees in a terminal of their own, and what goes to a pipe."""
        master, slave = pty.openpty()
        try:
            child = subprocess.Popen([bench, *options, "suite", step, *args], env=env, cwd=tmp, stdin=slave,
                                     stdout=subprocess.PIPE if piped else slave, stderr=slave)
            screen, limit = b"", time.monotonic() + 60
            while time.monotonic() < limit:
                if select.select([master], [], [], 0.05)[0]:
                    screen += os.read(master, 65536)
                elif child.poll() is not None:
                    out = child.stdout.read().decode() if piped else ""
                    return child.returncode, screen.decode().replace("\r\n", "\n"), out
            raise AssertionError("still running")
        finally:
            os.close(master)
            os.close(slave)

    environment = prepare(1)
    use = ["--environment", environment, "--cases", str(cases)]
    cases.write_text(json.dumps(example, indent=2))
    for wrong in [[], use[:2], use[2:], use * 2, [*use, "--yes", "y"], [*use[:3], ""], ["--environment", "x", *use[2:]],
                  ["--environment", "environment_x", *use[2:]]]:
        assert call(*wrong, reason="usage")["refs"] == {}, "use of an invalid argument"
    call(*use[:2], "--history", reason="unsupported")
    missing = ["--environment", "environment_" + "f" * 32, *use[2:]]
    assert call(*missing, reason="invalid_artifact")["refs"] == {}, "no reference"

    # Good cases, saved exactly as written.
    data = call(*use, code=0, reason="ok")
    ids = data["refs"]["candidate_ids"]
    sets = {re.fullmatch(rf"candidate{n}_([0-9a-f]{{32}})", name)[1] for n, name in enumerate(ids, 1)}
    assert len(ids) == 2 and len(sets) == 1, ids
    [name] = sets
    saved = load(home / f"stage_cases_{name}.json")
    record = dict(format="cases-stage-1", id=f"cases_{name}", environment_id=environment, cases=example)
    assert saved == dict(record=record, digest=digest(record)), "the saved file is another one"
    assert (home / f"stage_cases_{name}.json").stat().st_mode & 0o777 == 0o600, "the answers are private"
    code, screen, _ = person(*use)
    assert code == 0 and re.search(r"^Candidate   candidate2_[0-9a-f]{32}   price_cap$", screen, re.M), screen
    assert "nothing shows yet that they work" in screen and ids[0] not in screen, "each import is a new set"
    printed = re.findall(r"^Candidate   (\S+)", screen, re.M)
    command = "bench suite validate" + "".join(f" --candidate {name}" for name in printed)
    assert screen.splitlines()[-1] == f"Next        {command}", screen

    # Without --ci as well, a file, a pipe or a log gets no names.
    code, screen, out = person(*use, piped=True)
    assert (code, screen) == (0, ""), screen
    for text in [out, person(*use, options=["--ci"])[1], *(log(*use, options=options).stdout.decode() for options in [["--ci"], []])]:
        assert re.search(r"^Candidate   candidate1_[0-9a-f]{32}$", text, re.M), text
        public(text.encode())

    # Every case has its fault, and only the author sees what the file says.
    bad = changed(*CASE, "prompt", value="")
    del bad["cases"][1]["canary"]
    refused(bad, (1, "prompt"), (2, "canary"))
    code, screen, _ = person(*use)
    assert code == 2 and "Case 1, free_tenth\n" in screen and "Change the points above" in screen, screen
    code, screen, _ = person(*use, options=["--ci"])
    assert code == 2 and "Case 1: prompt" in screen, screen
    public(screen.encode())
    found = [re.findall(r'"canary": "(mfb-canary-[0-9a-f]{32})"', person(*use)[1]) for _ in range(2)]
    assert [len(markers) for markers in found] == [1, 1], found
    first, second = (markers[0] for markers in found)
    assert first != second, "each marker is new"
    bad = changed(*CASE, "canary", value=first)
    bad["cases"][0]["prompt"] = f"Look for {example['cases'][1]['canary']}"
    refused(bad, (1, "leak"))
    # A copy of a file with an escaped marker could not be found in the project.
    marker = example["cases"][1]["canary"]
    refused(None, (2, "canary"), text=json.dumps(example).replace(marker, marker.replace("-", "\\u002d")))
    assert "Case 2, price_cap\n    the marker is not" in person(*use)[1], "name the escape"
    refused(changed(*CASE, "checks", 0, "expected", drop=True), (1, "format"))
    code, screen, _ = person(*use)
    assert "checks, number 1: missing field `expected`" in screen, screen
    refused(changed(*CASE, "promt\x1b[2J", value=1), (1, "format"))
    code, screen, _ = person(*use)
    assert "promt\\u{1b}[2J" in screen and "\x1b" not in screen, "the file cannot control the terminal"
    refused(changed(*CASE, "task_id", value="name\x1b[2J"), (1, "format"))
    code, screen, _ = person(*use)
    assert "Case 1, name\\u{1b}[2J\n" in screen and "\x1b" not in screen, "a name cannot control the terminal"
    for path, value, *faults in [
        (("format",), "authored-cases-2", (0, "format")),
        (("cases",), [], (0, "limit")),
        ((*CASE, "canary"), example["cases"][1]["canary"], (2, "duplicate")),
        ((*CASE, "regression_checks"), [], (1, "checks")),
        ((*CASE, "protected"), ["src/"], (1, "protected_path")),
        ((*CASE, "alternative"), example["cases"][0]["reference"], (1, "redundant_edit")),
        ((*CASE, "partial"), {"../lib.rs": example["cases"][0]["partial"]["src/lib.rs"]}, (1, "path")),
        ((*CASE, "partial"), {"src/none.rs": None}, (1, "redundant_edit")),
        (("verifier", "probe"), "executable", (0, "probe")),
        (("verifier", "probe"), {"rust_function": "cost()"}, (0, "probe")),
        (("verifier", "probe"), {"rust_source": "fn main() {}"}, (0, "probe")),
        (("verifier", "memory_mib"), 32, (0, "verifier")),
        (("verifier", "project_tests"), {"target": "prices", "names": ["small"]}, (1, "project_tests"), (2, "project_tests")),
        (("verifier", "project_tests"), {"target": "-x", "names": ["small"]}, (0, "project_tests")),
    ]:
        refused(changed(*path, value=value), *faults)
    bad = changed("verifier", "probe", value="executable")
    del bad["cases"][1]["prompt"]
    first = example["cases"][0]["canary"]
    escaped = json.dumps(bad).replace(first, first.replace("-", "\\u002d"))
    refused(None, (0, "probe"), (1, "canary"), (2, "format"), text=escaped)
    # A case that nobody can read says nothing about the number of cases.
    bad = changed("cases", value=[dict(example["cases"][0], prompt=1)])
    refused(bad, (1, "format"))
    out = log(*use, options=[])
    assert out.returncode == 2 and b"  Case 1: format" in out.stderr, "nobody watches, even without --ci"
    # Every copy is named at once, next to other faults.
    names = [f"mfb-canary-{n:032x}" for n in range(5)]
    first, second = example["cases"]
    bad = changed("cases", value=[dict(first, canary=names[0]), dict(second, canary=names[1]),
                                  dict(first, canary=names[2]), dict(second, canary=names[3], task_id="other", prompt=""),
                                  dict(second, canary=names[4])])
    refused(bad, (3, "duplicate"), (4, "prompt"), (5, "duplicate"))
    many = changed("cases", value=[dict(example["cases"][0], prompt="")] * 25)
    refused(many, *((n, "prompt") for n in range(1, 26)))
    screen = person(*use)[1]
    assert screen.count("  Case ") == 20 and "  and 5 more\n" in screen, screen
    cases.write_text('{\n"format" 1}')
    assert "expected `:` at line 2 column 10" in person(*use)[1], "name the line"

    cases.write_text(json.dumps(example) + " " * (32 << 20))
    assert call(*use, reason="config")["faults"] == [dict(reason="limit")], "only a part of the file was read"

    # A worker must not find the answers.
    cases.write_text(json.dumps(example))
    inside = project / "target/cases.json"
    inside.parent.mkdir()
    inside.write_text(json.dumps(example))
    (tmp / "link.json").symlink_to(inside)
    for path in [inside, tmp / "link.json", project / "../source/target/cases.json"]:
        assert "inside the project" in call(*use[:3], str(path), reason="config")["message"], path
    os.mkfifo(tmp / "pipe")
    for path in [tmp / "pipe", tmp / "none", tmp]:
        assert "regular file" in call(*use[:3], str(path), reason="config")["message"], path
    inside.unlink()
    inside.parent.rmdir()
    (project / "notes.json").write_text(json.dumps(dict(example, verifier="changed")))
    message = call(*use, reason="config")["message"]
    assert "changed after discovery" in message, message
    copied = ["--environment", prepare(2), *use[2:]]
    found = call(*copied, reason="config")["faults"]
    assert found == [dict(case=1, reason="leak"), dict(case=2, reason="leak")], found
    assert "notes.json in the project contains this marker" in person(*copied)[1], "name the copy"
    (project / "notes.json").unlink()
    call(*use, code=0, reason="ok")

    # An environment that cannot be used says what to do.
    for number, options, reason, text in [
        (3, dict(program="prices"), "config", "The cases file needs changes"),
        (4, dict(service={"format": "http-sqlite-1"}), "unsupported", "only grade Rust projects"),
        (5, dict(packages=True), "config", "private copy of the project's registry packages is gone"),
        (6, dict(without=["rustdoc"]), "config", "prepared without rustdoc"),
        (7, dict(lockfiles={"Cargo.lock": "b" * 64}), "config", "Prepare it again."),
        # The probe does not fit this build either. Changing it would not help.
        (9, dict(recipe=dict(argv=["/tools/bin/rustc", "src/lib.rs"])), "config", "Run bench prepare for the project again"),
    ]:
        other = ["--environment", prepare(number, **options), *use[2:]]
        data = call(*other, reason=reason)
        assert text in data["message"], data
        if number > 3:
            seen = person(*other)[1]
            assert "faults" not in data and "The file" not in seen, "the cases are not at fault"
            assert ("bench prepare --inventory inventory_" in seen) == (number == 5), "name the command that brings packages back"
        else:
            assert data["faults"] == [dict(reason="probe")], data
            assert "This environment builds a program." in person(*other)[1], "say which probe fits"

    # Validate and freeze. They never run anything here, because no tool is the prepared one.
    def flags(kind, *names):
        return [part for name in names for part in (f"--{kind}", name)]

    absent = "f" * 32
    for step, kind in [("validate", "candidate"), ("freeze", "validation")]:
        one, two = (f"{kind}{n}_{absent}" for n in [1, 2])
        for wrong in [[], [f"--{kind}"], flags(kind, one, one), flags(kind, one) + ["--yes", "y"], flags("suite", one),
                      *(flags(kind, name) for name in [f"{kind}_{absent}", f"{kind}0_{absent}", f"{kind}01_{absent}",
                                                       f"{kind}+1_{absent}", f"{kind}1_{absent[1:]}", f"../{one}"])]:
            assert call(*wrong, step=step, reason="usage")["refs"] == {}, "use of an invalid argument"
        message = call(*flags(kind, one, two), step=step, reason="invalid_artifact")["message"]
        assert ("bench suite build" if step == "validate" else "bench suite validate") in message, message
    # Plan. Without a frozen suite it reads no other file.
    plan = ["--suite", f"suite_{absent}", "--agent", "agent.json", "--setup", "setup.json"]
    for wrong in [[], plan[:4], plan[2:], plan + plan[:2], [*plan, "--yes", "y"], [*plan[:5], ""], ["--suite", absent, *plan[2:]],
                  ["--suite", f"suite_{absent[1:]}", *plan[2:]],
                  *([*plan, "--profiles", names] for names in ["ordinary", "bare,current", "ordinary,ordinary", "ordinary,best", "ordinary,"]),
                  *([*plan, flag, number] for flag, number in [("--repetitions", "0"), ("--repetitions", "101"), ("--repetitions", "x")])]:
        call(*wrong, step="plan", reason="usage")
    for seconds in ["0", "85741", "x"]:
        message = call(*plan, "--timeout-seconds", seconds, step="plan", reason="usage")["message"]
        assert "85740" in message, message
    for flag in ["--config", "--max-workers", "--max-spend-usd-micros", "--fail-on-new-regression"]:
        call(*plan, flag, "1", step="plan", reason="unsupported")
    for more in [[], ["--profiles", "current,ordinary", "--repetitions", "100", "--timeout-seconds", "85740"]]:
        message = call(*plan, *more, step="plan", reason="invalid_artifact")["message"]
        assert "bench suite freeze" in message, message
    # An unknown plan or run is refused before any question.
    for step, kind in [("run", "plan"), ("resume", "run")]:
        given = [f"--{kind}", f"{kind}_" + "c" * 32]
        message = call(*given, step=step, reason="invalid_artifact")["message"]
        assert "no plan or no run with this ID" in message, message
        for wrong in [[], given[:1], [*given, *given], ["--plan", "run_" + "c" * 32], ["--run", "plan_" + "c" * 32], [given[0], given[1][:-1]],
                      [given[0], given[1].upper()], ["--yes", *given], [*given, "--places", "1"], ["--stop-after", "1"], [*given, "--stop-after"],
                      [*given, "--stop-after", "0"], [*given, "--stop-after", "one"], [*given, "--stop-after", "1", "--stop-after", "6"]]:
            call(*wrong, step=step, reason="usage")
        call("--stop-after", "1", *given, step=step, reason="invalid_artifact")
        for flag in ["--config", "--out", "--max-workers", "--max-spend-usd-micros", "--close"]:
            call(*given, flag, "1", step=step, reason="unsupported")
    other = ["--environment", prepare(8, toolchain=list(b"/nowhere")), *use[2:]]
    ids, more = (call(*other, code=0, reason="ok")["refs"]["candidate_ids"] for _ in range(2))
    message = call(*flags("candidate", ids[0], more[1]), step="validate", reason="config")["message"]
    assert "several runs of bench suite build" in message, message
    unknown = ids[0].replace("candidate1", "candidate3")
    call(*flags("candidate", ids[0], unknown), step="validate", reason="invalid_artifact")
    assert "no longer the one" in call(*flags("candidate", *ids), step="validate", reason="missing_dependency")["message"]
    code, screen, _ = person(*flags("candidate", *ids), step="validate")
    assert code == 2 and "Changed     lib\n" in screen and "[y/N]" not in screen, screen
    assert "Changed" not in person(*flags("candidate", *ids), step="validate", options=["--ci"])[1], "nobody to answer"
    assert not list(home.glob("grant_*")) and not list(home.glob("*validation_*")), "nothing was allowed or tried"
    library.write_text(library.read_text() + "// later\n")
    message = call(*flags("candidate", *ids), step="validate", reason="config")["message"]
    assert "changed after discovery" in message, message

    project.rename(tmp / "moved")
    assert "Move it back" in call(*use, reason="config")["message"], "name the folder"
print("The suite commands name the fault of every case, keep answers private and run nothing without a yes.")
