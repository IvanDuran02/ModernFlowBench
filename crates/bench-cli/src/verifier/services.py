"""Trusted side of the rewards fixture. A fresh SQLite service per question.

The target gets one connected socket, never a filesystem path, SQL, the
audit pipe, or any other question. The pipe reports the committed state
independently of anything in the HTTP response.
"""
import re
import socket

DATABASE = r"""
import json
import socket
import sqlite3
import sys
from contextlib import closing

with closing(sqlite3.connect(":memory:")) as db:
    db.execute("CREATE TABLE awards(amount INTEGER NOT NULL)")
    def read():
        return db.execute("SELECT 10+coalesce(sum(amount),0),count(*) FROM awards").fetchone()
    assert read() == (10, 0)
    print("ready", flush=True)
    for fd in sys.argv[1:]:
        with socket.socket(fileno=int(fd)) as endpoint:
            for _ in range(8):
                try:
                    command = endpoint.recv(16)
                except ConnectionResetError:
                    break
                if not command:
                    break
                if command == b"award":
                    with db:
                        db.execute("INSERT INTO awards VALUES (1)")
                elif command != b"read":
                    break
                try:
                    endpoint.sendall(str(read()[0]).encode())
                except (BrokenPipeError, ConnectionResetError):
                    break
        assert not db.in_transaction
        print(json.dumps(read()), flush=True)
"""


def parse_response(response):
    match = re.fullmatch(r"HTTP/1\.0 (200 OK|503 Unavailable)\r\n\r\n([0-9]{1,3})\n", response or "")
    return None if match is None else (int(match[1][:3]), int(match[2]))


def rewards(question, execute):
    # Each request starts the candidate afresh. Only the database survives
    # a reconnect. Separate socket pairs prevent replies crossing requests.
    count = 2 if question == "repeat" else 1
    pairs = [socket.socketpair(type=socket.SOCK_SEQPACKET) for _ in range(count)]
    servers, clients = zip(*pairs)
    fds = [s.fileno() for s in servers]
    command = [sys.executable, "-I", "-S", "-c", DATABASE, *map(str, fds)]
    try:
        with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              pass_fds=fds, text=True) as db:
            try:
                for server in servers:
                    server.close()
                assert db.stdout.readline() == "ready\n"
                verb = "GET /balance" if question == "balance" else "POST /collect"
                request = verb + " HTTP/1.0\r\n\r\n"
                transcript = []
                malformed = False
                for client in clients:
                    with client:
                        if question == "outage":
                            client.shutdown(socket.SHUT_RDWR)
                        response = execute(request, client)
                    # The program has stopped and its socket has closed.
                    balance, writes = json.loads(db.stdout.readline())
                    fields = parse_response(response)
                    if fields is None:
                        malformed = True
                    else:
                        transcript.append([*fields, balance, writes])
                # Even a malformed response needs a complete, healthy audit.
                assert db.wait(timeout=2) == 0
                if malformed:
                    return None
                return json.dumps(transcript, separators=(",", ":"))
            finally:
                if db.poll() is None:
                    db.kill()
    finally:
        for pair in pairs:
            for endpoint in pair:
                endpoint.close()
