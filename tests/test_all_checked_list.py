"""Public #3591: a Markdown checklist whose every item is already checked
starts no task, but the brain answered it with the generic
`bad_event: Invalid event or busy session`. The Windows and Linux clients
wait for a task end on that code, so they waited out --seconds and said
"timed out".

The brain now names the case with error `nothing_to_do` and the existing
words, before any task exists; other validation errors stay `bad_event`."""

import asyncio
import json

from test_firstrun import _send, _session

from freefall.config import Config
from freefall.tasks import queue


async def _next_error(ws):
    async with asyncio.timeout(5):
        while True:
            ev = json.loads(await ws.recv())
            assert ev["type"] != "task.updated", ev  # refused before any task exists
            if ev["type"] == "error":
                return ev["data"]


def test_an_all_checked_list_says_nothing_to_do():
    async def run():
        async with _session(Config(provider="fake:demo", decider="local"), "dry-run") as (ws, s):
            await _send(ws, "input.text.append", text="- [x] send the note\n- [X] close the window")
            err = await _next_error(ws)
            assert err == {"code": "nothing_to_do", "message": queue.ALL_CHECKED}, err
            assert s.job is None and s.tasks.list() == []

    asyncio.run(run())


def test_a_list_with_an_open_item_still_runs_it():
    async def run():
        async with _session(Config(provider="fake:demo", decider="local"), "dry-run") as (ws, s):
            await _send(ws, "input.text.append", text="- [x] send the note\n- [ ] close the window")
            async with asyncio.timeout(10):
                while True:
                    ev = json.loads(await ws.recv())
                    assert ev["type"] != "error", ev
                    if ev["type"] == "task.updated":
                        assert ev["data"]["title"] == "close the window", ev
                        break

    asyncio.run(run())


def test_other_validation_errors_stay_generic():
    async def run():
        async with _session(Config(provider="fake:demo", decider="local"), "dry-run") as (ws, s):
            await _send(ws, "input.text.append", text="   ")
            err = await _next_error(ws)
            assert err == {"code": "bad_event", "message": "Invalid event or busy session"}, err

    asyncio.run(run())
