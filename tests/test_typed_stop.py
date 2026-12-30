"""A stop word typed in the ask box ends the running task, like the same word spoken."""

from __future__ import annotations

import asyncio
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest

from brain_host import as_brain_host
from freefall.config import Config
from freefall.server import routines as server_routines
from freefall.server.session import Session
from test_drive_ask import ASKS, SHORTCUT, ack, consent, planner, started
from test_routine_steps import search
from test_server import DELETE, client, send
from test_task_list import LIST, scripted, with_session
from test_voice_e2e import FIRST, RECORDED, finished, local, offline, paused, whisper, wire  # noqa: F401

SCRIPT_LINES = [FIRST, 'type "hello"', 'say "I typed hello"', 'done "typed hello"']


def queued(e):
    return e["type"] == "task.updated" and "queued" in str(e)


def run_voice_wire(send_fn, check, whisper, monkeypatch):  # noqa: F811
    as_brain_host(monkeypatch, "macos")
    whisper.text = RECORDED["en_open_type"]

    async def body(c, created, planner_obj):
        c.hold.clear()  # the first command is out and not confirmed yet
        await c.speak("en_open_type")
        await c.wait(lambda e: e["type"] == "computer.commands")
        mark = len(c.events)
        await send_fn(c)
        await c.wait(lambda e: paused(e) or queued(e) or e["type"] == "error", start=mark)
        c.hold.set()
        await c.wait(finished, 10, mark)
        await c.settle()
        check(c)

    wire(local("en"), body, monkeypatch)


@pytest.mark.parametrize("text", ["stop", "Stop.", "cancel", "arrête", "para"])
def test_typed_stop_ends_the_running_task(text, offline, whisper, monkeypatch):  # noqa: F811
    def check(c):
        assert c.lines == [FIRST]
        assert c.of("task.updated")[-1]["state"] == "stopped"
        assert c.of("error") == []

    run_voice_wire(lambda c: c.send("input.text.append", text=text), check, whisper, monkeypatch)
    assert offline == []


@pytest.mark.parametrize("data", [{"text": "stop the timer"}, {"text": "stop", "replay": True}])
def test_a_typed_request_or_a_replay_does_not_stop_it(data, offline, whisper, monkeypatch):  # noqa: F811
    def check(c):
        assert c.lines[:4] == SCRIPT_LINES

    run_voice_wire(lambda c: c.send("input.text.append", **data), check, whisper, monkeypatch)
    assert offline == []


def test_routine_only_named_stop_is_not_intercepted_as_a_stop(offline, monkeypatch):  # noqa: F811
    """A routine_only invocation (even if matched on bare 'stop') must not call stop()."""
    plan = search().candidate("done").payload()

    async def body(s):
        s.capabilities.add("routines")
        await s.receive(json.dumps({"type": "routines.set", "data": {"routines": [{"name": "stop", "plan": plan}]}}))
        real_match = server_routines.match
        monkeypatch.setattr(
            server_routines,
            "match",
            lambda catalog, text, *, exact=False: (
                catalog.get("stop") if text.strip().casefold() == "stop" else real_match(catalog, text, exact=exact)
            ),
        )
        hold = asyncio.Event()
        log = []
        scripted(s, ["hold"], log, hold)
        stop_calls = 0
        real_stop = s.stop

        async def counted_stop(*args, **kwargs):
            nonlocal stop_calls
            stop_calls += 1
            return await real_stop(*args, **kwargs)

        s.stop = counted_stop
        task = await s.start("do the work", user=True)
        await asyncio.sleep(0.02)
        assert s.planning_busy()

        # Both bare "stop" (via monkeypatched exact match) and standard "run stop" with routine_only=True
        # must fall through to start() (busy) rather than stopping the active task.
        for text in ("stop", "run stop"):
            with pytest.raises(ValueError, match="busy"):
                await s.receive(json.dumps({"type": "input.text.append", "data": {"text": text, "routine_only": True}}))

        assert stop_calls == 0
        assert s.planning_busy()
        hold.set()
        await s.job
        assert s.describe(s.tasks.get(task["task_id"]))["state"] == "done"

    with_session(body)
    assert offline == []


def test_second_typed_stop_while_stopping_does_not_call_stop_twice(offline):  # noqa: F811
    """A second typed 'stop' arriving while stop() is already running must not invoke stop() again."""

    async def run():
        s = Session(Config(provider="fake:scripted", decider="fake"))
        s.emit = AsyncMock()
        started_ev = asyncio.Event()
        release_cancel = asyncio.Event()
        stopping_entered = asyncio.Event()
        stop_calls = 0
        real_stop = s.stop

        async def counted_stop(*args, **kwargs):
            nonlocal stop_calls
            stop_calls += 1
            return await real_stop(*args, **kwargs)

        s.stop = counted_stop

        def brain(provider=None, decider=None, planning=False, model=None):
            async def go(title):
                started_ev.set()
                try:
                    await asyncio.Future()
                except asyncio.CancelledError:
                    stopping_entered.set()
                    await release_cancel.wait()
                    raise

            return SimpleNamespace(run=go, cfg=SimpleNamespace(guide=False), said=[], confirmed=[], gate=object())

        s.brain = brain
        try:
            task = await s.start("long task", user=True)
            await started_ev.wait()
            first_stop = asyncio.create_task(
                s.receive(json.dumps({"type": "input.text.append", "data": {"text": "stop"}}))
            )
            await stopping_entered.wait()
            assert s.stopping is True
            assert stop_calls == 1

            # Second typed "stop" while self.stopping is True: no second stop(), no error, no queued task.
            await s.receive(json.dumps({"type": "input.text.append", "data": {"text": "stop"}}))
            assert stop_calls == 1
            assert len(s.tasks.list()) == 1

            release_cancel.set()
            await first_stop
            assert stop_calls == 1
            assert s.stopping is False
            assert not s.turn_busy()
            assert s.describe(s.tasks.get(task["task_id"]))["state"] == "stopped"
        finally:
            release_cancel.set()
            await s.close()

    asyncio.run(asyncio.wait_for(run(), 5))
    assert offline == []


def test_typed_stop_during_confirm_request_ends_cleanly(offline, monkeypatch):  # noqa: F811
    """Typing 'stop' while waiting on a confirmation card ends the task cleanly without sending the action."""
    as_brain_host(monkeypatch, "macos")
    planner(monkeypatch, [[DELETE], ['done "deleted"']], [])

    async def run():
        async with client("background", platform="macos") as (ws, s):
            w = started(s, ws)
            await send(ws, "input.text.append", text="delete the selected item")
            await w.until("confirm.request")
            assert s.planning_busy()
            await send(ws, "input.text.append", text="stop")
            await w.until("computer.label.updated", label="Paused")
            await w.until("task.updated", state="stopped")
            assert not w.commands()
            assert not s.pending
            assert not s.turn_busy()
            assert not [f for f in w.frames if f["type"] == "error"]

    asyncio.run(asyncio.wait_for(run(), 5))
    assert offline == []


def test_typed_stop_during_drive_ask_ends_cleanly_and_yes_still_answers(offline, monkeypatch):  # noqa: F811
    """Typing 'stop' while a Drive ask is open ends the task cleanly; typing 'yes' still answers the ask."""
    as_brain_host(monkeypatch, "macos")

    async def run():
        planner(monkeypatch, [[SHORTCUT], ['done "never"']], [])
        async with client("background", **ASKS) as (ws, s):
            w = started(s, ws)
            await consent(ws)
            await send(ws, "input.text.append", text="search my Mac for the tax letter")
            ask = await w.until("drive.request")
            assert s.drive_open == ask["request_id"]
            await send(ws, "input.text.append", text="stop")
            await w.until("computer.label.updated", label="Paused")
            await w.until("task.updated", state="stopped")
            assert s.drive_open is None
            assert not s.pending
            assert not s.turn_busy()
            assert not w.commands()
            assert not w.kinds("drive.task")
            assert not [f for f in w.frames if f["type"] == "error"]

        # Typing "yes" on an open Drive ask still answers it instead of stopping.
        planner(monkeypatch, [[SHORTCUT], [SHORTCUT], ['done "ok"']], [])
        async with client("background", **ASKS) as (ws, s):
            w = started(s, ws)
            await consent(ws)
            await send(ws, "input.text.append", text="search my Mac")
            ask = await w.until("drive.request")
            await send(ws, "input.text.append", text="yes")
            answered = await w.until("drive.answered")
            assert answered == dict(request_id=ask["request_id"], approved=True, by="text")
            await w.until("drive.task", active=True)
            await ack(ws, await w.command())
            await ack(ws, await w.command())
            await w.until("task.updated", state="done")

    asyncio.run(asyncio.wait_for(run(), 8))
    assert offline == []


def test_typed_stop_ends_running_task_list_cleanly(offline):  # noqa: F811
    """Typing 'stop' while a task list runs stops the active task and marks all queued tasks stopped."""
    log = []

    async def body(s):
        hold = asyncio.Event()
        scripted(s, ["hold", "done", "done"], log, hold)
        await s.start(user=True, text=LIST + "\nkeep going if one fails")
        await asyncio.sleep(0.05)
        assert s.planning_busy()
        await s.receive(json.dumps({"type": "input.text.append", "data": {"text": "stop"}}))
        assert log == ["open Notes"]
        assert s.list is None
        assert s.list_job.done()
        assert not s.turn_busy()
        assert s.status == "Paused"
        assert [t["state"] for t in await s.call("tasks")] == ["stopped"] * 3
        await asyncio.sleep(0.05)
        assert log == ["open Notes"]

    with_session(body)
    assert offline == []


def test_typed_stop_when_paused_on_a_question_does_not_get_stuck(offline):  # noqa: F811
    """When idle after a task paused on a question, typed 'stop' behaves like idle typed text and never gets stuck."""
    log = []

    async def body(s):
        scripted(s, ["asked", "done", "done"], log)
        first = await s.start("book a table", user=True)
        await s.job
        assert first["task_id"] in s.asked
        assert not s.planning_busy()
        assert not s.turn_busy()
        assert s.status == "Listening"

        # Unlike spoken "stop" (which labels Paused when idle), typed "stop" while idle
        # starts a planner task as before; it completes cleanly and nothing gets stuck.
        await s.receive(json.dumps({"type": "input.text.append", "data": {"text": "stop"}}))
        assert s.job is not None
        await s.job
        assert log == ["book a table", "stop"]
        assert not s.turn_busy()
        assert s.status == "Listening"

        # A follow-up request runs cleanly afterwards.
        await s.receive(json.dumps({"type": "input.text.append", "data": {"text": "draft a summary"}}))
        await s.job
        assert log == ["book a table", "stop", "draft a summary"]
        assert not s.turn_busy()

    with_session(body)
    assert offline == []
