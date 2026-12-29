"""Opt-in synthetic build inside a transient systemd user service."""
import os
from pathlib import Path
import subprocess
import sys

if not __debug__:
    sys.exit("lab requires assertions")

# Check the actual limits under the service before running the build.
group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
quota, period = map(int, (group / "cpu.max").read_text().split())
assert 2 * quota == period
assert int((group / "memory.max").read_text()) == 128 << 20
assert int((group / "memory.swap.max").read_text()) == 0
assert int((group / "pids.max").read_text()) == 16
header = sys.stdin.buffer.readline(128)
source = sys.stdin.buffer.read(256)
assert header == b"#define ADDEND 7\n"
assert source in (b'#include "fixture.h"\nint answer(void){return 35+ADDEND;}\n',
                  b'#include "fixture.h"\nint answer(void){return 36+ADDEND;}\n')

# Only this fixed program and the two checked synthetic buffers enter the worker.
worker = r'''
import errno
import hashlib
import os
from pathlib import Path
import subprocess
import sys

assert not Path("/home").exists() and not Path("/etc").exists()
assert not list(Path.cwd().iterdir())
assert Path.cwd() == Path("/work")
assert set(os.environ) <= {"PATH", "HOME", "LC_CTYPE", "PWD"}
try:
    Path("/dep/fixture.h").write_bytes(b"poison")
except OSError as exc:
    assert exc.errno == errno.EROFS
else:
    raise RuntimeError("dependency was writable")
source = sys.stdin.buffer.read(256)
Path("prior-session-canary").write_bytes(source)
command = ["/usr/bin/gcc", "-nostdinc", "-I/dep", "-x", "c", "-"]
pp = subprocess.run([*command, "-E", "-P"], input=source, capture_output=True, check=True)
subprocess.run([*command, "-c", "-o", "fixture.o"], input=source, capture_output=True, check=True)
artifact = Path("fixture.o").read_bytes()
assert artifact.startswith(b"\x7fELF")

# A sudden write must hit the scratch ceiling, never a host volume.
stat = os.statvfs(".")
assert stat.f_blocks * stat.f_frsize == 4 << 20
try:
    with open("burst", "xb") as out:
        for _ in range(65):
            out.write(bytes(65536))
except OSError as exc:
    assert exc.errno == errno.ENOSPC
else:
    raise RuntimeError("scratch ceiling absent")

# Reach the actual process ceiling with bounded, short-lived children.
children = []
try:
    for _ in range(17):
        children.append(subprocess.Popen(["/usr/bin/sleep", "2"]))
    raise RuntimeError("process ceiling absent")
except OSError as exc:
    assert exc.errno == errno.EAGAIN
finally:
    for child in children:
        child.kill()
        child.wait()
sys.stdout.buffer.write(hashlib.sha256(pp.stdout).digest() + hashlib.sha256(artifact).digest())
'''
read_fd, write_fd = os.pipe()
os.write(write_fd, header)
os.close(write_fd)
try:
    command = [
        "/usr/bin/bwrap", "--die-with-parent", "--new-session", "--unshare-all",
        "--unshare-user", "--disable-userns", "--clearenv", "--setenv", "PATH", "/usr/bin",
        "--setenv", "HOME", "/work", "--ro-bind", "/usr", "/usr",
        "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
        "--symlink", "usr/lib64", "/lib64", "--dev-bind", "/dev/null", "/dev/null",
        "--dir", "/dep", "--ro-bind-data", str(read_fd), "/dep/fixture.h",
        "--size", "4194304", "--tmpfs", "/work", "--symlink", "work", "/tmp",
        "--remount-ro", "/", "--chdir", "/work",
        "/usr/bin/python3", "-I", "-S", "-c", worker,
    ]
    result = subprocess.run(command, input=source, pass_fds=(read_fd,),
                            stdout=subprocess.PIPE, timeout=8, check=True)
finally:
    os.close(read_fd)
assert int((group / "pids.events").read_text().split()[1]) > 0
assert len(result.stdout) == 64
sys.stdout.buffer.write(result.stdout)
