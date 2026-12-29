"""MCP task status: how a task ended (public #1164), and task ids that never
answer for another task (public #1159).

#1164: a run that ends on a question to the user ("asked", #94) leaves the
task "done", like a finished one, so an MCP client could not tell "Freefall
needs your answer" from "Freefall finished". The MCP read paths now add an
`outcome`; state, notes and ids are unchanged, and the app's task.updated
schema stays as it is.

#1159 / public #1178 review (Theskr142): TaskStore.add made the active task
queued before asking for the new id, so an id that failed left it queued in
an open transaction the next write committed. The id now comes first, and
both changes go in one transaction.

Offline: a Session with a fake run, no app, model, capture or input.
"""

import asyncio
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest

from freefall.brain import RunResult
from freefall.config import Config
from freefall.server import Hub
from freefall.server.session import Session
from freefall.tasks import TaskStore


def finish(session, task, status, summary):
    async def run_once(_):
        return RunResult(status, summary=summary, turns=1)

    brain = SimpleNamespace(run=run_once, cfg=SimpleNamespace(guide=False), said=[])
    return session.plan(brain, task)


def with_session(body):
    async def run():
        session = Session(Config())
        session.emit = AsyncMock()
        try:
            await body(session)
        finally:
            await session.close()

    asyncio.run(run())


@pytest.mark.parametrize(
    "status, summary, outcome, state",
    [
        ("asked", "Which folder?", "needs_input", "done"),
        ("done", "Which folder?", "completed", "done"),  # same summary: only the outcome differs
        ("failed", "it broke", "stopped", "stopped"),
    ],
)
def test_the_mcp_status_says_how_a_task_ended(status, summary, outcome, state):
    async def body(session):
        task = session.tasks.add("Prepare a draft", activate=True)
        session.current = task.id
        await finish(session, task, status, summary)
        for got in (await session.call("task_status", id=task.id), (await session.call("tasks"))[0]):
            assert got["outcome"] == outcome and got["state"] == state and got["task_id"] == task.id
        # The app's task.updated is unchanged: no outcome there.
        assert "outcome" not in session.describe(session.tasks.get(task.id))

    with_session(body)


def test_a_running_or_queued_task_has_no_outcome_yet():
    async def body(session):
        a = session.tasks.add("first", activate=True)
        b = session.tasks.add("second")
        assert (await session.call("task_status", id=a.id))["outcome"] is None
        assert (await session.call("task_status", id=b.id))["outcome"] is None

    with_session(body)


@pytest.mark.parametrize("event", ["task.finish", "task.dismiss"])
def test_the_user_closing_an_asked_task_ends_needs_input(event):
    async def body(session):
        task = session.tasks.add("Prepare a draft", activate=True)
        session.current = task.id
        await finish(session, task, "asked", "Which folder?")
        assert (await session.call("task_status", id=task.id))["outcome"] == "needs_input"
        session.current = None
        await session.receive(json.dumps({"type": event, "data": {"task_id": task.id}}))
        expected = "completed" if event == "task.finish" else "stopped"
        assert (await session.call("task_status", id=task.id))["outcome"] == expected

    with_session(body)


def test_an_unknown_id_is_an_error_never_another_task():
    async def body(session):
        task = session.tasks.add("mine", activate=True)
        with pytest.raises(ValueError, match="unknown task"):
            await session.call("task_status", id=task.id + 1)

    with_session(body)


# ------------------------------------------------ TaskStore.add ordering


def failing_id():
    raise PermissionError("the counter file is open in another process")


def test_a_failed_id_leaves_the_active_task_and_database_unchanged():
    store = TaskStore()
    a = store.add("A", activate=True)
    store.next_id = failing_id
    with pytest.raises(PermissionError):
        store.add("B", activate=True)
    assert store.active().id == a.id and store.get(a.id).status == "active"
    assert not store.db.in_transaction
    assert [t.title for t in store.list()] == ["A"]  # B was never created
    # A later note still goes to A, and is committed with A still active.
    store.note("still here")
    assert store.notes(a.id) == ["still here"]
    assert store.get(a.id).status == "active"


def test_adding_a_second_task_without_activating_leaves_the_first_alone():
    store = TaskStore()
    a = store.add("A", activate=True)
    b = store.add("B")
    assert store.get(a.id).status == "active" and store.get(b.id).status == "queued"


def test_activating_a_second_task_queues_the_first_in_one_step():
    store = TaskStore()
    a = store.add("A", activate=True)
    b = store.add("B", activate=True)
    assert store.get(a.id).status == "queued" and store.get(b.id).status == "active"
    assert not store.db.in_transaction


# ------------------------------------------------ ids never 0


def test_a_zero_random_block_still_starts_ids_at_one(monkeypatch):
    import freefall.server as server

    monkeypatch.setattr(server, "_PROCESS_TASK_BASE", 0)
    monkeypatch.setattr(server, "_HUB_TASK_BLOCKS", iter([0]))
    hub = Hub(Config())
    assert hub.task_ids() == 1


# ------------------------------------------------ freefall_act on a finished task (public #3595)
#
# `task activate ID` / `task done ID` through freefall_act used to change the
# store before the client answered and left the stopped (or asked) flag in
# place, so the MCP status kept saying "stopped" (public PR #461 by
# yutianjiang39). The store changes only once the client accepts the line, and
# an accepted activate or done clears the old flag.


def acting_session(accepted):
    from freefall.types import Frame

    session = Session(Config(provider="fake", decider="fake"), ws=object())
    session.emit = AsyncMock()
    reply = {"ok": True} if accepted else {"ok": False, "error": "refused"}
    session.request = AsyncMock(return_value=reply)
    return session, lambda: session.ring.push(Frame(b"\xff\xd8jpeg", 64, 40, session.clock.now() + 1))


async def ended_task(session, push, before):
    task = session.tasks.add("Prepare a draft", activate=True)
    session.current = task.id
    if before == "stopped":
        await session.call("stop")
    else:
        await finish(session, task, "asked", "Which folder?")
        session.current = None
    push()
    got = await session.call("task_status", id=task.id)
    assert (got["state"], got["outcome"]) == ("stopped" if before == "stopped" else "done", before)
    session.emit.reset_mock()
    return task


def updates(session):
    return [c.kwargs["state"] for c in session.emit.await_args_list if c.args == ("task.updated",)]


@pytest.mark.parametrize(
    "before, op, state, outcome",
    [
        ("stopped", "activate", "active", None),
        ("stopped", "done", "done", "completed"),
        ("needs_input", "done", "done", "completed"),
        ("needs_input", "activate", "active", None),
    ],
)
def test_an_accepted_task_line_reports_the_new_state(before, op, state, outcome):
    async def run():
        session, push = acting_session(accepted=True)
        try:
            task = await ended_task(session, push, before)
            line = f"task {op} {task.id}"
            assert await session.call("act", lines=[line]) == [f"{line} (ok)"]
            assert session.tasks.get(task.id).status == state
            for got in (await session.call("task_status", id=task.id), (await session.call("tasks"))[0]):
                assert (got["state"], got["outcome"]) == (state, outcome)
            # The app hears of a change it can see, once: needs_input -> done is
            # not one (its task.updated has no outcome).
            assert updates(session) == ([] if (before, op) == ("needs_input", "done") else [state])
        finally:
            await session.close()

    asyncio.run(run())


@pytest.mark.parametrize("before", ["stopped", "needs_input"])
@pytest.mark.parametrize("op", ["activate", "done"])
def test_a_refused_task_line_changes_nothing(before, op):
    async def run():
        session, push = acting_session(accepted=False)
        try:
            task = await ended_task(session, push, before)
            status = await session.call("task_status", id=task.id)
            line = f"task {op} {task.id}"
            assert await session.call("act", lines=[line]) == [f"{line} (error: refused)"]
            assert session.tasks.get(task.id).status == "done"
            assert await session.call("task_status", id=task.id) == status
            assert updates(session) == []
        finally:
            await session.close()

    asyncio.run(run())
