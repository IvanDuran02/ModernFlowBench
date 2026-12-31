#!/usr/bin/env python3
"""Exercise the prepare command and its question against a synthetic project.

The question needs an installed Bubblewrap, although nothing starts it before
a yes. Without it only the refusals run. With --lab this also answers yes and
builds twice in the sandbox, up to a locked plan for a Rust library. That
needs a systemd user session as well. The plan names the OpenCode in
BENCH_TEST_OPENCODE, or /usr/bin/opencode. A scripted provider answers it."""
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")

ROOT = Path(__file__).resolve().parents[1]
sources = ROOT / "crates/bench-cli"
commands = sources / "src/commands"
schema = json.loads((commands / "prepare-result.schema.json").read_text())
Validator.check_schema(schema)
validator = Validator(schema)
example = json.loads((commands / "prepare-result.example.json").read_text())
assert validator.is_valid(example), "schema and example disagree"
for change in [dict(schema_version="1.0"), dict(next=["authorize"]), dict(files=["report.json"]), dict(open=["target"]),
               dict(refs={"environment_id": example["refs"]["environment_id"]}), dict(exit_code=1), dict(path="/home")]:
    assert not validator.is_valid({**example, **change}), change
args = sys.argv[1:]
lab = "--lab" in args
args = [arg for arg in args if arg != "--lab"]
if args:
    bench = Path(args[0]).resolve()
else:
    subprocess.run(["cargo", "build", "--offline", "--locked", "--bin", "bench"], cwd=ROOT, check=True)
    bench = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "debug/bench").resolve()
QUESTION = b"Build this source with these tools? [y/N] "
CHECK = b"Run these example edits and checks? [y/N] "
LOCK = b"Lock this plan? [y/N] "
asks = os.access("/usr/bin/bwrap", os.X_OK)
assert asks or not lab, "the lab needs Bubblewrap"


def snapshot():
    return {path.relative_to(home): path.read_bytes() for path in home.rglob("*") if path.is_file()}


def answer(out, code, reason):
    assert out.returncode == code, (out.returncode, out.stdout, out.stderr)
    data = json.loads(out.stdout)
    assert validator.is_valid(data), data
    assert (data["exit_code"], data["reason"]) == (code, reason), data
    for private in (bytes(home), bytes(project), b"api/app.py", b"/usr/bin"):
        assert private not in out.stdout + out.stderr, "keep paths out of logs"
    return data


def call(*args, code=2, reason, **options):
    """Without a person nothing may be asked, run or written."""
    before = snapshot()
    out = subprocess.run([bench, "--ci", "--format", "json", "prepare", *args], env=env, cwd=tmp,
                         stdin=subprocess.DEVNULL, capture_output=True, timeout=60, **options)
    data = answer(out, code, reason)
    if code:
        assert snapshot() == before, "a refused command wrote something"
    return data


def own_terminal():
    # A background job may have been started with Ctrl+C ignored.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def person(*args, keys, early=b"", during=lambda: None, flags=(), extra={}, when=QUESTION, step=("prepare",)):
    """Type in a real terminal, but only after this text is visible."""
    master, slave = pty.openpty()
    try:
        # Wide enough for each line, wherever the temporary folder is.
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 4000, 0, 0))
        mode = termios.tcgetattr(slave)
        os.write(master, early)
        child = subprocess.Popen([bench, *flags, *step, *args], env={**env, **extra}, cwd=tmp, stdin=slave,
                                 stdout=subprocess.PIPE, stderr=slave, start_new_session=True,
                                 preexec_fn=own_terminal)
        screen, typed, limit = b"", False, time.monotonic() + (90 if lab else 20)
        while time.monotonic() < limit:
            if select.select([master], [], [], 0.05)[0]:
                screen += os.read(master, 65536)
            elif child.poll() is not None:
                break
            if not typed and when in screen:
                typed = True
                time.sleep(0.2)
                assert child.poll() is None, "it did not wait for an answer"
                during()
                os.write(master, keys)
        assert child.poll() is not None, "still running"
        assert termios.tcgetattr(slave) == mode, "the terminal is not as it was"
        return child.returncode, screen.replace(b"\r\n", b"\n"), child.stdout.read(), b" [y/N] " in screen
    finally:
        os.close(master)
        os.close(slave)


with tempfile.TemporaryDirectory(dir="/var/tmp" if lab else None) as folder:
    tmp = Path(folder)
    home, project = tmp / "modernflowbench", tmp / "source"
    env = {"XDG_STATE_HOME": folder, "PATH": "", "RUSTUP_HOME": str(tmp / "none")}
    if lab:
        env["XDG_RUNTIME_DIR"] = os.environ["XDG_RUNTIME_DIR"]
    for part in ["api", "db", "shared"]:
        shutil.copytree(sources / "tests/http" / part, project / part)

    def discover(project=project):
        out = subprocess.run([bench, "discover", "--repo", project, "--working-tree"], env=env,
                             capture_output=True, text=True, timeout=60)
        assert out.returncode == 0, out
        last = out.stdout.splitlines()[-1]
        assert last.startswith("Next        bench prepare --inventory inventory_"), out.stdout
        assert str(project) not in out.stdout + out.stderr, "keep the project path private"
        return last.split()[-1]

    inventory = discover()
    use = ["--inventory", inventory]
    record = home / f"stage_{inventory}.json"
    assert record.is_file(), "discovery keeps the project's path for the next command"
    binding = json.loads(record.read_text())["record"]
    assert bytes(binding["root"]) == bytes(project), "prepare finds the project by its ID"

    for wrong in [[], ["--inventory"], ["--inventory", "inventory_1"], use * 2, [*use, "--memory-mib", "63"],
                  [*use, "--memory-mib", "99999999999999"], [*use, "--timeout-seconds", "0"], [*use, "--yes", "y"],
                  [*use, "--entry", ""], [*use, "--entry", "--target"]]:
        assert call(*wrong, reason="usage")["refs"] == {}, "use of an invalid argument"
    call(*use, "--packages", "/tmp", reason="unsupported")
    assert call("--inventory", "inventory_" + "0" * 32, reason="invalid_artifact")["refs"] == {}, "no reference"
    if asks:
        data = call(*use, reason="approval_required")
        assert data["refs"] == {"inventory_id": inventory} and data["next"] == ["authorize"], data
    else:
        data = call(*use, reason="missing_dependency")
        assert "Bubblewrap" in data["message"], data
        code, screen, _, asked = person(*use, keys=b"y\n")
        assert not asked and code == 2 and b"found   /usr/bin/bwrap\n" in screen, screen
    wrong = [*use, "--entry", "db/seed.sql"]
    assert call(*wrong, reason="config")["open"] == ["project_root"], "list the open choice"
    code, screen, _, asked = person(*wrong, keys=b"y\n")
    assert not asked and code == 2 and b"Add --entry PATH" in screen and b"found   api/app.py" in screen, screen
    assert b"in a terminal" not in screen, "this is one"
    # Whoever cannot answer gets no question and no private details either.
    alone = [(["--ci"], {}), (["--format", "json"], {}), ([], {"CI": "true"})]
    for flags, extra in alone:
        code, screen, _, asked = person(*wrong, keys=b"y\n", flags=flags, extra=extra)
        assert not asked and code == 2 and b"api/app.py" not in screen, (flags, extra, screen)

    # Every refusal names something that the person can do.
    copy = tmp / "copy"
    shutil.copytree(project, copy)
    (copy / "db/migrations").mkdir()
    (copy / "db/migrations/1.sql").write_text("CREATE TABLE notes (id INTEGER);")
    both = ["--inventory", discover(copy)]
    code, screen, _, asked = person(*both, keys=b"y\n")
    assert not asked and code == 2 and b"Keep only one of these" in screen, screen
    many = {copy / f"part{n}/app.py" for n in range(24)}
    for entry in many:
        entry.parent.mkdir()
        entry.write_text("")
    several = ["--inventory", discover(copy)]
    code, screen, _, asked = person(*several, keys=b"y\n")
    assert not asked and screen.count(b"    found   ") == 20 and b"            and 5 more\n" in screen, screen
    (copy / "db/seed.sql").chmod(0)
    if not os.access(copy / "db/seed.sql", os.R_OK):
        data = call(*several, reason="config")
        assert "permissions" in data["message"], data
    copy.rename(tmp / "moved")
    data = call(*both, reason="config")
    assert "new folder" in data["message"], data

    # A library that cannot be built is never left out without a word.
    rust = tmp / "rust"
    (rust / "src").mkdir(parents=True)
    (rust / "Cargo.toml").write_text('[package]\nname = "unit"\nedition = "2024"\n[lib]\ncrate-type = ["cdylib"]\n')
    (rust / "Cargo.lock").write_text('version = 4\n\n[[package]]\nname = "unit"\nversion = "0.0.0"\n')
    (rust / "src/lib.rs").write_text("")
    for program in [True, False]:
        if program:
            (rust / "src/main.rs").write_text("fn main() {}\n")
        else:
            (rust / "src/main.rs").unlink()
        other = ["--inventory", discover(rust)]
        assert "rust_target" in call(*other, reason="config")["open"], "ask for the target"
        before = snapshot()
        code, screen, _, asked = person(*other, keys=b"y\n")
        assert not asked and code == 2 and snapshot() == before, screen
        assert b"--target lib:" not in screen, "advise only what can work"
        assert (b"Add one of these with --target\n    found   bin:unit\n" in screen) == program, screen
        assert (b"declare a [[bin]] program\n    found   Cargo.toml\n" in screen) != program, screen

    # Only what the person can find on this computer, not where the sandbox shows it.
    (rust / "Cargo.toml").write_text('[package]\nname = "unit"\nedition = "2024"\n')
    (tmp / "toolchain/bin").mkdir(parents=True)
    (tmp / "toolchain/lib/rustlib/x86_64-unknown-linux-gnu/lib").mkdir(parents=True)
    for name in ["cargo", "rustc"]:
        (tmp / "toolchain/bin" / name).write_text("synthetic")
    other = ["--inventory", discover(rust), "--toolchain", str(tmp / "toolchain")]
    data = call(*other, reason="missing_dependency")
    assert "toolchain is incomplete" in data["message"] and "bwrap" not in data["message"], data
    code, screen, _, asked = person(*other, keys=b"y\n")
    assert not asked and code == 2 and b"    missing lib/rustlib/" in screen and b"/tools" not in screen, screen

    if asks:
        before = snapshot()
        for keys in [b"n\n", b"\n", b"Y es\n", b"\x04"]:
            code, screen, out, asked = person(*use, keys=keys)
            assert asked and code == 2 and not out, (code, screen)
            assert b"approval_required: Nothing was built or stored." in screen, screen
        code, screen, _, asked = person(*use, keys=b"n\n", early=b"y\nyes\n")
        assert asked and code == 2, "keys from before the question are no answer"
        for part in [f"Project    {project} from the working tree", "Runs       /usr/bin/python3 -I -S -B -c",
                     "           in /work/api, twice, for app.pyc", "No network, no access to your home folder"]:
            assert part.encode() in screen, screen
        for when in [b"No network", QUESTION]:
            code, screen, _, asked = person(*use, keys=b"\x03", when=when)
            assert asked == (when == QUESTION) and code == -signal.SIGINT, ("Ctrl+C is no", screen)
        for flags, extra in alone:
            code, screen, _, asked = person(*use, keys=b"y\n", flags=flags, extra=extra)
            assert not asked and code == 2, (flags, extra, screen)
        assert snapshot() == before, "nothing is stored without a yes"

        source = project / "shared/rates.py"
        original = source.read_bytes()
        change = lambda: source.write_bytes(original + b"\n# later\n")
        code, screen, _, asked = person(*use, keys=b"y\n", during=change)
        assert asked and code == 2 and b"The project changed after discovery" in screen, screen
        assert snapshot() == before, "a yes to something else is no yes"
        source.write_bytes(original)

    if lab:
        code, screen, out, asked = person(*use, keys=b"y\n")
        assert asked and code == 0, screen
        lines = out.splitlines()
        assert lines[0] == b"Both offline builds gave the same result." and b"cannot freeze" in lines[2], out
        first = call(*use, code=0, reason="ok")
        second = call(*use, code=0, reason="ok")
        assert first["next"] == [] and "Python API" in first["message"], "an API has no next step yet"
        assert first["refs"]["environment_id"] != second["refs"]["environment_id"], "each build is a new environment"
        record = json.loads((home / f"stage_{first['refs']['environment_id']}.json").read_text())["record"]
        environment = json.loads((sources / "src/stages/environment.schema.json").read_text())["properties"]["record"]
        environment["$defs"] = {"sha256": {"pattern": "^[0-9a-f]{64}$"}}
        Validator(environment).validate(record)
        assert record["inventory_id"] == inventory and record["service"]["format"] == "http-sqlite-1", record
        assert len(list(home.glob("grant_*.json"))) == 1, "asked once"
        assert not list((home / "work/copies").iterdir()), "no build copy stays"
        call(*use, "--timeout-seconds", "31", reason="approval_required")
        seed = project / "db/seed.sql"
        seed.write_text("not sql")
        broken = ["--inventory", discover()]
        code, screen, _, asked = person(*broken, keys=b"y\n")
        assert asked and code == 2 and b"The service did not start in the sandbox" in screen, screen

        # A Rust library with the installed toolchain.
        toolchain = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
        # A full disk leaves no trace once the compiler has cleaned up.
        (rust / "build.rs").write_text("""use std::io::Write;
fn main() {
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("large");
    let mut file = std::fs::File::create(&path).unwrap();
    while file.write_all(&[1; 1 << 20]).is_ok() {}
    std::fs::remove_file(&path).unwrap();
    panic!();
}""")
        other = ["--inventory", discover(rust), "--toolchain", toolchain]
        code, screen, _, asked = person(*other, keys=b"y\n")
        assert asked and code == 2 and b"higher --memory-mib" in screen, screen
        for threads, reason in [(1, "ok"), (200, "config")]:
            (rust / "build.rs").write_text(f"""fn main() {{
    let wait = || std::thread::sleep(std::time::Duration::from_millis(500));
    let all: Vec<_> = (0..{threads}).map(|_| std::thread::spawn(wait)).collect();
    all.into_iter().for_each(|one| one.join().unwrap());
}}""")
            other = ["--inventory", discover(rust), "--toolchain", toolchain]
            code, screen, out, asked = person(*other, keys=b"y\n")
            assert asked and b"Also uses  build.rs" in screen and code == (0 if reason == "ok" else 2), screen
            data = call(*other, code=code, reason=reason)
            if code:
                assert "processes and threads" in data["message"], data
                continue
            assert data["next"] == ["build_suite"], data
            record = json.loads((home / f"stage_{data['refs']['environment_id']}.json").read_text())["record"]
            assert bytes(record["toolchain"]) == toolchain.encode(), record
            # The printed next command works with this environment.
            example = Path(__file__).resolve().parents[1] / "crates/bench-core/src/suite/authored.example.json"
            printed = out.decode().splitlines()[-1].split()
            assert printed[:4] == ["Next", "bench", "suite", "build"] and printed[-1] == "FILE", printed
            saved = subprocess.run([bench, *printed[2:-1], example], env=env, capture_output=True, text=True, timeout=60)
            assert saved.returncode == 0 and saved.stdout.count("Candidate ") == 2, saved

        # Every printed command leads to the next one, up to a frozen suite.
        (rust / "build.rs").unlink()
        library = rust / "src/lib.rs"
        library.write_text("pub fn cost(n: usize) -> usize {\n    n * 7\n}\n")
        (rust / "README.md").write_text("# Prices\n")
        (rust / "AGENTS.md").write_text("Run cargo test before you finish.\n")
        cases = json.loads(example.read_text())
        # Its alternative edit misses one check, so the real verifier has to refuse it.
        wrong = dict(cases["cases"][1], task_id="wrong_cap", canary="mfb-canary-" + "1" * 32)
        wrong["partial"], wrong["alternative"] = wrong["alternative"], wrong["partial"]
        cases["cases"].append(wrong)
        file = tmp / "cases.json"
        file.write_text(json.dumps(cases))

        def follow(out):
            printed = out.decode().splitlines()[-1].split()
            assert printed[:2] == ["Next", "bench"], printed
            return printed[2:]

        def suite(command, code=0, reason=None):
            """The same command with JSON, where nobody can answer."""
            out = subprocess.run([bench, "--ci", "--format", "json", *command], env=env, cwd=tmp,
                                 stdin=subprocess.DEVNULL, capture_output=True, timeout=120)
            assert out.returncode == code, out
            data = json.loads(out.stdout)
            name = "plan" if command[0] == "plan" else f"suite-{command[1]}"
            Validator(json.loads((commands / f"{name}-result.schema.json").read_text())).validate(data)
            assert reason in (None, data["reason"]) and b"_cap" not in out.stdout + out.stderr, "keep names out of logs"
            return data

        code, screen, out, _ = person("--inventory", discover(rust), "--toolchain", toolchain, keys=b"y\n")
        assert code == 0, screen
        build = follow(out)[:-1]
        code, screen, out, asked = person(keys=b"", step=[*build, str(file)])
        assert code == 0 and not asked, screen
        check = follow(out)
        assert check[:2] == ["suite", "validate"] and len(check) == 8, check
        suite(check, 2, "approval_required")
        code, screen, out, asked = person(keys=b"y\n", step=check, when=CHECK)
        assert asked and code == 0, screen
        for part in [b"Cases      free_tenth\n           price_cap\n           wrong_cap\n", b"At most    56 builds in ",
                     b"Checks     the function cost, with up to 4 questions per build\n"]:
            assert part in screen, screen
        for part in [b"Cases       2 of 3 can be used\n", b"alternative_rejected\n", b"\nNot shown   "]:
            assert part in out and b"_cap" not in out, out
        freeze = follow(out)
        assert freeze[:2] == ["suite", "freeze"] and len(freeze) == 6, freeze
        data = suite(check)
        assert [case["regression"] for case in data["cases"]] == ["external"] * 2, data
        assert [row["reason"] for row in data["rejected"]] == ["alternative_rejected"], data
        assert not list((home / "work/copies").iterdir()), "no build copy stays"
        original = library.read_bytes()
        library.write_bytes(original + b"// later\n")
        assert "changed after discovery" in suite(freeze, 2, "config")["message"]
        library.write_bytes(original)
        part = suite(freeze[:4], 2, "config")
        assert part["refs"] == {"validation_ids": freeze[3::2]}, "name the whole selection"
        frozen = suite(freeze)
        assert frozen == suite(freeze), "the same suite again"
        assert (home / f"stage_{frozen['refs']['suite_id']}.json").is_file(), frozen

        # The suite, an agent and a setup lead to a plan. The agent never starts.
        code, screen, out, asked = person(keys=b"", step=freeze)
        assert code == 0 and not asked, screen
        printed = follow(out)
        assert printed == ["plan", "--suite", frozen["refs"]["suite_id"], "--agent", "FILE", "--setup", "FILE"], printed
        agent, setup = tmp / "agent.json", tmp / "setup.json"
        plan = [*printed[:4], str(agent), "--setup", str(setup)]
        preset = json.loads((sources / "src/preset.example.json").read_text())
        preset["program"] = os.environ.get("BENCH_TEST_OPENCODE", "/usr/bin/opencode")
        preset["subscription"]["destination"] = "https://opencode.ai/inference/go"
        agent.write_text(json.dumps(dict(preset, max_retries=2)))
        part = lambda name, kind, path: dict(component_id=name, kind=kind, state="available", material=True, paths=[path], files={})
        parts = [part("readme", "documentation", "README.md"), part("rules", "instructions", "AGENTS.md")]
        setup.write_text(json.dumps(dict(format="profile-components-1", components=parts[:1])))
        faults = suite(plan, 2, "config")["faults"]
        assert faults == [dict(file="agent", reason="max_retries"), dict(file="setup", reason="unreviewed")], faults
        code, screen, _, asked = person(keys=b"y\n", step=plan, when=LOCK)
        assert code == 2 and not asked and b"An agent may read AGENTS.md" in screen, screen
        setup.write_text(json.dumps(dict(format="profile-components-1", components=parts)))
        agent.write_text(json.dumps(preset))
        installed = suite(plan, 2)["reason"] != "missing_dependency"
        last = "a frozen suite from its cases"
        locked = lambda: sorted(path.name for path in home.glob("stage_*") if "plan" in path.name or "launch" in path.name)
        if installed:
            suite(plan, 2, "approval_required")
            for flags, extra in alone:
                code, screen, out, asked = person(keys=b"y\n", step=plan, when=LOCK, flags=flags, extra=extra)
                assert not asked and code == 2 and b"free_tenth" not in screen + out, (flags, extra, screen)
            later = lambda: agent.write_text(json.dumps(dict(preset, model="example/Model-1-5")))
            few = [*plan, "--profiles", "ordinary,current"]
            for keys, during, text in [(b"n\n", lambda: None, b"No plan was saved, no agent has started"),
                                       (b"y\n", later, b"changed while the question was open")]:
                code, screen, out, asked = person(keys=keys, step=few, when=LOCK, during=during)
                assert asked and code == 2 and text in screen and not out and not locked(), screen
            agent.write_text(json.dumps(preset))
            code, screen, out, asked = person(keys=b"y\n", step=plan, when=LOCK)
            assert asked and code == 0, screen
            for text in [b"Trying every task in every arm, at most 24 builds in ", b"Tasks      free_tenth\n           price_cap\n",
                         b"Model      example/Model-1.5, effort high", b"At most    480 calls to the model in 3 h",
                         b"Nothing was sent, and no agent has started."]:
                assert text in screen, screen
            name = out.split()[1].decode()
            assert follow(out) == ["run", "--plan", name], out
            last = "a locked plan for its frozen suite with a graded run"
            # The command itself would ask for a key and call a real model. A test runs the plan with scripts instead.
            print("Running the locked plan ...", flush=True)
            test = "workflow::run::lab::a_locked_plan_runs_stops_and_resumes_in_the_real_sandbox"
            # It reads the agent and the toolchain again before each step, which takes minutes without optimization.
            subprocess.run(["cargo", "test", "--release", "--quiet", "--offline", "--locked", "-p", "modernflowbench", "--lib",
                            "--", "--ignored", "--exact", test],
                           cwd=ROOT, env={**os.environ, "BENCH_TEST_STATE": str(home), "BENCH_TEST_PLAN": name}, check=True, timeout=900)
            shown = subprocess.run([bench, "report", "--run", name.replace("plan", "run")], env=env, cwd=tmp, capture_output=True, timeout=120)
            assert shown.returncode == 0, shown
            for text in [b"The original evaluation is incomplete (exit 3) because a verdict is missing.", b"  Trial ended cancelled.",
                         b"Every request asks for the model example/Model-1.5, effort high. The agent is opencode, version 2.6.7. The approved build says so, the run did not report a version."]:
                assert text in shown.stdout, shown.stdout
            assert name.startswith("plan_") and locked() == [f"stage_{name.replace('plan', 'launch')}.json", f"stage_{name}.json"], out
        else:
            print("No plan was locked, because the tested version of OpenCode is not installed.")

        # An edit that a limit stops shows nothing. Without that rule the hanging
        # one would count as incomplete, and the case as eligible.
        slow = dict(cases["cases"][1], task_id="slow_cap", canary="mfb-canary-" + "2" * 32)
        body = "    if n == 5000 { loop {} }\n    if n == 101 { 700 } else { n * 7 }\n"
        text = "pub fn cost(n: usize) -> usize {\n" + body + "}\n"
        slow["partial"] = {"src/lib.rs": dict(exec=False, encoding="utf8", data=text)}
        file.write_text(json.dumps(dict(cases, cases=[cases["cases"][0], slow])))
        code, screen, out, _ = person(keys=b"", step=[*build, str(file)])
        assert code == 0, screen
        check = follow(out)
        before = sorted(home.iterdir())
        code, screen, out, asked = person(keys=b"y\n", step=check, when=CHECK)
        assert asked and code == 3 and not out, screen
        assert b"unverified   slow_cap\n" in screen and screen.count(b"Rejected") == 1, screen
        data = suite(check, 3, "incomplete")
        assert [row["reason"] for row in data["rejected"]] == ["unverified"] and not data["refs"], data
        log = subprocess.run([bench, *check], env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=120)
        assert log.returncode == 3 and b"unverified\n" in log.stderr and b"_cap" not in log.stderr + log.stdout, log
        saved = [path.name for path in sorted(home.iterdir()) if path not in before]
        assert all(name.startswith("grant_") for name in saved), f"only the yes is new: {saved}"
        print(f"Two offline builds each of an API and a Rust library, and {last}.")
print("The prepare command asks once, stores nothing without a yes and keeps paths private.")
if not asks:
    print("Only the refusals ran, because Bubblewrap is not installed.")
