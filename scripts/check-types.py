#!/usr/bin/env python3
"""Check the actual compiler diagnostics from the public lifecycle examples."""

import json
import re
import subprocess
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
build = subprocess.check_output(
    ["cargo", "build", "--offline", "--locked", "-p", "modernflowbench-core",
     "--message-format=json"], cwd=root, text=True,
)
dependencies = sorted({Path(path).parent for line in build.splitlines()
                       for path in json.loads(line).get("filenames", [])})
library, = [
    Path(path)
    for line in build.splitlines()
    if (item := json.loads(line)).get("target", {}).get("name") == "modernflowbench_core"
    for path in item.get("filenames", []) if path.endswith(".rlib")
]
examples = []
for module, codes in {
    "inventory.rs": ["E0599", "", "E0599", "E0451"],
    "suite/grade.rs": ["E0451", ""],
    "suite/mod.rs": ["E0599", "", "E0599", "", "E0451"],
}.items():
    docs = (root / "crates/bench-core/src" / module).read_text()
    docs = docs.replace("//! ", "").replace("//!\n", "\n")
    found = re.findall(r"```(?:compile_fail,(E\d+))?\n(.*?)```", docs, re.S)
    assert [code for code, _ in found] == codes, module
    examples += found
with tempfile.TemporaryDirectory() as directory:
    for expected, source in examples:
        rustc = subprocess.run(
            ["rustc", "--edition=2024", "--emit=metadata", "--error-format=json",
             "--extern", f"modernflowbench_core={library}",
             *[f"-Ldependency={path}" for path in dependencies], "-"],
            input="fn main() {\n" + source + "}\n", cwd=directory,
            text=True, capture_output=True, timeout=30,
        )
        codes = [
            d["code"]["code"] for line in rustc.stderr.splitlines()
            if (d := json.loads(line)).get("level") == "error" and d.get("code")
        ]
        if codes != ([expected] if expected else []) or bool(rustc.returncode) != bool(expected):
            raise RuntimeError(f"Unexpected diagnostics for {source}\n{rustc.stderr}")
print("Lifecycle examples produced the intended compiler diagnostics.")
