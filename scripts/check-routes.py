#!/usr/bin/env python3
"""M2.0 negative controls for the proposed broker. No account or transport."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Lease:
    account: str
    expires: int
    included_only: bool | None
    max_calls: int


class FakeService:
    def __init__(self):
        self.calls = 0

    def request(self, credential, payload):
        assert credential == "synthetic-only"
        self.calls += 1
        return {"usage": 12, "reply": "fixture"}


class Broker:
    def __init__(self, service, lease):
        self.service = service
        self.lease = lease
        self.revoked = False
        self.used = 0

    def send(self, message, account, now):
        # account and clock come from the supervisor, never the message.
        if (self.revoked or self.lease.included_only is not True
                or self.lease.account != account or now >= self.lease.expires
                or self.used >= self.lease.max_calls):
            return None
        if message != {"op": "infer", "task": "fixture"}:
            return None
        self.used += 1
        return self.service.request("synthetic-only", message)


def check():
    service = FakeService()
    request = {"op": "infer", "task": "fixture"}
    for policy in (False, None):
        denied = Broker(service, Lease("a", 3, policy, 1))
        assert denied.send(request, "a", 1) is None
    broker = Broker(service, Lease("a", 3, True, 2))
    for field in ("url", "headers", "tools", "token", "model"):
        assert broker.send({**request, field: "override"}, "a", 1) is None
    assert broker.send(request, "b", 1) is None
    assert broker.send(request, "a", 3) is None
    assert service.calls == 0
    assert broker.send(request, "a", 1) == {"usage": 12, "reply": "fixture"}
    broker.revoked = True
    assert broker.send(request, "a", 2) is None
    assert service.calls == 1
    limited = Broker(service, Lease("a", 3, True, 1))
    for _ in range(2):
        limited.send(request, "a", 1)
    assert service.calls == 2

    # Negative control. A wrapper authorizing one opaque turn cannot bound
    # calls made inside it by a harness with direct credential access.
    before = service.calls
    for _ in range(2):
        service.request("synthetic-only", request)
    assert service.calls - before > limited.lease.max_calls
    print("Synthetic broker refusals passed. Opaque turn exceeded the one-call policy.")


if __name__ == "__main__":
    check()
