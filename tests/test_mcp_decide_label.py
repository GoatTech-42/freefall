"""An MCP `decide` sends the newest frames to the decider's model, so the menu
bar must not read idle meanwhile (#108 review note): the session shows
Thinking for the call and goes back to Listening, and a running task keeps
its own label."""

import asyncio
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock

import pytest

from freefall.config import Config
from freefall.decide.fake import FakeDecider
from freefall.server.session import Session
from freefall.types import Frame

QUESTION = {"name": "q", "kind": "predicate", "instructions": "Is a dialog open?"}


def session(cfg):
    """A local session with a fake capture and one frame: no real screen
    capture, so the result does not depend on the screen or on test order."""
    s = Session(cfg)
    s.capture = SimpleNamespace(stop=Mock())
    s.ring.push(Frame(b"\xff\xd8jpeg", 64, 40, s.clock.now()))
    return s


def labels(session):
    return [c.kwargs["label"] for c in session.emit.await_args_list if c.args == ("computer.label.updated",)]


# Public #3572 (public PR #438): an app client's session (ws, not local)
# waits for its first frame before a decide, and never asks without one.
def test_remote_decide_waits_for_the_first_frame(monkeypatch):
    async def run():
        s = Session(Config(), ws=AsyncMock())
        decider = FakeDecider()
        monkeypatch.setattr("freefall.server.session.get_decider", lambda *args: decider)
        try:
            assert not s.local and s.ring.newest() is None
            asyncio.get_running_loop().call_later(0.05, s.ring.push, Frame(b"\xff\xd8jpeg", 64, 40, s.clock.now()))
            await s.call("decide", questions=[QUESTION])
            assert decider.calls and decider.calls[0]["images"] == 1
        finally:
            await s.close()

    asyncio.run(run())


def test_remote_decide_without_a_frame_never_calls_the_model(monkeypatch):
    async def run():
        s = Session(Config(), ws=AsyncMock())
        s.ring.wait_first = AsyncMock(return_value=None)  # the wait timed out
        decider = FakeDecider()
        monkeypatch.setattr("freefall.server.session.get_decider", lambda *args: decider)
        try:
            with pytest.raises(ValueError, match="no screen frame"):
                await s.call("decide", questions=[QUESTION])
            assert not decider.calls
            s.ring.wait_first.assert_awaited_once()
        finally:
            await s.close()

    asyncio.run(run())


def test_decide_shows_thinking_then_listening():
    async def run():
        s = session(Config(decider="fake"))
        s.emit = AsyncMock()
        try:
            answers = await s.call("decide", questions=[QUESTION])
            assert answers and answers[0]["name"] == "q"
            assert labels(s) == ["Thinking", "Listening"] and s.status == "Listening"
        finally:
            await s.close()

    asyncio.run(run())


def test_decide_during_a_task_keeps_the_task_label():
    async def run():
        s = session(Config(decider="fake"))
        s.emit = AsyncMock()
        s.status = "Working"
        try:
            await s.call("decide", questions=[QUESTION])
            assert labels(s) == [] and s.status == "Working"
        finally:
            await s.close()

    asyncio.run(run())


def test_a_failed_decide_still_goes_back_to_listening():
    async def run():
        s = session(Config(decider="fake"))
        s.emit = AsyncMock()
        try:
            try:
                await s.call("decide", questions=[{"name": "q"}])  # malformed: no kind
            except TypeError:
                pass
            assert s.status == "Listening"
        finally:
            await s.close()

    asyncio.run(run())
