"""Public #3540: a task stopped because its session closed. The brain says
why in one brain.log line (close code, reason, which side closed, nothing
else), and a slow planner alone never drops the session, with keepalive
pings on or off. No TCP beyond loopback, no real model, no OS input."""

import asyncio
import json
from contextlib import asynccontextmanager
from pathlib import Path

import pytest
from websockets.asyncio.client import connect
from websockets.frames import Close

from freefall.config import Config
from freefall.providers.fake import FakeProvider
from freefall.server import close_line, task_running

from test_server import client, frame, send, until
from ws_test_server import socket_dir

TASK_TEXT = "open the quarterly report for Tokyo"
PREFIX = "Session closed while a task was running:"


class Protocol:
    def __init__(self, rcvd=None, sent=None, rcvd_then_sent=None):
        self.close_rcvd, self.close_sent, self.close_rcvd_then_sent = rcvd, sent, rcvd_then_sent


class Ws:
    def __init__(self, **kw):
        self.protocol = Protocol(**kw)


def test_close_line_names_the_side_that_closed_first():
    app = Close(1000, "bye")
    brain = Close(1011, "keepalive ping timeout")
    assert close_line(Ws(rcvd=app)) == f'{PREFIX} code 1000, reason "bye", closed by the app'
    # The app closed and the brain answered: still the app.
    assert close_line(Ws(rcvd=app, sent=Close(1000, ""), rcvd_then_sent=True)).endswith("closed by the app")
    # The brain closed first, whatever the app answered.
    assert (
        close_line(Ws(rcvd=Close(1000, ""), sent=brain, rcvd_then_sent=False))
        == f'{PREFIX} code 1011, reason "keepalive ping timeout", closed by the brain'
    )
    assert close_line(Ws(sent=brain)).endswith("closed by the brain")
    assert close_line(Ws()) == (
        f'{PREFIX} code 1006, reason "", closed by neither side (no close frame: the connection dropped)'
    )
    assert close_line(object()).endswith("the connection dropped)")


def test_close_line_keeps_the_reason_on_one_bounded_redacted_line():
    secret = "sk-" + "ant-" + "Q9w8E7r6" * 5
    line = close_line(Ws(rcvd=Close(4000, "line one\nline two " + secret)))
    assert "\n" not in line and secret not in line and "line one line two" in line
    assert len(close_line(Ws(rcvd=Close(4000, "x" * 400)))) < len(PREFIX) + 200


def test_task_running_reads_the_session_jobs():
    class Done:
        def done(self):
            return True

    class Running:
        def done(self):
            return False

    class S:
        job = None
        list_job = None

    s = S()
    assert not task_running(s)
    s.job = Done()
    assert not task_running(s)
    s.list_job = Running()
    assert task_running(s)
    assert not task_running(object())


@pytest.fixture
def stalled_planner(monkeypatch):
    """A planner that never answers: the task stays running until stopped."""
    never = asyncio.Event

    class Stalled(FakeProvider):
        async def stream(self, *a, **kw):
            await never().wait()
            yield 'done "never"'

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Stalled())


def brain_lines(err: str) -> list[str]:
    return [line for line in err.splitlines() if line.startswith(PREFIX)]


@pytest.mark.parametrize(
    "how,expected",
    [
        ("app", f'{PREFIX} code 4000, reason "app test", closed by the app'),
        ("brain", f'{PREFIX} code 4001, reason "brain test", closed by the brain'),
        ("drop", f'{PREFIX} code 1006, reason "", closed by neither side (no close frame: the connection dropped)'),
    ],
)
@pytest.mark.usefixtures("stalled_planner")
def test_a_session_closed_mid_task_logs_one_line_with_only_code_reason_and_side(capfd, how, expected):
    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text=TASK_TEXT)
            await until(ws, "computer.label.updated", label="Thinking")
            assert task_running(s)
            if how == "app":
                await ws.close(4000, "app test")
            elif how == "brain":
                await s.ws.close(4001, "brain test")
            else:
                ws.transport.abort()
            async with asyncio.timeout(5):
                while task_running(s):
                    await asyncio.sleep(0.01)

    asyncio.run(run())
    err = capfd.readouterr().err
    assert brain_lines(err) == [expected]


@pytest.mark.usefixtures("stalled_planner")
def test_a_session_closed_with_no_task_running_logs_no_close_line(capfd):
    async def run():
        async with client() as (ws, s):
            await ws.close(4000, "idle")
            async with asyncio.timeout(5):
                while not s.closing:
                    await asyncio.sleep(0.01)

    asyncio.run(run())
    assert brain_lines(capfd.readouterr().err) == []


SLOW_S = 12.0


@pytest.mark.timeout_s(60)
@pytest.mark.parametrize("pings", [False, True], ids=["pings-off", "pings-on"])
def test_a_slow_planner_keeps_its_task_and_its_session(monkeypatch, capfd, pings):
    """The earlier investigation's setup as a regression test: the planner's
    first token comes after ~12 s. The session stays open and the task gets
    its command, with the loopback default (no keepalive pings) and with
    pings every 0.5 s that must be answered within 1 s."""
    from freefall import server

    monkeypatch.delenv("FREEFALL_OWNER_TOKEN", raising=False)
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: FakeProvider(first_token_s=SLOW_S))
    real_listen = server.listen
    bound_port: list[int] = []

    @asynccontextmanager
    async def listen(*args, **kwargs):
        if pings:
            kwargs.update(ping_interval=0.5, ping_timeout=1.0)
        async with real_listen(*args, **kwargs) as srv:
            bound_port.append(srv.sockets[0].getsockname()[1])
            yield srv

    async def run(directory):
        monkeypatch.setattr(server, "socket_path", lambda port: Path(directory) / "t.sock")
        monkeypatch.setattr(server, "listen", listen)
        ready = asyncio.Event()
        task = asyncio.create_task(
            server.serve(
                "127.0.0.1", 0, Config(provider="fake", decider="fake", stt="fake:search"), on_listening=ready.set
            )
        )
        try:
            await asyncio.wait_for(ready.wait(), timeout=5)
            async with connect(f"ws://127.0.0.1:{bound_port[0]}/v1/session", proxy=None) as ws:
                await send(ws, "session.create", mode="dry-run", modes=["dry-run"])
                await until(ws, "session.created")
                await until(ws, "computer.label.updated", label="Listening")
                await ws.send(frame())
                await send(ws, "media.frame.meta", seq=17, display=7)
                started = asyncio.get_running_loop().time()
                await send(ws, "input.text.append", text=TASK_TEXT)
                states = []
                async with asyncio.timeout(SLOW_S + 20):
                    while True:
                        event = json.loads(await ws.recv())
                        if event["type"] == "task.updated":
                            states.append(event["data"].get("state"))
                        if event["type"] == "computer.commands":
                            break
                waited = asyncio.get_running_loop().time() - started
                assert ws.close_code is None
                # Read before this client leaves: closing now, with the
                # command unacknowledged, rightly logs "closed by the app".
                return waited, states, brain_lines(capfd.readouterr().err)
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)

    with socket_dir() as directory:
        waited, states, closed = asyncio.run(run(directory))
    assert waited >= SLOW_S - 0.5, waited  # the planner really was slow
    assert "stopped" not in states, states
    assert closed == []  # the session never closed while the planner was slow
