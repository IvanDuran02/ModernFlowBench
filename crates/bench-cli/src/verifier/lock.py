"""After a failed build: does the lock file still fit the manifests?

A build for a grade never changes `Cargo.lock`. In a trial each `cargo build`
brings it up to date. So an edit to any manifest of the workspace, without
running Cargo afterwards, would lose here with code that works there. Let Cargo
write the file that it would have written in the trial, also without a network.

A manifest can name a crate by its full path. So the copy has to be at /work,
and this sandbox has the project itself in another place."""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

SOURCE, WORK = Path("/tmp/source"), Path("/work")
SHOWN = 65536


def copy():
    """The project with lock files that can be written. Links do for the rest."""
    for folder, folders, names in os.walk(SOURCE):
        place = WORK / Path(folder).relative_to(SOURCE)
        place.mkdir(exist_ok=True)
        for name in folders + names:
            source, target = Path(folder, name), place / name
            if name == "Cargo.lock" and source.is_file():
                shutil.copyfile(source, target)
            elif source.is_symlink():
                target.symlink_to(os.readlink(source))
            elif source.is_file():
                target.symlink_to(source)


def locks(top):
    """All lock files, because Cargo's settings can choose another place."""
    paths = [Path(folder, "Cargo.lock") for folder, _, names in os.walk(top) if "Cargo.lock" in names]
    return {str(path.relative_to(top)): path.read_bytes() for path in paths if path.is_file()}


def answer(folder, *cargo):
    """Cargo only reads here. It starts no code of the project."""
    def ask(*options):
        return subprocess.run([*cargo, *options], cwd=WORK / folder, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    copy()
    if ask("--locked").returncode == 0:
        return {}
    found = ask()
    if found.returncode:
        return {"errors": found.stderr.decode(errors="replace")[:SHOWN]}
    before = locks(SOURCE)
    for path, text in locks(WORK).items():
        if before.get(path) != text:
            return {"lock": [path, text.decode()]}
    return {}


if __name__ == "__main__":
    json.dump(answer(*sys.argv[1:]), sys.stdout)
