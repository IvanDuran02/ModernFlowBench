"""Synthetic API that ignores its first readiness probe."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
import time


class API(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.server.first:
            self.server.first = False
            time.sleep(60)
            return
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()


server = ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), API)
server.first = True
server.serve_forever()
