"""Live's close waits, briefly, for the tools it cancels.

close() cancelled the running act/draw tools but waited only for the pumps. A
cancelled tool lets go of the one acting turn (Session.acting) only once it has
unwound, and its cleanup may await. When it had not finished by the time the
pumps had, live_stop returned with the turn still held, and the next request
was refused as busy.

close() now waits for the cancelled tools too, inside the same
PUMP_CLOSE_WAIT_S bound: a tool that ignores the cancellation is left behind
and the stop still returns. Port of public #2919 (hyy829119).
"""

import asyncio
import time

from test_live import local_session

from freefall.live import agent as agent_mod


def _tool_with_slow_cleanup(s, holding):
    async def tool():
        with s.live_turn() as held:
            assert held
            holding.set()
            try:
                await asyncio.Future()
            finally:
                # Cleanup that awaits before the turn is let go (a reply,
                # releasing keys): more steps than the pumps need to stop.
                for _ in range(20):
                    await asyncio.sleep(0)

    return tool


def test_live_stop_returns_after_the_cancelled_tool_let_go_of_the_turn():
    async def run():
        s, _ = local_session()
        await s.live_start()
        agent = s.live
        holding = asyncio.Event()
        t = asyncio.create_task(_tool_with_slow_cleanup(s, holding)())
        agent.tasks.add(t)
        await holding.wait()
        assert s.acting
        await asyncio.wait_for(s.live_stop(), 6)
        assert t.done()
        assert not s.acting and s.acting_owner is None
        assert not s.turn_busy()

    asyncio.run(asyncio.wait_for(run(), 12))


def test_close_with_no_pumps_still_waits_for_the_tool():
    # No pumps to wait for (they already ended): before, close() did not wait
    # at all, and the turn was still held when it returned.
    async def run():
        s, _ = local_session()
        await s.live_start()
        agent = s.live
        for p in agent.loops:
            p.cancel()
        await asyncio.gather(*agent.loops, return_exceptions=True)
        holding = asyncio.Event()
        t = asyncio.create_task(_tool_with_slow_cleanup(s, holding)())
        agent.tasks.add(t)
        await holding.wait()
        await asyncio.wait_for(s.live_stop(), 6)
        assert t.done()
        assert not s.acting

    asyncio.run(asyncio.wait_for(run(), 12))


def test_a_tool_that_ignores_the_cancellation_does_not_hold_the_stop(monkeypatch):
    monkeypatch.setattr(agent_mod, "PUMP_CLOSE_WAIT_S", 0.3)

    async def run():
        s, _ = local_session()
        await s.live_start()
        agent = s.live
        released = asyncio.Event()
        holding = asyncio.Event()
        closed = []
        real_close = agent.backend.close

        async def backend_close():
            closed.append(1)
            await real_close()

        agent.backend.close = backend_close

        async def deaf_tool():
            holding.set()
            try:
                await released.wait()
            except asyncio.CancelledError:
                await released.wait()  # swallows the cancellation

        t = asyncio.create_task(deaf_tool())
        agent.tasks.add(t)
        await holding.wait()
        t0 = time.monotonic()
        try:
            await asyncio.wait_for(s.live_stop(), 6)
            took = time.monotonic() - t0
            assert took < 0.3 + 0.5, took  # the bound, not the tool, ends the wait
            assert took >= 0.25, took  # it did wait for the tool, up to the bound
            assert not t.done()
            assert s.live is None and closed == [1]
        finally:
            released.set()
            await asyncio.sleep(0.05)
        assert t.done()

    asyncio.run(asyncio.wait_for(run(), 12))
