"""Fork CI only: `freefall` with timestamps on what the brain reads and waits for."""

import sys
import time

from freefall.cli import entry
from freefall.server.session import Session

T0 = time.monotonic()


def say(*parts):
    print(f"trace {time.monotonic() - T0:9.2f}", *parts, file=sys.stderr, flush=True)


_receive, _request, _emit = Session.receive, Session.request, Session.emit


async def receive(self, msg):
    kind = f"binary[{len(msg)}]" if isinstance(msg, bytes) else msg[:60]
    start = time.monotonic()
    if not isinstance(msg, bytes) and ("command.results" in kind or "confirm.reply" in kind):
        say("read", msg[:300], "waiting for", sorted(self.pending))
    await _receive(self, msg)
    if (spent := time.monotonic() - start) > 1:
        say("slow read", round(spent, 2), kind)


async def emit(self, kind, **data):
    start = time.monotonic()
    await _emit(self, kind, **data)
    spent = time.monotonic() - start
    if kind in ("computer.commands", "confirm.request") or spent > 1:
        say("sent", kind, round(spent, 2))


async def request(self, key, kind, timeout, **data):
    say("ask", kind, key, timeout)
    reply = await _request(self, key, kind, timeout, **data)
    say("answer", kind, key, "none" if reply is None else "got")
    return reply


Session.receive, Session.request, Session.emit = receive, request, emit
entry()
