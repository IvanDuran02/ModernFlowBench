"""Read bounded, inert metadata from stdin only. Never import a project module."""
import ast
import json
import re
import resource
import sys
import tomllib
from functools import cache
from pathlib import PurePosixPath as Path

resource.setrlimit(resource.RLIMIT_AS, (128 << 20,) * 2)
resource.setrlimit(resource.RLIMIT_CPU, (2, 2))
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
files, entry, target, service = json.load(sys.stdin)
root = Path(entry).parent
parents = [root, *root.parents]
issues = []
settings = []
result = dict(issues=issues, settings=settings)
FAULTS = (AttributeError, KeyError, RecursionError, SyntaxError, TypeError, ValueError)


def ask(reason, found, missing, fix):
    issues.append(dict(reason=reason, found=found, missing=missing, fix=fix))


def option(table, key):
    # Cargo still reads these keys with an underscore in older editions.
    return table.get(key, table.get(key.replace("-", "_")))


def programs(manifest, package):
    """Follow Cargo's rules for finding src/main.rs and src/bin programs."""
    declared = {b["name"]: str(root / b.get("path", "")) for b in manifest.get("bin", [])}
    if not package.get("autobins", not declared or package.get("edition", "2015") != "2015"):
        return declared
    found = {package.get("name"): str(root / "src/main.rs")}
    for path in map(Path, files):
        if path.parent == root / "src/bin" and path.suffix == ".rs":
            found[path.stem] = str(path)
        if path.parent.parent == root / "src/bin" and path.name == "main.rs":
            found[path.parent.name] = str(path)
    return set(declared) | {n for n, p in found.items() if p in files and p not in declared.values()}


@cache
def parsed(path):
    # A large workspace asks for its top manifest once for each crate.
    return tomllib.loads(files.get(path, ""))


def workspace(entry):
    """Find the Cargo.lock that counts as Cargo does, or why it is unsupported."""
    root = Path(entry).parent
    for folder in [root, *root.parents]:
        path = str(folder / "Cargo.toml")
        manifest = parsed(path)
        if "workspace" in manifest.get("package", {}):
            return None, ("workspace", path, "a crate without package.workspace",
                          "A crate that names its workspace with package.workspace is not supported.")
        if "workspace" not in manifest:
            continue
        # Cargo compares both lists with this path name by name, even a pattern.
        named = lambda key: any(Path(entry).is_relative_to(folder / name) for name in manifest["workspace"].get(key, []))
        if folder != root and named("exclude") and not named("members"):
            return None, ("workspace", entry, "a member of the workspace",
                          "A crate that a workspace lists under exclude is not supported.")
        return str(folder / "Cargo.lock"), None
    return str(root / "Cargo.lock"), None


def rust():
    manifest = parsed(entry)
    package = manifest.get("package", {})
    name = package.get("name")
    virtual = "package" not in manifest and "workspace" in manifest
    result["lock"], unsupported = workspace(entry)
    if unsupported:
        ask(*unsupported)
    review, crates = set(), []
    for path, text in files.items():
        if path.split("/")[-1] in ("rust-toolchain.toml", "rust-toolchain", "build.rs") or path.endswith((".cargo/config", ".cargo/config.toml")):
            review.add(path)
        if Path(path).name != "Cargo.toml":
            continue
        # Other manifests only add hints. A broken test fixture is no obstacle.
        try:
            data = parsed(path)
            if option(data.get("lib", {}), "proc-macro"):
                review.add(f"{path} (proc macro)")
            build = data.get("package", {}).get("build")
            if isinstance(build, str):
                review.add(str(Path(path).parent / build))
            if virtual and "package" in data and Path(path).is_relative_to(root) and workspace(path)[0]:
                crates.append(path)
        except FAULTS:
            review.add(f"{path} (unreadable)")
    settings.extend(sorted(review))
    for parent in parents:
        pins = [str(parent / p) for p in ("rust-toolchain", "rust-toolchain.toml") if str(parent / p) in files]
        if pins:
            if len(pins) > 1:
                ask("toolchain_pin", pins, "one channel", "Keep only one toolchain file.")
                break
            text = files[pins[0]].strip()
            if pins[0].endswith(".toml") or not re.fullmatch(r"[a-zA-Z0-9.+_-]+", text):
                text = tomllib.loads(text)["toolchain"]["channel"]
            if not re.fullmatch(r"[a-zA-Z0-9.+_-]{1,128}", text):
                raise ValueError()
            result["channel"] = text
            break
    targets = []
    lib = manifest.get("lib", {})
    found = str(root / lib.get("path", "src/lib.rs")) in files
    library = "lib" in manifest or found and package.get("autolib", True)
    if library and found and not option(lib, "proc-macro") and set(option(lib, "crate-type") or ["lib"]) & {"lib", "rlib"}:
        targets.append("lib:" + lib.get("name", name))
        library = False
    targets += ["bin:" + b for b in sorted(programs(manifest, package))]
    # Cargo builds a library under its name without hyphens. Both names are right.
    plain = lambda t: t.replace("-", "_") if t and t.startswith("lib:") else t
    named = [t for t in targets if plain(t) == plain(target)]
    if virtual:
        ask("project_root", sorted(crates), "one crate of the workspace", "This file has no package of its own. Choose a crate.")
    elif not targets:
        ask("rust_target", entry, "a build target", "Select a library or declare a [[bin]] program.")
    elif target is None and library:
        ask("rust_target", targets, "a supported library",
            "The library's type or path is not supported. Choose a program to continue without it.")
    elif not named and (target is not None or len(targets) > 1):
        ask("rust_target", targets, "one target", "Choose a library or program.")
    else:
        chosen = (named or targets)[0]
        if not re.fullmatch(r"(lib|bin):[a-zA-Z0-9_][a-zA-Z0-9_-]{0,127}", chosen):
            raise ValueError()
        result["target"] = chosen


def python():
    imports = set()
    for node in ast.walk(ast.parse(files[entry])):
        if isinstance(node, ast.Import):
            imports.update(alias.name.split(".")[0] for alias in node.names)
        if isinstance(node, ast.ImportFrom) and node.module and not node.level:
            imports.add(node.module.split(".")[0])
    # Any part of a module's path can be the name of a local package.
    local = {part for p in files if p.endswith(".py") for part in Path(p).with_suffix("").parts}
    packages = imports - sys.stdlib_module_names - local
    for parent in parents:
        for line in files.get(str(parent / "requirements.txt"), "").splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                packages.add(re.split(r"[^a-zA-Z0-9_.-]", line.strip())[0])
        project = tomllib.loads(files.get(str(parent / "pyproject.toml"), ""))
        packages.update(re.split(r"[^a-zA-Z0-9_.-]", dep)[0] for dep in project.get("project", {}).get("dependencies", []))
    databases = (imports | packages) & {"psycopg", "psycopg2", "asyncpg", "mysql", "pymysql", "pymongo"}
    if databases:
        ask("database", sorted(databases), "SQLite only", "Choose a service using SQLite.")
    elif packages:
        ask("python_packages", sorted(packages), "standard library only", "Choose a self-contained API.")
    if not service:
        choices = []
        for base in parents:
            db = base / "db"
            if str(db / "migrate.sql") in files:
                choices.append(str(db / "migrate.sql"))
            if any(p.startswith(f"{db}/migrations/") and p.endswith(".sql") for p in files):
                choices.append(str(db / "migrations"))
        seeds = [str(p / "db/seed.sql") for p in parents if str(p / "db/seed.sql") in files]
        for key, items in [("migration", choices), ("seed", seeds)]:
            if len(items) == 1:
                result[key] = items[0]
            else:
                ask(key, items, "one SQL input", f"Set the SQLite {key} path.")


try:
    rust() if entry.endswith("Cargo.toml") else python()
    print(json.dumps(result))
except FAULTS:
    ask("metadata", entry, "supported project metadata", "Check the manifest, channel and entry point syntax.")
    print(json.dumps(result))
