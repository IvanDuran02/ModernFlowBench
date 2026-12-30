#!/usr/bin/python3 -IS
"""Untrusted loopback bridge. Only the coordinator can authorize a call."""
import os
import sys

# Every exit status belongs to the program. Until it runs, any fault here means
# that it could not start.
sys.excepthook = lambda *_: os._exit(127)

import json
import select
import socket
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

settings = json.loads(SETTINGS_JSON)
policy = settings["policy"]
frame = settings["max_frame"]
task = json.loads(sys.stdin.buffer.readline(frame + 1))
session = task["session"]
if sys.argv[1:] != ["--mfb-v3"] or task["version"] != 3 or task["model"] != policy["model"]:
    raise ValueError("task")

output = threading.Lock()  # Held for each line, and for good after the last one.
ended = threading.Event()  # The program is gone, so its own end decides.
settled = threading.Event()  # No request waits for its reply.
settled.set()


def encode(value):
    # Bytes of an answer that are not UTF-8 pass unchanged. The coordinator
    # judges them as it does for a script.
    text = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    return text.encode(errors="surrogateescape")


def line(**fields):
    return encode(dict(version=3, session=session, **fields)) + b"\n"


def write(data):
    try:
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
    except OSError:
        os._exit(1)  # The coordinator is gone.


def last(**fields):
    data = line(**fields)
    output.acquire()
    write(data)


def fail(error):
    last(error=error)
    # The coordinator stops the sandbox. A status would look like the program's.
    sys.stdin.buffer.read()
    os._exit(1)


def broken(closed):
    # A program that ends takes its connection with it, so give the main thread
    # time to see that. After that nothing is served again.
    if closed and ended.wait(1):
        threading.Event().wait()
    fail("broken_exchange")


def events(reply, number):
    choice, = reply["choices"]
    delta = choice["message"]
    for i, call in enumerate(delta.get("tool_calls") or []):
        call["index"] = i
    common = dict(id=f"chatcmpl-{number}", object="chat.completion.chunk",
                  created=0, model=policy["model"])
    first = dict(index=0, delta=delta, finish_reason=None)
    last = dict(index=0, delta={}, finish_reason=choice["finish_reason"])
    yield encode(dict(common, choices=[first]))
    if "usage" in reply:
        common["usage"] = reply["usage"]
    yield encode(dict(common, choices=[last]))


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_error(self, *args):
        raise ValueError("unsupported request")

    def parse_request(self):
        return super().parse_request() or self.send_error()

    def do_POST(self):
        lengths = self.headers.get_all("Content-Length", [])
        if (self.path != "/v1/chat/completions" or len(lengths) != 1
                or "Transfer-Encoding" in self.headers or not lengths[0].isdigit()):
            self.send_error()
        size = int(lengths[0])
        if size > settings["max_request"]:
            fail("request_too_large")
        body = self.rfile.read(size)
        if len(body) != size:
            raise ConnectionError("request cut off")
        self.server.number += 1
        number = self.server.number
        request = line(infer=dict(id=number, input=body.decode()))
        if len(request) > settings["max_request"]:
            fail("request_too_large")
        with output:
            settled.clear()
            write(request)
        try:
            raw = sys.stdin.buffer.readline(frame + 1)
        finally:
            settled.set()
        response = json.loads(raw)
        if (len(raw) > frame or response["version"] != 3 or response["session"] != session
                or response["output"]["id"] != number):
            raise ValueError("reply")
        reply = json.loads(response["output"]["text"])
        data = b"".join(b"data: " + event + b"\n\n" for event in events(reply, number))
        data += b"data: [DONE]\n\n"
        # The first write to a closed connection does not fail.
        if closed(self.connection):
            raise ConnectionError("nobody waits for the reply")
        self.wfile.write(b"HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\n"
                         b"Content-Length: %d\r\n\r\n%b" % (len(data), data))


def closed(connection):
    try:
        return not connection.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT)
    except BlockingIOError:
        return False
    except OSError:
        return True


class Provider(HTTPServer):
    number = 0

    def handle_error(self, request, address):
        broken(closed(request))


def run(server):
    args = [settings["agent"], f"http://127.0.0.1:{server.server_port}/v1", encode(policy)]
    child = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL)
    sys.excepthook = threading.excepthook = lambda *_: broken(False)
    threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()
    # A descendant may inherit either pipe. Observe the installed process
    # itself and drain queued output on exit without waiting for another writer.
    pending = memoryview(task["prompt"].encode())
    answer = bytearray()
    source, sink = child.stdout.fileno(), child.stdin.fileno()
    os.set_blocking(source, False)
    os.set_blocking(sink, False)
    watch = select.poll()
    watch.register(source, select.POLLIN)
    watch.register(sink, select.POLLOUT)
    process = os.pidfd_open(child.pid)
    watch.register(process, select.POLLIN)

    def drain():
        """Whether more can come."""
        while True:
            try:
                data = os.read(source, frame + 1 - len(answer))
            except BlockingIOError:
                return True
            if not data:
                return False
            answer.extend(data)
            if len(answer) > frame:
                os._exit(1)  # Too much text is a failure of the program.

    while process not in (ready := dict(watch.poll())):
        if source in ready and not drain():
            watch.unregister(source)
        if sink in ready:
            try:
                pending = pending[os.write(sink, pending):]
            except BrokenPipeError:
                pending = b""
            if not pending:
                watch.unregister(sink)
                child.stdin.close()
    ended.set()
    status = child.wait()
    if status != 0:
        # Popen returns negative signal numbers. Use the shell convention.
        os._exit(128 - status if status < 0 else status)
    drain()
    last(answer=answer.decode(errors="surrogateescape"))
    # The coordinator may still be busy with a request. It gives up on a worker
    # that does not read the reply, and then the answer would be lost.
    settled.wait()
    os._exit(0)


run(Provider(("127.0.0.1", 0), Handler))
