"""What a disk can hold when the power fails. A change is certain only after an
fsync of that file or folder. Of all later ones, any part can be there: names
without data, data without names, and single blocks of a write. No file system
in use loses that much, so whatever survives this also survives them."""

import os
import random
import stat

BLOCK = 512


class File:
    def __init__(self, mode, target=None, disk=None):
        self.mode, self.target = mode, target
        self.disk = ({} if stat.S_ISDIR(mode) else b"") if disk is None else disk
        self.late = []


def put(content, change):
    kind, *rest = change
    if kind == "size":
        return content[:rest[0]].ljust(rest[0], b"\0")
    if kind == "grow":
        return content.ljust(rest[0], b"\0")
    at, data = rest
    return content[:at].ljust(at, b"\0") + data + content[at + len(data):]


class Disk:
    def __init__(self, root, before):
        self.files = {}
        for path, number in before.items():
            found = os.lstat(path)
            if stat.S_ISDIR(found.st_mode):
                disk = {os.path.basename(p): n for p, n in before.items() if os.path.dirname(p) == path and p != root}
                self.files[number] = File(found.st_mode, None, disk)
            elif stat.S_ISLNK(found.st_mode):
                self.files[number] = File(found.st_mode, os.readlink(path))
            else:
                with open(path, "rb") as file:
                    self.files[number] = File(found.st_mode, None, file.read())
        self.root = before[root]

    def apply(self, event):
        kind, *rest = event
        if kind == "create":
            self.files[rest[0]] = File(*rest[1:])
        elif kind == "link":
            number, folder, name = rest
            self.files[folder].late.append({name: number})
        elif kind == "drop":
            self.files[rest[0]].late.append({rest[1]: None})
        elif kind == "move":
            number, old, old_name, new, new_name = rest
            if old != new:
                raise ValueError("a move between folders is not one change")
            self.files[old].late.append({old_name: None, new_name: number})
        elif kind in ("write", "size"):
            self.files[rest[0]].late.append((kind, *rest[1:]))
        elif kind == "mode":
            file = self.files[rest[0]]
            file.mode = stat.S_IFMT(file.mode) | rest[1]
        elif kind == "sync":
            file = self.files[rest[0]]
            file.disk, file.late = self.content(file, whole), []

    @staticmethod
    def content(file, keep):
        if isinstance(file.disk, dict):
            names = dict(file.disk)
            for change in file.late:
                if keep("name"):
                    names.update(change)
            return {name: number for name, number in names.items() if number is not None}
        content = file.disk
        for change in file.late:
            for part in keep.parts(change):
                content = put(content, part)
        return content

    def names(self, place, number=None):
        """Each path and its file, as they are while the computer still runs."""
        number = self.root if number is None else number
        yield place, number
        if stat.S_ISDIR(self.files[number].mode):
            for name, inner in self.content(self.files[number], whole).items():
                yield from self.names(os.path.join(place, name), inner)

    def build(self, place, keep, number=None):
        """Write one possible content of the disk into this new folder."""
        file = self.files[self.root if number is None else number]
        if stat.S_ISLNK(file.mode):
            return os.symlink(file.target, place)
        content = self.content(file, keep)
        if stat.S_ISDIR(file.mode):
            os.mkdir(place, 0o700)
            for name in sorted(content):
                self.build(os.path.join(place, name), keep, content[name])
        else:
            with open(place, "wb") as out:
                out.write(content)
        os.chmod(place, stat.S_IMODE(file.mode))


class Keep:
    """Which of the late changes have reached the disk."""

    def __init__(self, names, data, zeros=False):
        self.names, self.data, self.zeros = names, data, zeros

    def __call__(self, _):
        return self.names

    def parts(self, change):
        if self.data:
            return [change]
        if self.zeros and change[0] == "write":
            # Only the new length has arrived.
            return [("grow", change[1] + len(change[2]))]
        return []


class Chance:
    def __init__(self, seed):
        self.random = random.Random(seed)

    def __call__(self, _):
        return self.random.random() < 0.5

    def parts(self, change):
        if change[0] == "size":
            return [change] if self(None) else []
        _, at, data = change
        cuts = [0, *range(BLOCK - at % BLOCK, len(data), BLOCK), len(data)]
        return [("write", at + a, data[a:b]) for a, b in zip(cuts, cuts[1:]) if self(None)]


whole = Keep(True, True)
