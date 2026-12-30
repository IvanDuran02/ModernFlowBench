"""Prepare only the root package's regression manifest, before running Cargo."""
import datetime
import json
import math
import posixpath
import sys
from pathlib import Path


def toml(value):
    # Emit parsed values as TOML literals, including arbitrary metadata.
    if isinstance(value, dict):
        return "{" + ", ".join(f"{toml(k)} = {toml(v)}" for k, v in value.items()) + "}"
    if isinstance(value, list):
        return "[" + ", ".join(map(toml, value)) + "]"
    if isinstance(value, (datetime.date, datetime.time)):
        return value.isoformat()
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    return json.dumps(value, ensure_ascii=False).replace("\x7f", "\\u007f")


def restore(original, edited, key):
    if original.get(key) == edited.get(key):
        return False
    if key in original:
        edited[key] = original[key]
    else:
        edited.pop(key)
    return True


def effective(original, edited):
    def package(manifest):
        return manifest.get("package", manifest.get("project", {}))

    def under_tests(target):
        return posixpath.normpath(target.get("path", "")).startswith("tests/")

    changed = restore(original, edited, "test")
    changed |= restore(package(original), package(edited), "autotests")
    for kind in ("bin", "example", "bench"):
        before = [t for t in original.get(kind, []) if under_tests(t)]
        targets = edited.get(kind, [])
        if before != [t for t in targets if under_tests(t)]:
            keep = [t for t in targets if not under_tests(t)] + before
            changed = True
            if keep:
                edited[kind] = keep
            else:
                del edited[kind]
    if not changed:
        return b""
    return "".join(f"{toml(k)} = {toml(v)}\n" for k, v in edited.items()).encode()


if __name__ == "__main__":
    import tomllib

    edited = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8-sig"))
    if sys.argv[1:] == ["check"]:
        sys.stdout.buffer.write(b"parsed")
    else:
        original = tomllib.loads(sys.stdin.buffer.read().decode("utf-8-sig"))
        sys.stdout.buffer.write(effective(original, edited))
