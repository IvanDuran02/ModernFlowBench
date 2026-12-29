"""Offline transport experiment. Only the outer process sees the host.
Run with python3 -I and the absolute path to a trusted standalone Codex binary.
"""
import http.client
import http.server
import json
from pathlib import Path
import subprocess
import sys
import threading
import time


def isolated(binary, mode, args=()):
    start = time.monotonic()
    subprocess.run([
        "/usr/bin/bwrap", "--die-with-parent", "--new-session", "--unshare-all",
        "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
        "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
        "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp",
        "--dir", "/work", "--dir", "/home/lab", "--dir", "/settings",
        "--ro-bind", str(binary), "/codex",
        "--ro-bind", str(Path(__file__).resolve()), "/experiment.py",
        "--chdir", "/work", "/usr/bin/python3", "-I", "/experiment.py", mode, *args,
    ], env={"PATH": "/usr/bin:/bin", "HOME": "/home/lab", "CODEX_HOME": "/settings"},
        timeout=40, check=True, stdin=None if args else subprocess.DEVNULL)
    if args:
        return
    print(mode, round(time.monotonic() - start, 2), "seconds", flush=True)


class Endpoint(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        if self.path != "/v1/responses" or not 0 < length < 1048576:
            self.send_error(400)
            return
        request = json.loads(self.rfile.read(length))
        if self.server.revoked or len(self.server.calls) >= self.server.limit:
            self.send_error(403)
            return
        assert "Authorization" not in self.headers
        assert request["model"] == "gpt-5.1-codex"
        self.server.calls.append(request)
        if self.server.cancel_test:
            self.server.started.set()
            self.server.release.wait(10)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        if len(self.server.calls) == 1 and self.server.limit == 2:
            item = {"type": "function_call", "call_id": "call1", "name": "exec_command",
                    "arguments": json.dumps({"cmd": self.server.check})}
        else:
            item = {"type": "message", "role": "assistant", "id": "msg",
                    "content": [{"type": "output_text", "text": "fixture complete"}]}
        events = [
            {"type": "response.created", "response": {"id": "resp", "status": "in_progress"}},
            {"type": "response.output_item.done", "item": item},
            {"type": "response.completed", "response": {"id": "resp", "status": "completed",
             "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12}}},
        ]
        for event in events:
            self.wfile.write(("data: " + json.dumps(event) + "\n\n").encode())


def probe(mode):
    assert Path(__file__) == Path("/experiment.py") and Path.cwd() == Path("/work")
    interfaces = Path("/proc/net/dev").read_text().splitlines()[2:]
    assert [line.split(":")[0].strip() for line in interfaces] == ["lo"]
    if mode == "worker":
        assert not Path("/settings/marker").exists()
        print("Independent worker has a clean settings directory")
        return
    if mode == "colocated":
        Path("/settings/marker").write_text("account-canary")
    else:
        assert not Path("/settings/marker").exists()
    server = http.server.HTTPServer(("127.0.0.1", 0), Endpoint)
    server.check = "cat /work/input; if test -r /settings/marker; then cat /settings/marker; fi"
    server.calls = []
    server.limit = 1 if mode in ("adapter", "cancel") else 2
    server.revoked = False
    server.cancel_test = mode == "cancel"
    server.started = threading.Event()
    server.release = threading.Event()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    Path("/work/input").write_text("synthetic-" + mode)
    Path("/settings/config.toml").write_text(f'''
model_provider = "lab"
model = "gpt-5.1-codex"
[model_providers.lab]
name = "lab"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
''')
    cmd = ["/codex", "exec", "--ephemeral", "--skip-git-repo-check", "--no-subagents",
           "--no-read-memories", "--web-search", "disabled", "--sandbox", "read-only",
           "--effort", "medium", "--json", "Read the fixture"]
    if mode == "adapter":
        # The Rust adapter supplies the exact argv and synthetic stdin.
        result = subprocess.run(["/codex", *sys.argv[2:]], capture_output=True,
                                timeout=30, check=True)
        assert len(server.calls) == 1 and server.calls[0]["reasoning"]["effort"] == "medium"
        assert "Read the fixture" in json.dumps(server.calls[0]["input"])
        assert "synthetic-" not in json.dumps(server.calls[0]["input"])
        assert len(result.stdout) <= 65536
        sys.stdout.buffer.write(result.stdout)
    elif server.cancel_test:
        with subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as proc:
            try:
                assert server.started.wait(25)
                server.revoked = True
                proc.terminate()
                assert proc.wait(timeout=5) != 0
            finally:
                server.release.set()
                if proc.poll() is None:
                    proc.kill()
    else:
        result = subprocess.run(cmd, capture_output=True, timeout=30, check=True)
        assert len(server.calls) == 2
        first, second = server.calls
        assert first["reasoning"]["effort"] == "medium"
        tools = {t.get("name", t["type"]) for t in first["tools"]}
        assert "exec_command" in tools
        assert not tools.intersection({"spawn_agent", "web_search", "web_search_preview"})
        assert "synthetic-" not in json.dumps(first["input"])
        evidence = json.dumps(second["input"])
        assert "synthetic-" + mode in evidence
        assert ("account-canary" in evidence) == (mode == "colocated")
        events = [json.loads(line) for line in result.stdout.splitlines()]
        usage = next(e["usage"] for e in events if e["type"] == "turn.completed")
        assert (usage["input_tokens"], usage["output_tokens"]) == (16, 8)
    server.revoked = True
    conn = http.client.HTTPConnection(*server.server_address, timeout=2)
    conn.request("POST", "/v1/responses", "{}")
    assert conn.getresponse().status == 403
    assert len(server.calls) == server.limit
    conn.close()
    server.shutdown()
    server.server_close()
    if mode == "adapter":
        return
    print("Accepted", len(server.calls), "synthetic requests. Late request refused.")


if __name__ == "__main__":
    if len(sys.argv) < 2 or not __debug__:
        sys.exit("Supply the standalone Codex path with assertions enabled")
    if Path(__file__) == Path("/experiment.py"):
        probe(sys.argv[1])
    elif len(sys.argv) > 3 and sys.argv[1] == "--adapter":
        isolated(Path(sys.argv[2]).resolve(strict=True), "adapter", sys.argv[3:])
    elif len(sys.argv) == 2:
        binary = Path(sys.argv[1]).resolve(strict=True)
        for layout in ["colocated", "worker", "proxy", "fresh", "cancel"]:
            isolated(binary, layout)
    else:
        sys.exit("Invalid laboratory arguments")
