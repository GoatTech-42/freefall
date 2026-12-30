"""Return after a plain `type` in a verified search or address field (public #2048).

The client reports a browser's address bar (with its chrome marker) or an
AXSearchField before the reply. `type "youtube.com"` then `press return` in
the same reply asked "(the focused element is unknown)": the type moved focus,
so the report no longer counted for the Return. The report is now carried
over plain single-line typing for the rest of that reply only, and checked
again against the client's live focus and front app when the Return goes out.

Every way the carry ends or fails closed has its own test: the turn ends, a
line break or held modifier, a Return or any other non-type line, a `wait`, a
line that did not run, a dialog or password field, and a focus steal, app
switch or cleared focus before the Return is sent.

Offline: fake planner, risk 0.1, no screen or key.
"""

from __future__ import annotations

import asyncio
from dataclasses import replace

import pytest

import test_gate_round3
from brain_host import as_brain_host
from freefall.commands import parse_line
from test_brain import make
from test_gate_round3 import STATE, lag, run
from test_server import send

# Chrome's omnibox as the Mac client reports it, with its chrome marker.
BAR = dict(role="AXTextField", title="Address and search bar", chrome=True)
SEARCH = dict(role="AXSearchField", title="Search")
CHAT = dict(role="AXTextArea", title="Message")
UNKNOWN = "press return (the focused element is unknown)"
TYPE_RETURN = ['type "youtube.com"\npress return\ndone "x"\n']


def report_after_each_type(focus=BAR, **state):
    async def on_cmd(ws, c, ran):
        if not c["line"].startswith("type "):
            return
        await asyncio.sleep(0.05)  # after the server noted the focus move
        await send(
            ws, "client.state", **{**test_gate_round3.STATE, **state}, ax_focus=dict(focus, after_cmd=c["cmd_id"])
        )

    return on_cmd


def go(monkeypatch, script, focus=BAR, **kw):
    lag(monkeypatch)
    kw.setdefault("step_done", 0.0)
    return run(monkeypatch, [], script, focus=focus, **kw)


# ------------------------------------------------ the fix: same reply, verified field
@pytest.mark.parametrize("focus", [BAR, SEARCH], ids=["address-bar", "search-field"])
@pytest.mark.parametrize(
    "script",
    [TYPE_RETURN, ['type "you"\ntype "tube.com"\npress return\ndone "x"\n']],
    ids=["type+return", "type+type+return"],
)
def test_return_after_plain_type_in_a_verified_field_runs(monkeypatch, focus, script):
    on_cmd = report_after_each_type(focus)
    ran, asked = go(monkeypatch, script, focus, on_cmd=on_cmd, delay_s=0.05, until_ran="press return")
    assert asked == [] and "press return" in ran, (ran, asked)


def test_stale_pre_type_report_asks(monkeypatch):
    ran, asked = go(monkeypatch, TYPE_RETURN)
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


def test_report_after_only_the_first_type_asks(monkeypatch):
    async def report_first(ws, c, ran):
        if len(ran) == 1:
            await report_after_each_type()(ws, c, ran)

    script = ['type "you"\ntype "tube.com"\npress return\ndone "x"\n']
    ran, asked = go(monkeypatch, script, on_cmd=report_first)
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


def test_post_type_sheet_asks(monkeypatch):
    ran, asked = go(monkeypatch, TYPE_RETURN, on_cmd=report_after_each_type(dict(BAR, context="Leave site?")))
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


def test_absent_front_app_on_both_sides_asks(monkeypatch):
    monkeypatch.setattr(test_gate_round3, "STATE", {k: v for k, v in STATE.items() if k != "frontmost_app"})
    ran, asked = go(monkeypatch, TYPE_RETURN, on_cmd=report_after_each_type())
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


# ------------------------------------------------ fields never carried
@pytest.mark.parametrize(
    "focus",
    [
        CHAT,
        dict(role="AXTextField", title="Address and search bar"),  # no chrome marker: a page can name a field so
        dict(role="AXTextField", title="Address and search bar", chrome=False),
        dict(role="AXTextField", title="Email address"),
        dict(SEARCH, context="Delete 3 items?"),  # inside a dialog
        dict(role="AXSecureTextField", title="Password"),
        dict(role="AXButton", title="Delete selected"),
    ],
    ids=["chat", "unmarked-bar", "page-bar", "form-field", "dialog-search", "password", "button"],
)
def test_return_after_type_elsewhere_still_asks(monkeypatch, focus):
    ran, asked = go(monkeypatch, TYPE_RETURN, focus)
    assert asked and "press return" not in ran, (ran, asked)


def test_return_after_type_with_no_focus_report_still_asks(monkeypatch):
    ran, asked = go(monkeypatch, TYPE_RETURN, None)
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


# ------------------------------------------------ the carry ends
def test_never_carried_into_the_next_turn(monkeypatch):
    ran, asked = go(monkeypatch, ['type "youtube.com"\n', 'press return\ndone "x"\n'])
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


def test_never_carried_past_a_return_into_the_next_turn(monkeypatch):
    script = ['type "youtube.com"\npress return\n', 'press return\ndone "x"\n']
    ran, asked = go(monkeypatch, script, on_cmd=report_after_each_type())
    assert asked == [UNKNOWN] and ran.count("press return") == 1, (ran, asked)


@pytest.mark.parametrize("key", ["space", "tab"])
def test_only_a_return_reads_the_carried_field(monkeypatch, key):
    # Space (or Tab, then Return) is never judged on the carried field.
    ran, asked = go(monkeypatch, [f'type "youtube.com"\npress {key}\npress return\ndone "x"\n'])
    assert asked and "press return" not in ran, (ran, asked)


def test_a_second_return_in_the_same_reply_asks(monkeypatch):
    script = ['type "youtube.com"\npress return\npress return\ndone "x"\n']
    ran, asked = go(monkeypatch, script, on_cmd=report_after_each_type())
    assert asked == [UNKNOWN] and ran.count("press return") == 1, (ran, asked)


@pytest.mark.parametrize(
    "between",
    ["wait 50", "press tab", "press escape", "press down", "press cmd+l", "click 5 5", "hold cmd", "hold shift"],
)
def test_any_other_line_between_type_and_return_asks(monkeypatch, between):
    ran, asked = go(monkeypatch, [f'type "youtube.com"\n{between}\npress return\ndone "x"\n'])
    assert asked and "press return" not in ran, (ran, asked)


# ------------------------------------------------ the dispatch-time check
@pytest.mark.parametrize(
    ("stolen", "expected"),
    [
        (dict(role="AXButton", title="Delete selected"), UNKNOWN),
        (CHAT, None),
        (None, UNKNOWN),
        (dict(BAR, context="Leave site?"), None),
        (dict(role="AXTextField", title="Address and search bar"), None),  # marker gone
    ],
    ids=["delete-button", "chat", "focus-cleared", "now-in-a-dialog", "marker-gone"],
)
def test_focus_moved_before_the_return_is_sent_asks(monkeypatch, stolen, expected):
    async def steal(ws, c, ran):
        if c["line"] == 'type "you"':
            state = dict(STATE)
            if stolen is not None:
                state["ax_focus"] = dict(stolen, after_cmd=c["cmd_id"])
            await send(ws, "client.state", **state)
            await asyncio.sleep(0.05)

    script = ['type "you"\ntype "tube.com"\npress return\ndone "x"\n']
    ran, asked = go(monkeypatch, script, on_cmd=steal, delay_s=0.0)
    assert "press return" not in ran and asked, (ran, asked)
    if expected is not None:
        assert asked == [expected], (ran, asked)


@pytest.mark.parametrize("initial_app", ["FixtureApp", None], ids=["named-app", "absent-app"])
@pytest.mark.parametrize("focus", [BAR, SEARCH], ids=["same-bar", "same-search"])
def test_app_switch_before_the_return_asks_even_on_a_matching_field(monkeypatch, initial_app, focus):
    if initial_app is None:
        monkeypatch.setattr(test_gate_round3, "STATE", {k: v for k, v in STATE.items() if k != "frontmost_app"})

    async def switch(ws, c, ran):
        if c["line"] == 'type "you"':
            state = dict(test_gate_round3.STATE, frontmost_app="OtherApp", ax_focus=dict(focus, after_cmd=c["cmd_id"]))
            await send(ws, "client.state", **state)
            await asyncio.sleep(0.05)

    script = ['type "you"\ntype "tube.com"\npress return\ndone "x"\n']
    ran, asked = go(monkeypatch, script, focus, on_cmd=switch, delay_s=0.0)
    assert "press return" not in ran and asked, (ran, asked)


def test_a_skipped_type_never_lets_the_return_planned_after_it_run(monkeypatch):
    # The repeat guard skips the third `type "youtube.com"` after the Return
    # behind it was already planned and assessed at stream time.
    script = ['type "youtube.com"\n', 'type "youtube.com"\n', 'type "youtube.com"\npress return\ndone "x"\n']
    ran, asked = go(monkeypatch, script, on_cmd=report_after_each_type(), delay_s=0.0)
    assert asked == [UNKNOWN] and "press return" not in ran, (ran, asked)


# ------------------------------------------------ what _plan carries (unit)
@pytest.fixture
def brain(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    b, *_ = make(['done "x"\n'])
    b.client_focus = lambda: dict(BAR_EL)
    b._focus_after_last_command = lambda: True
    b._report_element = lambda: dict(BAR_EL)
    b.frontmost_app = lambda: "Google Chrome"
    return b


BAR_EL = dict(role="AXTextField", title="Address and search bar", chrome_ui=True)


def plan(b, text):
    return b._plan(parse_line(text))


@pytest.mark.parametrize("key", ["return", "space"])
@pytest.mark.parametrize(
    "field",
    [
        dict(role="AXTextField", id="urlbar-input", title="Location", chrome_ui=True),
        dict(role="AXSearchField", title="Message"),
    ],
)
def test_carried_return_never_promotes_focus(brain, field, key):
    brain.client_focus = lambda: dict(field)
    brain.reads_tables = lambda: True
    plan(brain, 'type "youtube.com"')
    assert plan(brain, "press return")["targets"] == [field]
    assert brain._focus is None
    following = plan(brain, f"press {key}")
    assert following["targets"] == []
    assert following["blind"] == "the focused element is unknown"


def test_plan_carries_the_field_to_the_return_only(brain):
    plan(brain, 'type "youtube.com"')
    p = plan(brain, "press return")
    assert p["targets"] == [BAR_EL] and not p["blind"]
    # The Return ended it: the next Return has no focus.
    assert plan(brain, "press return")["targets"] == []


@pytest.mark.parametrize("text", ["tube.com\n", "a\tb", "a\x1bb", "a\rb"], ids=["line-break", "tab", "escape", "cr"])
def test_plan_line_break_or_control_character_ends_the_carry(brain, text):
    plan(brain, 'type "you"')
    brain._plan(replace(parse_line('type "x"'), args={"text": text}))
    assert plan(brain, "press return")["targets"] == []


@pytest.mark.parametrize("mod", ["cmd", "control", "option"])
def test_plan_a_held_modifier_but_shift_ends_the_carry(brain, mod):
    plan(brain, 'type "you"')
    # Held while typing: each character is a chord.
    brain._planned_held = {mod}
    plan(brain, 'type "l"')
    brain._planned_held = set()
    assert plan(brain, "press return")["targets"] == []


def test_plan_shift_held_while_typing_keeps_the_carry(brain):
    brain._planned_held = {"shift"}
    plan(brain, 'type "YouTube"')
    brain._planned_held = set()
    assert plan(brain, "press return")["targets"] == [BAR_EL]


def test_plan_a_return_with_a_modifier_never_uses_the_carry(brain):
    plan(brain, 'type "youtube.com"')
    assert plan(brain, "press cmd+return")["targets"] == []


def test_plan_not_run_ends_the_carry(brain):
    cmd = parse_line('type "youtube.com"')
    brain._plan(cmd)
    ret = parse_line("press return")
    p = brain._plan(ret)
    assert p["targets"] == [BAR_EL] and id(ret) in brain._carried_plans
    brain._not_run(cmd)
    assert brain._carried is None and not brain._carried_still_holds(ret)


def test_plan_secure_focus_or_switch_never_carries(brain):
    brain._secure_focus = True
    plan(brain, 'type "youtube.com"')
    assert brain._carried is None
    brain._secure_focus = False
    brain._focus_unknown_after_switch = lambda: True
    plan(brain, 'type "youtube.com"')
    assert brain._carried is None


def test_plan_a_stale_report_is_never_carried(brain):
    plan(brain, "click 5 5")  # focus moved: the report predates it
    plan(brain, 'type "youtube.com"')
    assert brain._carried is None and plan(brain, "press return")["targets"] == []


def test_plan_planned_focus_wins_over_the_report(brain):
    brain._focus = dict(role="AXTextArea", title="Message")
    plan(brain, 'type "hi"')
    assert brain._carried is None
    assert plan(brain, "press return")["targets"] == [dict(role="AXTextArea", title="Message")]


def test_dispatch_check_fails_closed_on_any_mismatch(brain):
    plan(brain, 'type "youtube.com"')
    ret = parse_line("press return")
    brain._plan(ret)
    assert brain._carried_still_holds(ret)
    brain.frontmost_app = lambda: "Slack"
    assert not brain._carried_still_holds(ret)
    brain.frontmost_app = lambda: None
    assert not brain._carried_still_holds(ret)
    brain.frontmost_app = lambda: "Google Chrome"
    brain._report_element = lambda: None
    assert not brain._carried_still_holds(ret)
    brain._report_element = lambda: dict(BAR_EL, title="Search Google")
    assert not brain._carried_still_holds(ret)
    brain._report_element = lambda: dict(BAR_EL)
    brain._secure_focus = True
    assert not brain._carried_still_holds(ret)
    brain._secure_focus = False
    brain._focus_unknown_after_switch = lambda: True
    assert not brain._carried_still_holds(ret)
    # Never planned on carried focus: nothing to check.
    assert brain._carried_still_holds(parse_line("press return"))


def test_turn_start_drops_the_carry(brain):
    plan(brain, 'type "youtube.com"')
    ret = parse_line("press return")
    brain._plan(ret)
    brain._drop_carried()
    assert brain._carried is None and brain._carried_plans == {}
