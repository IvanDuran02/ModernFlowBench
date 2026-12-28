#!/usr/bin/env python3
"""Observe hostile M1 reports with Chromium's local debugging pipe."""

import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from xml.etree import ElementTree


def observe(browser, url):
    # Chromium uses fd 3 and 4 for the debugging pipe. No listening socket.
    buffer = bytearray()
    seq = 0
    session = None
    loaded = False

    def receive():
        nonlocal loaded
        while 0 not in buffer:
            block = os.read(browser.stdout.fileno(), 65536)
            assert block, "browser closed the debugging pipe"
            buffer.extend(block)
        end = buffer.index(0)
        msg = json.loads(buffer[:end])
        del buffer[:end + 1]
        if msg.get("sessionId") == session:
            event = msg.get("method")
            assert event != "Debugger.scriptParsed", "unexpected script"
            if event == "Network.requestWillBeSent":
                assert msg["params"]["request"]["url"] == url, "unexpected resource"
            if event == "Page.loadEventFired":
                loaded = True
        return msg

    def call(method, **params):
        nonlocal seq
        seq += 1
        request = {"id": seq, "method": method, "params": params}
        if session:
            request["sessionId"] = session
        browser.stdin.write(json.dumps(request).encode() + b"\0")
        browser.stdin.flush()
        while True:
            message = receive()
            if message.get("id") == seq:
                assert "error" not in message, message
                return message["result"]

    target = call("Target.createTarget", url="about:blank")["targetId"]
    session = call("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]
    for domain in ("Page", "DOM", "Network", "Debugger"):
        call(f"{domain}.enable")
    call("Network.emulateNetworkConditions", offline=True, latency=0,
         downloadThroughput=-1, uploadThroughput=-1)
    loaded = False
    assert "errorText" not in call("Page.navigate", url=url)
    while not loaded:
        receive()
    root = call("DOM.getDocument")["root"]["nodeId"]
    assert call("DOM.querySelector", nodeId=root, selector="tbody")["nodeId"]
    active = "script, [href], [src], [onload], [onerror], iframe, object, embed, form"
    assert not call("DOM.querySelector", nodeId=root, selector=active)["nodeId"]

    # Close via the browser session so Chromium flushes profile writes.
    session = None
    call("Browser.close")


def timeout(*_):
    raise TimeoutError("browser observation timed out")


def shutdown(browser):
    # The launcher may exit before its children. Only signal our own group.
    for sig in (None, signal.SIGTERM, signal.SIGKILL):
        if sig:
            try:
                os.killpg(browser.pid, sig)
            except ProcessLookupError:
                break
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            browser.poll()
            try:
                os.killpg(browser.pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.05)
    browser.wait(timeout=5)
    # Orphaned zombies cannot write and may await reaping by container PID 1.
    for stat in Path("/proc").glob("[0-9]*/stat"):
        try:
            state, _, group, *_ = stat.read_bytes().rsplit(b") ", 1)[1].split()
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if int(group) == browser.pid and state != b"Z":
            raise RuntimeError("browser child still running")


def main():
    html, xml = json.load(sys.stdin)
    assert len(ElementTree.fromstring(xml).findall("testcase/error")) == 1
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp).resolve() / "report.html"
        path.write_text(html)
        args = [
            "bash", "-c", 'exec "$@" 3<&0 4>&1 </dev/null >/dev/null', "browser",
            os.environ["BENCH_TEST_BROWSER"], "--headless", "--remote-debugging-pipe",
            "--disable-background-networking", "--disable-extensions", "--no-first-run",
            f"--user-data-dir={tmp}/profile", "about:blank",
        ]
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, start_new_session=True) as browser:
            try:
                signal.signal(signal.SIGALRM, timeout)
                signal.alarm(20)
                observe(browser, path.as_uri())
            finally:
                signal.alarm(0)
                shutdown(browser)


if __name__ == "__main__":
    main()
