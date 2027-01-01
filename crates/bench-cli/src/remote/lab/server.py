"""A fake provider for one test. It only ever listens on loopback."""

import hashlib
import json
import socket
import ssl
import struct
import sys
import threading
import time

folder, mode, key = sys.argv[1:]  # The digest of the key, never the key.
log = open(f"{folder}/{mode}.log", "a", buffering=1)
LARGE = 512 << 10


def say(*words):
    print(*words, file=log)


def receive(connection, count):
    data = b""
    while len(data) < count and (part := connection.recv(min(65536, count - len(data)))):
        data += part
    return data


def reset(connection):
    """End without a goodbye. The other side sees a broken connection."""
    raw = socket.socket(fileno=connection.detach())
    raw.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
    raw.close()


def vanish(connection):
    """Be gone without a goodbye. The kernel drops every packet with a smaller
    TTL, so all of them, and confirms none."""
    connection.setsockopt(socket.IPPROTO_IP, 21, 255)  # IP_MINTTL
    time.sleep(60)


def stream(connection, what):
    """A reply in pieces. The request says what goes wrong with it."""
    if what == "silent":
        time.sleep(60)
    connection.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
    if what in ("writing", "alive"):
        for n in range(300):
            word = what == "writing" or n < 15
            text = b'data: {"choices":[{"delta":{"content":"x"}}]}\n\n' if word else b": keep-alive\n\n"
            connection.sendall(b"%x\r\n%s\r\n" % (len(text), text))
            time.sleep(0.2)
    for _ in range(300 if what == "endless" else 3):
        connection.sendall(b"a\r\ndata: {}\n\n\r\n")
        time.sleep(0.2)
    if what == "gone":
        vanish(connection)
    if what == "cut":
        reset(connection)
    elif what == "complete":
        connection.sendall(b"0\r\n\r\n")


def answer(connection, status, body=b"", *headers):
    lines = [f"HTTP/1.1 {status} x", *headers, f"Content-Length: {len(body)}", "", ""]
    connection.sendall("\r\n".join(lines).encode() + body)


def serve(connection):
    if mode == "no-tls":
        receive(connection, 1)
        connection.sendall(b"HTTP/1.1 200 OK\r\n\r\n{}")
        return
    if mode == "silent":
        time.sleep(60)
    if mode == "hesitates":
        time.sleep(1)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    name = mode if mode in ("wrong-name", "unknown-issuer") else "good"
    context.load_cert_chain(f"{folder}/{name}.pem", f"{folder}/{name}.key")
    if mode == "asks-for-certificate":
        context.verify_mode = ssl.CERT_REQUIRED
        context.load_verify_locations(f"{folder}/ca.pem")
    connection = context.wrap_socket(connection, server_side=True)
    say("secured")
    if mode.startswith("reset-"):
        say("read", len(receive(connection, int(mode.removeprefix("reset-")))))
        reset(connection)
        return
    if mode == "never-reads":
        time.sleep(60)
    head = b""
    while b"\r\n\r\n" not in head:
        head += connection.recv(65536)
    head, body = head.split(b"\r\n\r\n", 1)
    first, *headers = head.decode().split("\r\n")
    headers = {name.lower(): text for name, text in (line.split(": ", 1) for line in headers)}
    body += receive(connection, int(headers.get("content-length", 0)) - len(body))
    token = headers.pop("authorization", "").removeprefix("Bearer ")
    say("request", json.dumps({
        "first": first, "headers": headers, "body": hashlib.sha256(body).hexdigest(),
        "key": hashlib.sha256(token.encode()).hexdigest() == key,
    }))
    match mode:
        case "stream":
            stream(connection, json.loads(body)["do"])
            return
        case "good":
            answer(connection, 200, b'{"answer":"\xc3\xa9"}')
        case "redirect":
            answer(connection, 307, b"", "Location: https://elsewhere.test/")
        case "417":
            answer(connection, 417)
        case "429":
            answer(connection, 429, b'{"error":{"type":"GoUsageLimitError"}}', "Retry-After: 120")
        case "echo":
            answer(connection, 401, b"Bad key " + token.encode())
        case "closes":
            pass
        case "half":
            connection.sendall(b'HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{"a"')
        case "slow":
            time.sleep(60)
        case "drips":
            connection.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n")
            for _ in range(600):
                connection.sendall(b"x")
                time.sleep(0.1)
        case "largest":
            answer(connection, 200, b"x" * LARGE)
        case "too-large":
            answer(connection, 200, b"x" * (LARGE + 1))
        case "endless":
            connection.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            for _ in range(1000):
                connection.sendall(b"10000\r\n" + b"x" * 65536 + b"\r\n")
    connection.close()


def one(connection):
    try:
        serve(connection)
    except (OSError, ssl.SSLError) as error:
        say("error", type(error).__name__)


listener = socket.socket()
listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
listener.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
listener.bind(("127.0.0.1", 8443))
listener.listen()
print("ready", flush=True)
while True:
    connection, _ = listener.accept()
    say("connection")
    threading.Thread(target=one, args=(connection,), daemon=True).start()
