"""The computer loses power at every moment of a run. No request that may have
left is forgotten, and none is sent again.

    lab.py <test program> <empty folder>

A run is recorded once. For each moment, the folder is built as a disk could
have kept it. A look at the databases follows for all of them, and for some a
new start of the computer, in which the person goes on with the run. The same
follows for a run that goes on after such a loss, and then loses power again,
and for one that goes on after somebody has killed the first command."""

import collections
import concurrent.futures
import filecmp
import hashlib
import json
import multiprocessing
import os
import shutil
import sqlite3
import subprocess
import sys
import uuid
from copy import deepcopy
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import disk
import trace

PROGRAM, FOLDER = Path(sys.argv[1]), Path(sys.argv[2])
BASE, HERE = FOLDER / "base", Path(__file__).resolve().parent
CURL = HERE.parents[3] / "remote/tests/curl.py"
STEP = "workflow::run::tests::power::a_power_loss_neither_forgets_nor_repeats_a_call"
PLACES = 6
WORKERS = min(6, os.cpu_count() or 1)
OPEN = {name: {"status": "ok", "resetsAt": "2026-12-31T10:20:30.000Z"} for name in ("rolling", "weekly", "monthly")}
PIECE = {"choices": [{"delta": {"content": "Edit it."}, "finish_reason": "stop"}], "usage": {
    "prompt_tokens": 1, "cost": 0, "opencode": {"billing_source": "go", "allowance": 0.002}}}
# Leaving out the fsyncs of one of these is a mistake that the looks must see.
LAZY = ["/before", "/runs", "/run.sqlite3", "/run.sqlite3-journal", "/runner.new", "/runner.sqlite3-journal",
        "/grades.sqlite3", "/grades.sqlite3-journal", "new_broker"]
# The workers get these with the fork.
RECORD, CLOCK = None, []


def command():
    return [str(PROGRAM), "--exact", STEP, "--ignored", "--nocapture"]


def environment(step):
    return {"PATH": os.environ["PATH"], "HOME": str(BASE), "TMPDIR": f"{BASE}/tmp", "MFB_PRIVATE_DISCOVERY": "1",
            "XDG_STATE_HOME": f"{BASE}/private", "RUSTUP_HOME": f"{BASE}/rustup",
            "MFB_POWER_STEP": step, "MFB_POWER_DIR": f"{BASE}/work"}


def plan():
    for path in (BASE, BASE / "tmp", BASE / "private", BASE / "work"):
        path.mkdir(mode=0o700)
    subprocess.run(command(), env=environment("plan"), check=True, stdout=subprocess.DEVNULL)
    work = BASE / "work"
    (work / "curl").symlink_to(CURL)
    (work / "usage").write_text(json.dumps([{"answer": json.dumps({"usage": OPEN})}]))
    (work / "chat").write_text(json.dumps([{"answer": f"data: {json.dumps(PIECE)}\n\ndata: [DONE]\n\n"}]))
    (work / "said").touch()
    return Path(json.loads((work / "about.json").read_text())["state"])


class Record:
    """Everything that one command did, and the folder before it. Until then,
    `sent` requests had left, and the person had seen `graded` grades. After a
    killed command, its late changes are still late on the `old` disk."""

    def __init__(self, state, name, step, sent=0, graded=0, old=None):
        self.sent, self.graded, self.old = sent, graded, old
        self.before = FOLDER / name / "before"
        self.before.parent.mkdir()
        shutil.copytree(state, self.before, symlinks=True)
        (BASE / "work/said").write_text("")
        said = f"{BASE}/work/said"
        recorder, code = trace.record(command(), environment(step), str(state), said, b"/v1/chat/completions", old)
        assert code == 0, "the recorded command failed"
        self.events = recorder.events
        self.start = {path.replace(str(state), str(self.before), 1): n for path, n in recorder.before.items()}
        # If something had been missed, the result would be another one.
        whole = self.at(len(self.events))[0]
        whole.build(FOLDER / "whole", disk.whole)
        same(state, FOLDER / "whole")
        shutil.rmtree(FOLDER / "whole")

    def states(self, without=None):
        """The disk before each event, how many requests can have left, and how
        many grades the person has seen. `without` ignores the fsyncs of files
        whose first name ends like this."""
        now = deepcopy(self.old) if self.old else disk.Disk(str(self.before), self.start)
        sent, graded = self.sent, self.graded
        names = {number: path for path, number in self.start.items()}
        for at, event in enumerate(self.events):
            yield at, now, sent, graded
            kind = event[0]
            if kind == "sent":
                sent += 1
            elif kind == "said":
                for line in event[1].splitlines():
                    graded = int(line.split()[1]) if line.startswith("graded ") else graded
            elif kind != "sync" or not without or not names.get(event[1], "").endswith(without):
                now.apply(event)
            if kind == "link":
                names.setdefault(event[1], f"{names[event[2]]}/{event[3]}")
        yield len(self.events), now, sent, graded

    def at(self, wanted):
        return next((now, sent, graded) for at, now, sent, graded in self.states() if at == wanted)


def same(one, other):
    for a, b in ((Path(one), Path(other)), (Path(other), Path(one))):
        for folder, _, files in os.walk(a):
            twin = b / Path(folder).relative_to(a)
            assert twin.is_dir() and twin.stat().st_mode == os.stat(folder).st_mode, "the recording is not complete"
            for name in files:
                assert filecmp.cmp(Path(folder) / name, twin / name, False), "the recording is not complete"


def choices(at):
    """What of the late changes the disk has kept."""
    yield "nothing", disk.Keep(False, False)
    yield "everything", disk.whole
    yield "names", disk.Keep(True, False)
    yield "names and lengths", disk.Keep(True, False, True)
    yield "data", disk.Keep(False, True)
    for n in range(3):
        yield f"parts {n}", disk.Chance(at * 10 + n)


def rows(path, sql):
    """`None` without this file or its tables, which is fine only at the start."""
    if not path.exists():
        return None
    db = sqlite3.connect(path)
    try:
        db.execute("PRAGMA synchronous=OFF")
        if db.execute("PRAGMA integrity_check").fetchone() != ("ok",) or db.execute("PRAGMA foreign_key_check").fetchone():
            return "damaged"
        if not db.execute("SELECT 1 FROM sqlite_schema").fetchone():
            return None
        return db.execute(sql).fetchall()
    except sqlite3.DatabaseError as error:
        return f"damaged, {error}"
    finally:
        db.close()


def look(state):
    run = next((path for path in state.glob("runs/run_*")), state / "none")
    return {
        "ledger": rows(state / "broker/runner.sqlite3", "SELECT operation, lease_id FROM dispatch"),
        "places": rows(state / "broker/runner.sqlite3", "SELECT attempt, id IN (SELECT lease_id FROM dispatch) FROM lease"),
        "open calls": rows(state / "broker/runner.sqlite3", "SELECT operation FROM unresolved"),
        "journal": rows(run / "run.sqlite3", "SELECT id FROM operation"),
        "launches": rows(run / "run.sqlite3", "SELECT attempt FROM launch"),
        "grades": rows(run / "grades.sqlite3", "SELECT * FROM grade"),
    }


def lost(found, sent, graded):
    """What this state no longer knows."""
    for name, least in ("ledger", sent), ("journal", sent), ("grades", graded):
        if isinstance(found[name], str) or len(found[name] or ()) < least:
            yield name


def apart(found):
    """Whether `bench resume` would take the ledger or the run for an older
    copy. A loss of power is no reason for that."""
    places, launches = (found[name] or () for name in ("places", "launches"))
    if isinstance(places, str) or isinstance(launches, str):
        return
    known = {json.dumps(["trial", attempt], separators=(",", ":")) for attempt, in launches}
    known = {hashlib.sha256(name.encode()).hexdigest() for name in known}
    if known - {attempt for attempt, _ in places}:
        yield "the ledger looks older than the run"
    if {attempt for attempt, called in places if called} - known:
        yield "the run looks older than the ledger"


def looks(task):
    """Every state of this part of the moments, and what is lost in them. With
    a missing fsync, the first loss is enough."""
    part, without = task
    place, count, bad = FOLDER / f"look-{os.getpid()}", 0, collections.Counter()
    first = None
    for at, now, sent, graded in RECORD.states(without):
        if at % WORKERS != part:
            continue
        for name, keep in choices(at):
            now.build(place, keep)
            found = look(place)
            missing = list(lost(found, sent, graded)) + ([] if without else list(apart(found)))
            shutil.rmtree(place)
            count += 1
            bad.update(missing)
            first = first or ((at, name, missing) if missing else None)
            if first and without:
                return count, bad, first
    return count, bad, first


def boot(task):
    """A new start of the computer. The person goes on until nothing is left."""
    at, name = task
    now, sent, graded = RECORD.at(at)
    copy = FOLDER / f"boot-{at}-{name.replace(' ', '-')}"
    state = copy / Path(json.loads((BASE / "work/about.json").read_text())["state"]).relative_to(BASE)
    shutil.copytree(BASE, copy, symlinks=True)
    shutil.rmtree(state)
    now.build(state, dict(choices(at))[name])
    before = look(state)
    total, said = sent, []
    # Without a folder of the run, `resume` does not know it.
    for step in ["resume", "run"] + ["resume"] * PLACES:
        for file in "said", "seen":
            (copy / "work" / file).write_text("")
        start(copy, step)
        total += (copy / "work/seen").read_text().split().count("chat")
        ran = json.loads((copy / "work/said").read_text().splitlines()[-1])["ran"]
        said.append(f"{step}: {ran}")
        if str(ran.get("stop")).startswith("Old"):
            break
        if ran.get("code") is not None:
            break
    after = look(state)
    # No place has a second attempt, no attempt a second call, and no call a
    # second request.
    calls = after["ledger"]
    once = total <= len(calls) == len({lease for _, lease in calls}) <= PLACES
    problems = [] if once else [f"{total} requests for {calls}"]
    if ran.get("code") not in (0, 3) or ran["places"] != [PLACES, PLACES]:
        problems.append("the run did not end")
    problems += [f"{name} is lost" for name in lost(after, total, PLACES)]
    problems += [f"{name} has changed" for name in before if not set(before[name] or ()) <= set(after[name] or ())]
    shutil.rmtree(copy)
    return at, name, problems, said


def start(copy, step):
    """One command after a new start: another boot ID, and a boot clock that has
    just begun. Everything else lies where it was."""
    (copy / "boot").write_text(f"{uuid.uuid4()}\n")
    shown = [PROGRAM.parent, HERE.parents[3]]
    links = [["--symlink", f"usr/{name}", f"/{name}"] for name in ("bin", "lib", "lib64")]
    sandbox = ["bwrap", "--unshare-user", "--unshare-pid", "--unshare-net", "--die-with-parent",
               "--ro-bind", "/usr", "/usr", *sum(links, []), "--ro-bind", "/etc", "/etc",
               "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--bind", copy, BASE,
               *sum([["--ro-bind", path, path] for path in shown], []),
               "--ro-bind", copy / "boot", "/proc/sys/kernel/random/boot_id"]
    ran = subprocess.run([*CLOCK, *map(str, sandbox), *command()], env=environment(step), capture_output=True, text=True, timeout=120)
    assert ran.returncode == 0, ran.stdout[-2000:] + ran.stderr[-2000:]


def fresh_clock():
    """Needs a namespace that some systems allow only to Bubblewrap."""
    with open("/proc/uptime") as uptime:
        since = int(float(uptime.read().split()[0]))
    clock = ["unshare", "--user", "--map-current-user", "--time", "--boottime", str(20 - since)]
    return clock if subprocess.run([*clock, "true"], capture_output=True).returncode == 0 else []


def every(pool, without=None):
    parts = list(pool.map(looks, [(part, without) for part in range(WORKERS)]))
    first = min((first for _, _, first in parts if first), default=None)
    return sum(count for count, _, _ in parts), first


def check(record, tasks, lazy=()):
    """All looks, and a new start of the computer for some of the moments."""
    global RECORD
    RECORD = record
    kinds = collections.Counter(event[0] for event in record.events)
    print(f"Recorded {len(record.events)} changes, {kinds['sync']} fsyncs and {kinds['sent']} requests.", flush=True)
    with concurrent.futures.ProcessPoolExecutor(WORKERS, multiprocessing.get_context("fork")) as pool:
        count, first = every(pool)
        assert not first, f"lost at {first}"
        print(f"Looked at {count} possible disks. Every request that may have left is on record.", flush=True)
        for name in lazy:
            assert every(pool, name)[1], f"nobody notices that the fsync of {name} is missing"
            print(f"Without the fsyncs of {name}, something is lost.", flush=True)
        ends = collections.Counter()
        for at, name, problems, said in pool.map(boot, tasks):
            assert not problems, f"{problems} with {name} at {at}: {said}"
            ends[said[-1]] += 1
    print(f"Started the computer again {len(tasks)} times. No place was asked for twice. {dict(ends)}", flush=True)


def killed(first, state):
    """Somebody kills the first command right after it has given a folder its
    name. The computer goes on, and so does the person. Then power is lost."""
    for at, event in enumerate(first.events):
        if event[0] != "move":
            continue
        name = event[-1]
        step, lazy = ("resume", "/runs") if name.startswith("run_") else ("run", "/before")
        print(f"The first command ends after the name {name.split('_')[0]}.", flush=True)
        now, *known = first.at(at + 1)
        shutil.rmtree(state)
        now.build(state, disk.whole)
        record = Record(state, f"killed-{at}", step, *known, now)
        sent = [at for at, event in enumerate(record.events) if event[0] == "sent"]
        # What follows is the same as above.
        del record.events[sent[1] + 1:]
        check(record, [(at + 1, "nothing") for at in sent[:2]], [lazy])


def main():
    global CLOCK
    CLOCK = fresh_clock()
    state = plan()
    first = record = Record(state, "run", "run")
    sent = [at for at, event in enumerate(record.events) if event[0] == "sent"]
    assert len(sent) == PLACES, "one request for each place"
    # Everything until the first grade, and later only around each request.
    graded = next(at for at, event in enumerate(record.events) if event[0] == "said")
    moments = [at + 1 for at, event in enumerate(record.events[:graded]) if event[0] in ("sync", "sent")]
    moments += [at + more for at in sent[1:] for more in (0, 1, 8)]
    check(record, [(at, name) for at in moments for name in ("nothing", "parts 0")], LAZY)

    # The third request may have left. Its answer is lost.
    now, *known = record.at(sent[2] + 1)
    shutil.rmtree(state)
    now.build(state, disk.Keep(False, False))
    record = Record(state, "resume", "resume", *known)
    leaves = next(at for at, event in enumerate(record.events) if event[0] == "sent")
    moments = [at + 1 for at, event in enumerate(record.events[:leaves + 1]) if event[0] in ("sync", "sent")]
    check(record, [(at, "nothing") for at in moments])

    killed(first, state)
    print("The boot clock " + ("began again each time." if CLOCK else "went on, because this system allows no other one."))


if __name__ == "__main__":
    main()
