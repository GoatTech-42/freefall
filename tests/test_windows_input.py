"""Windows SendInput backend: pure translations tested with a fake dispatcher.

Nothing here calls SendInput: tests stay offline and inject no real input.
"""

from __future__ import annotations

import asyncio
import ctypes
import sys
from types import SimpleNamespace

import pytest

from freefall.act import executor
from freefall.act.quartz import DryRunBackend
from freefall.clock import SessionClock
from freefall.commands import parse_line

windows_only = pytest.mark.skipif(sys.platform != "win32", reason="Windows-only")


def signed32(value: int) -> int:
    return value - (1 << 32) if value >= (1 << 31) else value


@pytest.fixture
def backend(monkeypatch):
    from freefall.act.windows import WindowsBackend

    monkeypatch.setattr("freefall.act.windows.time", SimpleNamespace(sleep=lambda _s: None))
    instance = WindowsBackend.__new__(WindowsBackend)
    instance._user32 = SimpleNamespace(MapVirtualKeyW=lambda vk, mode: 30, GetSystemMetrics=lambda index: 0)
    instance._virtual_screen = lambda: (0, 0, 1920, 1080)
    sent: list = []
    instance._dispatch = sent.append
    return instance, sent


@windows_only
def test_input_struct_layout_matches_win32():
    from freefall.act import windows as W

    expected = 40 if ctypes.sizeof(ctypes.c_void_p) == 8 else 28
    assert ctypes.sizeof(W.INPUT) == expected


def test_key_map_covers_shared_key_names():
    from freefall.act import windows as W
    from freefall.act.keys import KEY_CODES

    assert set(KEY_CODES) - set(W.VK_NAMES) == {"fn"}
    assert W.VK_NAMES["a"] == 0x41 and W.VK_NAMES["7"] == 0x37
    assert W.VK_NAMES["cmd"] == 0x5B  # Windows key
    assert W.VK_NAMES["option"] == 0xA4  # Alt
    assert W.VK_NAMES["escape"] == 0x1B and W.VK_NAMES["return"] == 0x0D


# public #290 (Theskr142), #1260: on Windows the CLI showed Quartz codes
# (`cmd=0x37`, `return=0x24`) for keys the backend sends as 0x5B and 0x0D.
@pytest.mark.parametrize(
    "key, label",
    [
        ("return", "return=0x0d"),
        ("a", "a=0x41"),
        ("backspace", "delete=0x08"),
        ("win", "cmd=0x5b"),
        ("rightalt", "rightoption=0xa5"),
        ("fn", "fn=none"),
    ],
)
def test_windows_key_descriptions(monkeypatch, key, label):
    from freefall.act import events
    from freefall.act.keys import KEY_CODES
    from freefall.commands import parse_line

    monkeypatch.setattr(events, "sys", SimpleNamespace(platform="win32"), raising=False)
    down, up = events.plan_events(parse_line(f"press {key}"), None, events.HeldState())
    assert down.describe() == f"key_down({label})"
    assert up.describe() == f"key_up({label})"
    assert down.keycode == up.keycode == KEY_CODES[down.key]


def test_macos_key_descriptions_keep_quartz_codes_and_flags(monkeypatch):
    from freefall.act import events
    from freefall.commands import parse_line

    monkeypatch.setattr(events, "sys", SimpleNamespace(platform="darwin"), raising=False)
    chord = events.plan_events(parse_line("press cmd+return"), None, events.HeldState())
    assert [e.describe() for e in chord] == [
        "key_down(cmd=0x37) flags=0x100000",
        "key_down(return=0x24) flags=0x100000",
        "key_up(return=0x24) flags=0x100000",
        "key_up(cmd=0x37)",
    ]


def test_normalize_absolute_handles_multi_monitor_and_clamps():
    from freefall.act.windows import normalize_absolute

    def pixel(value, span):  # as Windows reads it
        return value * span // 65536

    for left, width in ((0, 1920), (-1920, 3200), (0, 1366), (-3840, 9600), (0, 1)):
        for x in range(left, left + width):
            nx, _ = normalize_absolute(x, 0, left, 0, width, 1080)
            assert 0 <= nx <= 65535 and pixel(nx, width) == x - left
            # The same pixel for a point inside it.
            assert normalize_absolute(x + 0.9, 0, left, 0, width, 1080)[0] == nx
    clamped = normalize_absolute(-9999, 9999, 0, 0, 1920, 1080)
    assert (pixel(clamped[0], 1920), pixel(clamped[1], 1080)) == (0, 1079)


def test_a_scroll_past_the_wheel_range_is_refused_not_reversed():
    from freefall.act.windows import wheel_units

    assert wheel_units(819) == 32760 and wheel_units(-819) == -32760
    for lines in (820, -820):
        with pytest.raises(ValueError, match="wheel range"):
            wheel_units(lines)


def test_an_emoji_of_several_code_points_is_one_call(monkeypatch):
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    b = W.WindowsBackend.__new__(W.WindowsBackend)
    b._user32 = SimpleNamespace(MapVirtualKeyW=lambda vk, mode: 0x1C)
    sent: list = []
    b._dispatch = sent.append
    monkeypatch.setattr(W.time, "sleep", lambda s: None)
    family = "\U0001f468\u200d\U0001f469\u200d\U0001f467"
    b.post(OSEvent("unicode", text=f"a{family}\n\u0301"))
    assert [len(call) for call in sent] == [2, 2 * len(family.encode("utf-16-le")) // 2, 2, 2]
    assert sent[2][0].ki.wVk == W.VK_NAMES["return"]


@pytest.mark.parametrize("asked", [True, False])
def test_a_monitor_that_ends_by_itself_stops_the_run(monkeypatch, asked):
    from freefall.act import interrupt
    from freefall.safety.killswitch import KillSwitch

    monkeypatch.setattr(interrupt.sys, "platform", "win32")
    monitor = interrupt.UserInputMonitor(KillSwitch())

    def run_hook(m):
        m._ready.set()
        if asked:
            m._stopping.set()  # as stop() does

    monkeypatch.setitem(sys.modules, "freefall.act.interrupt_win", SimpleNamespace(run_hook=run_hook))
    monitor._run()
    assert (monitor.error is None) is asked
    assert monitor.killswitch.stopped is not asked


def test_mouse_move_is_absolute_virtual_desk_and_tagged(backend):
    from freefall.act import windows as W
    from freefall._win32 import OUR_TAG
    from freefall.act.events import OSEvent

    b, sent = backend
    b.post(OSEvent("mouse_move", 959.5, 539.5))
    assert len(sent) == 1 and len(sent[0]) == 1
    inp = sent[0][0]
    assert inp.type == W.INPUT_MOUSE
    assert inp.mi.dwFlags == (W.MOUSEEVENTF_MOVE | W.MOUSEEVENTF_ABSOLUTE | W.MOUSEEVENTF_VIRTUALDESK)
    assert inp.mi.dx * 1920 // 65536 == 959
    assert inp.mi.dy * 1080 // 65536 == 539
    assert inp.mi.dwExtraInfo == OUR_TAG


def test_mouse_buttons_and_double_click(backend):
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    b, sent = backend
    b.post(OSEvent("mouse_down", 10, 20, button="right"))
    flags = [i.mi.dwFlags for i in sent[-1]]
    assert flags[0] == (W.MOUSEEVENTF_MOVE | W.MOUSEEVENTF_ABSOLUTE | W.MOUSEEVENTF_VIRTUALDESK)
    assert flags[-1] == W.MOUSEEVENTF_RIGHTDOWN
    b.post(OSEvent("mouse_up", button="right"))  # hold/release has no coordinates
    assert [i.mi.dwFlags for i in sent[-1]] == [W.MOUSEEVENTF_RIGHTUP]
    b.post(OSEvent("mouse_move", 30, 40))  # move with a held button is a drag on Windows too
    assert [i.mi.dwFlags for i in sent[-1]] == [W.MOUSEEVENTF_MOVE | W.MOUSEEVENTF_ABSOLUTE | W.MOUSEEVENTF_VIRTUALDESK]


def test_a_left_handed_mouse_gets_the_users_left_click(backend):
    # Idea from public PR 2754: SendInput's buttons are physical.
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    b, sent = backend
    swapped = True
    b._user32.GetSystemMetrics = lambda index: int(index == W.SM_SWAPBUTTON and swapped)

    def flags(*events):
        sent.clear()
        for kind, button, state in events:
            b.post(OSEvent(kind, button=button, click_state=state))
        return [i.mi.dwFlags for batch in sent for i in batch]

    left, right = (W.MOUSEEVENTF_LEFTDOWN, W.MOUSEEVENTF_LEFTUP), (W.MOUSEEVENTF_RIGHTDOWN, W.MOUSEEVENTF_RIGHTUP)
    middle = (W.MOUSEEVENTF_MIDDLEDOWN, W.MOUSEEVENTF_MIDDLEUP)
    for button, want in (("left", right), ("right", left), ("middle", middle)):
        assert flags(("mouse_down", button, 1), ("mouse_up", button, 1)) == list(want)
    # A change in the settings while the button is down counts from the next click.
    assert flags(("mouse_down", "left", 1)) == [right[0]]
    swapped = False
    again = [("mouse_up", "left", 1), ("mouse_down", "left", 2), ("mouse_up", "left", 2)]
    assert flags(*again) == [right[1], *right]
    assert flags(("mouse_down", "left", 1), ("mouse_up", "left", 1)) == list(left)


def test_scroll_directions_and_wheel_units(backend):
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    b, sent = backend
    b.post(OSEvent("scroll", 10, 20, dx=-2, dy=-3))  # CG: dy -3 = down, dx -2 = right
    inputs = sent[-1]
    assert inputs[0].mi.dwFlags & W.MOUSEEVENTF_MOVE
    wheels = [i for i in inputs if i.mi.dwFlags in {W.MOUSEEVENTF_WHEEL, W.MOUSEEVENTF_HWHEEL}]
    assert [i.mi.dwFlags for i in wheels] == [W.MOUSEEVENTF_WHEEL, W.MOUSEEVENTF_HWHEEL]
    assert signed32(wheels[0].mi.mouseData) == -120  # 3 lines down
    assert signed32(wheels[1].mi.mouseData) == 80  # 2 lines right


def test_key_events_use_virtual_keys_scan_codes_and_tags(backend):
    from freefall.act import windows as W
    from freefall._win32 import OUR_TAG
    from freefall.act.events import OSEvent

    b, sent = backend
    b.post(OSEvent("key_down", keycode=55, key="cmd"))
    inp = sent[-1][0]
    assert inp.type == W.INPUT_KEYBOARD
    assert inp.ki.wVk == 0x5B
    assert inp.ki.dwFlags & W.KEYEVENTF_EXTENDEDKEY and not inp.ki.dwFlags & W.KEYEVENTF_KEYUP
    assert inp.ki.dwExtraInfo == OUR_TAG
    b.post(OSEvent("key_up", keycode=0, key="a"))
    inp = sent[-1][0]
    assert inp.ki.wVk == 0x41 and inp.ki.wScan > 0
    assert inp.ki.dwFlags & W.KEYEVENTF_KEYUP and not inp.ki.dwFlags & W.KEYEVENTF_EXTENDEDKEY
    with pytest.raises(ValueError, match="unavailable key"):
        b.post(OSEvent("key_down", keycode=63, key="fn"))


@pytest.mark.parametrize("line", ["press win+fn+f2", "press ctrl+shift+fn+a"])
def test_unmapped_key_rejects_the_whole_windows_shortcut(monkeypatch, backend, line):
    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="win32"), raising=False)
    fake, sent = backend
    run = executor.Executor(fake, SessionClock(), live=True)
    result = asyncio.run(run.execute(parse_line(line), None))
    assert result.error == "unavailable key on Windows: 'fn'" and not result.injected
    assert not sent and not run.held.keys

    asyncio.run(run.execute(parse_line("press ctrl+f2"), None))
    assert [i.ki.wVk for batch in sent for i in batch] == [0xA2, 0x71, 0x71, 0xA2]


@pytest.mark.parametrize("line", ["press win+fn+f2", "hold fn"])
def test_windows_dry_run_rejects_unmapped_keys_and_releases_prior_holds(monkeypatch, line):
    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="win32"), raising=False)
    backend = DryRunBackend()
    run = executor.Executor(backend, SessionClock())
    asyncio.run(run.execute(parse_line("hold shift"), None))
    result = asyncio.run(run.execute(parse_line(line), None))
    assert result.error == "unavailable key on Windows: 'fn'"
    assert [(e.kind, e.key) for e in backend.posted] == [("key_down", "shift"), ("key_up", "shift")]
    assert not run.held.keys


def test_windows_stop_takes_priority_over_unmapped_keys(monkeypatch):
    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="win32"), raising=False)
    backend = DryRunBackend()
    run = executor.Executor(backend, SessionClock())
    run.killswitch.trigger("stop")
    result = asyncio.run(run.execute(parse_line("press win+fn+f2"), None))
    assert result.error == "stopped by kill switch" and not backend.posted


def test_macos_dry_run_still_accepts_fn(monkeypatch):
    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="darwin"), raising=False)
    backend = DryRunBackend()
    run = executor.Executor(backend, SessionClock())
    asyncio.run(run.execute(parse_line("press fn+f2"), None))
    assert [e.key for e in backend.posted] == ["fn", "f2", "f2", "fn"]


def test_windows_cli_run_ends_before_an_unmapped_shortcut_under_a_held_key(monkeypatch):
    # Through the planner and the gate (which counts `hold shift` as held):
    # nothing of the shortcut goes down, the held Shift is let go, and the
    # queued Tab never runs. Before, the dry run simulated it all as done.
    from test_brain import make

    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="win32"), raising=False)
    script = 'hold shift\npress win+fn+f2\npress tab\ndone "x"\n'
    brain, provider, backend, _ = make(script, dry_run=False, max_turns=2, app_response_timeout_s=0.01)
    provider.chunk = len(script)  # every line is queued before the shortcut runs
    result = asyncio.run(brain.run("rename the file"))
    assert [(e.kind, e.key) for e in backend.posted] == [("key_down", "shift"), ("key_up", "shift")]
    assert result.status == "stopped" and [t.command for t in result.timings] == ["hold shift", "press win+fn+f2"]
    assert "shift" in brain.gate.held and not brain.executor.held.keys


def _windows_brain(script, gate=None, confirm=True):
    """A CLI brain on Windows whose gate asks the user about every shortcut.
    Returns the brain, its backend and the list of lines the user was asked about."""
    from test_brain import make

    from freefall.decide.fake import FakeDecider
    from freefall.safety.gate import SafetyGate

    asked: list[str] = []

    async def answer(cmd, verdict):
        asked.append(cmd.raw)
        return confirm

    brain, provider, backend, _ = make(script, decider=FakeDecider({"risk": 5, "step_done": 0.9}), max_turns=1)
    provider.chunk = len(script)
    brain.gate = gate or SafetyGate(brain.decider, live=True, confirm=answer, platform="windows")
    if gate is not None:
        gate.confirm = answer
    return brain, backend, asked


@pytest.mark.parametrize(
    ("confirm", "reason"),
    [(True, "press failed: unavailable key on Windows: 'fn'"), (False, "press denied")],
)
def test_windows_cli_run_stops_with_the_reason_when_a_shortcut_is_refused(monkeypatch, confirm, reason):
    # Refused by the user, or approved and then refused because Windows has
    # no Fn key: either way the run ends `stopped` with why, not `error`.
    from brain_host import as_brain_host

    as_brain_host(monkeypatch, "windows")
    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="win32"), raising=False)
    brain, backend, asked = _windows_brain('press win+fn+f2\npress tab\ndone "x"\n', confirm=confirm)
    result = asyncio.run(brain.run("open the menu"))
    assert asked == ["press win+fn+f2"]
    assert (result.status, result.summary, result.error) == ("stopped", reason, None)
    assert not backend.posted and [t.command for t in result.timings] == ["press win+fn+f2"]


def test_windows_refused_hold_leaves_the_gate_and_the_shortcut_asks_again(monkeypatch):
    # `hold fn` passes the gate (a modifier alone does nothing), then Windows
    # refuses it. Fn never went down, so the gate forgets it at once, and the
    # same shortcut later is asked about again and refused again.
    from brain_host import as_brain_host

    as_brain_host(monkeypatch, "windows")
    monkeypatch.setattr(executor, "sys", SimpleNamespace(platform="win32"), raising=False)
    brain, backend, asked = _windows_brain('hold fn\npress f2\ndone "x"\n')
    result = asyncio.run(brain.run("open the menu"))
    assert (result.status, result.summary) == ("stopped", "hold failed: unavailable key on Windows: 'fn'")
    assert not asked and not backend.posted
    assert brain.gate.held == set() and brain._planned_held == set()

    for _ in range(2):
        again, backend, asked = _windows_brain('press win+fn+f2\ndone "x"\n', gate=brain.gate)
        result = asyncio.run(again.run("open the menu"))
        assert asked == ["press win+fn+f2"] and not backend.posted
        assert (result.status, result.summary) == ("stopped", "press failed: unavailable key on Windows: 'fn'")
        assert brain.gate.held == set()


def _failing_hold_brain(monkeypatch, script, fail_call, error):
    """A brain whose executor answers its `fail_call`-th hold line (1-based) with `error`."""
    from brain_host import as_brain_host
    from test_brain import make

    from freefall.act.executor import ExecResult

    as_brain_host(monkeypatch, "macos")
    brain, _, backend, _ = make(script, platform="macos", max_turns=1)
    brain.cfg.dry_run = False
    execute = brain.executor.execute
    holds = 0

    async def failing(cmd, frame):
        nonlocal holds
        if cmd.verb == "hold":
            holds += 1
            if holds == fail_call:
                return ExecResult(cmd, error=error)
        return await execute(cmd, frame)

    monkeypatch.setattr(brain.executor, "execute", failing)
    return brain, backend


def test_an_unacknowledged_hold_stays_held(monkeypatch):
    # The hold went to the app and no answer came back: it may be down, so
    # the gate keeps it and a later press is still checked as a chord.
    from freefall.brain import loop

    brain, _ = _failing_hold_brain(monkeypatch, 'hold cmd\npress delete\ndone "x"\n', 1, loop.NO_ACKNOWLEDGEMENT)
    asyncio.run(brain.run("delete the file"))
    assert "cmd" in brain.gate.held and "cmd" in brain._planned_held


def test_a_failed_second_hold_keeps_the_first_one_held(monkeypatch):
    # `hold cmd` went down; a second `hold cmd` failed. The first is still
    # down, so the gate keeps it.
    brain, backend = _failing_hold_brain(monkeypatch, 'hold cmd\nhold cmd\ndone "x"\n', 2, "refused: app said no")
    asyncio.run(brain.run("hold command"))
    assert ("key_down", "cmd") in [(e.kind, e.key) for e in backend.posted]
    assert "cmd" in brain.gate.held and "cmd" in brain._planned_held


def test_unicode_types_utf16_code_units_without_layout(backend):
    from freefall.act import windows as W
    from freefall._win32 import OUR_TAG
    from freefall.act.events import OSEvent

    b, sent = backend
    b.post(OSEvent("unicode", text="a\U0001f600"))
    assert [len(call) for call in sent] == [2, 4]  # one call per character; the pair stays whole
    inputs = [i for call in sent for i in call]
    assert [i.ki.wScan for i in inputs] == [0x61, 0x61, 0xD83D, 0xD83D, 0xDE00, 0xDE00]
    assert [i.ki.dwFlags for i in inputs] == [
        W.KEYEVENTF_UNICODE,
        W.KEYEVENTF_UNICODE | W.KEYEVENTF_KEYUP,
    ] * 3
    assert all(i.ki.wVk == 0 and i.ki.dwExtraInfo == OUR_TAG for i in inputs)


def test_typing_sends_one_character_per_call_with_the_measured_pause(monkeypatch):
    # public #1260: one burst of KEYEVENTF_UNICODE records came out as "hello "
    # then "l" x13 in Windows 11 Notepad; the Windows client types one
    # character per SendInput call, 15 ms apart (public #939).
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    log: list = []
    b = W.WindowsBackend.__new__(W.WindowsBackend)
    b._user32 = SimpleNamespace(MapVirtualKeyW=lambda vk, mode: 0x1C)
    b._dispatch = lambda inputs: log.append(("send", "".join(chr(i.ki.wScan) for i in inputs[::2] if i.ki.wScan)))
    monkeypatch.setattr(W.time, "sleep", lambda s: log.append(("sleep", s)))

    b.post(OSEvent("unicode", text="hi there"))

    sends = [x for kind, x in log if kind == "send"]
    assert sends == list("hi there")
    pauses = [x for kind, x in log if kind == "sleep"]
    assert pauses == [W.TYPE_GAP_S] * 7 + [0.004]  # between characters, then the settle
    assert W.TYPE_GAP_S == 0.015
    # A pause sits between every two calls, never two calls in a row.
    kinds = [kind for kind, _ in log]
    assert all(a != b or a == "sleep" for a, b in zip(kinds, kinds[1:]))
    log.clear()
    b.post(OSEvent("unicode", text=""))
    assert log == []


def test_a_type_line_over_the_windows_limit_types_nothing():
    # 15 ms a character: 1,000 characters take about 15 s, the Windows
    # client's limit (public #1260, #1270). Longer lines are refused whole.
    import asyncio

    from freefall.act import windows as W
    from freefall.act.executor import Executor
    from freefall.clock import SessionClock
    from freefall.commands import parse_line

    class Backend:
        max_type_chars = W.WindowsBackend.max_type_chars

        def __init__(self):
            self.posted = []

        def post(self, ev):
            self.posted.append(ev)

    assert Backend.max_type_chars == 1_000
    b = Backend()
    ex = Executor(b, SessionClock(), live=True)
    res = asyncio.run(ex.execute(parse_line('type "' + "a" * 1_001 + '"'), None))
    assert b.posted == [] and res.error.startswith("type of 1001 characters refused")
    assert "Split the text into type lines of at most 1000 characters" in res.error
    res = asyncio.run(ex.execute(parse_line('type "' + "a" * 1_000 + '"'), None))
    assert res.error is None and "".join(e.text for e in b.posted if e.kind == "unicode") == "a" * 1_000


def test_a_long_type_line_is_refused_by_the_brain_and_the_run_goes_on(monkeypatch):
    # The executor's refusal stopped a live CLI run (stops_on_refused_line), so
    # the model could not split the text. The brain refuses it first, skips the
    # rest of that turn (a Return must not submit an empty field), tells the
    # model to split it, and the next turn types the parts.
    import asyncio

    from brain_host import as_brain_host
    from test_brain import make

    as_brain_host(monkeypatch, "windows")
    scripts = [
        'type "abcdefghijkl"\npress enter\ndone "typed"\n',
        'type "abcdef"\ntype "ghijkl"\npress enter\ndone "typed"\n',
    ]
    brain, provider, backend, _ = make(scripts, platform="windows", early_done_threshold=None, verify_done=False)
    brain.cfg.dry_run = False
    backend.max_type_chars = 10
    result = asyncio.run(brain.run("type the code and submit it"))

    assert not brain.killswitch.stopped
    # The fake screen never changes, so the done check reports "unverified";
    # what matters is that the second turn ran.
    assert result.status != "stopped" and result.turns >= 2
    typed = [e.text for e in backend.posted if e.kind == "unicode"]
    assert typed[:2] == ["abcdef", "ghijkl"]  # the long line never went out; the split ones did
    assert "abcdefghijkl" not in typed
    ctx2 = provider.calls[1]["messages"][1].content
    assert "type of 12 characters refused" in ctx2 and "Split the text" in ctx2
    assert "(skipped: an earlier line was refused)" in ctx2


def _held_after_turn_one(monkeypatch, script: str, **cfg):
    import asyncio

    from brain_host import as_brain_host
    from test_brain import make

    as_brain_host(monkeypatch, cfg.get("platform", "windows"))
    brain, provider, backend, _ = make(
        [script, 'done "ok"\n'], early_done_threshold=None, verify_done=False, max_turns=2, **cfg
    )
    brain.cfg.dry_run = False
    backend.max_type_chars = 10
    asyncio.run(brain.run("type it with shift held"))
    downs = [e.key for e in backend.posted if e.kind == "key_down"]
    ups = [e.key for e in backend.posted if e.kind == "key_up"]
    ctx2 = provider.calls[1]["messages"][1].content
    return downs, ups, ctx2, brain


def test_a_release_still_runs_after_a_refusal_skips_the_turn(monkeypatch):
    # hold shift; a refused long type line; release shift: the skip used to
    # take the release too, and shift stayed down into the next turn.
    downs, ups, ctx2, brain = _held_after_turn_one(
        monkeypatch, 'hold shift\ntype "abcdefghijkl"\npress enter\nrelease shift\ndone "typed"\n', platform="windows"
    )
    assert downs == ["shift"] and ups == ["shift"]  # Return skipped, shift let go
    # Let go in turn one, not only by the end-of-run release.
    assert "release shift (ok)" in ctx2 and "release shift (skipped" not in ctx2
    assert "type of 12 characters refused" in ctx2
    assert "press enter (skipped: an earlier line was refused)" in ctx2
    assert not brain.executor.held.keys


def test_a_release_still_runs_after_a_background_refusal(monkeypatch):
    # Same on main for Background mode: a global shortcut skips the rest of the turn.
    # A plain key is held: Windows Background never holds a modifier
    # (test_windows_background_chords).
    downs, ups, ctx2, brain = _held_after_turn_one(
        monkeypatch,
        'hold a\npress alt+tab\nrelease a\ndone "switched"\n',
        platform="windows",
        background=True,
        app_client=True,
        app_response_timeout_s=0.05,
    )
    assert downs == ["a"] and ups == ["a"]
    assert "release a (ok)" in ctx2 and "release a (skipped" not in ctx2
    assert "refused: in Background mode" in ctx2
    assert not brain.executor.held.keys


def test_send_input_failure_surfaces_uipi(monkeypatch):
    from freefall.act.windows import WindowsBackend
    from freefall.act.events import OSEvent

    monkeypatch.setattr(ctypes, "get_last_error", lambda: 0, raising=False)
    b = WindowsBackend.__new__(WindowsBackend)
    b._virtual_screen = lambda: (0, 0, 1920, 1080)
    b._user32 = SimpleNamespace(SendInput=lambda *a: 0)
    with pytest.raises(OSError, match="elevated"):
        b.post(OSEvent("mouse_move", 1, 2))
    with pytest.raises(ValueError, match="unknown event kind"):
        b._dispatch = lambda inputs: None
        b.post(OSEvent("bogus"))


@windows_only
def test_backend_factory_selects_by_platform():
    from freefall.act.backend import make_input_backend
    from freefall.act.quartz import DryRunBackend
    from freefall.act.windows import WindowsBackend

    assert isinstance(make_input_backend(False), DryRunBackend)
    assert isinstance(make_input_backend(True), WindowsBackend)


def test_unicode_newlines_and_tabs_use_virtual_keys(monkeypatch):
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    dispatched = []
    b = W.WindowsBackend.__new__(W.WindowsBackend)
    b._user32 = SimpleNamespace(MapVirtualKeyW=lambda vk, mode: 0x1C if vk == W.VK_NAMES["return"] else 0x0F)
    b._dispatch = dispatched.extend
    monkeypatch.setattr(W.time, "sleep", lambda _: None)

    b.post(OSEvent("unicode", text="a\r\nb\tc😀"))

    # a, Return, b, Tab, c (down/up each), then the emoji's surrogate pair (down/up each).
    assert len(dispatched) == 14
    assert dispatched[0].ki.wScan == ord("a") and dispatched[0].ki.dwFlags == W.KEYEVENTF_UNICODE
    assert dispatched[2].ki.wVk == W.VK_NAMES["return"] and dispatched[2].ki.dwFlags == 0
    assert dispatched[3].ki.wVk == W.VK_NAMES["return"] and dispatched[3].ki.dwFlags == W.KEYEVENTF_KEYUP
    assert dispatched[4].ki.wScan == ord("b") and dispatched[4].ki.dwFlags == W.KEYEVENTF_UNICODE
    assert dispatched[6].ki.wVk == W.VK_NAMES["tab"] and dispatched[6].ki.dwFlags == 0
    assert dispatched[7].ki.wVk == W.VK_NAMES["tab"] and dispatched[7].ki.dwFlags == W.KEYEVENTF_KEYUP
    assert dispatched[8].ki.wScan == ord("c") and dispatched[8].ki.dwFlags == W.KEYEVENTF_UNICODE
    assert [d.ki.wScan for d in dispatched[10:]] == [0xD83D, 0xD83D, 0xDE00, 0xDE00]


# public #2493 (patitoj), #3566 (YichengQiao): Windows 11 Notepad coalesces queued
# KEYEVENTF_UNICODE records when its UI thread stalls, so plain and Shift
# characters go as real virtual keys from VkKeyScanExW. Everything that would
# make a real key press type the wrong thing falls back to KEYEVENTF_UNICODE.

SPANISH = 0x040A
# US-International (KLID 00020409); its HKL carries a layout id in the high word.
US_INTL = 0xF0010409
PINYIN = 0x08040804

# VkKeyScanExW results (shift state << 8 | vk) as the Windows box reported them.
# VkKeyScanExW does not return -1 for a dead key.
SPANISH_KEYS = {
    "a": 0x41,
    "A": 0x0141,
    "1": 0x31,
    "!": 0x0131,
    "@": 0x0632,
    "´": 0xDE,
    "¨": 0x01DE,
    "`": 0xBA,
    "^": 0x01BA,
}
SPANISH_DEAD = {(0xDE, 0), (0xDE, 1), (0xBA, 0), (0xBA, 1)}
US_INTL_KEYS = {"a": 0x41, "A": 0x0141, "`": 0xC0, "~": 0x01C0, "'": 0xDE, '"': 0x01DE, "^": 0x0136, "6": 0x36}
US_INTL_DEAD = {(0xC0, 0), (0xC0, 1), (0xDE, 0), (0xDE, 1), (0x36, 1)}
CONTROL_KEYS = {"\b": 0x08, "\x1b": 0x1B, "\x7f": 0x0208, "\x01": 0x0241}


class FakeUser32:
    """user32 for one layout. Dead keys answer -1 from ToUnicodeEx;
    MapVirtualKeyExW only flags unshifted ones, as Windows does."""

    def __init__(self, hkl, keys, dead=frozenset(), caps=False, live_down=()):
        self.hkl, self.keys, self.dead, self.caps, self.live_down = hkl, keys, dead, caps, set(live_down)
        self.scanned: list[str] = []
        self.to_unicode_calls: list[tuple[int, bool, int, int]] = []

    def GetForegroundWindow(self):
        return 123

    def GetWindowThreadProcessId(self, hwnd, pid):
        return 456

    def GetKeyboardLayout(self, tid):
        return self.hkl

    def GetKeyState(self, vk):
        from freefall.act import windows as W

        return 1 if self.caps and vk == W.VK_NAMES["capslock"] else 0

    def GetAsyncKeyState(self, vk):
        return -0x8000 if vk in self.live_down else 0

    def VkKeyScanExW(self, ch, hkl):
        assert hkl == self.hkl
        self.scanned.append(ch)
        return self.keys.get(ch, -1)

    def MapVirtualKeyW(self, vk, mode):
        return 0x2A if vk == 0xA0 else 0x1E

    def MapVirtualKeyExW(self, vk, mode, hkl):
        if mode == 2:  # MAPVK_VK_TO_CHAR
            return (0x80000000 | 0x27) if (vk, 0) in self.dead else 0x61
        return 0x1E

    def ToUnicodeEx(self, vk, scan, state, buf, n, flags, hkl):
        shifted = bool(state[0x10] & 0x80)
        self.to_unicode_calls.append((vk, shifted, flags, hkl))
        return -1 if (vk, int(shifted)) in self.dead else 1


def _typing_backend(monkeypatch, user32):
    from freefall.act import windows as W

    monkeypatch.setattr(W.time, "sleep", lambda _: None)
    b = W.WindowsBackend.__new__(W.WindowsBackend)
    b._user32 = user32
    sent: list = []
    b._dispatch = sent.extend
    return b, sent


def _typed(sent):
    """Each dispatched record as ('u', char) for KEYEVENTF_UNICODE or ('vk', vk, up)."""
    from freefall.act import windows as W

    out = []
    for d in sent:
        if d.ki.dwFlags & W.KEYEVENTF_UNICODE:
            out.append(("u", chr(d.ki.wScan)))
        else:
            out.append(("vk", d.ki.wVk, bool(d.ki.dwFlags & W.KEYEVENTF_KEYUP)))
    return out


def _unicode(text):
    return [("u", ch) for ch in text for _ in (0, 1)]


def _press(vk):
    return [("vk", vk, False), ("vk", vk, True)]


def _shifted(vk):
    return [("vk", 0xA0, False), *_press(vk), ("vk", 0xA0, True)]


def test_plain_and_shift_characters_use_real_keys_and_emoji_falls_back(monkeypatch):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(SPANISH, SPANISH_KEYS, SPANISH_DEAD)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="aA1!\U0001f600"))

    assert _typed(sent) == [*_press(0x41), *_shifted(0x41), *_press(0x31), *_shifted(0x31)] + [
        ("u", "\ud83d"),
        ("u", "\ud83d"),
        ("u", "\ude00"),
        ("u", "\ude00"),
    ]
    assert user32.scanned == ["a", "A", "1", "!"]  # never a non-BMP character
    # The dead-key probe keeps the keyboard state and passes Shift for shifted keys.
    assert user32.to_unicode_calls == [(0x41, False, 4, SPANISH), (0x41, True, 4, SPANISH)] + [
        (0x31, False, 4, SPANISH),
        (0x31, True, 4, SPANISH),
    ]


@pytest.mark.parametrize(
    "hkl, keys, dead, text",
    [
        (SPANISH, SPANISH_KEYS, SPANISH_DEAD, "´`^¨"),
        (US_INTL, US_INTL_KEYS, US_INTL_DEAD, "`^~'\""),
    ],
    ids=["spanish", "us-international"],
)
def test_dead_keys_fall_back_to_unicode(monkeypatch, hkl, keys, dead, text):
    from freefall.act.events import OSEvent

    b, sent = _typing_backend(monkeypatch, FakeUser32(hkl, keys, dead))
    b.post(OSEvent("unicode", text=text + "a"))

    # A dead key pressed for real would combine with the next character.
    assert _typed(sent) == _unicode(text) + _press(0x41)


def test_shifted_dead_key_is_caught_by_to_unicode_not_map_virtual_key(monkeypatch):
    from freefall.act.events import OSEvent

    # US-International ^ is Shift+6: MapVirtualKeyExW sees a plain "6", only
    # ToUnicodeEx with Shift in the key state reports the dead key.
    user32 = FakeUser32(US_INTL, US_INTL_KEYS, US_INTL_DEAD)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="6^"))

    assert _typed(sent) == _press(0x36) + _unicode("^")
    assert user32.to_unicode_calls[-1] == (0x36, True, 4, US_INTL)


def test_missing_to_unicode_falls_back(monkeypatch):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(SPANISH, SPANISH_KEYS)
    user32.ToUnicodeEx = None
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="a"))
    assert _typed(sent) == _unicode("a")


def test_held_control_never_turns_typing_into_a_shortcut(monkeypatch):
    from freefall.act.events import OSEvent
    from freefall.act.keys import flags_for

    b, sent = _typing_backend(monkeypatch, FakeUser32(SPANISH, SPANISH_KEYS))

    # The backend's own held key: hold control, then type "w" (not Ctrl+W).
    b.post(OSEvent("key_down", key="control"))
    sent.clear()
    b.post(OSEvent("unicode", text="w"))
    assert _typed(sent) == _unicode("w")
    b.post(OSEvent("key_up", key="control"))
    sent.clear()
    b.post(OSEvent("unicode", text="a"))
    assert _typed(sent) == _press(0x41)

    # The planner's held flags on the event.
    sent.clear()
    b.post(OSEvent("unicode", text="a", flags=flags_for(["control"])))
    assert _typed(sent) == _unicode("a")


@pytest.mark.parametrize("vk", [0x10, 0x11, 0x12, 0x5B, 0x5C])
def test_a_modifier_the_user_holds_falls_back(monkeypatch, vk):
    from freefall.act.events import OSEvent

    b, sent = _typing_backend(monkeypatch, FakeUser32(SPANISH, SPANISH_KEYS, live_down={vk}))
    b.post(OSEvent("unicode", text="aA"))
    assert _typed(sent) == _unicode("aA")


def test_held_shift_is_not_released_by_a_shifted_character(monkeypatch):
    from freefall.act.events import OSEvent
    from freefall.act.keys import flags_for

    b, sent = _typing_backend(monkeypatch, FakeUser32(SPANISH, SPANISH_KEYS))
    b.post(OSEvent("key_down", key="shift"))
    sent.clear()
    b.post(OSEvent("unicode", text="a!A", flags=flags_for(["shift"])))

    # No LSHIFT up in the middle of the agent's hold, and "a" stays lower case.
    assert _typed(sent) == _unicode("a!A")
    b.post(OSEvent("key_up", key="shift"))
    assert _typed(sent)[-1] == ("vk", 0xA0, True)


@pytest.mark.parametrize("hkl", [PINYIN, 0x0411, 0x0412, 0xE0200804, 0xE0010409], ids=hex)
def test_cjk_and_ime_layouts_fall_back(monkeypatch, hkl):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(hkl, SPANISH_KEYS)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="aA1"))

    # Real keys would start an IME composition instead of inserting the text.
    assert _typed(sent) == _unicode("aA1")
    assert user32.scanned == []


# 64-bit Windows sign-extends HKL: the box reported US-International as
# 0xfffffffff0010409. VkKeyScanExW needs the whole handle, or it answers -1
# for every character and typing silently goes back to KEYEVENTF_UNICODE.
US_INTL_64 = 0xFFFFFFFFF0010409
IME_64 = 0xFFFFFFFFE0200804


@pytest.mark.parametrize("hkl", [US_INTL_64, IME_64], ids=hex)
def test_foreground_hkl_keeps_the_upper_bits_of_a_sign_extended_handle(monkeypatch, hkl):
    b, _ = _typing_backend(monkeypatch, FakeUser32(hkl, {}))
    assert b._foreground_hkl() == hkl


def test_foreground_hkl_is_none_without_a_layout(monkeypatch):
    b, _ = _typing_backend(monkeypatch, FakeUser32(0, {}))
    assert b._foreground_hkl() is None


def test_sign_extended_us_international_types_real_keys_and_falls_back_on_dead_keys(monkeypatch):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(US_INTL_64, US_INTL_KEYS, US_INTL_DEAD)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="aA`"))

    assert _typed(sent) == [*_press(0x41), *_shifted(0x41)] + _unicode("`")
    assert user32.scanned == ["a", "A", "`"]
    assert {call[3] for call in user32.to_unicode_calls} == {US_INTL_64}


def test_sign_extended_ime_layout_still_falls_back(monkeypatch):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(IME_64, SPANISH_KEYS)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="aA1"))

    assert _typed(sent) == _unicode("aA1")
    assert user32.scanned == []


def test_control_characters_are_never_real_key_presses(monkeypatch):
    from freefall.act.events import OSEvent

    keys = {**SPANISH_KEYS, **CONTROL_KEYS}
    user32 = FakeUser32(SPANISH, keys)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="\b\x1b\x7f\x01a"))

    # "\b" and "\x1b" would press a real Backspace and Escape.
    assert _typed(sent) == _unicode("\b\x1b\x7f\x01") + _press(0x41)
    assert user32.scanned == ["a"]


def test_caps_lock_falls_back_and_keeps_line_breaks(monkeypatch):
    from freefall.act import windows as W
    from freefall.act.events import OSEvent

    user32 = FakeUser32(SPANISH, SPANISH_KEYS, caps=True)
    b, sent = _typing_backend(monkeypatch, user32)
    b.post(OSEvent("unicode", text="aA1!\r\n\t"))

    # Real keys would invert letter case under Caps Lock.
    assert _typed(sent) == _unicode("aA1!") + _press(W.VK_NAMES["return"]) + _press(W.VK_NAMES["tab"])
    assert user32.scanned == []

    user32.caps = False
    sent.clear()
    b.post(OSEvent("unicode", text="aA"))
    assert _typed(sent) == _press(0x41) + _shifted(0x41)


def test_altgr_and_ctrl_characters_fall_back(monkeypatch):
    from freefall.act.events import OSEvent

    keys = {**SPANISH_KEYS, "€": 0x0645, "#": 0x0733, "x": 0x0258}
    b, sent = _typing_backend(monkeypatch, FakeUser32(SPANISH, keys))
    b.post(OSEvent("unicode", text="@€#xa"))

    # Synthetic Ctrl+Alt would trigger application shortcuts.
    assert _typed(sent) == _unicode("@€#x") + _press(0x41)


def test_init_sets_types_for_every_user32_call(monkeypatch):
    from freefall.act import windows as W

    class Fn:
        argtypes = restype = None

    class Dll:
        def __init__(self, *a, **k):
            pass

        def __getattr__(self, name):
            fn = Fn()
            object.__setattr__(self, name, fn)
            return fn

    monkeypatch.setattr(W.ctypes, "WinDLL", Dll, raising=False)
    monkeypatch.setattr(W, "ensure_dpi_aware", lambda: None)
    b = W.WindowsBackend()
    for name in (
        "SendInput",
        "MapVirtualKeyW",
        "MapVirtualKeyExW",
        "GetForegroundWindow",
        "GetWindowThreadProcessId",
        "GetKeyboardLayout",
        "VkKeyScanExW",
        "GetKeyState",
        "GetAsyncKeyState",
        "ToUnicodeEx",
    ):
        fn = getattr(b._user32, name)
        assert fn.argtypes is not None and fn.restype is not None, name
    assert len(b._user32.ToUnicodeEx.argtypes) == 7
    assert b._held_vks == set()


@pytest.mark.parametrize(("blocked", "said"), [(True, "action failed: "), (False, "provider error: ")])
def test_blocked_input_is_not_called_a_provider_error(monkeypatch, blocked, said):
    from test_brain import make

    brain, _, _, _ = make('press a\ndone "x"\n', max_turns=1)
    shown: list[str] = []
    brain.print = shown.append

    async def fail(*args):
        raise OSError("Windows blocked the input")

    async def broken(*args, **kwargs):
        raise OSError("no network")
        yield

    if blocked:
        monkeypatch.setattr(brain.executor, "execute", fail)
    else:
        monkeypatch.setattr(brain.provider, "stream", broken)
    asyncio.run(brain.run("press a"))
    assert any(line.startswith(said) for line in shown), shown


# public #3609, #3626 (am1938213): a grapheme cluster of several code points
# (ZWJ emoji, flag, skin tone, keycap, combining accent) goes out in ONE
# SendInput call, so a stalled Notepad cannot coalesce or reorder its halves.
# Line breaks and tabs stay their own Return and Tab presses.

CLUSTERS = [
    "\U0001f468\u200d\U0001f4bb",  # man technologist (ZWJ)
    "\U0001f1ef\U0001f1f4",  # flag (two regional indicators)
    "\U0001f44d\U0001f3fd",  # thumbs up, medium skin tone
    "1\ufe0f\u20e3",  # keycap one
    "e\u0301",  # e + combining acute
]


def _utf16(text):
    """KEYEVENTF_UNICODE down and up records for each UTF-16 unit of text."""
    units = text.encode("utf-16-le", "surrogatepass")
    return [("u", chr(units[i] | units[i + 1] << 8)) for i in range(0, len(units), 2) for _ in (0, 1)]


def _per_call(monkeypatch, user32):
    from freefall.act import windows as W

    sleeps: list = []
    monkeypatch.setattr(W.time, "sleep", sleeps.append)
    b = W.WindowsBackend.__new__(W.WindowsBackend)
    b._user32 = user32
    calls: list = []
    b._dispatch = lambda inputs: calls.append(_typed(inputs))
    return b, calls, sleeps


def _no_layout():
    return SimpleNamespace(MapVirtualKeyW=lambda vk, mode: 0)


@pytest.mark.parametrize("cluster", CLUSTERS, ids=["zwj", "flag", "skin-tone", "keycap", "combining"])
@pytest.mark.parametrize("hkl", [None, SPANISH], ids=["no-layout", "spanish-layout"])
def test_a_grapheme_cluster_goes_out_in_one_sendinput_call(monkeypatch, cluster, hkl):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(hkl, SPANISH_KEYS, SPANISH_DEAD) if hkl else _no_layout()
    b, calls, _ = _per_call(monkeypatch, user32)
    b.post(OSEvent("unicode", text=cluster))

    assert calls == [_utf16(cluster)]
    if hkl:
        # A multi-code-point cluster never reaches VkKeyScanExW (it takes one WCHAR).
        assert user32.scanned == []


def test_clusters_mix_with_real_keys_on_a_live_layout(monkeypatch):
    from freefall.act.events import OSEvent

    user32 = FakeUser32(SPANISH, SPANISH_KEYS, SPANISH_DEAD)
    b, calls, sleeps = _per_call(monkeypatch, user32)
    b.post(OSEvent("unicode", text="a\U0001f44d\U0001f3fda\u0301A"))

    # Plain and Shift characters still go as real keys; each cluster is one call.
    # "a" + U+0301 goes as UTF-16 even though its base letter is on the layout.
    assert calls == [
        _press(0x41),
        _utf16("\U0001f44d\U0001f3fd"),
        _utf16("a\u0301"),
        _shifted(0x41),
    ]
    assert user32.scanned == ["a", "A"]
    assert len(sleeps) == 3 + 1  # a pause between each of the 4 calls, one after the text


@pytest.mark.parametrize(
    "text, expected",
    [
        # A joiner before a line break must not glue the break onto the emoji.
        ("\U0001f600\u200d\nb", [_utf16("\U0001f600\u200d"), _press(0x0D), _utf16("b")]),
        # A combining mark after a line break or tab stays out of the key press.
        ("\n\u0301", [_press(0x0D), _utf16("\u0301")]),
        ("\t\u0301", [_press(0x09), _utf16("\u0301")]),
    ],
    ids=["joiner-before-newline", "accent-after-newline", "accent-after-tab"],
)
def test_line_breaks_and_tabs_stay_their_own_key_press(monkeypatch, text, expected):
    from freefall.act.events import OSEvent

    b, calls, _ = _per_call(monkeypatch, _no_layout())
    b.post(OSEvent("unicode", text=text))
    assert calls == expected
