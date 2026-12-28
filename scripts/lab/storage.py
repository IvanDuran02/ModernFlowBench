"""Run only on a disposable KVM lab host. No host mount or network in guests."""
import os
import resource
import select
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path


MIB = 1 << 20
SIZE = 768 * MIB
RESERVE = 2 * 1024 * MIB


def trial(directory, fs, probe, kernel, initrd, firmware):
    start = time.monotonic()
    disk = directory / "job.raw"
    assert shutil.disk_usage(directory).free > SIZE + RESERVE
    with disk.open("xb") as f:
        os.posix_fallocate(f.fileno(), 0, SIZE)
    formatter = (["mkfs.xfs", "-i", "maxpct=1", "-K", "-q", "-f"] if fs == "xfs"
                 else ["mkfs.ext4", "-E", "nodiscard", "-N", "16384", "-q", "-F"])
    subprocess.run([*formatter, disk], check=True, timeout=30)
    assert disk.stat().st_blocks * 512 >= SIZE
    command = ["qemu-system-x86_64", "-L", firmware, "-nodefaults", "-nographic",
               "-serial", "stdio", "-no-reboot", "-accel", "kvm", "-cpu", "host",
               "-m", "1536", "-smp", "2", "-kernel", kernel, "-initrd", initrd,
               "-append", f"console=ttyS0 quiet mfb_guest=yes panic=1 probe={probe} fs={fs}",
               "-drive", "file=job.raw,format=raw,if=virtio,discard=ignore"]
    log = bytearray()
    stopped = False
    ready = None
    with subprocess.Popen(command, cwd=directory, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT) as vm:
        try:
            while True:
                if time.monotonic() - start > 60 or len(log) > 65536:
                    raise RuntimeError("VM time or serial output limit")
                if not select.select([vm.stdout], [], [], 1)[0]:
                    continue
                chunk = os.read(vm.stdout.fileno(), 4096)
                if not chunk:
                    break
                log.extend(chunk)
                if ready is None and b"MFB ready" in log:
                    ready = time.monotonic() - start
                if probe == "kill" and b"MFB writing" in log:
                    time.sleep(0.2)
                    vm.kill()
                    stopped = True
                    break
            code = vm.wait(timeout=5)
        finally:
            if vm.poll() is None:
                vm.kill()
                vm.wait()
    if not ready or not ((stopped and code == -9) or
                         (code == 0 and f"MFB passed {fs} {probe}".encode() in log)):
        raise RuntimeError(bytes(log[-1024:]))
    assert disk.stat().st_size == SIZE and shutil.disk_usage(directory).free > RESERVE
    disk.unlink()
    assert not list(directory.iterdir())
    print(fs, probe, "ready_s", round(ready, 2), "total_s", round(time.monotonic()-start, 2),
          "children_peak_KiB", resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss, flush=True)


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 4 or not all(Path(p).is_absolute() for p in sys.argv[1:]):
        sys.exit("Supply absolute kernel, initramfs and QEMU firmware paths with assertions enabled.")
    with tempfile.TemporaryDirectory() as scratch:
        trial(Path(scratch), "xfs", "quota", *sys.argv[1:])
        for filesystem in ["ext4", "xfs"]:
            for case in ["root", "volume", "cache", "logs", "tmp", "inodes", "kill", "root"]:
                trial(Path(scratch), filesystem, case, *sys.argv[1:])
