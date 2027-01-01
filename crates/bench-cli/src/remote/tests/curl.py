#!/usr/bin/python3 -I
"""Stands in for curl. The body of the request says what to do."""

import ctypes
import json
import os
import re
import sys
import time

if sys.argv[1:] == ["--disable", "--version"]:
    print("curl 8.24.0 (fake)\nRelease-Date: none\nProtocols: http https")
    raise SystemExit


def value(line):
    text = line.split(' = "', 1)[1]
    # curl refuses a longer line, and reads a body from a file after an @.
    assert text.endswith('"\n') and len(line) <= 10 << 20 and text[0] != "@"
    plain = {"n": "\n", "r": "\r", "t": "\t", "v": "\v"}
    return re.sub(r"\\(.)", lambda c: plain.get(c[1], c[1]), text[:-2])


lines, body = [], None
for line in sys.stdin:
    lines.append(line)
    if "ses_ffff" in line:
        time.sleep(20)  # Never read the body.
    if "ses_eeee" in line:
        raise SystemExit(2)
    if line.startswith("json"):
        body = (body or "") + value(line)
if not lines[-1].startswith("url = "):
    raise SystemExit(2)
todo = json.loads(body or "{}")
# A provider for a whole run. Each file has its next answers, and the last one
# stays.
kind = "chat" if "messages" in todo else "usage"
script = os.path.join(os.path.dirname(sys.argv[0]), kind)
if os.path.exists(script) and (not todo or kind == "chat"):
    asked = todo
    with open(script) as file:
        todo, *more = json.load(file)
    if more:
        with open(script, "w") as file:
            json.dump(more, file)
    with open(os.path.join(os.path.dirname(sys.argv[0]), "seen"), "a") as file:
        file.write(kind + "\n")
    if "command" in todo:
        # An agent that runs this command once and then has nothing more to do.
        choices = [{"delta": {"role": "assistant", "content": "Do"}}, {"delta": {"content": "ne."}, "finish_reason": "stop"}]
        if asked["messages"][-1]["role"] != "tool":
            text = json.dumps({"command": todo["command"]})
            first = {"index": 0, "id": "call_0", "type": "function", "function": {"name": "shell", "arguments": text[:9]}}
            choices = [{"delta": {"role": "assistant", "tool_calls": [first]}},
                       {"delta": {"tool_calls": [{"index": 0, "function": {"arguments": text[9:]}}]}},
                       {"delta": {}, "finish_reason": "tool_calls"}]
        bill = {"cost": 0, "opencode": {"billing_source": "go", "allowance": 0.002}}
        pieces = [{"choices": [choice]} for choice in choices] + [{"choices": [], "usage": bill}]
        todo["answer"] = "".join(f"data: {json.dumps(piece)}\n\n" for piece in pieces) + "data: [DONE]\n\n"
key = next(line for line in lines if "Authorization" in line).split("Bearer ")[1][:-2]
if "early" in todo:
    print(todo["early"].replace("<key>", key), end="", flush=True)
if "mark" in todo:
    open(todo["mark"], "x").close()
for pause, text, *marks in todo.get("pieces", []):
    time.sleep(pause)
    print(text, end="", flush=True)
    for mark in marks:
        open(mark, "x").close()
time.sleep(todo.get("wait", 0))

places = [f"/proc/{pid}/{name}" for pid in ("self", os.getppid()) for name in ("cmdline", "environ")]
signal = ctypes.c_int()
ctypes.CDLL(None).prctl(2, ctypes.byref(signal))  # PR_GET_PDEATHSIG
reply = json.dumps({
    "ends_with_us": signal.value,
    "own_group": os.getpgid(0) == os.getpid(),
    "arguments": sys.argv[1:],
    "environment": sorted(os.environ),
    "limits": [line.split()[4:6] for line in open("/proc/self/limits") if "core file" in line][0],
    "memory_in_crashes": int(open("/proc/self/coredump_filter").read(), 16),
    "config": [line.replace(key, "<key>") for line in lines if not line.startswith("json")],
    "body": body if len(body or "") < 1000 else len(body),
    "found": [place for place in places if key.encode() in open(place, "rb").read()],
})
name, _, size = os.path.basename(sys.argv[0]).partition("-")
if size or "size" in todo:
    reply = "x" * int(size or todo["size"])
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
