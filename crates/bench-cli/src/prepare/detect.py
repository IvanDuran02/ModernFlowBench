"""Read bounded, inert metadata from stdin only. Never import a project module."""
import ast
import json
import re
import resource
import sys
import tomllib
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


def ask(reason, found, missing, fix):
    issues.append(dict(reason=reason, found=found, missing=missing, fix=fix))


def rust():
    manifest = tomllib.loads(files[entry])
    package = manifest.get("package", {})
    name = package.get("name")
    if "workspace" in package or any("workspace" in tomllib.loads(files.get(str(d / "Cargo.toml"), "")) for d in root.parents):
        ask("workspace", entry, "unambiguous lock", "Choose a standalone crate or the workspace root package.")
    for path, text in files.items():
        if path.split("/")[-1] in ("rust-toolchain.toml", "rust-toolchain", "build.rs") or path.endswith((".cargo/config", ".cargo/config.toml")):
            settings.append(path)
        if Path(path).name == "Cargo.toml":
            data = tomllib.loads(text)
            if data.get("lib", {}).get("proc-macro"):
                settings.append(f"{path} (proc macro)")
            build = data.get("package", {}).get("build")
            if isinstance(build, str):
                settings.append(str(Path(path).parent / build))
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
    if ("lib" in manifest or package.get("autolib", True)) and str(root / lib.get("path", "src/lib.rs")) in files:
        if not lib.get("proc-macro") and set(lib.get("crate-type", ["lib"])) & {"lib", "rlib"}:
            targets.append("lib:" + lib.get("name", name))
    bins = {b["name"] for b in manifest.get("bin", [])}
    if package.get("autobins", True) and str(root / "src/main.rs") in files:
        bins.add(name)
    targets += ["bin:" + b for b in sorted(bins)]
    if not targets:
        ask("rust_target", entry, "a build target", "Select a library or declare a [[bin]] program.")
    elif target not in targets and (target is not None or len(targets) > 1):
        ask("rust_target", targets, "one target", "Choose a library or program.")
    else:
        chosen = target or targets[0]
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
    local = {Path(p).stem for p in files if p.endswith(".py")}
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
except (AttributeError, KeyError, SyntaxError, TypeError, ValueError):
    ask("metadata", entry, "supported project metadata", "Check the manifest, channel and entry point syntax.")
    print(json.dumps(result))
