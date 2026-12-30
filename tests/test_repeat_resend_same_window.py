"""The same text typed and sent with Return again, on the same window with
the same title (public #3172, the v0.4.0 retest on Windows 11).

The repeat guard counted a turn as a repeat only when the screen did not
change. A turn that types and presses Return always changes it (the page
loads again), so `click / ctrl+l / type "example.com" / press return / wait`
ran in turn after turn with no warning and no skip, after the page was
already open. Now the same text sent with Return again, ending on the same
window with the same title as the last copy, counts: the second copy is
warned, the third is skipped, and the run ends as stuck. An installer's "y"
and Return whose window title moves on to its next step still runs every
turn, as before. No check, confirmation or stop is loosened: this only adds
a case the guard counts.

The screen is a fake: no real window is activated and nothing is typed into
a real app.
"""

from __future__ import annotations

import asyncio
from dataclasses import replace

import pytest

from freefall.act import focus
from freefall.brain import loop
from freefall.decide.fake import FakeDecider

from brain_host import as_brain_host
from test_brain import _live, _screen_moves_after_each_action
from test_cli_refocus_planned import B, FakeScreen

NO_OPINION = FakeDecider({"risk": 0})
ADDRESS_TURN = 'click 400 300\npress ctrl+l\ntype "example.com"\npress return\nwait 1500\n'
WARNING = "exactly the same actions"


@pytest.fixture(autouse=True)
def macos_brain(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    monkeypatch.setattr(loop, "RETARGET_WAIT_S", 0.0)
    monkeypatch.setattr(focus, "REFOCUS_POLL_S", 0.0)
    monkeypatch.setattr(focus.time, "sleep", lambda s: None)


class TitledScreen(FakeScreen):
    """The browser in front; its title is `titles[i]` once the i-th Return
    went out (the last one stays)."""

    def __init__(self, titles):
        super().__init__(front=B, at=B)
        self.titles = list(titles)
        self.returns = 0

    def window_title(self, win, pid):
        if win == B and self.windows.get(win) == pid:
            return self.titles[min(self.returns, len(self.titles) - 1)]
        return super().window_title(win, pid)


def _run(script, screen, max_turns=6, task="open example.com in the browser"):
    brain, provider, backend, _ = _live(script, decider=NO_OPINION, max_turns=max_turns)
    brain.front_app = screen
    _screen_moves_after_each_action(brain)
    execute = brain.executor.execute

    async def counting(cmd, frame):
        res = await execute(cmd, frame)
        if cmd.verb == "press" and "return" in cmd.args.get("keys", ()):
            screen.returns += 1
        return res

    brain.executor.execute = counting
    result = asyncio.run(brain.run(task))
    typed = [e.text for e in backend.posted if e.kind == "unicode"]
    return result, provider, typed


def test_the_same_address_sent_again_on_the_same_page_is_warned_then_skipped():
    # 9789b3 / 75e8ac: the page was open after the first Return; every copy
    # after it sent the same address to the same "Example Domain" window.
    screen = TitledScreen(["New tab - Microsoft Edge", "Example Domain - Microsoft Edge"])
    result, provider, typed = _run(ADDRESS_TURN, screen)
    assert result.status == "stuck" and result.turns == 3, result
    assert typed == ["example.com", "example.com"]  # the third copy never ran
    assert WARNING not in provider.calls[1]["messages"][1].content  # the first copy is no repeat
    assert WARNING in provider.calls[2]["messages"][1].content


def test_a_type_line_ending_in_a_line_break_counts_the_same():
    screen = TitledScreen(["New tab - Microsoft Edge", "Example Domain - Microsoft Edge"])
    result, provider, typed = _run('click 400 300\ntype "example.com\\n"\n', screen)
    assert result.status == "stuck" and result.turns == 3, result


def test_an_installer_answer_whose_window_moves_on_keeps_running_without_a_warning():
    # "y" and Return into each step: the title moves on every time, so the
    # same lines are progress, as on dev main.
    screen = TitledScreen([f"Setup - step {i}" for i in range(1, 9)])
    result, provider, typed = _run('type "y"\npress return\n', screen, max_turns=5, task="install it, answer y")
    assert result.status == "max_turns" and result.turns == 5, result
    assert typed == ["y"] * 5 and result.stuck_reason == ""
    assert not any(WARNING in c["messages"][1].content for c in provider.calls)


def test_the_same_value_then_tab_on_one_window_keeps_running():
    # A form taking N/A in field after field keeps one title: Tab is not a
    # send, so it is judged as on dev main.
    screen = TitledScreen(["Form - Microsoft Edge"])
    result, provider, typed = _run('type "N/A"\npress tab\n', screen, max_turns=5, task="fill N/A everywhere")
    assert result.status == "max_turns" and result.turns == 5, result


def test_a_title_that_cannot_be_read_changes_nothing():
    class Untitled(TitledScreen):
        def window_title(self, win, pid):
            return ""

    result, provider, typed = _run(ADDRESS_TURN, Untitled(["x"]))
    assert result.status == "max_turns" and result.turns == 6, result
    assert typed == ["example.com"] * 6


def test_a_dry_run_changes_nothing():
    screen = TitledScreen(["Example Domain - Microsoft Edge"])
    brain, provider, backend, _ = _live(ADDRESS_TURN, decider=NO_OPINION, max_turns=4)
    brain.front_app = screen
    brain.cfg = replace(brain.cfg, dry_run=True)
    assert brain._end_window() is None


def test_a_retry_after_the_return_was_dropped_is_no_repeat():
    # ec90fc / d7f2ca: the approved Return was dropped (stop_skipped), so it
    # never ran and is no action of turn 1; turn 2 sends the five lines again.
    # That is a retry, not a repeat: no warning, and it runs in full.
    screen = TitledScreen(["Example Domain - Microsoft Edge"])
    dropped = 'click 400 300\npress ctrl+l\ntype "example.com"\n'
    result, provider, typed = _run([dropped, ADDRESS_TURN, 'done "opened"\n'], screen, max_turns=3)
    assert typed == ["example.com", "example.com"]
    assert WARNING not in provider.calls[1]["messages"][1].content
    assert WARNING not in provider.calls[2]["messages"][1].content


def test_the_same_input_plus_one_line_is_judged_as_before():
    # dee8cc adds ctrl+a, f59cda ctrl+end: not the same actions, so the
    # guard does not count it (as on dev main).
    screen = TitledScreen(["Example Domain - Microsoft Edge"])
    plus = 'click 400 300\npress ctrl+a\ntype "example.com"\npress return\nwait 1500\n'
    result, provider, typed = _run([ADDRESS_TURN, plus, 'done "opened"\n'], screen, max_turns=3)
    assert typed == ["example.com", "example.com"]
    assert WARNING not in provider.calls[2]["messages"][1].content
