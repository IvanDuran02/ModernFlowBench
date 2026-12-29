#!/usr/bin/python3 -IS
# A scripted worker for the lab. Each test adds what its worker does.
import os


def handles(process):
    """Where each open handle of a process leads."""
    folder, found = f"/proc/{process}/fd", {}
    for name in os.listdir(folder):
        try:
            found[name] = os.readlink(f"{folder}/{name}")
        except FileNotFoundError:
            pass  # The one that listed them.
    return found


# Before the other imports, because a library can open files of its own.
HANDLES = {"worker": handles("self"), "first": handles(1)}
import ctypes, glob, json, resource, signal, socket, subprocess, sys, time, traceback

TASK = json.loads(sys.stdin.buffer.readline())


def send(**frame):
    line = json.dumps({"version": 2, "session": TASK["session"], **frame})
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


def answer(value):
    send(answer=json.dumps(value))


def infer(number, text):
    send(infer={"id": number, "input": text})
    return json.loads(sys.stdin.buffer.readline())["output"]["text"]


# Nobody sees standard error, so a mistake in a test becomes the answer.
sys.excepthook = lambda *error: answer("".join(traceback.format_exception(*error)))


def errno(action):
    """The name of the error, or None if the action works."""
    try:
        action()
    except OSError as error:
        return os.strerror(error.errno)


def syscall(number, *args):
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.syscall(number, *args) == -1:
        raise OSError(ctypes.get_errno(), "")


def detach(action):
    """Run something in its own session, whose parent is gone."""
    if os.fork() == 0:
        os.setsid()
        if os.fork() == 0:
            action()
        os._exit(0)
    os.wait()
