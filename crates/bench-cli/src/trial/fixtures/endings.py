#!/usr/bin/python3 -IS
"""Ends in one way at one point of a model call. Only contacts the test relay."""
import json
import os
import signal
import socket
import sys
import time
from urllib.parse import urlsplit

STATE, END, PATIENCE = CASE
url = urlsplit(sys.argv[1])
pin = json.loads(sys.argv[2])
sys.stdin.read()
body = json.dumps(dict(
    model=pin["model"], reasoning_effort=pin["effort"], max_completion_tokens=pin["output"],
    stream=True, stream_options=dict(include_usage=True),
    messages=[dict(role="user", content="text")], tools=[])).encode()
head = (f"POST {url.path}/chat/completions HTTP/1.1\r\nHost: localhost\r\n"
        f"Content-Length: {len(body)}\r\n\r\n").encode()


def send(data):
    peer = socket.create_connection((url.hostname, url.port))
    peer.sendall(data)
    return peer


def wait(name):
    """For a file of the test. In the lab nobody writes it, so the time decides."""
    end = time.monotonic() + PATIENCE
    while not os.path.exists(name) and time.monotonic() < end:
        time.sleep(0.01)


if STATE == "header":
    peer = send(head[:-20])
elif STATE == "body":
    peer = send(head + body[:50])
elif STATE != "none":
    peer = send(head + body)
    if STATE == "second":
        while peer.recv(1 << 16):
            pass
        peer.close()
        peer = send(head + body)
    if STATE == "reply":
        peer.recv(1)
    else:
        wait("go")
if END in ("stay", "close-exit", "close-done"):
    peer.close()
    open("closed", "w").close()
    if END == "stay":
        PATIENCE = 60
        wait("leave")
    else:
        time.sleep(0.1)
if END == "kill":
    os.write(1, b"partial")
    os.kill(os.getpid(), signal.SIGKILL)
if END.endswith("exit"):
    os.write(1, b"partial")
    os._exit(3)
os.write(1, b"done")
os._exit(0)
