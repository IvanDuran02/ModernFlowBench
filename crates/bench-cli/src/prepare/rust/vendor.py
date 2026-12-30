"""Inside Bubblewrap. Send the files of registry archives to the host, which
checks every path and size again and writes them itself."""
import gzip
import json
from pathlib import Path, PurePosixPath
import sys
import tarfile
import zlib

MAX_MEMBERS = 20_000
# Never in the output, where it could pass for the end of a file.
REFUSED = 3


def send(archives, output):
    """Before the bytes of each file comes a line with its package folder, its
    path in there, whether it is executable and its size."""
    members = 0
    for archive in sorted(archives.iterdir()):
        with gzip.open(archive) as packed, tarfile.open(fileobj=packed, mode="r|") as source:
            for member in source:
                members += 1
                package, *path = PurePosixPath(member.name).parts or [""]
                if members > MAX_MEMBERS or package != archive.stem:
                    raise ValueError("invalid archive entry")
                if member.isdir():
                    continue
                if not member.isfile():
                    raise ValueError("expected a regular package file")
                header = [package, "/".join(path), bool(member.mode & 0o111), member.size]
                output.write(json.dumps(header).encode() + b"\n")
                with source.extractfile(member) as data:
                    while block := data.read(65536):
                        output.write(block)
            # A list of files can end too early without an error. Only the end
            # of the compressed data shows that nothing is missing.
            while packed.read(65536):
                pass


if __name__ == "__main__":
    try:
        send(Path("/packages"), sys.stdout.buffer)
    except (ValueError, tarfile.TarError, EOFError, gzip.BadGzipFile, zlib.error):
        sys.exit(REFUSED)
