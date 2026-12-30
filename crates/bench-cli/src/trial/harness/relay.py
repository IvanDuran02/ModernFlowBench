#!/usr/bin/python3 -IS
"""Untrusted loopback bridge. Only the coordinator can authorize a call."""
import os
import sys

# Every exit status belongs to the program. Until it runs, any fault here means
# that it could not start.
sys.excepthook = lambda *_: os._exit(127)

import io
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

grace = 1  # Seconds for something that comes soon, or never.
most = settings["max_request"] // 2  # Bytes of what else a last line may carry.
output = threading.Lock()  # Held for each line, and for good after the last one.
settled = threading.Event()  # No request waits for its reply.
settled.set()
closing = os.pipe()  # Readable as soon as the relay is about to end.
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


def ended(seconds=0):
    """Whether the program is gone, or the relay is about to end. From then on
    nothing is sent, and nothing that arrives is a fault."""
    return bool(select.select([server.program, closing[0]], [], [], seconds)[0])


def unsent():
    """The beginning of the requests that will never be passed on."""
    # The one in progress, and as many as Linux lets wait. Whatever the program
    # has sent is among them. Others can go on connecting for ever.
    enough = server.done + 1 + server.request_queue_size + 1
    os.write(closing[1], b".")
    # From here on the other thread waits for nobody. The time is only for a
    # fault that nobody thought of.
    end = time.monotonic() + grace
    while server.busy() and server.done < enough and time.monotonic() < end:
        time.sleep(0.001)
    return bytes(server.kept[:most])


def leave(status):
    """End like the program. What it left unfinished goes to the coordinator as
    an unfinished line, which it checks for grader markers and never keeps."""
    if (left := unsent() + printed) and output.acquire(timeout=0.1):
        data = line(dropped=left.decode(errors="surrogateescape"))
        data = data[:most - 1].rstrip(b"\n")
        try:
            peer = socket.socket(fileno=os.dup(sys.stdout.fileno()))
            # The coordinator can be busy with a call. Never wait for that.
            while data and select.select([], [peer], [], 0.1)[1]:
                data = data[peer.send(data, socket.MSG_DONTWAIT):]
        except OSError:
            pass
    os._exit(status)


def finish(answer):
    """The answer counts. What was left behind goes with it for the same check,
    but never at its expense."""
    fields = dict(answer=answer.decode(errors="surrogateescape"))
    try:
        room = settings["max_request"] - len(line(dropped="", **fields))
        data = encode(unsent().decode(errors="replace"))[1:-1][:max(0, min(room, most))]
        while data:
            try:
                fields["dropped"] = json.loads(b'"%b"' % data)
                break
            except ValueError:
                data = data[:-1]  # It ends with a part of a character.
    except Exception:
        pass  # None of that is worth the answer.
    last(**fields)
    # The coordinator may still be busy with a request. It gives up on a worker
    # that does not read the reply, and then the answer would be lost.
    settled.wait()
    os._exit(0)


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


class Incoming(io.RawIOBase):
    """What the program sends. At the end only what is there already."""
    reads = 100  # At the end, five times what the longest field can need.

    def __init__(self, connection):
        self.connection = connection

    def readable(self):
        return True

    def readinto(self, buffer):
        # A process that the program left behind could keep this open for ever.
        ready = select.select([self.connection, closing[0]], [], [])[0]
        self.reads -= closing[0] in ready
        if self.connection not in ready or self.reads < 0:
            return 0
        return self.connection.recv_into(buffer)


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.rfile = io.BufferedReader(Incoming(self.connection))

    def log_message(self, *args):
        pass

    def send_error(self, *args):
        raise ValueError("unsupported request")

    def parse_request(self):
        return super().parse_request() or self.send_error()

    def check(self, size):
        if size > settings["max_request"]:
            if not gone(self.connection):
                fail("request_too_large")
            raise ValueError("request too large")

    def do_POST(self):
        lengths = self.headers.get_all("Content-Length", [])
        if (self.path != "/v1/chat/completions" or len(lengths) != 1
                or "Transfer-Encoding" in self.headers or not lengths[0].isdigit()):
            self.send_error()
        size = int(lengths[0])
        kept, start, rest = self.server.kept, len(self.server.kept), size
        while rest:
            data = self.rfile.read1(min(rest, 1 << 16))
            if not data:
                raise ConnectionError("request cut off")
            rest -= len(data)
            # One that is too large is read as well. Only behind it can the relay
            # see whether the program has closed the connection.
            kept += data[:max(0, start + settings["max_request"] - len(kept))]
        self.server.reading = False
        self.check(size)
        self.server.number += 1
        number = self.server.number
        request = line(infer=dict(id=number, input=kept[start:].decode()))
        self.check(len(request))
        with output:
            # A call must not cost anything if nobody waits for the reply. A
            # program closes its connections just before it is gone.
            if ended() or closed(self.connection):
                raise ConnectionError("nobody waits for the reply")
            kept.clear()
            settled.clear()
            write(request)
        try:
            # The program can close its connection and go on without a reply.
            # The coordinator sends nothing before it has read the request.
            watch = select.poll()
            watch.register(sys.stdin, select.POLLIN)
            watch.register(self.connection, select.POLLRDHUP)
            if sys.stdin.fileno() not in dict(watch.poll()) and not ended(grace):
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


def gone(connection):
    """Whether the program is gone, or about to be. It closes its connections
    just before that."""
    return ended(grace if closed(connection) else 0)


class Provider(HTTPServer):
    number = 0
    reading = False  # A request has begun and is not complete.
    done = 0  # Connections that are closed again.

    def __init__(self, *args):
        super().__init__(*args)
        self.kept = bytearray()  # Bodies that are not passed on, or not yet.

    def busy(self):
        # During an open call nobody reads another request. One that waits comes
        # first: it may be taken now, and until then nobody is reading it.
        waits = settled.is_set() and select.select([self], [], [], 0)[0]
        return waits or self.reading

    def get_request(self):
        self.reading = True
        return super().get_request()

    def finish_request(self, request, address):
        super().finish_request(request, address)
        self.reading = False

    def shutdown_request(self, request):
        super().shutdown_request(request)
        self.done += 1

    def handle_error(self, request, address):
        self.reading = False
        if not gone(request):
            fail("broken_exchange")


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
        self.rest, self.step, self.text = b"", None, b""
        self.reason, self.called = None, False

    def add(self, data):
        *lines, self.rest = (self.rest + data).split(b"\n")
        if len(self.rest) > 16 << 20:
            raise ValueError("event")
        for event in map(json.loads, lines):
            kind = event["type"]
            if kind not in ("step_start", "text", "tool_use", "step_finish"):
                continue
            part = event["part"]
            if kind == "step_start":
                self.step, self.text = part["messageID"], b""
                self.reason, self.called = None, False
            elif part["messageID"] != self.step:
                pass  # The end of a failed step can come after a good one.
            elif kind == "text":
                self.text += part["text"].encode()
            elif kind == "tool_use":
                self.called = True
            else:
                self.reason = part["reason"]

    def answer(self):
        # A reply can stop for a call and have none. OpenCode ends there. After a
        # call it always goes on, so without another step something is missing.
        done = self.reason == "stop" or self.reason == "tool-calls" and not self.called
        if self.rest or not done:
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
    sys.excepthook = threading.excepthook = lambda *_: fail("broken_exchange")
    process = server.program = os.pidfd_open(child.pid)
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
    status = child.wait()
    if status != 0:
        # Popen returns negative signal numbers. Use the shell convention.
        drain()
        leave(128 - status if status < 0 else status)
    drain()
    finish(answer.answer())


server = Provider(("127.0.0.1", 0), Handler)
run()
