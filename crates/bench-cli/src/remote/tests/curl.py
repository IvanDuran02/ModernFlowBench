#!/usr/bin/python3 -I
"""Stands in for curl. The body of the request says what to do."""

import ctypes
import json
import os
import re
import socket
import sys
import time

if sys.argv[1:] == ["--disable", "--version"]:
    print("curl 8.24.0 (fake)\nRelease-Date: none\nProtocols: http https")
    raise SystemExit


def value(line):
    text = line.split(' = "', 1)[1]
    assert text.endswith('"\n')
    plain = {"n": "\n", "r": "\r", "t": "\t", "v": "\v"}
    return re.sub(r"\\(.)", lambda c: plain.get(c[1], c[1]), text[:-2])


lines, todo = [], {}
for line in sys.stdin:
    lines.append(line)
    if "ses_ffff" in line:
        time.sleep(20)  # Never read the body.
    if "ses_eeee" in line:
        raise SystemExit(2)
    if line.startswith("data-binary"):
        todo = json.loads(value(line))
if not lines[-1].startswith("url = "):
    raise SystemExit(2)
if "port" in todo:
    connection = socket.create_connection(("127.0.0.1", todo["port"]))
    connection.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
    every = int(next(line for line in lines if line.startswith("keepalive-time")).split(" = ")[1])
    connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPIDLE, every)
    connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPINTVL, every)
    if todo.get("deaf"):
        # The kernel drops every packet with a smaller TTL, so all of them, as
        # if the other side were gone.
        connection.setsockopt(socket.IPPROTO_IP, 21, 255)  # IP_MINTTL
    if todo.get("unconfirmed"):
        connection.sendall(b"x")
    if todo.get("second"):
        another = socket.create_connection(("127.0.0.1", todo["port"]))
key = next(line for line in lines if "Authorization" in line).split("Bearer ")[1][:-2]
if "early" in todo:
    print(todo["early"].replace("<key>", key), end="", flush=True)
if "mark" in todo:
    open(todo["mark"], "x").close()
for _ in range(todo.get("pieces", 0)):
    print(": still here\n", flush=True)
    time.sleep(0.2)
time.sleep(todo.get("wait", 0))

places = [f"/proc/{pid}/{name}" for pid in ("self", os.getppid()) for name in ("cmdline", "environ")]
body = next((value(line) for line in lines if line.startswith("data-binary")), None)
signal = ctypes.c_int()
ctypes.CDLL(None).prctl(2, ctypes.byref(signal))  # PR_GET_PDEATHSIG
reply = json.dumps({
    "ends_with_us": signal.value,
    "own_group": os.getpgid(0) == os.getpid(),
    "arguments": sys.argv[1:],
    "environment": sorted(os.environ),
    "limits": [line.split()[4:6] for line in open("/proc/self/limits") if "core file" in line][0],
    "memory_in_crashes": int(open("/proc/self/coredump_filter").read(), 16),
    "config": [line.replace(key, "<key>") for line in lines if not line.startswith("data-binary")],
    "body": body if len(body or "") < 1000 else len(body),
    "found": [place for place in places if key.encode() in open(place, "rb").read()],
})
if "size" in todo:
    reply = "x" * todo["size"]
if "answer" in todo:
    reply = todo["answer"]
if "log" in todo:
    with open(todo["log"], "a") as log:
        log.writelines(line for line in lines if key not in line)
if "echo" in todo:
    reply = f'{{"error":"Bad key {key}."}}'
sys.stdout.write(reply)
sys.stdout.flush()
if "signal" in todo:
    os.kill(os.getpid(), todo["signal"])
report = todo.get("report", "mfb-1 200 300 0.001200 \n")
sys.stderr.buffer.write(report.encode("latin-1"))
raise SystemExit(todo.get("exit", 0))
