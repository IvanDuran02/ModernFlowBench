"""Inside Bubblewrap. Send the files of registry archives to the host, which
checks every path and size again and writes them itself. The files have to be
the ones that Cargo unpacks. So an archive is refused if Python could read it
differently. Cargo itself never writes such an archive."""
import gzip
import json
from pathlib import Path, PurePosixPath
import sys
import tarfile
import zlib

MAX_MEMBERS = 20_000
# Never in the output, where it could pass for the end of a file.
REFUSED = 3


class Entry(tarfile.TarInfo):
    @classmethod
    def fromtarfile(cls, archive):
        """At a header that Python cannot read, the list of files would just
        end. Cargo reads on or reports an error."""
        try:
            return super().fromtarfile(archive)
        except (tarfile.InvalidHeaderError, tarfile.TruncatedHeaderError) as error:
            raise ValueError("unreadable entry") from error


def complete(archive):
    """Cargo ignores what follows the first compressed part, Python does not."""
    part = zlib.decompressobj(wbits=31)
    with archive.open("rb") as file:
        # One block can grow to 4 MiB.
        while block := file.read(4096):
            part.decompress(block)
    if not part.eof or part.unused_data:
        raise ValueError("expected one complete compressed part")


def send(archives, output):
    """Before the bytes of each file comes a line with its package folder, its
    path in there, whether it is executable and its size."""
    members = 0
    for archive in sorted(archives.iterdir()):
        complete(archive)
        with gzip.open(archive) as packed, tarfile.open(fileobj=packed, mode="r|", tarinfo=Entry) as source:
            for member in source:
                members += 1
                package, *path = PurePosixPath(member.name).parts or [""]
                # Python also applies a field for the start of a path to formats
                # that do not have it. Then the package folder comes twice.
                if members > MAX_MEMBERS or package != archive.stem or package in path or member.pax_headers:
                    raise ValueError("invalid archive entry")
                if member.isdir() and not member.size:
                    continue
                if member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or member.name.endswith("/"):
                    raise ValueError("expected a regular package file")
                if path[-1:] == [".cargo-ok"]:
                    # Cargo leaves it out, because it writes its own.
                    continue
                header = [package, "/".join(path), bool(member.mode & 0o111), member.size]
                output.write(json.dumps(header).encode() + b"\n")
                with source.extractfile(member) as data:
                    while block := data.read(65536):
                        output.write(block)


if __name__ == "__main__":
    try:
        send(Path("/packages"), sys.stdout.buffer)
    except (ValueError, tarfile.TarError, zlib.error):
        sys.exit(REFUSED)
