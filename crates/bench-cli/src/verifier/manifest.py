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

    def identity(target):
        return target.get("name"), posixpath.normpath(target.get("path", ""))

    changed = restore(original, edited, "test")
    changed |= restore(package(original), package(edited), "autotests")
    for kind in ("bin", "example", "bench"):
        before = {identity(target) for target in original.get(kind, [])}
        targets = edited.get(kind, [])
        keep = [target for target in targets
                if not identity(target)[1].startswith("tests/") or identity(target) in before]
        if len(keep) != len(targets):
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

    original = tomllib.loads(sys.stdin.buffer.read().decode("utf-8-sig"))
    edited = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8-sig"))
    sys.stdout.buffer.write(effective(original, edited))
