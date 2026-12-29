"""Live: the safety check knows the name of a control Live found, a find ref
is used only where the control still is, a scroll may name the page, and the
prompt has the date, backslashes and scroll distances. Offline."""

import asyncio
import json

import pytest
from PIL import Image
from test_live import jpeg, local_session

from freefall.commands import parse_line
from freefall.live.agent import LIVE_PROMPT, diff_box
from freefall.safety.gate import Verdict
from freefall.types import Frame


def button(title, x=100, **el):
    return dict(role="AXButton", title=title, x=x, y=100, w=60, h=20, **el)


def live(controls, lines):
    """Runs find and act calls in a dry run; returns the tool answers."""

    async def run():
        s, _ = local_session()
        shown = list(controls)

        async def ax_query():
            return shown

        s.ax_query = ax_query
        await s.live_start()
        try:
            out = []
            for tool, arg in lines:
                if tool == "screen":
                    shown[:] = arg
                    s.ring.push(Frame(jpeg(1281), 1281, 831, s.clock.now()))
                else:
                    out.append(await getattr(s.live, f"tool_{tool}")(arg))
            return out
        finally:
            await s.live_stop()

    return asyncio.run(run())


@pytest.mark.parametrize("name", ["Send", "Delete forever", "Pay now"])
@pytest.mark.parametrize("by", ["name", "ref"])
def test_a_risky_control_asks_without_an_element_table(name, by):
    lines = [("act", [f'click @"{name}"'])] if by == "name" else [("find", name), ("act", ["click @t1"])]
    out = live([button(name)], lines)
    assert "would ask user" in out[-1]["done"][0]


def test_a_harmless_control_does_not_ask():
    out = live([button("Show details")], [("act", ['click @"Show details"'])])
    assert "would ask" not in out[-1]["done"][0]


def test_a_ref_follows_its_control():
    moved = [button("Show details", x=600), button("Hide", x=100)]
    out = live([button("Show details")], [("find", "Show details"), ("screen", moved), ("act", ["click @t1"])])
    assert "click 630 110" in json.dumps(out[-1])


@pytest.mark.parametrize("now", [[button("Other")], [button("Show details"), button("Show details", x=400)]])
def test_a_ref_whose_control_is_gone_or_doubled_is_refused(now):
    out = live([button("Show details")], [("find", "Show details"), ("screen", now), ("act", ["click @t1"])])
    assert not out[-1]["ok"] and "stale ref t1" in out[-1]["error"]


def test_scroll_may_name_the_page():
    out = live([], [("act", ['scroll @"the page" 0 400']), ("act", ['scroll @"page two" 0 400'])])
    assert "scroll 640 415 0 400" in json.dumps(out[0])
    assert 'scroll @\\"page\\"' in json.dumps(out[1]["error"])


def test_the_prompt_teaches_distances_and_paths():
    assert 'scroll @"target" 0 400' in LIVE_PROMPT and "0 5\n" not in LIVE_PROMPT
    example = LIVE_PROMPT.split("call act with ", 1)[1].splitlines()[0]
    assert json.loads(example) == {"lines": [r'type "C:\\new\\test.txt"']}


def test_the_model_gets_the_date():
    async def run():
        s, _ = local_session()
        await s.live_start()
        try:
            return s.live.backend.system
        finally:
            await s.live_stop()

    assert "\nNow: " in asyncio.run(run())


def test_a_changed_box_stays_inside_the_picture():
    a, b = Image.new("RGB", (1280, 831)), Image.new("RGB", (1280, 831), "white")
    assert diff_box(a, b)[1] == (0, 0, 1280, 831)


def test_the_question_names_the_control_not_only_its_place():
    async def run():
        s, _ = local_session()
        brain = s.brain()
        s.cmd_id = "c_1"
        brain._named = ({"role": "AXButton", "title": "Send"},)
        plan = brain._plan(parse_line("click 130 110", width=1280, height=831))
        assert plan["targets"][-1]["title"] == "Send"
        said = []

        async def request(*args, **data):
            said.append(data["summary"])

        s.request = request
        await brain.gate.ask(
            parse_line("click 130 110", width=1280, height=831), Verdict("confirm", "risk 1.00 >= 0.6")
        )
        return said

    assert 'button "Send"' in asyncio.run(run())[0]
