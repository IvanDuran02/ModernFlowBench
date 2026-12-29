"""Small synthetic API for the networkless lab."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
import sqlite3
import sys
import time

sys.path.insert(0, "../shared")
from rates import POINTS


db = sqlite3.connect(os.environ["DATABASE_PATH"])


class API(BaseHTTPRequestHandler):
    def reply(self, status, body=b""):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        balance, = db.execute("SELECT sum(amount) FROM awards").fetchone()
        if self.path == "/health":
            self.reply(200 if balance == 10 else 503)
        elif self.path == "/slow":
            time.sleep(1.15)
            self.reply(200, b"done")
        elif self.path == "/balance":
            self.reply(200, str(balance).encode())
        else:
            self.reply(404)

    def do_POST(self):
        if self.path == "/echo":
            if self.headers.get("Content-Type") != "application/json" or self.headers.get("Authorization") != "Fixture":
                self.reply(400)
            else:
                self.reply(200, self.rfile.read(int(self.headers["Content-Length"])))
            return
        if self.path != "/award":
            self.reply(404)
            return
        token = self.rfile.read(int(self.headers["Content-Length"])).decode()
        with db:
            added = db.execute("INSERT OR IGNORE INTO awards VALUES (?, ?)", (token, POINTS))
        self.reply(201 if added.rowcount else 409)


HTTPServer(("127.0.0.1", int(os.environ["PORT"])), API).serve_forever()
