"""Inside the build sandbox. The only output is an untrusted executable."""
import hashlib
import json
import os
import stat
import subprocess
import sys
from pathlib import Path

OUT = "/tmp/out/"
NATIVE = "x86_64-unknown-linux-gnu/"
LOADER = "/lib64/ld-linux-x86-64.so.2"


def finish(marker):
    # Cargo built the project. A marker cannot supply any answers.
    sys.stdout.buffer.write(marker)
    sys.exit(0)


def layouts(recipe):
    """A build.target moves even a native Cargo artifact and its deps/
    directory under the target's name. An edit can add, change or remove it.
    The first folder of the recipe's path is a target or a profile, and any
    name fits both. So try the path as it is, then without that folder."""
    names = [recipe["artifact"]]
    if names[0].count("/") > 1:
        names.append(names[0].split("/", 1)[1])
    return names, [place + name for name in names for place in ("", NATIVE)]


def artifact_path(recipe):
    path = Path(OUT, recipe["artifact"])
    if recipe["argv"][0] != "/tools/bin/cargo":
        return path
    names, places = layouts(recipe)
    for place in places:
        if Path(OUT, place).exists():
            return Path(OUT, place)
    if any(any(Path(OUT).glob("*/" + name)) for name in names):
        finish(b"probe-unlinked")
    return path


def build_library(recipe):
    """Ask Cargo where it put everything. Project code can print such lines
    too, but they only select paths inside this sandbox."""
    built, search = set(), {}
    names, places = layouts(recipe)
    with subprocess.Popen([*recipe["argv"], "--message-format=json"],
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as cargo:
        while line := cargo.stdout.readline(1 << 20):
            if not line.startswith((b'{"reason":"compiler-artifact",', b'{"reason":"build-script-executed",')):
                continue
            try:
                message = json.loads(line)
            except ValueError:
                continue
            files = message.get("filenames", [])
            built |= {file for file in files if file.startswith(OUT) and file.endswith(tuple("/" + name for name in names))}
            for option in [f"dependency={Path(file).parent}" for file in files] + message.get("linked_paths", []):
                if len(search) < 4096:
                    search[option] = None
    if cargo.returncode:
        sys.exit(1)
    if not built:
        finish(b"probe-unavailable")
    # Cargo can also build for another target only.
    library = next((OUT + place for place in places if OUT + place in built), None)
    if library is None:
        finish(b"probe-unlinked")
    return library, [arg for option in search for arg in ("-L", option)]


def compile_probe(recipe, probe):
    # Give the compiler source on stdin. No probe file in /work or host
    # command line, no question, and no expected answer even in this helper.
    if "rust_function" in probe:
        source = """
        fn main() {
            let input = std::io::read_to_string(std::io::stdin()).unwrap();
            print!("{}", subject::FUNCTION(input.trim().parse().unwrap()));
        }
        """.replace("FUNCTION", probe["rust_function"])
    else:
        source = probe["rust_source"]
    library, search = build_library(recipe)
    args = ["/tools/bin/rustc", "--edition=2021", "--crate-name", "probe",
            "--extern", f"subject={library}", *search]
    for option in recipe["argv"]:
        if option.startswith("target.x86_64-unknown-linux-gnu.linker="):
            args += ["-C", "linker=" + json.loads(option.split("=", 1)[1])]

    def compiles(source, *options):
        # Project rustflags can force abort despite the profile override.
        # Try both consumers under the same build deadline, preserving the
        # normal unwinding behavior when the first one links.
        return any(subprocess.run([*args, *options, *flags, "-"], input=source.encode(),
                                  stdout=subprocess.DEVNULL).returncode == 0
                   for flags in ([], ["-C", "panic=abort"]))

    if compiles(source, "-o", "/tmp/probe"):
        return Path("/tmp/probe")
    # Only a missing or different interface is the project's fault. A type
    # check needs no linker, so it tells that apart from the other causes.
    check = "--emit=metadata", "-o", "/tmp/probe.rmeta"
    if compiles("extern crate subject; fn main() {}", *check) and not compiles(source, *check):
        finish(b"probe-unavailable")
    finish(b"probe-unlinked")


def number(data, start, end):
    return int.from_bytes(data[start:end], "little")


def loader(data):
    """The loader that a 64-bit program names. Static programs have none."""
    if data[4:5] != b"\x02":
        return None
    for i in range(number(data, 56, 58)):
        at = number(data, 32, 40) + i * number(data, 54, 56)
        if number(data, at, at + 4) == 3:
            start = number(data, at + 8, at + 16)
            return data[start:start + number(data, at + 32, at + 40)].rstrip(b"\0")
    return None


def libraries(binary, data):
    """A digest of the files that the system's loader finds for a program,
    asked as ldd does. The program does not start, but a library that it names
    for auditing the loader can run code."""
    places = []
    if own := loader(data):
        if not os.path.exists(own):
            finish(b"probe-unlinked")
        places.append(os.path.realpath(os.fsdecode(own)))
    if places == [os.path.realpath(LOADER)]:
        with subprocess.Popen([LOADER, str(binary)], env={**os.environ, "LD_TRACE_LOADED_OBJECTS": "1"},
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as trace:
            lines = os.fsdecode(trace.stdout.read(1 << 20)).split("\n")
        for line in lines:
            place = line.split(" => ")[-1].strip()
            if place == "not found":
                finish(b"probe-unlinked")
            # Other lines have no path, such as the one of the kernel's library.
            if "/" in place:
                places.append(os.path.realpath(place.rsplit(" (0x", 1)[0]))
    return hashlib.sha256(os.fsencode("\n".join(places))).hexdigest().encode()


def main():
    job = json.load(sys.stdin)
    if "program" in job:
        # In a sandbox like the one for a question, without the build folder.
        finish(libraries(job["program"], Path(job["program"]).read_bytes()))
    recipe = job["recipe"]
    os.chdir(Path("/work") / recipe["root"])
    if job.get("probe", "executable") == "executable":
        subprocess.run(recipe["argv"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, check=True)
        binary = artifact_path(recipe)
    else:
        binary = compile_probe(recipe, job["probe"])
    if "probe" not in job:
        artifact = binary.lstat()
        if not stat.S_ISREG(artifact.st_mode) or not artifact.st_size:
            sys.exit(1)
        finish(b"built")
    fd = os.open(binary, os.O_PATH | os.O_NOFOLLOW)
    file = os.fstat(fd)
    if not stat.S_ISREG(file.st_mode) or not 0 < file.st_size <= 16 << 20:
        sys.exit(1)
    with open(f"/proc/self/fd/{fd}", "rb") as stream:
        data = stream.read(file.st_size + 1)
    if len(data) != file.st_size:
        sys.exit(1)
    sys.stdout.buffer.write(libraries(binary, data) + data)


if __name__ == "__main__":
    main()
