"""After a failed build: does the lock file still fit the manifests?

A build for a grade never changes `Cargo.lock`. In a trial each `cargo build`
brings it up to date. So an edit to any manifest of the workspace, without
running Cargo afterwards, would lose here with code that works there. Let Cargo
write the file that it would have written in the trial, also without a network."""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

WORK, COPY = Path("/work"), Path("/tmp/lock")
SHOWN = 65536


def copy():
    """The project with lock files that can be written. Links do for the rest."""
    for folder, folders, names in os.walk(WORK):
        place = COPY / Path(folder).relative_to(WORK)
        place.mkdir()
        for name in folders + names:
            source, target = Path(folder, name), place / name
            if name == "Cargo.lock":
                shutil.copyfile(source, target)
            elif source.is_symlink():
                target.symlink_to(os.readlink(source))
            elif source.is_file():
                target.symlink_to(source)


def answer(cargo, folder):
    """Cargo only reads here. It starts no code of the project."""
    copy()
    found = subprocess.run(cargo, cwd=COPY / folder.relative_to(WORK), stdin=subprocess.DEVNULL, capture_output=True)
    if found.returncode:
        return {"errors": found.stderr.decode(errors="replace")[:SHOWN]}
    lock = Path(json.loads(found.stdout)["workspace_root"], "Cargo.lock").relative_to(COPY)
    original, text = WORK / lock, (COPY / lock).read_text()
    if original.is_file() and original.read_text() == text:
        return {}
    return {"lock": [str(lock), text]}


if __name__ == "__main__":
    json.dump(answer(sys.argv[1:], Path.cwd()), sys.stdout)
