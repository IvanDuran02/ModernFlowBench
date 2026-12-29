"""Turn verified registry archives into a fresh Cargo directory source in scratch."""
import hashlib
import json
from pathlib import Path
import sys
import tarfile


MAX_BYTES = 96 << 20
MAX_FILES = 20_000
MAX_FILE = 16 << 20


def vendor(archives, home):
    packages = home / "vendor"
    packages.mkdir()
    remaining = MAX_BYTES
    entries = MAX_FILES
    for archive in sorted(archives.iterdir()):
        dest = packages / archive.stem
        dest.mkdir()
        files = {}
        with tarfile.open(archive, "r|gz") as source:
            for member in source:
                entries -= 1
                remaining -= member.size
                parts = Path(member.name).parts
                if (entries < 0 or remaining < 0 or not 0 <= member.size <= MAX_FILE
                        or not parts or parts[0] != archive.stem or ".." in parts):
                    raise ValueError("invalid archive entry")
                if member.isdir():
                    continue
                if not member.isfile() or len(parts) < 2:
                    raise ValueError("expected a regular package file")
                relative = Path(*parts[1:])
                target = dest / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                digest = hashlib.sha256()
                with source.extractfile(member) as data, target.open("xb") as output:
                    while block := data.read(65536):
                        output.write(block)
                        digest.update(block)
                if member.mode & 0o111:
                    target.chmod(0o700)
                files[str(relative)] = digest.hexdigest()
        with archive.open("rb") as stream:
            checksum = hashlib.sha256()
            while block := stream.read(65536):
                checksum.update(block)
        with (dest / ".cargo-checksum.json").open("x") as out:
            json.dump(dict(files=files, package=checksum.hexdigest()), out)
    cargo = home / ".cargo"
    cargo.mkdir()
    (cargo / "config.toml").write_text(
        '[source.crates-io]\nreplace-with = "prepared"\n'
        '[source.prepared]\ndirectory = "/tmp/vendor"\n'
    )


if __name__ == "__main__":
    try:
        vendor(Path("/packages"), Path("/tmp"))
    except (OSError, ValueError, tarfile.TarError, EOFError):
        sys.stdin.read()
        sys.stdout.write("archive")
        sys.exit(0)
