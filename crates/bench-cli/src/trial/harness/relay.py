#!/usr/bin/python3 -IS
"""Untrusted loopback bridge. Only the coordinator can authorize a call."""
import os
import sys

# Every exit status belongs to the program. Until it runs, any fault here means
# that it could not start.
sys.excepthook = lambda *_: os._exit(127)

import fcntl
import io
import json
import queue
import resource
import select
import socket
import struct
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

settings = json.loads(SETTINGS_JSON)
policy = settings["policy"]
frame = settings["max_frame"]
task = json.loads(sys.stdin.buffer.readline(frame + 1))
session = task["session"]
if sys.argv[1:] != ["--mfb-v3"] or task["version"] != 3 or task["model"] != policy["label"]:
    raise ValueError("task")

grace = 1  # Seconds for something that comes soon, or never.
most = 1 << 20  # Bytes of what else a last line may carry.
output = threading.Lock()  # Held for each line, and for good after the last one.
settled = threading.Event()  # No request waits for its reply.
settled.set()
closing = os.pipe()  # Readable as soon as the relay is about to end.
printed = bytearray()  # The latest output, for a program that fails.
begun = 0  # Bytes of the last line that the coordinator has already.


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


def opening():
    """How every line begins, whatever it says."""
    return line()[:-2] + b","


def begin():
    """The program does not wait for its reply any more, so only one line can
    follow. Say so now: a provider limit may come before the relay knows which."""
    global begun
    # If this is taken, that line is on its way. Its writer may wait for this
    # thread, so never wait for the writer.
    if output.acquire(blocking=False):
        write(opening())
        begun = len(opening())
        output.release()


def last(data):
    """Nothing can follow this line."""
    output.acquire()
    write(data[begun:])


def stopped():
    """The coordinator stops the sandbox. A status would look like the program's."""
    sys.stdin.buffer.read()
    os._exit(1)


def fail(error):
    last(line(error=error))
    stopped()


def too_long(request):
    """Pass on a line that nobody accepts, as a script would. The coordinator
    looks for grader markers in all that it reads, which is this much. A
    conversation grows at its end, so what is missing was in an earlier request."""
    last(opening() + request[len(opening()) - settings["max_request"]:])
    stopped()


def ended(seconds=0):
    """Whether the program is gone, or the relay is about to end. From then on
    nothing is sent, and nothing that arrives is a fault."""
    return bool(select.select([server.program, closing[0]], [], [], seconds)[0])


def inside(data, errors):
    """This text as it is within a line."""
    return encode(data.decode(errors=errors))[1:-1]


def unsent():
    """The end of the requests that will never be passed on, as within a line. A
    conversation grows there. It can begin with a part of a character."""
    # The one in progress, and as many as Linux lets wait. Whatever the program
    # has sent is among them. Others can go on connecting for ever.
    enough = server.done + 1 + server.request_queue_size + 1
    os.write(closing[1], b".")
    # From here on the other thread waits for nobody. The time is only for a
    # fault that nobody thought of.
    end = time.monotonic() + grace
    while server.busy() and server.done < enough and time.monotonic() < end:
        time.sleep(0.001)
    return inside(server.kept[-most:], "replace")[-most:]


def leave(status):
    """End like the program. What it left unfinished goes to the coordinator as
    an unfinished line, which it checks for grader markers and never keeps."""
    settle_activity()
    left = unsent()
    if (left or printed) and output.acquire(timeout=0.1):
        start = opening() + b'"dropped":"'
        # The end of the requests, and the beginning of the output if it fits.
        data = start + left[len(start) + 1 - most:] + inside(printed, "surrogateescape")
        data = data[begun:most - 1]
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
    settle_activity()
    fields = dict(answer=answer.decode(errors="surrogateescape"))
    try:
        # Even the longest answer leaves enough room for it.
        data = unsent()
        while data:
            try:
                text = json.loads(b'"%b"' % data)
                # Half of an emoji as JSON writes it, which no line can hold.
                text.encode()
                fields["dropped"] = text
                break
            except ValueError:
                data = data[1:]
    except Exception:
        pass  # None of that is worth the answer.
    last(line(**fields))
    # The coordinator may still be busy with a request. It gives up on a worker
    # that does not read the reply, and then the answer would be lost.
    settled.wait()
    os._exit(0)


def clock():
    """The clock of the coordinator, and how far the time of day is from it."""
    boot = time.clock_gettime_ns(time.CLOCK_BOOTTIME)
    return boot, time.time_ns() - boot


def short(text, most):
    """The text, or what stands for it if the coordinator could not take it."""
    data = text.encode(errors="surrogatepass")
    if len(data) <= most and "\0" not in text and data.decode(errors="ignore") == text:
        return text
    import hashlib
    return "#" + hashlib.sha256(data).hexdigest()


def outcome(code):
    """From 126 on, a shell reports that a command did not start or was killed."""
    return "passed" if code == 0 else "failed" if 0 < code < 126 else "unfinished"


def exited(process, wait=None, event=select.POLLIN):
    watch = select.poll()
    watch.register(process, event)
    return bool(watch.poll(wait))


def exit_code(process):
    """How a process ended that somebody else started, or None if nobody can say.
    Since Linux 6.15 an open pidfd tells it, as soon as the process is collected."""
    get, known = 3 << 30 | 64 << 16 | 0xFF << 8 | 11, 1 << 3  # PIDFD_GET_INFO, PIDFD_INFO_EXIT
    for wait in 0, None:
        # Only POLLHUP is left, which comes after that. An old kernel has neither.
        exited(process, wait, 0)
        data = bytearray(struct.pack("=Q56x", known))
        try:
            fcntl.ioctl(process, get, data)
        except ProcessLookupError:
            data = bytes(64)  # Nothing yet. Somebody collects it at this moment.
        except OSError:
            return None
    mask, status = struct.unpack("=Q52xi", data)
    return os.waitstatus_to_exitcode(status) if mask & known else None


def arguments(text):
    """The arguments as OpenCode repairs them before it runs something. Its event
    has them as the model wrote them."""
    try:
        given = json.loads(text)
        if isinstance(given, str):
            given = json.loads(given)
        elif isinstance(given, dict) and "cwd" in given:
            given.setdefault("workdir", given["cwd"])
    except ValueError:
        given = None
    return given if isinstance(given, dict) else {}


def limit(given):
    """After how many milliseconds OpenCode stops this command. It takes both
    values as text as well. Without `background` a command only moves there after
    its timeout, and without a timeout it has no limit."""
    moves = given.get("background") in (None, False, "false")
    return 0 if moves else float(given.get("timeout") or 0)


shells = "shell", "bash", "Bash"  # OpenCode runs all of them as the first one.


class Call:
    """One call of a tool, as a row of the report. It begins with the reply that
    asked for it. Without an end, nothing after it can be known."""

    def __init__(self, asked, name, given):
        self.asked, self.shift = asked
        self.start, self.end = self.asked // 10**6, None
        self.status = "background"
        self.given = given
        line, folder = given.get("command"), given.get("workdir")
        self.line = line if name in shells and isinstance(line, str) else None
        self.folder = "/"
        if self.line is None:
            self.step = ["harness", short(name, 100)]
        else:
            self.step = short(line, 8192)
            if "&>" in self.step:
                self.step = ["/usr/bin/bash", "-c", self.step]  # No other shell reads it like that.
            folder = folder if isinstance(folder, str) else ""
            folder = os.path.normpath(os.path.join(os.getcwd(), folder))
            self.folder = "/" + short(folder, 4096).lstrip("/")

    def times(self, seen, given):
        """Take its times, in the time of day. If they contradict what happened
        here between the reply and the event, nobody knows when it ran."""
        now, shift = seen
        start, end = (given[key] * 10**6 - shift for key in ("start", "end"))
        # They are rounded, and the clock may be corrected slowly, but not set.
        slack = 5 * 10**6 + (now - self.asked) // 1000
        if (abs(shift - self.shift) > slack or start < self.asked - slack
                or end < start or end > now + slack):
            return False
        self.start = min(max(start, self.asked), now) // 10**6
        self.end = min(max(end, self.asked), now) // 10**6
        return True

    def row(self):
        known = self.status not in ("running", "background")
        return dict(start_ms=self.start, end_ms=self.end if known else None, steps=[self.step],
                    cwd=self.folder, status=self.status, start_state=None, end_state=None)


class Activity:
    """What OpenCode says about its tools, for the coordinator to read after the
    stop. A claim, like everything from here. It has its own thread, and no fault
    in it may cost the answer."""
    soon = 0.5  # Seconds until a command that still runs is worth a look.
    # Each watched command keeps a file open. Without a free one the relay could
    # not take another request, and `select` cannot handle more than 1024.
    at_once = min(resource.getrlimit(resource.RLIMIT_NOFILE)[0], 1024) // 2

    def __init__(self, path):
        self.path, self.todo = path, queue.SimpleQueue()
        self.calls, self.waiting = [], []  # All, and those without an event.
        self.watched, self.text = {}, None  # Open pidfds. Each event: its end is noted.
        self.look, self.pause = None, 0
        self.known = set()  # The processes whose call is known.
        self.over, self.lock = threading.Event(), threading.Lock()
        threading.Thread(target=self.guard, args=(self.work,), daemon=True).start()

    def note(self, *what):
        if not self.over.is_set():
            self.todo.put((clock(), *what))

    def guard(self, work, *args):
        try:
            return work(*args)
        except Exception:
            self.drop()

    def drop(self):
        """Better no report than a wrong or an old one."""
        with self.lock:
            try:
                os.unlink(self.path)
            except OSError:
                pass
            self.over.set()  # Only now, because the relay ends after that.

    def work(self):
        while not self.over.is_set():
            # The end can come without a warning. Until then this is complete.
            if self.todo.empty():
                self.write()
            left = self.look and max(0, self.look - time.monotonic())
            try:
                at, act, *args = self.todo.get(timeout=left)
            except queue.Empty:
                self.find()
                continue
            if act is None:
                self.write()
                self.over.set()
            else:
                act(at, *args)

    def write(self):
        rows = [call.row() for call in sorted(self.calls, key=lambda call: call.start)]
        text = encode(dict(format="activity-report-1", commands=rows, final_state=None))
        if text != self.text:
            with open(self.path + ".new", "wb") as file:
                file.write(text)
            with self.lock:
                if not self.over.is_set():
                    os.replace(self.path + ".new", self.path)
            self.text = text

    def asked(self, at, calls):
        for call in calls:
            function = call["function"]
            new = Call(at, function["name"], arguments(function["arguments"]))
            new.id = call["id"]
            self.calls.append(new)
            self.waiting.append(new)
        self.pause = self.soon
        self.look = time.monotonic() + self.pause

    def find(self):
        """No event tells that a command runs. Its process does. OpenCode has one
        process that starts them all, and each stays its child until it ends."""
        searched = [call for call in self.waiting if call.line is not None
                    and call.status == "background"]
        processes, found = {}, {}
        for process in filter(str.isdigit, os.listdir("/proc")) if searched else ():
            try:
                with open(f"/proc/{process}/stat", "rb") as file:
                    name, about = file.read().split(b"(", 1)[1].rsplit(b")", 1)
                with open(f"/proc/{process}/cmdline", "rb") as file:
                    processes[process] = name, about.split(), file.read()
            except OSError:
                continue  # It has just ended.

        def ours(process):
            return process == str(os.getpid()) or (
                process in processes and ours(processes[process][1][1].decode()))
        for process, (_, about, line) in processes.items():
            above = about[1].decode()
            if (ours(above) and processes[above][0] == b"opencode-pty"
                    and line and process not in self.known):
                found[process] = int(about[19]) * 1000 // os.sysconf("SC_CLK_TCK")
        left = []
        for call in searched:
            line = b"/usr/bin/bash\0-c\0" + call.line.encode(errors="surrogatepass") + b"\0"
            process = next((process for process in found if processes[process][2] == line), None)
            if process:
                self.runs(call, process, found.pop(process))
            else:
                left.append(call)
        # Bash often becomes the last program of its line. If there are as many
        # processes as calls, all of them run.
        if len(left) == len(found):
            for call, process in zip(left, found):
                self.runs(call, process, found[process])
            left = []
        self.pause *= 2
        self.look = time.monotonic() + self.pause if left else None

    def runs(self, call, process, started):
        self.known.add(process)
        call.status = "running"
        call.start = max(call.start, started)

    def ended(self, at, part):
        """The event of a call. It comes when the call is over."""
        name, state = part["tool"], part["state"]
        call = next((call for call in self.waiting if call.id == part["id"]), None)
        if call is None:
            raise ValueError("a call that nobody asked for")
        self.waiting.remove(call)
        done = state["status"] == "completed"
        # Nothing ran: there is no such tool, or this was no command.
        if not done and (name in shells and call.line is None
                         or state["error"].startswith("No tool named ")):
            self.calls.remove(call)
            return
        call.status = "background"
        about = state["metadata"].get("metadata") or {} if done else {}
        if not call.times(at, state["time"]):
            pass
        elif call.line is None:
            call.status = "passed" if done else "failed"
        elif about.get("status") == "running":
            self.follow(call, about["pid"])
        else:
            cut = "exit" not in about or about.get("killed") or about.get("timeout")
            call.status = "unfinished" if cut else outcome(about["exit"])

    def follow(self, call, process):
        """Watch a command in the background until it ends. OpenCode tells only the
        model how it ended, in a text that the command can write as well."""
        self.known.add(str(process))
        if len(self.watched) >= self.at_once:
            return
        try:
            watched = os.pidfd_open(process)
        except ProcessLookupError:
            return
        if exited(watched, 0):
            os.close(watched)
            return  # Nobody saw when.
        call.status = "running"
        noted = threading.Event()

        def wait():
            exited(watched)
            at = clock()
            self.note(self.gone, call, at[0], None)
            self.note(self.gone, call, at[0], exit_code(watched))
            with self.lock:
                del self.watched[watched]
                os.close(watched)
            noted.set()
        thread = threading.Thread(target=self.guard, args=(wait,), daemon=True)
        # The end needs the lock too, so nothing that may take long can hold it.
        with self.lock:
            self.watched[watched] = noted
        thread.start()

    def gone(self, _, call, over, code):
        call.end = max(call.start, over // 10**6)
        call.status = "background" if code is None else outcome(code)
        # At its limit OpenCode stops it, and a program can answer that with 0.
        # The start is not exact, so this begins a little before.
        stops = limit(call.given)
        if stops and call.end - call.start > stops - 100 and call.status != "unfinished":
            call.status = "background"

    def settle(self):
        """Write down what is over already."""
        end = time.monotonic() + grace
        with self.lock:  # A number that is closed can soon mean another file.
            over = [self.watched[watched] for watched in self.watched if exited(watched, 0)]
        for noted in over:  # Its thread may not even have started.
            noted.wait(max(0, end - time.monotonic()))
        self.note(None)
        if not self.over.wait(grace):
            self.drop()


def note(what, *args):
    if activity:
        activity.note(getattr(activity, what), *args)


def settle_activity():
    if activity:
        activity.guard(activity.settle)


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
            kept += data
            # One that is too large is read as well. Only behind it can the relay
            # see whether the program has closed the connection.
            del kept[start:max(start, len(kept) - settings["max_request"])]
        self.server.reading = False
        self.server.number += 1
        number = self.server.number
        # The rest of one that is too large can begin within a character.
        errors = "strict" if size <= settings["max_request"] else "replace"
        request = line(infer=dict(id=number, input=kept[start:].decode(errors=errors)))
        if len(request) > settings["max_request"]:
            if not gone(self.connection):
                too_long(request[:-1])
            raise ValueError("request too large")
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
            if sys.stdin.fileno() not in dict(watch.poll()):
                begin()
                if not ended(grace):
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
        note("asked", reply["choices"][0]["message"].get("tool_calls") or [])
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
            if kind == "tool_use":
                note("ended", part)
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


activity = settings["activity"] and Activity(settings["activity"])
server = Provider(("127.0.0.1", 0), Handler)
run()
