"""Push to talk and Live start/stop (port of public #2919, part B).

While Live connects, a push-to-talk recording that ends then starts no
planner task next to Live, but a stop word in it still stops. Starting Live
cancels nothing: a recording already inside stop() runs it to the end.
A Live start stopped while it connects never comes on and says so with a
live.state, and a second start while one connects opens no second backend.

Offline: the fake Live backend, with its connect held open by the test.
"""

import asyncio
import json
from unittest.mock import AsyncMock, Mock

from test_live import local_session

from freefall.live.fake import FakeLiveBackend
from freefall.server.session import LIVE_HEARS_NOW


def states(s):
    return [c.kwargs for c in s.emit.await_args_list if c.args and c.args[0] == "live.state"]


def held_connect(monkeypatch):
    """FakeLiveBackend.connect waits for the returned event; counts its calls."""
    connecting, release, calls = asyncio.Event(), asyncio.Event(), []
    real = FakeLiveBackend.connect

    async def slow_connect(self, system, tools):
        calls.append(self)
        connecting.set()
        await release.wait()
        await real(self, system, tools)

    monkeypatch.setattr(FakeLiveBackend, "connect", slow_connect)
    return connecting, release, calls


def early_saying(text, gate=None):
    """An early transcriber whose run gives `text` (after `gate`, when given)."""
    early = Mock()

    async def take():
        if gate is not None:
            await gate.wait()
        return text

    early.take = take
    return early


async def talk(s, early):
    """One push to talk released: input.audio.end with its early run."""
    s.audio.extend(b"\x00\x00" * 2400)
    s.early = early
    await s.receive(json.dumps({"type": "input.audio.end", "data": {}}))
    task = s.transcription
    await asyncio.wait_for(asyncio.gather(task, return_exceptions=True), 2)
    return task


def test_a_stop_word_still_stops_while_live_starts_and_a_task_does_not_start(monkeypatch):
    async def run():
        s, _ = local_session()
        s.emit = AsyncMock()
        s.start = AsyncMock()
        connecting, release, _ = held_connect(monkeypatch)
        starting = asyncio.create_task(s.live_start())
        try:
            await asyncio.wait_for(connecting.wait(), 2)
            # A request said as Live connects: not planned next to Live.
            first = await talk(s, early_saying("open notes"))
            asked = s.start.await_count
            errors = [c.kwargs.get("message") for c in s.emit.await_args_list if c.args[0] == "error"]
            # A stop said as Live connects: still stops the running task.
            job = s.job = asyncio.create_task(asyncio.sleep(30))
            second = await talk(s, early_saying("stop"))
            stopped = job.cancelled()  # read now: asyncio.run cancels what is left at its end
            release.set()
            await asyncio.wait_for(starting, 2)
            return first, second, asked, errors, stopped, s.live is not None
        finally:
            release.set()
            await s.live_stop()

    first, second, asked, errors, stopped, on = asyncio.run(run())
    assert stopped  # the stop word ran stop()
    assert not first.cancelled() and not second.cancelled()
    assert asked == 0 and LIVE_HEARS_NOW in errors  # the request was not planned
    assert on  # and Live still came on


def test_starting_live_cancels_nothing_a_stop_is_doing(monkeypatch):
    async def run():
        s, _ = local_session()
        s.emit = AsyncMock()
        # A running task whose cancellation takes a moment: stop() waits for it.
        unwinding, finish = asyncio.Event(), asyncio.Event()

        async def task_body():
            try:
                await asyncio.sleep(30)
            except asyncio.CancelledError:
                unwinding.set()
                await finish.wait()
                raise

        job = s.job = asyncio.create_task(task_body())
        await asyncio.sleep(0)
        early = early_saying("stop")
        s.audio.extend(b"\x00\x00" * 2400)
        s.early = early
        await s.receive(json.dumps({"type": "input.audio.end", "data": {}}))
        ptt = s.transcription
        await asyncio.wait_for(unwinding.wait(), 2)  # inside stop(), waiting for the job
        assert s.stopping
        await asyncio.wait_for(s.live_start(), 2)  # Live comes on meanwhile
        released_early = early.cancel.called
        finish.set()
        await asyncio.wait_for(asyncio.gather(ptt, return_exceptions=True), 2)
        try:
            return ptt, job.cancelled(), released_early, early.cancel.call_count, s.stopping, s.live is not None
        finally:
            await s.live_stop()

    ptt, stopped, released_early, cancels, stopping, on = asyncio.run(run())
    assert not ptt.cancelled() and ptt.exception() is None  # the stop ran to its end
    assert stopped and not stopping and on
    # Its early run is let go once the recording is handled, not while it stops.
    assert not released_early and cancels == 1


def test_a_live_start_stopped_while_connecting_never_comes_on_and_says_so(monkeypatch):
    async def run():
        s, _ = local_session()
        s.emit = AsyncMock()
        connecting, release, calls = held_connect(monkeypatch)
        starting = asyncio.create_task(s.live_start())
        await asyncio.wait_for(connecting.wait(), 2)
        again = asyncio.create_task(s.live_start())  # a second start while one connects
        for _ in range(5):
            await asyncio.sleep(0)
        await s.live_stop()
        release.set()
        try:
            await asyncio.wait_for(asyncio.gather(starting, again), 2)
            out, live = states(s), s.live
            await asyncio.wait_for(s.live_start(), 2)  # a later start still comes on
            return out, len(calls), live, s.live is not None
        finally:
            await s.live_stop()

    out, connects, live, later = asyncio.run(run())
    assert connects == 2  # the first start and the later one, never the second
    assert live is None and later
    assert out and out[-1]["on"] is False and out[-1]["provider"] == "fake:fixture"
    assert not any(st.get("on") for st in out)  # it never said on


def test_a_live_start_the_frame_guard_stops_while_connecting_never_comes_on(monkeypatch):
    async def run():
        s, _ = local_session()
        s.emit = AsyncMock()
        connecting, release, _ = held_connect(monkeypatch)
        starting = asyncio.create_task(s.live_start())
        await asyncio.wait_for(connecting.wait(), 2)
        tripped = [False]
        s.guard_tripped = lambda: tripped[0]
        tripped[0] = True  # the privacy guard trips while it connects
        release.set()
        try:
            await asyncio.wait_for(starting, 2)
            return states(s), s.live
        finally:
            tripped[0] = False
            await s.live_stop()

    out, live = asyncio.run(run())
    assert live is None
    assert out[-1]["on"] is False and "guard" in out[-1].get("error", "")
    assert not any(st.get("on") for st in out)
