# Fixed offline resource fixture. No external command, path or program input.
import hashlib
import os
import sys
import time

mode, count = sys.argv[1], int(sys.argv[2])
os.write(1, b"R")
if os.read(1, 1) != b"G":
    sys.exit(1)
data = sys.stdin.buffer.read(1048609)
if not 32 <= len(data) <= 1048608:
    sys.exit(2)
if mode == "wait":
    if not os.fork():
        os.setsid()
        time.sleep(60)
        sys.exit(3)
    time.sleep(60)
if mode == "memory":
    if not os.fork():
        pages = bytearray(192 << 20)
        sys.exit(4)
    if os.wait()[1] != 9:
        sys.exit(9)
if mode == "cpu":
    for _ in range(3):
        if not os.fork():
            until = time.monotonic() + 1
            while time.monotonic() < until:
                pass
            sys.exit(0)
    for _ in range(3):
        if os.wait()[1]:
            sys.exit(10)
if mode == "processes":
    try:
        for _ in range(48):
            if not os.fork():
                time.sleep(60)
                sys.exit(5)
    except BlockingIOError:
        pass
    else:
        sys.exit(6)
if mode == "storage":
    try:
        with open("full", "wb", buffering=0) as f:
            for _ in range(128):
                f.write(bytes(65536))
    except OSError as error:
        if error.errno != 28:
            raise
    else:
        sys.exit(7)
if mode == "files":
    for i in range(4096):
        open(str(i), "xb").close()
if mode == "verify":
    time.sleep(0.25)
# Structured response first. Raw diagnostics can never provide this proof.
os.write(1, hashlib.sha256(data[32:]).digest())
chunk = bytes(65536)
while count:
    count -= os.write(1, chunk[:count])
if os.read(1, 1) != b"A":
    sys.exit(8)
