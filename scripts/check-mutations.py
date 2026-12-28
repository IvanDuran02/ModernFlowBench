#!/usr/bin/env python3
"""Replay the M1 audit's regressions in a throwaway workspace."""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# Replace exactly one expression. Compilation failures and unrelated test
# failures never count as a successful detection.
CASES = [
    ("cli", "lib.rs", 'verdict["drift"] == "matched"', "true", "matrix_hole"),
    ("cli", "lib.rs", 'if incomplete {3}else{0}', "0", "matrix_hole"),
    ("cli", "lib.rs", 'row["usage"]["cost_usd_micros"]["value"].as_u64()',
     "Some(0)", "matrix_hole"),
    ("cli", "lib.rs", 'require(row["run_id"] == design.run["run_id"])?;', "", "matrix_hole"),
    ("cli", "store.rs", 'counts == (self.seen.len(), self.dispatches.len(), self.objects.len())',
     "true", "forged_frozen"),
    ("core", "inventory.rs", 'if run(&original, driver.unchanged).is_some() {',
     "if false {", "same_missing_report"),
]


def run(work, crate, test):
    package = "modernflowbench" if crate == "cli" else "modernflowbench-core"
    return subprocess.run(
        ["cargo", "test", "--offline", "--locked", "-p", package, "--lib", test],
        cwd=work, env={**os.environ, "CARGO_TARGET_DIR": str(work / "target")},
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180,
    )


def check(work):
    for filename in ["Cargo.toml", "Cargo.lock"]:
        shutil.copy(ROOT / filename, work)
    for folder in ["crates", "plan"]:
        shutil.copytree(ROOT / folder, work / folder, symlinks=True)
    for crate in ("cli", "core"):
        baseline = run(work, crate, "")
        if baseline.returncode:
            raise RuntimeError(baseline.stdout)
    for crate, filename, old, new, test in CASES:
        path = work / f"crates/bench-{crate}/src/{filename}"
        if not path.resolve().is_relative_to(work):
            raise RuntimeError("mutation target escaped the temporary workspace")
        original = path.read_text()
        if original.count(old) != 1:
            raise RuntimeError(f"Update mutation target in {filename}: {old}")
        try:
            path.write_text(original.replace(old, new))
            result = run(work, crate, test)
            if not result.returncode or f"::{test} ... FAILED" not in result.stdout:
                raise RuntimeError(f"Mutation escaped {test}: {old}\n{result.stdout}")
            print(f"{test} caught the regression in {filename}")
        finally:
            path.write_text(original)


with tempfile.TemporaryDirectory() as directory:
    check(Path(directory).resolve())
