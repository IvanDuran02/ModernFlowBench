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
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

settings = json.loads(SETTINGS_JSON)
policy = settings["policy"]
frame = settings["max_frame"]
task = json.loads(sys.stdin.buffer.readline(frame + 1))
session = task["session"]
if sys.argv[1:] != ["--mfb-v3"] or task["version"] != 3 or task["model"] != policy["model"]:
    raise ValueError("task")

grace = 1  # Seconds for a program to end after it has closed its connection.
output = threading.Lock()  # Held for each line, and for good after the last one.
ended = threading.Event()  # The program is gone, so its own end decides.
settled = threading.Event()  # No request waits for its reply.
settled.set()
printed = bytearray()  # The latest output, for a program that fails.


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


def cut_off():
    """The received part of a request that will never be complete."""
    # A program that is gone sends nothing more, so its last bytes arrive soon.
    end = time.monotonic() + 1
    while server.busy() and time.monotonic() < end:
        time.sleep(0.005)
    return server.partial


def leave(status):
    """End like the program. What it left unfinished goes to the coordinator as
    an unfinished line, which it checks for grader markers and never keeps."""
    text = bytes(cut_off() + printed).decode(errors="surrogateescape")
    if text and output.acquire(timeout=0.1):
        data = line(dropped=text)[:settings["max_request"] // 2 - 1].rstrip(b"\n")
        try:
            peer = socket.socket(fileno=os.dup(sys.stdout.fileno()))
            # The coordinator can be busy with a call. Never wait for that.
            while data and select.select([], [peer], [], 0.1)[1]:
                data = data[peer.send(data, socket.MSG_DONTWAIT):]
        except OSError:
            pass
    os._exit(status)


def broken(closed):
    # A program that ends takes its connection with it, so give the main thread
    # time to see that. After that nothing is served again.
    if closed and ended.wait(grace):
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
        body = self.server.partial = bytearray()
        while len(body) < size:
            data = self.rfile.read1(size - len(body))
            if not data:
                raise ConnectionError("request cut off")
            body += data
        self.server.partial = b""
        self.server.reading = False
        self.server.number += 1
        number = self.server.number
        request = line(infer=dict(id=number, input=body.decode()))
        if len(request) > settings["max_request"]:
            fail("request_too_large")
        with output:
            settled.clear()
            write(request)
        try:
            # The program can close its connection and go on without a reply.
            # The coordinator sends nothing before it has read the request.
            watch = select.poll()
            watch.register(sys.stdin, select.POLLIN)
            watch.register(self.connection, select.POLLRDHUP)
            if sys.stdin.fileno() not in dict(watch.poll()) and not ended.wait(grace):
                fail("broken_exchange")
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
    reading = False  # A request has begun and is not complete.
    partial = b""

    def busy(self):
        return self.reading or select.select([self], [], [], 0)[0]

    def get_request(self):
        self.reading = True
        return super().get_request()

    def finish_request(self, request, address):
        super().finish_request(request, address)
        self.reading = False

    def handle_error(self, request, address):
        self.reading = False
        broken(closed(request))


class Text:
    """A program that prints nothing but its answer."""
    def __init__(self):
        self.text = b""

    def add(self, data):
        self.text += data

    def answer(self):
        return self.text


class Events:
    """The JSON lines of `opencode run`. Its answer is the text of the last step."""
    def __init__(self):
        self.rest, self.step, self.text, self.finished = b"", None, b"", False

    def add(self, data):
        *lines, self.rest = (self.rest + data).split(b"\n")
        if len(self.rest) > 16 << 20:
            raise ValueError("event")
        for event in map(json.loads, lines):
            kind = event["type"]
            if kind not in ("step_start", "text", "step_finish"):
                continue
            part = event["part"]
            if kind == "step_start":
                self.step, self.text, self.finished = part["messageID"], b"", False
            elif part["messageID"] != self.step:
                pass  # The end of a failed step can come after a good one.
            elif kind == "text":
                self.text += part["text"].encode()
            else:
                self.finished = part["reason"] == "stop"

    def answer(self):
        if self.rest or not self.finished:
            raise ValueError("no last step")
        return self.text


def command(url):
    """What to start, with which additions to the environment."""
    start = settings["opencode"]
    if start is None:
        return [settings["agent"], url, encode(policy)], {}
    config = start["config"]
    provider, = config["providers"].values()
    provider["settings"]["baseURL"] = url
    # An ordinary start reads the first of these. It also reads settings from
    # the project, which are off here.
    names = filter(os.path.isfile, map(os.path.abspath, ("AGENTS.md", "CLAUDE.md")))
    config["instructions"] = list(names)[:1]
    return ([settings["agent"], *start["args"]],
            dict(start["env"], OPENCODE_CONFIG_CONTENT=json.dumps(config)))


def run():
    args, extra = command(f"http://127.0.0.1:{server.server_port}/v1")
    child = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, env=dict(os.environ, **extra))
    sys.excepthook = threading.excepthook = lambda *_: broken(False)
    threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()
    # A descendant may inherit either pipe. Observe the installed process
    # itself and drain queued output on exit without waiting for another writer.
    pending = memoryview(task["prompt"].encode())
    answer = Text() if settings["opencode"] is None else Events()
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
                data = os.read(source, 1 << 16)
            except BlockingIOError:
                return True
            if not data:
                return False
            printed.extend(data)
            answer.add(data)
            if len(answer.text) > frame:
                leave(1)  # Too much text is a failure of the program.
            # An event with a result is also in the next request.
            del printed[:-frame - (1 << 16)]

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
        drain()
        leave(128 - status if status < 0 else status)
    drain()
    text = answer.answer().decode(errors="surrogateescape")
    if cut_off():
        fail("broken_exchange")  # The coordinator could not check that part.
    last(answer=text)
    # The coordinator may still be busy with a request. It gives up on a worker
    # that does not read the reply, and then the answer would be lost.
    settled.wait()
    os._exit(0)


server = Provider(("127.0.0.1", 0), Handler)
run()
