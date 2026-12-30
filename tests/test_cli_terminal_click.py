"""No click on, and no key into, the terminal the prompts are answered in
(public #3172, the v0.5.0 retest).

Two shapes from the reporter's Windows runs, both starting with a planned left
click whose point is covered by the terminal:
- the terminal is in front when the run starts: the click, `press ctrl+l` and
  the typed text went into the terminal, the prompt bound `press return` to
  the terminal's window, and after `y` + Enter the Return was refused
  (`target_is_terminal`, bound=True) and the run stopped;
- after a prompt answered in the terminal, the next click landed on the
  terminal that now covers the app: the target stayed pending and the
  keyboard line was refused (`pending_terminal_in_front`).

Now a click whose point is on that terminal is never posted. When the last
prompt recorded another app's window that is still open, that window is
brought back to the front, the rest of the turn is skipped and the run goes
on, so the planner clicks again on a screen that shows it. With no such
window the click is refused and the run stops, as every refusal does. A
keyboard line with no refocus of its own is refused while the terminal is in
front. The Start key, win+r and the app switcher still pass.

The screen is a fake: no real window is activated, no pointer moves and
nothing is typed into a real app.
"""

from __future__ import annotations

from dataclasses import replace

import pytest

from freefall.act import focus
from freefall.brain import loop
from freefall.decide.fake import FakeDecider
from freefall.brain.loop import CLICK_ON_TERMINAL, CLICK_ON_TERMINAL_BACK, KEYS_INTO_TERMINAL

from brain_host import as_brain_host
from test_cli_refocus_planned import B, O, S, T, FakeScreen, PidOnly, ask, screen_brain
from test_stop_before_send import dispatch


@pytest.fixture(autouse=True)
def live_cli(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    monkeypatch.setattr(loop, "RETARGET_WAIT_S", 0.0)
    monkeypatch.setattr(focus, "REFOCUS_POLL_S", 0.0)
    monkeypatch.setattr(focus.time, "sleep", lambda s: None)


def live(screen, platform="windows", **kw):
    brain, sink, ks, sent, printed = screen_brain(screen, **kw)
    brain.cfg = replace(brain.cfg, platform=platform, dry_run=False)
    logged: list[tuple[str, dict]] = []
    brain._log = lambda type_, **fields: logged.append((type_, fields))
    return brain, sink, ks, sent, logged


def results(logged):
    return [f.get("result") for t, f in logged if t == "refocus"]


def allow(brain):
    brain.gate.decider = FakeDecider({"risk": 0, "step_done": 0.9})


def new_turn(brain):
    """What _run does at the start of every turn."""
    brain._refused_turn = False
    brain._screen_moved = None


def into_terminal(sink, sent):
    """The lines that went out while the terminal was in front."""
    return [line for (line, _), front in zip(sink.sent, sent) if front == T]


# The reporter's turn 1 (20261230-170853): the click, the address-bar
# shortcut, the text, then the Return that asks.
TURN = ["click 10 10", "press ctrl+l", 'type "freefall"', "press return"]


def run_turn(brain, lines):
    t = []
    for i, line in enumerate(lines):
        if i == len(lines) - 1 and lines[-1] == "press return":
            ask(brain)
        t.append(dispatch(brain, line))
    return t


# ------------------------------------------------ shape 1: the terminal in front when the run starts
def test_terminal_in_front_at_start_nothing_reaches_it_and_no_prompt_binds_to_it():
    screen = FakeScreen(front=T, at=T)  # the terminal covers the point clicked
    brain, sink, ks, sent, logged = live(screen)
    t = run_turn(brain, TURN)
    assert sink.sent == []  # dev main: the click, ctrl+l and the text went into the terminal
    assert t[0].extra["error"] == CLICK_ON_TERMINAL
    assert sink.prompts == []  # no `[y/N]` for a Return bound to the terminal's window
    assert ks.stopped  # no window to bring back: fail closed
    assert "launch_terminal" in results(logged) and "click_on_terminal" in results(logged)
    assert "target_is_terminal" not in results(logged)
    assert screen.activated == [] and screen.apps_activated == []


def test_keys_alone_never_go_into_the_terminal_in_front_at_start():
    screen = FakeScreen(front=T, at=T)
    brain, sink, ks, sent, logged = live(screen)
    t = dispatch(brain, "press ctrl+l")
    assert sink.sent == [] and t.extra["error"] == KEYS_INTO_TERMINAL
    assert results(logged)[-1] == "keys_into_terminal" and ks.stopped


@pytest.mark.parametrize("line", ['type "freefall"', "press return", "hold a"])
def test_no_key_goes_into_the_terminal_whatever_the_line(line):
    screen = FakeScreen(front=T, at=T)
    brain, sink, ks, sent, logged = live(screen)
    dispatch(brain, line)
    assert into_terminal(sink, sent) == [] and ks.stopped


# ------------------------------------------------ shape 2: the click after an answer lands on the terminal
def answered_then_click_on_terminal(on_prompt=None):
    """The prompt opens with the browser in front (its window is recorded);
    the user answers in the terminal, which now covers the point the
    approved click was planned on."""

    def covered(s):
        s.at = T
        if on_prompt is not None:
            on_prompt(s)

    screen = FakeScreen(front=B, at=B)
    brain, sink, ks, sent, logged = live(screen, on_prompt=covered)
    ask(brain)
    t = dispatch(brain, "click 10 10")
    return screen, brain, sink, ks, sent, logged, t


def test_a_click_after_the_answer_onto_the_terminal_brings_the_browser_back_and_the_run_goes_on():
    screen, brain, sink, ks, sent, logged, t = answered_then_click_on_terminal()
    assert sink.prompts == ["click 10 10"]
    assert sink.sent == []  # dev main: the click went into the terminal, then pending_terminal_in_front
    assert t.extra["error"] == CLICK_ON_TERMINAL_BACK
    assert screen.activated == [B] and screen.front_win == B  # by its own window, read back in front
    assert not ks.stopped and brain._refused_turn
    assert any(t_ == "refocus_go_on" for t_, _ in logged)
    assert any("Plan the click again" in f for f in brain.feedback)
    assert "pending" not in results(logged)

    # The next turn plans on a screen with the browser in front: the click,
    # the text and the approved Return all go to the browser.
    new_turn(brain)
    screen.at = B
    allow(brain)
    run_turn(brain, ["click 10 10", 'type "freefall"', "press return"])
    assert [s for s, _ in sink.sent] == ["click 10 10", 'type "freefall"', "press return"]
    assert sent == [B, B, B] and into_terminal(sink, sent) == []
    assert not ks.stopped and "pending_terminal_in_front" not in results(logged)


def test_the_window_brought_back_is_checked_again_before_a_keyboard_line():
    # After the bring-back the next keyboard line still goes through the
    # refocus: the terminal came forward again, so it is brought back first.
    screen, brain, sink, ks, sent, logged, t = answered_then_click_on_terminal()
    new_turn(brain)
    screen.front_win = T
    allow(brain)
    dispatch(brain, 'type "freefall"')
    assert sent == [B] and into_terminal(sink, sent) == []


def test_no_window_to_bring_back_still_stops():
    # The browser window closed while the user answered: nothing to bring
    # back, the click is refused and the run stops. Nothing is clicked.
    screen, brain, sink, ks, sent, logged, t = answered_then_click_on_terminal(on_prompt=lambda s: s.close(B))
    assert sink.sent == [] and t.extra["error"] == CLICK_ON_TERMINAL
    assert screen.activated == [] and ks.stopped
    assert not any(t_ == "refocus_go_on" for t_, _ in logged)


def test_the_terminal_recorded_at_the_prompt_is_never_brought_back():
    # The terminal was in front when the prompt opened (its window is the
    # prompt's record): no other window to bring back, so the run stops.
    screen = FakeScreen(front=T, at=B)
    brain, sink, ks, sent, logged = live(screen, on_prompt=lambda s: setattr(s, "at", T))
    brain._launch_read = True  # the terminal is not known before the prompt
    ask(brain)
    t = dispatch(brain, "click 10 10")
    assert sink.sent == [] and t.extra["error"] == CLICK_ON_TERMINAL
    assert screen.activated == [] and ks.stopped


def test_a_closed_start_search_recorded_at_the_prompt_is_not_brought_back():
    screen = FakeScreen(front=S, at=S)
    brain, sink, ks, sent, logged = live(screen, on_prompt=lambda s: setattr(s, "at", T))
    ask(brain)
    t = dispatch(brain, "click 10 10")
    assert sink.sent == [] and t.extra["error"] == CLICK_ON_TERMINAL
    assert screen.activated == [] and ks.stopped


# ------------------------------------------------ what still passes
@pytest.mark.parametrize(
    "platform,line",
    [("windows", "press win"), ("windows", "press win+r"), ("windows", "press alt+tab")],
)
def test_shell_keys_still_pass_with_the_terminal_in_front(platform, line):
    # The Start launch (public #3519) and the Run box start from the terminal.
    screen = FakeScreen(front=T, at=T)
    brain, sink, ks, sent, logged = live(screen, platform=platform)
    t = dispatch(brain, line)
    assert [s for s, _ in sink.sent] == [line] and "error" not in t.extra and not ks.stopped


def test_holding_a_modifier_still_passes():
    screen = FakeScreen(front=T, at=T)
    brain, sink, ks, sent, logged = live(screen)
    dispatch(brain, "hold ctrl")
    assert [s for s, _ in sink.sent] == ["hold ctrl"] and not ks.stopped


def test_a_click_on_an_app_window_with_the_terminal_in_front_is_posted():
    screen = FakeScreen(front=T, at=B)  # the browser is visible at that point
    brain, sink, ks, sent, logged = live(screen)
    dispatch(brain, "click 10 10")
    assert [s for s, _ in sink.sent] == ["click 10 10"] and not ks.stopped


def test_an_unknown_program_in_front_at_start_is_not_taken_for_the_terminal():
    screen = FakeScreen(front=O, at=O)  # notepad.exe
    brain, sink, ks, sent, logged = live(screen)
    run_turn(brain, ["click 10 10", 'type "x"'])
    assert [s for s, _ in sink.sent] == ["click 10 10", 'type "x"'] and not ks.stopped
    assert brain._launch_terminal is None


@pytest.mark.parametrize("how", ["pid_only_reader", "piped_answers"])
def test_without_window_readers_or_a_terminal_answer_nothing_changes(how):
    screen = FakeScreen(front=T, at=T)
    if how == "pid_only_reader":
        brain, sink, ks, sent, logged = live(screen, windows=False)
        assert isinstance(brain.front_app, PidOnly)
    else:
        brain, sink, ks, sent, logged = live(screen, at_terminal=False)
    dispatch(brain, "click 10 10")
    assert [s for s, _ in sink.sent] == ["click 10 10"]
    assert brain._launch_terminal is None


def test_a_terminal_that_stays_over_the_point_stops_the_run_after_two_go_ons():
    # An always-on-top terminal covers the point every turn: the first two
    # clicks bring the browser back and go on; the third stops the run.
    screen, brain, sink, ks, sent, logged, t = answered_then_click_on_terminal()
    for _ in range(2):
        new_turn(brain)
        allow(brain)
        t = dispatch(brain, "click 10 10")
        assert t.extra["error"] == CLICK_ON_TERMINAL_BACK
    assert sink.sent == [] and ks.stopped
    assert sum(1 for t_, _ in logged if t_ == "refocus_go_on") == loop.TERMINAL_CLICK_GO_ONS
