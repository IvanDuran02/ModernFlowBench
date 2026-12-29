"""Inside the build sandbox. The only output is an untrusted executable."""
import json
import os
import stat
import subprocess
import sys
from pathlib import Path


def compile_probe(recipe, probe):
    # Give the compiler source on stdin. No probe file in /work or host
    # command line, no question, and no expected answer even in this helper.
    artifact = Path("/tmp/out") / recipe["artifact"]
    if probe == "executable":
        return artifact
    if "rust_function" in probe:
        source = """
        fn main() {
            let input = std::io::read_to_string(std::io::stdin()).unwrap();
            print!("{}", subject::FUNCTION(input.trim().parse().unwrap()));
        }
        """.replace("FUNCTION", probe["rust_function"])
    else:
        source = probe["rust_source"]
    output = "/tmp/probe"
    args = ["/tools/bin/rustc", "--edition=2021", "--crate-name", "probe",
            "--extern", f"subject={artifact}", "-L", f"dependency={artifact.parent}/deps",
            "-o", output, "-"]
    for option in recipe["argv"]:
        if option.startswith("target.x86_64-unknown-linux-gnu.linker="):
            args += ["-C", "linker=" + json.loads(option.split("=", 1)[1])]
    result = subprocess.run(args, input=source.encode(), stdout=subprocess.DEVNULL)
    if result.returncode != 0:
        # Cargo built the project. The requested interface is unavailable.
        # This marker cannot supply any answers.
        sys.stdout.buffer.write(b"probe-unavailable")
        sys.exit(0)
    return Path(output)


job = json.load(sys.stdin)
recipe = job["recipe"]
os.chdir(Path("/work") / recipe["root"])
subprocess.run(recipe["argv"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, check=True)
if "probe" not in job:
    artifact = (Path("/tmp/out") / recipe["artifact"]).lstat()
    if not stat.S_ISREG(artifact.st_mode) or not artifact.st_size:
        sys.exit(1)
    sys.stdout.buffer.write(b"built")
    sys.exit(0)
binary = compile_probe(recipe, job["probe"])
fd = os.open(binary, os.O_PATH | os.O_NOFOLLOW)
file = os.fstat(fd)
if not stat.S_ISREG(file.st_mode) or not 0 < file.st_size <= 16 << 20:
    sys.exit(1)
with open(f"/proc/self/fd/{fd}", "rb") as stream:
    data = stream.read(file.st_size + 1)
    if len(data) != file.st_size:
        sys.exit(1)
    sys.stdout.buffer.write(data)
