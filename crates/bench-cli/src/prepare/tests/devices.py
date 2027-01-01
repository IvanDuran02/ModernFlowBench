# The usual device files and shared memory. Labs run this in the sandbox of an
# agent and in every sandbox of the verifier. It has to work in all of them.
import errno
import multiprocessing
import os
from multiprocessing.shared_memory import SharedMemory


def refused(name):
    try:
        with open(f"/dev/{name}", "wb", 0) as file:
            file.write(b"x")
    except OSError as error:
        return error.errno


for name in ("zero", "random", "urandom"):
    with open(f"/dev/{name}", "rb") as file:
        assert (file.read(64) == bytes(64)) == (name == "zero"), name
assert [refused(name) for name in ("null", "full", "new")] == [None, errno.ENOSPC, errno.EROFS]
assert all(os.path.exists(f"/dev/{name}") for name in ("fd/0", "stdin", "stdout", "stderr"))
# These are files in /dev/shm.
one, other = SharedMemory("units", True, 1), SharedMemory("units")
one.buf[0] = 1
assert other.buf[0] == 1 and multiprocessing.Semaphore().acquire()
other.close()
one.close()
one.unlink()
