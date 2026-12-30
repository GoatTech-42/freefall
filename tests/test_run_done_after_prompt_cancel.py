"""Every run log ends with a run_done, also when a `[y/N]` prompt is cut
short (public #3172, the v0.4.0 retest on Windows 11).

Four runs (9789b3, 75e8ac, dee8cc, f59cda) ended with `confirm_asked
ok=false` as their last line: no run_done. A plain no at the prompt (d89802)
writes `run_done status=stopped`, and still does. What left no record was a
run ended while the prompt was open: Ctrl+C (KeyboardInterrupt) or a cancel.
`confirm_asked` is written in a `finally`, so it says ok=false, then
`Brain.run` re-raised without a run_done. It now writes `run_done
status=stopped` (or `error` for any other exception) before it re-raises.
The declined line is still not sent, and the exception still ends the run.

Fake model, fake decider, fake input backend: nothing is typed anywhere.
"""

from __future__ import annotations

import asyncio

import pytest

from freefall.decide.fake import FakeDecider
from freefall.decide.local import LocalDecider

from test_brain import _live, _screen_moves_after_each_action

TURN = 'click 400 300\ntype "example.com"\npress return\nwait 500\n'


def _run(answers):
    """A live run whose gate asks before every acting line; the user's
    answers come from `answers` (True/False, or an exception to raise at
    that prompt). The planner and the done check are those of the reporter's
    runs: the same lines every turn, the offline `local` decider."""
    brain, provider, backend, _ = _live(TURN, decider=LocalDecider(), max_turns=6)
    brain.gate.decider = FakeDecider({"risk": 4})
    brain.gate.live = True
    _screen_moves_after_each_action(brain)
    logged: list[tuple[str, dict]] = []
    log = brain._log

    def recording(type_, **fields):
        logged.append((type_, fields))
        return log(type_, **fields)

    brain._log = recording
    pending = list(answers)

    async def confirm(cmd, verdict):
        answer = pending.pop(0) if pending else False
        if isinstance(answer, type) and issubclass(answer, BaseException):
            raise answer
        return answer

    brain.gate.confirm = confirm

    async def main():
        return await asyncio.wait_for(brain.run("open example.com in the browser"), 20)

    try:
        outcome = asyncio.run(main())
    except BaseException as exc:  # noqa: BLE001 - what the CLI's asyncio.run would raise
        outcome = exc
    typed = [e.text for e in backend.posted if e.kind == "unicode"]
    return outcome, logged, typed


def _types(logged):
    return [t for t, _ in logged if t in ("confirm_asked", "run_done")]


@pytest.mark.parametrize("exc", [KeyboardInterrupt, asyncio.CancelledError], ids=["ctrl_c", "cancel"])
def test_a_run_ended_while_a_prompt_is_open_still_writes_run_done(exc):
    # Turn 1 runs (three yeses); the first prompt of turn 2 is cut short.
    outcome, logged, typed = _run([True, True, True, exc])
    assert isinstance(outcome, exc)  # the run still ends by the exception
    assert _types(logged)[-2:] == ["confirm_asked", "run_done"]
    asked = [f for t, f in logged if t == "confirm_asked"]
    assert asked[-1]["ok"] is False
    done = [f for t, f in logged if t == "run_done"]
    assert len(done) == 1 and done[0]["status"] == "stopped"
    # Ctrl+C reaches the run as a cancel of its task (asyncio.run cancels it).
    assert done[0]["summary"] == "cancelled (Ctrl+C, or the session ended the run)"
    assert done[0]["turns"] == 2 and done[0]["error"] is None
    # The line asked about never ran: only turn 1's text was typed.
    assert typed == ["example.com"]


def test_the_timings_of_the_lines_that_ran_are_kept():
    outcome, logged, typed = _run([True, True, True, KeyboardInterrupt])
    timings = [f for t, f in logged if t == "timing"]
    assert [f["command"] for f in timings][:3] == ["click 400 300", 'type "example.com"', "press return"]
    assert next(f for t, f in logged if t == "run_done")["commands"] == len(timings)


def test_any_other_exception_writes_run_done_status_error():
    brain, provider, backend, _ = _live(TURN, max_turns=2)
    logged: list[tuple[str, dict]] = []
    brain._log = lambda type_, **fields: logged.append((type_, fields))

    async def crash(task):
        raise RuntimeError("the planner loop broke")

    brain._run = crash
    with pytest.raises(RuntimeError):
        asyncio.run(brain.run("open example.com"))
    done = [f for t, f in logged if t == "run_done"]
    assert len(done) == 1 and done[0]["status"] == "error"
    assert done[0]["error"] == "RuntimeError: the planner loop broke"


@pytest.mark.parametrize("yeses", [0, 3, 6], ids=["turn_1", "turn_2", "turn_3"])
def test_a_plain_no_still_stops_with_one_run_done(yeses):
    # d89802 (turn 1) and the later-turn prompts: a no stops the run, the
    # line is not sent, and the log ends with exactly one run_done.
    outcome, logged, typed = _run([True] * yeses + [False])
    assert outcome.status == "stopped"
    done = [f for t, f in logged if t == "run_done"]
    assert len(done) == 1 and _types(logged)[-1] == "run_done"
    assert typed == ["example.com"] * (yeses // 3)
