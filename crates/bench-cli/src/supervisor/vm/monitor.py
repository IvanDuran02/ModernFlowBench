"""Trusted process in a bounded transient service. No guest mounts on the host."""
import fcntl
import hashlib
import os
from pathlib import Path
import select
import stat
import subprocess
import sys
import tempfile
import time

MIB = 1 << 20
DISK = 32 * MIB
RESERVE = 256 * MIB
SERIAL = 65536
STACK_SHA256 = "b51d73779e624bb528f922a7d8697501a780c1a74135e26c48fd6e2750539e46"
LIBRARIES = {
    "libcapstone.so.5": "682d8f1d8dbad76b2748ca55f2e5ddbbdf23ab61f5c5933aecfbbf07a3e546b9",
    "libcbor.so.0.14": "0126c6aac3405a9d184b281189a3e30f11bf668bd118bc94108bd96041bf5679",
    "libdaxctl.so.1": "60aa5dd14a6bf476a06d315fb68b82e38b207ddc6be168a74eed452e0149c797",
    "libfdt.so.1": "a3ecad741b53e3c86322ad993a772292485d9f0004d0c904a3d93f091bf980c1",
    "libibverbs.so.1": "10338aa839f57e710ce45b0b203cf702c56e760349d638fd280c190325827e5e",
    "librdmacm.so.1": "eba6f32bad7ede81e1e35715c13985406f4586f7db7a3b0e30704b5ca724c6f9",
    "libslirp.so.0": "04f71edbea9f55a2dfefd76850926ab83352f5b926d60ac29757307d6f43aac9",
    "libvdeplug.so.3": "a08ae4bb52776d7fd472b62fda292537c0f3420db5d1b6dc5b921779935d2953",
    "libxdp.so.1": "6bbe9878994a920d70bc706a850800ad7ba49a90c427a030b30bdc62c9fbefd0",
}


def require(condition):
    if not condition:
        raise RuntimeError("VM lab invariant failed")


def checked(path, expected):
    require(path.is_file() and not path.is_symlink())
    with path.open("rb") as source:
        require(hashlib.file_digest(source, "sha256").hexdigest() == expected)
    return path


def now():
    return time.clock_gettime_ns(time.CLOCK_BOOTTIME) // 1_000_000


def check_service():
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::")[1])
    quota, period = map(int, (group / "cpu.max").read_text().split())
    require(quota == period)
    for name, limit in (("memory.max", 512 * MIB), ("memory.swap.max", 0), ("pids.max", 32)):
        require(int((group / name).read_text()) == limit)
    # fd 0 must be the locked open description passed by the controller.
    require(stat.S_ISREG(os.fstat(0).st_mode))
    with open("/proc/self/fd/0", "rb") as other:
        try:
            fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        raise RuntimeError("runtime lock missing")


def initrd(busybox, init, payload, stack):
    # Small newc image in RAM. No archive extraction, guest input paths or host mounts.
    data = bytearray()

    def entry(name, mode, content=b""):
        fields = (len(data)+1, mode, 0, 0, 1, 0, len(content), 0, 0, 0, 0, len(name)+1, 0)
        data.extend(("070701" + "".join(f"{x:08x}" for x in fields) + name + "\0").encode())
        data.extend(bytes(-len(data) % 4))
        data.extend(content)
        data.extend(bytes(-len(data) % 4))

    for directory in ("bin", "dev", "job"):
        entry(directory, stat.S_IFDIR | 0o755)
    entry("bin/busybox", stat.S_IFREG | 0o755, busybox.read_bytes())
    if stack is not None:
        entry("bin/stack-lab", stat.S_IFREG | 0o755, stack)
    entry("init", stat.S_IFREG | 0o755, init.encode())
    entry("input", stat.S_IFREG | 0o400, payload)
    entry("TRAILER!!!", 0)
    data.extend(bytes(-len(data) % 512))
    fd = os.memfd_create("mfb-init")
    require(os.write(fd, data) == len(data))
    return fd


def provision(disk):
    fs = os.fstatvfs(disk)
    require(fs.f_bavail * fs.f_frsize >= RESERVE + DISK and fs.f_favail >= 16)
    os.posix_fallocate(disk, 0, DISK)
    subprocess.run(["/usr/bin/mkfs.ext4", "-q", "-F", "-E", "nodiscard,lazy_itable_init=0",
                    "-m", "0", "-N", "1024", "-b", "4096", f"/proc/self/fd/{disk}"],
                   pass_fds=(disk,), check=True, stdin=subprocess.DEVNULL, timeout=3)
    require(os.fstat(disk).st_blocks * 512 >= DISK)


def supervise(vm, deadline, probe, digest):
    output = bytearray()
    ready = False
    while True:
        remaining = deadline - now()
        if remaining <= 0:
            require(vm.poll() is None)
            return "expired"
        if not select.select([vm.stdout], [], [], min(0.05, remaining / 1000))[0]:
            continue
        chunk = os.read(vm.stdout.fileno(), min(4096, SERIAL + 1 - len(output)))
        if not chunk:
            break
        output.extend(chunk)
        if len(output) > SERIAL:
            return "overflow"
        if not ready and b"MFB ready\r\n" in output:
            # Confirm that QEMU itself retains the protected inode, even if
            # this monitor dies before the manager stops its cgroup.
            expected = os.fstat(0)
            require(any(os.path.samestat(expected, fd.stat())
                        for fd in Path(f"/proc/{vm.pid}/fd").iterdir()))
            ready = True
            print("ready", flush=True)
    require(vm.wait(timeout=1) == 0 and now() < deadline and ready)
    marker = f"MFB passed {probe} {digest}\r\n".encode()
    require(output.count(marker) == 1)
    return "passed"


# The controller accepts only these fixed stage names on failure.
stage = "service"


def main():
    global stage
    root, kernel, probe, deadline, init = sys.argv[1:]
    deadline = int(deadline)
    require(probe in ("disk", "inodes", "noise", "hang", "stacks") and 0 < deadline - now() <= 15000)
    check_service()
    stage = "installation"
    root = Path(root)
    # Dedicated lab installation only, including a closed library search path.
    require(root.resolve(strict=True) == root and root.stat().st_uid == os.getuid())
    require(root.stat().st_mode & 0o077 == 0)
    libraries = root / "lib"
    require(not libraries.is_symlink() and set(os.listdir(libraries)) == set(LIBRARIES))
    for name, expected in LIBRARIES.items():
        checked(libraries / name, expected)
    qemu = checked(root / "usr/bin/qemu-system-x86_64",
                   "8cc3545d26692ed42549f6dec529d717d0af91c0dbbf7da78f720bf18ddc3f5f")
    kernel = checked(Path(kernel), "9a11541559fae300004c654b53be8e4ce95555870b36f5068267eb94cad45d19")
    firmware = root / "usr/share/qemu"
    checked(firmware / "bios-256k.bin", "b7dea28b1ab93d43f427232f5f6ab07c828fd97765d9b1daaf1b1712b39946e2")
    checked(firmware / "linuxboot_dma.bin", "9c49e255340c78fc12e54ed043462bca02fb7fca29b7cfab62ff88a5344b6950")
    checked(firmware / "kvmvapic.bin", "cdf057a71b07e3b52b19cbe210bdefa59250d01a9810b960f7fe1f98eed95a27")
    busybox = checked(root / "usr/bin/busybox", "5b882b9edba7516ecb6f0b15f92c900bbd64230ef255142b96d7dd0d60783406")
    stack = None
    if probe == "stacks":
        guest = root / "stack-lab"
        require(guest.is_file() and not guest.is_symlink())
        with guest.open("rb") as source:
            stack = source.read(4 * MIB + 1)
        require(len(stack) <= 4 * MIB and hashlib.sha256(stack).hexdigest() == STACK_SHA256)
    stage = "kvm"
    with open("/dev/kvm", "r+b", buffering=0):
        pass
    stage = "service"
    # The nonce stays outside the guest.
    image = os.pread(0, 4097, 0)
    require(64 < len(image) <= 4096)
    payload = image[64:]
    digest = hashlib.sha256(payload).hexdigest()
    archive = initrd(busybox, init, payload, stack)
    lock = os.dup(0)
    stage = "storage"
    with tempfile.TemporaryFile(dir="/var/tmp") as backing:
        disk = backing.fileno()
        require(os.fstat(disk).st_nlink == 0)
        provision(disk)
        fs = os.fstatvfs(disk)
        require(fs.f_bavail * fs.f_frsize >= RESERVE and fs.f_favail >= 16)
        readonly = os.open(f"/proc/self/fd/{disk}", os.O_RDONLY)
        stage = "guest"
        command = [
            qemu, "-L", firmware, "-nodefaults", "-nic", "none", "-nographic",
            "-serial", "stdio", "-no-reboot", "-accel", "kvm", "-cpu", "host",
            "-m", "256", "-smp", "1", "-kernel", kernel, "-initrd", f"/proc/self/fd/{archive}",
            "-append", f"console=ttyS0 quiet mfb_vm=yes panic=1 probe={probe}",
            "-add-fd", f"fd={lock},set=1", "-add-fd", f"fd={disk},set=2",
            "-add-fd", f"fd={readonly},set=2",
            "-drive", "file=/dev/fdset/2,format=raw,if=virtio,discard=ignore",
        ]
        require(now() < deadline)
        with subprocess.Popen(command, pass_fds=(archive, lock, disk, readonly), stdin=subprocess.DEVNULL,
                              env={"LD_LIBRARY_PATH": str(libraries)},
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as vm:
            try:
                result = supervise(vm, deadline, probe, digest)
            finally:
                if vm.poll() is None:
                    vm.kill()
                    vm.wait(timeout=2)
        stage = "storage"
        require(os.fstat(disk).st_size == DISK and os.fstat(disk).st_blocks * 512 >= DISK)
        os.close(readonly)
    print(result, flush=True)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        print(stage, flush=True)
        sys.exit(1)
