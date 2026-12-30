#!/usr/bin/python3 -IS
"""Invented tool events and model traffic. Only contacts the local test relay."""
import http.client
import json
import sys
from urllib.parse import urlsplit

url = urlsplit(sys.argv[1])
pin = json.loads(sys.argv[2])
assert url.hostname == "127.0.0.1"
assert pin["header_timeout"] is False and pin["chunk_timeout"] is False
assert pin["output"] == 32000
assert sys.stdin.read()
history = [{"role": "user", "content": "private history " + "x" * 540000}]
body = dict(model="deepseek-v4-flash", stream=True, stream_options=dict(include_usage=True),
            reasoning_effort="high", messages=history, max_tokens=32000, tools=[])
for name in ("edit", "glob", "grep", "read", "write", "shell"):
    tool = dict(name=name, description="example", parameters=dict(type="object"), strict=False)
    body["tools"].append(dict(type="function", function=tool))
for i in range(2):
    client = http.client.HTTPConnection(url.hostname, url.port, timeout=10)
    client.request("POST", url.path + "/chat/completions", json.dumps(body),
                   headers={"X-Private": "not part of inference"})
    reply = client.getresponse()
    assert reply.status == 200 and reply.getheader("Content-Type") == "text/event-stream"
    first, last, done, empty = reply.read().split(b"\n\n")
    assert done == b"data: [DONE]" and not empty
    message = json.loads(first[6:])["choices"][0]["delta"]
    final = json.loads(last[6:])
    assert final["usage"]["completion_tokens"] == 32
    assert final["choices"][0]["finish_reason"] == ("length" if i else "tool_calls")
    assert message["reasoning_content"] == "private reasoning" + "例" * 32000
    if i == 0:
        call, = message["tool_calls"]
        assert call.pop("index") == 0
        history.extend([message, dict(role="tool", tool_call_id=call["id"], content="exit 0")])
    else:
        sys.stdout.write(message["content"])
