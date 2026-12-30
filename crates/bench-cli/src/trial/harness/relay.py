#!/usr/bin/python3 -IS
"""Untrusted loopback bridge. Only the coordinator can authorize a call."""
import json
import os
import select
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

settings = json.loads(SETTINGS_JSON)
policy = settings["policy"]
frame = settings["max_frame"]
task = json.loads(sys.stdin.buffer.readline(frame + 1))
session = task["session"]
if sys.argv[1:] != ["--mfb-v3"] or task["version"] != 3 or task["model"] != policy["model"]:
    sys.exit(1)


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def line(**fields):
    return encode(dict(version=3, session=session, **fields)) + b"\n"


def too_large():
    sys.stdout.buffer.write(line(error="request_too_large"))
    sys.stdout.buffer.flush()
    os._exit(1)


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

    def do_POST(self):
        lengths = self.headers.get_all("Content-Length", [])
        if (self.path != "/v1/chat/completions" or len(lengths) != 1
                or "Transfer-Encoding" in self.headers or not lengths[0].isdigit()):
            os._exit(1)
        size = int(lengths[0])
        if size > settings["max_request"]:
            too_large()
        body = self.rfile.read(size)
        if len(body) != size:
            os._exit(1)
        self.server.number += 1
        number = self.server.number
        request = line(infer=dict(id=number, input=body.decode()))
        if len(request) > settings["max_request"]:
            too_large()
        sys.stdout.buffer.write(request)
        sys.stdout.buffer.flush()
        raw = sys.stdin.buffer.readline(frame + 1)
        response = json.loads(raw)
        if (len(raw) > frame or response["version"] != 3 or response["session"] != session
                or response["output"]["id"] != number):
            os._exit(1)
        reply = json.loads(response["output"]["text"])
        data = b"".join(b"data: " + event + b"\n\n" for event in events(reply, number))
        data += b"data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class Provider(HTTPServer):
    number = 0

    def handle_error(self, request, address):
        # No retry after a broken exchange, even if the program reconnects.
        os._exit(1)


def exchange(child):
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
    try:
        watch.register(process, select.POLLIN)
        reading = True
        while reading or pending:
            ready = dict(watch.poll())
            if reading and (source in ready or process in ready):
                while True:
                    try:
                        data = os.read(source, frame + 1 - len(answer))
                    except BlockingIOError:
                        break
                    if not data:
                        reading = False
                        watch.unregister(source)
                        break
                    answer.extend(data)
                    if len(answer) > frame:
                        os._exit(1)
            if process in ready:
                break
            if sink in ready:
                try:
                    pending = pending[os.write(sink, pending):]
                except BrokenPipeError:
                    pending = b""
                if not pending:
                    watch.unregister(sink)
                    child.stdin.close()
    finally:
        os.close(process)
    return answer


def run(url):
    args = [settings["agent"], url, encode(policy)]
    try:
        child = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL)
    except OSError:
        # The coordinator treats a program that may not have started as uncertain.
        sys.exit(127)
    with child:
        answer = exchange(child)
        status = child.wait()
        if status != 0:
            # Popen returns negative signal numbers. Use the shell convention.
            sys.exit(128 - status if status < 0 else status)
        return answer.decode()


with Provider(("127.0.0.1", 0), Handler) as server:
    threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()
    answer = run(f"http://127.0.0.1:{server.server_port}/v1")
    server.shutdown()
    sys.stdout.buffer.write(line(answer=answer))
