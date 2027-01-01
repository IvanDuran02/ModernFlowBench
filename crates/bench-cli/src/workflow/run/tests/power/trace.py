"""Run a command and record, in order, everything that changes one folder, and
when it is told to reach the disk. Only for Linux on x86-64.

The kernel stops the command at each of these calls, so nothing in it has to
know about this, and no library in between can hide a call."""

import ctypes
import os
import signal
import struct

LIBC = ctypes.CDLL(None, use_errno=True)
LIBC.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]
LIBC.ptrace.restype = ctypes.c_long
TRACEME, CONT, GETREGS, SYSCALL, SETOPTIONS = 0, 7, 12, 24, 0x4200
# Follow threads, children and other programs, stop at the filter, end with us.
OPTIONS = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x80 | 0x100000
SECCOMP = 7
WALL = 0x40000000

CALLS = {
    1: "write", 2: "open", 9: "mmap", 18: "pwrite64", 20: "writev", 40: "sendfile", 74: "fsync",
    75: "fdatasync", 76: "truncate", 77: "ftruncate", 82: "rename", 83: "mkdir", 84: "rmdir",
    85: "creat", 86: "link", 87: "unlink", 88: "symlink", 90: "chmod", 91: "fchmod", 133: "mknod",
    162: "sync", 257: "openat", 258: "mkdirat", 259: "mknodat", 263: "unlinkat", 264: "renameat",
    265: "linkat", 266: "symlinkat", 268: "fchmodat", 275: "splice", 277: "sync_file_range",
    285: "fallocate", 296: "pwritev", 306: "syncfs", 316: "renameat2", 326: "copy_file_range",
    328: "pwritev2", 425: "io_uring_setup", 437: "openat2", 452: "fchmodat2",
}
# A call that would change the folder in a way that is not recorded ends the
# test. The comparison at the end would notice it as well.
UNKNOWN = {
    "writev", "sendfile", "splice", "fallocate", "pwritev", "pwritev2", "copy_file_range", "mknod",
    "mknodat", "io_uring_setup",
}


class Failed(Exception):
    pass


def ptrace(request, pid, address=0, data=0):
    if LIBC.ptrace(request, pid, address, data) == -1:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


def only(numbers):
    """Stop at these calls and let all others run at full speed."""
    code = [struct.pack("HBBI", 0x20, 0, 0, 0)]
    for at, number in enumerate(numbers):
        code.append(struct.pack("HBBI", 0x15, len(numbers) - at, 0, number))
    code.append(struct.pack("HBBI", 0x06, 0, 0, 0x7FFF0000))
    code.append(struct.pack("HBBI", 0x06, 0, 0, 0x7FF00000))
    code = ctypes.create_string_buffer(b"".join(code), 8 * len(code))
    program = ctypes.create_string_buffer(struct.pack("HxxxxxxQ", len(code) // 8, ctypes.addressof(code)))
    if LIBC.prctl(38, 1, 0, 0, 0) or LIBC.prctl(22, 2, ctypes.byref(program), 0, 0):
        raise OSError(ctypes.get_errno(), "seccomp")


class Recorder:
    """Every event is a tuple. Files have a number of their own, because the
    file system gives the number of a deleted one to the next. Those on the
    `disk` of an earlier command keep theirs."""

    def __init__(self, root, marks, sent, disk=None):
        self.root, self.marks, self.sent = root, marks, sent
        self.events, self.known = [], {}
        self.numbers = dict(disk.names(root)) if disk else {}
        self.count = max(disk.files) + 1 if disk else 0
        self.pending = {}
        self.before = {}
        for folder, names, files in os.walk(root):
            for path in [folder] + [os.path.join(folder, name) for name in files]:
                self.new(path)
            for name in names:
                if os.path.islink(os.path.join(folder, name)):
                    self.new(os.path.join(folder, name))

    def new(self, path):
        number = self.numbers.get(path, self.count)
        self.known[self.inode(path)] = self.before[path] = number
        self.count = max(self.count, number + 1)

    @staticmethod
    def inode(path, follow=False):
        found = os.stat(path) if follow else os.lstat(path)
        return found.st_dev, found.st_ino

    def number(self, path, follow=False):
        found = self.known.get(self.inode(path, follow))
        if found is None:
            raise Failed(f"unknown file {path}")
        return found

    def inside(self, path):
        return path == self.root or path.startswith(self.root + "/")

    # What the call is about, read from the stopped thread.

    def text(self, tid, address):
        with open(f"/proc/{tid}/mem", "rb", 0) as memory:
            found = b""
            while b"\0" not in found:
                memory.seek(address + len(found))
                found += memory.read(min(4096 - (address + len(found)) % 4096, 256))
        return os.fsdecode(found.split(b"\0")[0])

    def data(self, tid, address, size):
        with open(f"/proc/{tid}/mem", "rb", 0) as memory:
            memory.seek(address)
            return memory.read(size)

    def path(self, tid, folder, address):
        """The name as it is on the outside, without following its last part."""
        name = self.text(tid, address)
        folder = ctypes.c_int(folder & 0xFFFFFFFF).value
        if not name:
            return os.readlink(f"/proc/{tid}/fd/{folder}")
        if name.startswith("/proc/self/"):
            name = f"/proc/{tid}/" + name[len("/proc/self/"):]
        elif not name.startswith("/"):
            base = "cwd" if folder == -100 else f"fd/{folder}"
            name = os.path.join(os.readlink(f"/proc/{tid}/{base}"), name)
        head, tail = os.path.split(name.rstrip("/"))
        if tail in ("..", "."):
            return os.path.realpath(name)
        if head.startswith("/proc/") and tail.isdigit():
            return os.readlink(name)
        return os.path.join(os.path.realpath(head), tail)

    def file(self, tid, fd):
        return f"/proc/{tid}/fd/{ctypes.c_int(fd & 0xFFFFFFFF).value}"

    def enter(self, tid, name, a):
        """What to do once the call has worked, or `None` if it is about
        something else."""
        if name in ("write", "pwrite64"):
            place = self.file(tid, a[0])
            to = os.readlink(place)
            if to.startswith("pipe:"):
                found = self.sent in self.data(tid, a[1], a[2])
                # From this call on the request can leave, whatever it returns.
                if found:
                    self.events.append(("sent",))
                return None
            if to == self.marks:
                data = self.data(tid, a[1], a[2])
                return lambda done: self.events.append(("said", data[:done].decode()))
            if not self.inside(to):
                return None
            number, data = self.number(place, True), self.data(tid, a[1], a[2])

            def wrote(done):
                at = a[3]
                if name == "write":
                    with open(f"/proc/{tid}/fdinfo/{a[0]}") as info:
                        at = int(info.readline().split()[1]) - done
                self.events.append(("write", number, at, data[:done]))
            return wrote
        if name in ("fsync", "fdatasync"):
            place = self.file(tid, a[0])
            if not self.inside(os.readlink(place)):
                return None
            number = self.number(place, True)
            return lambda _: self.events.append(("sync", number))
        if name == "ftruncate":
            place = self.file(tid, a[0])
            if not self.inside(os.readlink(place)):
                return None
            number = self.number(place, True)
            return lambda _: self.events.append(("size", number, a[1]))
        if name == "fchmod":
            place = self.file(tid, a[0])
            if not self.inside(os.readlink(place)):
                return None
            number = self.number(place, True)
            return lambda _: self.events.append(("mode", number, a[1]))
        if name == "mmap":
            shared = a[3] & 3 in (1, 3) and a[2] & 2 and not a[3] & 0x20
            if shared and self.inside(os.readlink(self.file(tid, a[4]))):
                raise Failed("a file is written through memory")
            return None
        if name in ("sync", "syncfs", "sync_file_range"):
            return lambda _: None  # Counting on less is safe.
        if name in UNKNOWN:
            if name == "io_uring_setup":
                raise Failed("calls could pass unseen")
            for fd in a[:3]:
                try:
                    if self.inside(os.readlink(self.file(tid, fd))):
                        raise Failed(f"{name} is not recorded")
                except OSError:
                    pass
            return None
        return self.names(tid, name, a)

    def names(self, tid, name, a):
        cwd = -100
        if name in ("open", "creat", "openat", "openat2"):
            if name == "openat2":
                flags, = struct.unpack("Q", self.data(tid, a[2], 8))
            else:
                flags = {"open": a[1], "creat": 0o1101, "openat": a[2]}[name]
            unnamed = flags & os.O_TMPFILE == os.O_TMPFILE
            if not flags & (os.O_CREAT | os.O_TRUNC) and not unnamed:
                return None
            at = name.startswith("openat")
            path = self.path(tid, a[0] if at else cwd, a[at])
            if not self.inside(path):
                return None
            if unnamed:
                return lambda fd: self.create(self.file(tid, fd), False)
            old = os.path.lexists(path)

            def opened(fd):
                if not old:
                    self.create(path)
                elif flags & os.O_TRUNC:
                    self.events.append(("size", self.number(path, True), 0))
            return opened
        if name in ("mkdir", "mkdirat", "symlink", "symlinkat"):
            link = name.startswith("symlink")
            at = name.endswith("at")
            place = link + at
            path = self.path(tid, a[place - 1] if at else cwd, a[place])
            return (lambda _: self.create(path)) if self.inside(path) else None
        if name in ("unlink", "rmdir", "unlinkat"):
            at = name == "unlinkat"
            path = self.path(tid, a[0] if at else cwd, a[at])
            if not self.inside(path):
                return None
            folder = self.number(os.path.dirname(path))
            return lambda _: self.events.append(("drop", folder, os.path.basename(path)))
        if name in ("rename", "renameat", "renameat2", "link", "linkat"):
            at = name not in ("rename", "link")
            if name == "linkat" and a[4] & 0x400:
                return self.named(tid, a)
            old = self.path(tid, a[0] if at else cwd, a[1 if at else 0])
            new = self.path(tid, a[2] if at else cwd, a[3 if at else 1])
            if self.inside(old) != self.inside(new) or name == "renameat2" and a[4] & ~1:
                raise Failed(f"{name} is not recorded")
            if not self.inside(old):
                return None
            number = self.number(old)
            places = [(self.number(os.path.dirname(path)), os.path.basename(path)) for path in (old, new)]
            if name.startswith("link"):
                return lambda _: self.events.append(("link", number, *places[1]))
            return lambda _: self.events.append(("move", number, *places[0], *places[1]))
        if name in ("chmod", "fchmodat", "fchmodat2"):
            at = name != "chmod"
            path = self.path(tid, a[0] if at else cwd, a[at])
            if not self.inside(path):
                return None
            number = self.number(path, True)
            return lambda _: self.events.append(("mode", number, a[1 + at]))
        if name == "truncate":
            path = self.path(tid, cwd, a[0])
            if not self.inside(path):
                return None
            number = self.number(path, True)
            return lambda _: self.events.append(("size", number, a[1]))
        raise Failed(f"{name} is not recorded")

    def named(self, tid, a):
        """A file without a name gets its first one."""
        new = self.path(tid, a[2], a[3])
        if not self.inside(new):
            return None
        old = self.text(tid, a[1]).replace("/proc/self/", f"/proc/{tid}/")
        number = self.number(old, True)
        place = self.number(os.path.dirname(new)), os.path.basename(new)
        return lambda _: self.events.append(("link", number, *place))

    def create(self, path, named=True):
        found = os.stat(path, follow_symlinks=not named)
        self.known[found.st_dev, found.st_ino] = number = self.count
        self.count += 1
        target = os.readlink(path) if named and os.path.islink(path) else None
        self.events.append(("create", number, found.st_mode, target))
        if named:
            place = self.number(os.path.dirname(path)), os.path.basename(path)
            self.events.append(("link", number, *place))


def record(command, environment, root, marks, sent, disk=None):
    """The events and the exit code. `sent` in a pipe is a request that leaves,
    and each line in the file `marks` is something that a person has read."""
    recorder = Recorder(root, marks, sent, disk)
    child = os.fork()
    if child == 0:
        try:
            ptrace(TRACEME, 0)
            os.kill(os.getpid(), signal.SIGSTOP)
            only(sorted(CALLS))
            os.execve(command[0], command, environment)
        finally:
            os._exit(127)
    os.waitpid(child, 0)
    ptrace(SETOPTIONS, child, 0, OPTIONS)
    ptrace(CONT, child)
    seen, waiting, busy = {child}, {}, None
    registers = ctypes.create_string_buffer(27 * 8)
    while True:
        tid, status = os.waitpid(-1, WALL)
        if os.WIFEXITED(status) or os.WIFSIGNALED(status):
            waiting.pop(tid, None)
            busy = None if busy == tid else busy
            if tid == child:
                return recorder, os.waitstatus_to_exitcode(status)
            continue
        stop, event = os.WSTOPSIG(status), status >> 16
        if stop == signal.SIGTRAP and event == SECCOMP or stop == signal.SIGTRAP | 0x80:
            ptrace(GETREGS, tid, 0, ctypes.addressof(registers))
            r = struct.unpack("27Q", registers.raw)
            if event == SECCOMP:
                # rdi, rsi, rdx, r10, r8, r9
                arguments = [r[14], r[13], r[12], r[7], r[9], r[8]]
                if done := recorder.enter(tid, CALLS[r[15]], arguments):
                    if busy is not None:
                        raise Failed("two threads change the folder at once")
                    waiting[tid], busy = done, tid
                    ptrace(SYSCALL, tid)
                    continue
            else:
                done, busy = waiting.pop(tid), None
                result = ctypes.c_long(r[10]).value
                if result >= 0:
                    done(result)
            ptrace(CONT, tid)
        elif stop == signal.SIGTRAP:
            ptrace(CONT, tid)
        elif stop == signal.SIGSTOP and tid not in seen:
            seen.add(tid)
            ptrace(CONT, tid)
        else:
            ptrace(CONT, tid, 0, stop)
