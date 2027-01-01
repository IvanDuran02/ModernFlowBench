"""Inside Bubblewrap. Send the files of registry archives to the host, which
checks every path and size again and writes them itself. They have to be exactly
what Cargo unpacks. So this accepts only the few forms of an archive that
`cargo package` writes. General readers accept more and take some of it
differently from Cargo, without an error."""
import io
import json
from pathlib import Path
import re
import sys
import zlib

MAX_FILES = 20_000
MAX_FILE = 16 << 20
MAX_NAME = 4096
GNU, USTAR = b"ustar  \0", b"ustar\x0000"
# Why an archive is refused. This is the exit status, because in the output it
# could pass for the end of a file. The host has the same list.
TOTAL, CUT, FORMAT, MORE, ENTRY, PATH, MODE, LARGE = range(3, 11)


class Refused(Exception):
    """An archive that this does not take, with the reason."""


class Unpacked(io.RawIOBase):
    """The contents of a file that is exactly one complete gzip part."""

    def __init__(self, file):
        self.file, self.part = file, zlib.decompressobj(wbits=31)

    def readable(self):
        return True

    def readinto(self, buffer):
        data = b""
        while not data and not self.part.eof:
            packed = self.part.unconsumed_tail or self.file.read(4096)
            try:
                data = self.part.decompress(packed, len(buffer))
            except zlib.error:
                raise Refused(FORMAT) from None
            if not packed and not data:
                raise Refused(CUT)
        if not data and (self.part.unused_data or self.file.read(1)):
            raise Refused(MORE)
        buffer[:len(data)] = data
        return len(data)


def exactly(data, size):
    if len(block := data.read(size)) != size:
        raise Refused(CUT)
    return block


def number(field):
    if not (digits := re.fullmatch(rb"([0-7]+)[ \0]*", field)):
        raise Refused(FORMAT)
    return int(digits[1], 8)


def entries(data):
    """The path, mode and size of each file. Whoever gets one has to read the
    bytes of the file before the next one."""
    long = None
    while (head := data.read(512)) and head != bytes(512):
        if len(head) != 512:
            raise Refused(CUT)
        # The checksum counts its own field as spaces.
        if number(head[148:156]) != sum(head[:148]) + 8 * ord(" ") + sum(head[156:]):
            raise Refused(FORMAT)
        kind, magic, size = head[156:157], head[257:265], number(head[124:136])
        if magic not in (GNU, USTAR):
            raise Refused(FORMAT)
        if kind == b"L" and long is None:
            if size > MAX_NAME:
                raise Refused(PATH)
            long = exactly(data, size).removesuffix(b"\0")
            exactly(data, -size % 512)
            continue
        if kind not in (b"0", b"\0"):
            # The other types are numbers. Letters extend the format.
            raise Refused(ENTRY if kind.isdigit() else FORMAT)
        name, start = (field.split(b"\0")[0] for field in (head[:100], head[345:500]))
        if magic == USTAR and start:
            name = start + b"/" + name
        try:
            path = (name if long is None else long).decode()
        except UnicodeDecodeError:
            raise Refused(PATH) from None
        yield path, number(head[100:108]), size
        exactly(data, -size % 512)
        long = None
    if long is not None:
        raise Refused(CUT)
    # Cargo stops at the first empty block too.
    if any(data.read(65536)) or data.read(1):
        raise Refused(MORE)


def send(archives, output):
    """Each archive begins with a line that names it. Before the bytes of each
    file comes a line with its path in the folder of the package, whether it is
    executable and its size."""
    count = 0
    for archive in sorted(archives.iterdir()):
        output.write(json.dumps(archive.name).encode() + b"\n")
        with archive.open("rb") as file, io.BufferedReader(Unpacked(file), 1 << 16) as data:
            for name, mode, size in entries(data):
                count += 1
                package, *path = name.split("/")
                if count > MAX_FILES:
                    raise Refused(TOTAL)
                if size > MAX_FILE:
                    raise Refused(LARGE)
                if package != archive.stem or not path or {"", ".", ".."} & {*path} or "\0" in name:
                    raise Refused(PATH)
                # Old versions of Cargo also store the type of the file here.
                if mode & ~0o100777 or mode & 0o600 != 0o600:
                    raise Refused(MODE)
                # Cargo leaves this name out in every folder. The host adds its own.
                kept = path[-1] != ".cargo-ok"
                if kept:
                    header = ["/".join(path), bool(mode & 0o100), size]
                    output.write(json.dumps(header).encode() + b"\n")
                while size:
                    block = exactly(data, min(size, 65536))
                    size -= len(block)
                    if kept:
                        output.write(block)


if __name__ == "__main__":
    try:
        send(Path("/packages"), sys.stdout.buffer)
    except Refused as refused:
        sys.exit(refused.args[0])
