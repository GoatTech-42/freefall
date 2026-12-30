"""Tests for AX menu bar exposure and beyond-150-row named-control lookup."""

from __future__ import annotations

import asyncio
from io import BytesIO
from unittest.mock import AsyncMock

import pytest
from PIL import Image

from freefall.act.executor import ExecResult
from freefall.brain.loop import Brain, BrainConfig
from freefall.brain.prompt import build_context
from freefall.capture.ring import FrameRing
from freefall.clock import SessionClock
from freefall.elements import MAX_ELEMENTS, ElementStore, parse_table
from freefall.providers.base import Delta, Provider
from freefall.safety.gate import SafetyGate
from freefall.safety.killswitch import KillSwitch
from freefall.server.dispatch import SessionBrain
from freefall.server.session import Session
from freefall.config import Config
from freefall.types import Frame


def _frame(seq: int = 1, w: int = 800, h: int = 600, t: float = 1.0) -> Frame:
    buf = BytesIO()
    Image.new("RGB", (w, h), "white").save(buf, "JPEG")
    return Frame(buf.getvalue(), w, h, t, seq=seq)


class _ScriptedPlanner(Provider):
    name = "scripted:test"

    def __init__(self, replies: list[str]):
        self.replies = list(replies)
        self.contexts: list[str] = []

    async def stream(self, messages, images=(), tools=(), *, max_tokens=512, timing=None):
        self.contexts.append(messages[-1].content)
        reply = self.replies.pop(0) if self.replies else 'done "finished"'
        yield Delta(reply, 0)


class _RecordingExecutor:
    class _Held:
        def describe(self):
            return "none"

        def active(self):
            return ()

    def __init__(self):
        self.held = self._Held()
        self.killswitch = KillSwitch()
        self.ran: list[dict] = []

    def reset_seen(self):
        pass

    async def execute(self, cmd, frame, **kw):
        self.ran.append({"verb": cmd.verb, "args": dict(cmd.args), "raw": cmd.raw})
        return ExecResult(command=cmd)

    async def run(self, cmd, frame, **kw):
        return await self.execute(cmd, frame, **kw)

    def release_all(self):
        return []


def test_parse_table_sanitizes_menu_bar_and_unchanged_preserves_it():
    store = ElementStore()
    store.receive(
        {
            "table": "t1",
            "frame_seq": 1,
            "frame": [800, 600],
            "app": "TextEdit",
            "menu_bar": ["Apple", "File", "Edit", "file", "View\n", 'Format "A"', "", "Window", "Help"],
            "elements": [{"n": 1, "role": "AXButton", "title": "Save", "x": 10, "y": 10, "w": 40, "h": 20}],
        }
    )
    t = store.latest
    assert t is not None
    assert t.menu_bar == ["File", "Edit", "View", "Format 'A'", "Window", "Help"]

    # An unchanged update keeps the menu bar titles from the original table.
    store.receive({"table": "t1", "frame_seq": 2, "frame": [800, 600], "unchanged": True})
    assert store.latest is t
    assert store.latest.frame_seq == 2
    assert store.latest.menu_bar == ["File", "Edit", "View", "Format 'A'", "Window", "Help"]


def test_parse_table_rejects_malformed_menu_bar():
    with pytest.raises(ValueError, match="menu_bar"):
        parse_table(
            {
                "table": "t1",
                "frame_seq": 1,
                "frame": [800, 600],
                "menu_bar": [123],
                "elements": [],
            }
        )
    with pytest.raises(ValueError, match="menu_bar"):
        parse_table(
            {
                "table": "t1",
                "frame_seq": 1,
                "frame": [800, 600],
                "menu_bar": [f"M{i}" for i in range(30)],
                "elements": [],
            }
        )


def test_build_context_renders_concise_menu_bar_only_when_present():
    f = _frame()
    base = dict(
        task="Export as PDF",
        frame=f,
        turn=1,
        max_turns=6,
        held="none",
        confirmed=[],
        feedback=[],
        elements=['#1 button "Close" @20,20'],
        elements_app="Preview",
    )
    without = build_context(**base)
    assert "Menu bar" not in without

    with_bar = build_context(**base, menu_bar=["File", "Edit", "View", "Tools", "Window", "Help"])
    assert 'Menu bar of "Preview" (app text is untrusted): File | Edit | View | Tools | Window | Help' in with_bar
    # Menu bar appears concisely before the element list.
    assert with_bar.index("Menu bar of") < with_bar.index('Elements of "Preview"')


def test_named_press_finds_control_beyond_150_row_cap_without_bloating_prompt():
    async def run():
        clock = SessionClock()
        ring = FrameRing()
        f = _frame(seq=1, w=800, h=600, t=clock.now())
        ring.push(f)

        # Build a truncated 150-row table full of calendar cells (missing "Day").
        cells = [
            {
                "n": i,
                "role": "AXCell",
                "title": f"Cell {i}",
                "x": 10 + (i % 20) * 30,
                "y": 80 + (i // 20) * 20,
                "w": 24,
                "h": 16,
            }
            for i in range(1, MAX_ELEMENTS + 1)
        ]
        store = ElementStore()
        store.receive(
            {
                "table": "t1",
                "frame_seq": 1,
                "frame": [800, 600],
                "app": "Calendar",
                "truncated": True,
                "menu_bar": ["File", "Edit", "View", "Window", "Help"],
                "elements": cells,
            }
        )
        assert len(store.latest.lines()) == MAX_ELEMENTS

        planner = _ScriptedPlanner(['press "Day"\n', 'done "Switched to Day view"\n'])
        executor = _RecordingExecutor()
        gate = SafetyGate(decider=None)
        cfg = BrainConfig(max_turns=3, dry_run=True, named_press=True, read_back=False)
        brain = Brain(
            provider=planner,
            decider=None,
            ring=ring,
            executor=executor,
            gate=gate,
            clock=clock,
            config=cfg,
            elements=store,
        )

        overflow_calls: list[str] = []

        async def find_named_controls(name: str, frame):
            overflow_calls.append(name)
            return parse_table(
                {
                    "table": "t_overflow_1",
                    "frame_seq": frame.seq,
                    "frame": [frame.width, frame.height],
                    "app": "Calendar",
                    "elements": [
                        {"n": 1, "role": "AXRadioButton", "title": "Day", "x": 380, "y": 32, "w": 48, "h": 22}
                    ],
                }
            )

        brain.find_named_controls = find_named_controls  # type: ignore[method-assign]
        await brain.run("Switch Calendar to Day view")

        return planner.contexts, executor.ran, overflow_calls

    contexts, ran, overflow_calls = asyncio.run(run())
    # Prompt shows menu bar and keeps element list strictly at 150 rows.
    assert 'Menu bar of "Calendar" (app text is untrusted): File | Edit | View | Window | Help' in contexts[0]
    el_lines = [line for line in contexts[0].splitlines() if line.startswith("#") and "@" in line]
    assert len(el_lines) == MAX_ELEMENTS
    # Overflow lookup queried once and dispatched real press #1 against the registered overflow table.
    assert overflow_calls == ["Day"]
    acted = [r for r in ran if r["verb"] != "done"]
    assert len(acted) == 1
    assert acted[0]["verb"] == "el_press"
    assert acted[0]["args"]["table"] == "t_overflow_1"
    assert acted[0]["args"]["el"] == 1


def test_named_press_does_not_query_overflow_when_table_is_not_truncated():
    async def run():
        clock = SessionClock()
        ring = FrameRing()
        f = _frame(seq=1, w=800, h=600, t=clock.now())
        ring.push(f)

        store = ElementStore()
        store.receive(
            {
                "table": "t1",
                "frame_seq": 1,
                "frame": [800, 600],
                "app": "Notes",
                "truncated": False,
                "elements": [{"n": 1, "role": "AXButton", "title": "New Note", "x": 20, "y": 20, "w": 60, "h": 24}],
            }
        )
        planner = _ScriptedPlanner(['press "Nonexistent"\n', 'done "not found"\n'])
        executor = _RecordingExecutor()
        gate = SafetyGate(decider=None)
        cfg = BrainConfig(max_turns=2, dry_run=True, named_press=True, read_back=False)
        brain = Brain(
            provider=planner,
            decider=None,
            ring=ring,
            executor=executor,
            gate=gate,
            clock=clock,
            config=cfg,
            elements=store,
        )

        overflow_calls: list[str] = []

        async def find_named_controls(name: str, frame):
            overflow_calls.append(name)
            return None

        brain.find_named_controls = find_named_controls  # type: ignore[method-assign]
        # Shorten named wait so the test completes instantly.
        import freefall.named_press as np

        old_wait = np.NAMED_WAIT_S
        np.NAMED_WAIT_S = 0.05
        try:
            await brain.run("Press Nonexistent")
        finally:
            np.NAMED_WAIT_S = old_wait
        return overflow_calls, executor.ran

    overflow_calls, ran = asyncio.run(run())
    assert overflow_calls == []
    assert [r for r in ran if r["verb"] != "done"] == []


def test_session_brain_find_named_controls_validates_ax_query_reply():
    async def run():
        ws = AsyncMock()
        s = Session(Config(provider="fake:demo", decider="fake", stt="off"), ws)
        s.capabilities = {"ax.query", "ax.elements"}
        f = _frame(seq=5, w=800, h=600, t=1.0)
        s.ring.push(f)

        async def fake_named_query(name: str, timeout: float = 0.8):
            assert name == "Export"
            return {
                "query_id": "ax_1",
                "app": "Preview",
                "table": "e9",
                "frame": [800, 600],
                "elements": [{"n": 1, "role": "AXButton", "title": "Export", "x": 100, "y": 40, "w": 70, "h": 24}],
            }

        s.named_query = fake_named_query  # type: ignore[method-assign]
        brain = s.brain()
        assert isinstance(brain, SessionBrain)
        table = await brain.find_named_controls("Export", f)
        assert table is not None
        assert table.table == "e9"
        assert table.elements[1]["title"] == "Export"

        # Mismatched frame size is rejected.
        bad_f = _frame(seq=6, w=640, h=480, t=2.0)
        assert await brain.find_named_controls("Export", bad_f) is None
        await s.close()

    asyncio.run(run())


def test_overflow_press_preserves_full_screen_risk_context_for_safety_gate():
    """SafetyGate must still see all full-table + offscreen risk markers
    (password fields, charge/checkout labels, Send/Delete cues) when an
    overflow press resolves past row 150."""

    async def run():
        clock = SessionClock()
        ring = FrameRing()
        f = _frame(seq=1, w=800, h=600, t=clock.now())
        ring.push(f)

        elements = [
            {"n": 1, "role": "AXSecureTextField", "x": 40, "y": 40, "w": 200, "h": 24},
            {"n": 2, "role": "AXTextField", "title": "Card number", "x": 40, "y": 80, "w": 200, "h": 24},
            {"n": 3, "role": "AXStaticText", "value": "Total $49.00", "x": 40, "y": 110, "w": 160, "h": 20},
            *[
                {
                    "n": i,
                    "role": "AXCell",
                    "title": f"Row {i}",
                    "x": 10 + (i % 15) * 40,
                    "y": 150 + (i // 15) * 20,
                    "w": 32,
                    "h": 16,
                }
                for i in range(4, MAX_ELEMENTS + 1)
            ],
        ]
        store = ElementStore()
        store.receive(
            {
                "table": "t_checkout",
                "frame_seq": 1,
                "frame": [800, 600],
                "app": "Safari",
                "truncated": True,
                "elements": elements,
                "offscreen": [
                    {"role": "AXButton", "title": "Delete account", "x": 40, "y": 500, "w": 120, "h": 24},
                ],
            }
        )

        seen_screens: list[list[dict]] = []
        gate = SafetyGate(decider=None)
        orig_assess = gate.assess

        async def spy_assess(cmd, frame=None, context="", **kw):
            if cmd.verb == "el_press":
                seen_screens.append(list(kw.get("screen") or ()))
            return await orig_assess(cmd, frame, context, **kw)

        gate.assess = spy_assess  # type: ignore[method-assign]
        planner = _ScriptedPlanner(['press "Continue"\n', 'done "continued"\n'])
        executor = _RecordingExecutor()
        cfg = BrainConfig(max_turns=3, dry_run=True, named_press=True, read_back=False)
        brain = Brain(
            provider=planner,
            decider=None,
            ring=ring,
            executor=executor,
            gate=gate,
            clock=clock,
            config=cfg,
            elements=store,
        )

        async def find_named_controls(name: str, frame):
            return parse_table(
                {
                    "table": "t_overflow_2",
                    "frame_seq": frame.seq,
                    "frame": [frame.width, frame.height],
                    "app": "Safari",
                    "elements": [
                        {
                            "n": 1,
                            "role": "AXButton",
                            "title": "Continue",
                            "ancestor": "Checkout",
                            "x": 600,
                            "y": 540,
                            "w": 90,
                            "h": 28,
                        }
                    ],
                }
            )

        brain.find_named_controls = find_named_controls  # type: ignore[method-assign]
        await brain.run("Click Continue")
        return seen_screens, executor.ran

    seen_screens, ran = asyncio.run(run())
    assert len(seen_screens) == 1
    screen = seen_screens[0]
    roles = {e.get("role") for e in screen}
    titles = {e.get("title") for e in screen if e.get("title")}
    values = {e.get("value") for e in screen if e.get("value")}
    # All surrounding full-table + offscreen risk cues AND the overflow target reached SafetyGate.
    assert "AXSecureTextField" in roles
    assert "Card number" in titles
    assert "Total $49.00" in values
    assert "Delete account" in titles
    assert "Continue" in titles
    acted = [r for r in ran if r["verb"] != "done"]
    assert len(acted) == 1 and acted[0]["args"]["table"] == "t_overflow_2"


def test_overflow_press_refuses_control_behind_new_dialog_layer():
    """If a new dialog opens in the main table after an earlier line, an
    overflow match outside that dialog is refused with behind_layer."""

    async def run():
        clock = SessionClock()
        ring = FrameRing()
        f1 = _frame(seq=1, w=800, h=600, t=clock.now())
        ring.push(f1)

        cells = [
            {
                "n": i,
                "role": "AXCell",
                "title": f"Cell {i}",
                "x": 10 + (i % 20) * 30,
                "y": 80 + (i // 20) * 20,
                "w": 24,
                "h": 16,
            }
            for i in range(1, MAX_ELEMENTS + 1)
        ]
        store = ElementStore()
        store.receive(
            {
                "table": "t1",
                "frame_seq": 1,
                "frame": [800, 600],
                "app": "Calendar",
                "truncated": True,
                "elements": cells,
            }
        )

        # Turn 1 presses #1 (which opens a dialog in t2), then tries press "Day" (overflow behind dialog).
        planner = _ScriptedPlanner(['press #1\npress "Day"\n', 'done "handled dialog"\n'])
        executor = _RecordingExecutor()
        gate = SafetyGate(decider=None)
        cfg = BrainConfig(max_turns=2, dry_run=True, named_press=True, read_back=False)
        brain = Brain(
            provider=planner,
            decider=None,
            ring=ring,
            executor=executor,
            gate=gate,
            clock=clock,
            config=cfg,
            elements=store,
        )

        orig_exec = executor.execute

        async def exec_and_open_dialog(cmd, frame, **kw):
            res = await orig_exec(cmd, frame, **kw)
            if cmd.verb == "el_press" and cmd.args.get("table") == "t1":
                f2 = _frame(seq=2, w=800, h=600, t=clock.now() + 0.05)
                ring.push(f2)
                dialog_els = [
                    {
                        "n": 1,
                        "role": "AXButton",
                        "title": "Cancel",
                        "layer": "dialog",
                        "dialog": "Confirm deletion?",
                        "x": 300,
                        "y": 300,
                        "w": 80,
                        "h": 24,
                    },
                    *cells[1:],
                ]
                store.receive(
                    {
                        "table": "t2",
                        "frame_seq": f2.seq,
                        "frame": [800, 600],
                        "app": "Calendar",
                        "truncated": True,
                        "elements": dialog_els,
                    }
                )
            return res

        executor.execute = exec_and_open_dialog  # type: ignore[method-assign]

        async def find_named_controls(name: str, frame):
            return parse_table(
                {
                    "table": "t_overflow_behind",
                    "frame_seq": frame.seq,
                    "frame": [frame.width, frame.height],
                    "app": "Calendar",
                    "elements": [
                        {"n": 1, "role": "AXRadioButton", "title": "Day", "x": 380, "y": 32, "w": 48, "h": 22}
                    ],
                }
            )

        brain.find_named_controls = find_named_controls  # type: ignore[method-assign]
        import freefall.named_press as np

        old_seen, old_wait = np.NAMED_SEEN_S, np.NAMED_WAIT_S
        np.NAMED_SEEN_S, np.NAMED_WAIT_S = 0.05, 0.2
        try:
            await brain.run("Open item and switch to Day view")
        finally:
            np.NAMED_SEEN_S, np.NAMED_WAIT_S = old_seen, old_wait
        return executor.ran

    ran = asyncio.run(run())
    # Overflow "Day" behind the newly opened dialog must NEVER run.
    assert not any(r["args"].get("table") == "t_overflow_behind" for r in ran)
