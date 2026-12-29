"""Issue #2595: a bare `type` right after clicking or focusing a listed macOS
text field is promoted to `type #N "..."` in the planner loop.

In Background mode a pixel click does not always give the field keyboard
focus, so the bare `type` typed nowhere while `type #N "..."` focuses the
element through accessibility. The promotion is Background-only (Drive keeps
bare `type`), planner-only and turn-local, never in SessionBrain.raw(), and
keeps the same safety checks as bare `type`.
"""

import asyncio
import json
import time
from types import SimpleNamespace

import pytest

from freefall.brain.prompt import BACKGROUND_HINT, ELEMENT_PROMPT, system_prompt
from freefall.commands import Command, parse_line
from freefall.decide.fake import FakeDecider
from freefall.elements import parse_table
from freefall.providers.fake import FakeProvider
from freefall.safety.gate import SafetyGate
from freefall.server.dispatch import SessionBrain

from brain_host import as_brain_host
from test_elements import client as background_client
from test_elements import payload
from test_server import client as wire_client
from test_server import frame as make_frame
from test_server import send


W, H = 128, 96
FIELD = dict(n=1, role="AXTextField", title="Caption", x=4, y=10, w=80, h=16)
AREA = dict(n=2, role="AXTextArea", title="Notes", x=4, y=40, w=80, h=20)
SEARCH = dict(n=3, role="AXSearchField", title="Find", x=4, y=70, w=80, h=16)


def _drive_state(front="FixtureApp", after_cmd=None, focus=None):
    ax = dict(focus or {"role": "AXTextField", "title": "Caption"})
    if after_cmd is not None:
        ax["after_cmd"] = after_cmd
    return dict(held=[], frontmost_app=front, pointer={"x": 10, "y": 10}, ax_focus=ax)


def _client(mode, platform, decider):
    if mode == "drive":
        return wire_client("drive", platform=platform, drive_consent=True, target_app="FixtureApp")
    return background_client(mode=mode, decider=decider, platform=platform)


async def _wait_state(s, after_cmd):
    for _ in range(200):
        focus = s.state.get("ax_focus")
        if isinstance(focus, dict) and focus.get("after_cmd") == after_cmd:
            return
        await asyncio.sleep(0.01)


async def replay(
    monkeypatch,
    elements,
    script,
    *,
    task="Type the caption",
    mode="background",
    platform="macos",
    decider="fake",
    risk=0,
    step_done=1.0,
    approve=None,
    reply=None,
    states=(),
    on_command=None,
    after_ack=None,
    elements_payload=None,
    on_ready=None,
    custom_decider=None,
    frame_meta=None,
    cfg=None,
):
    for key in ("ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY", "OPENROUTER_API_KEY"):
        monkeypatch.delenv(key, raising=False)
    monkeypatch.setenv("OPENROUTER_API_KEY", "test-key")
    monkeypatch.setenv("FREEFALL_FAKE_ANSWERS", json.dumps({"risk": risk, "step_done": step_done}))
    fake = custom_decider if custom_decider is not None else FakeDecider({"risk": risk, "step_done": step_done})
    if decider == "fake":
        monkeypatch.setattr("freefall.decide.fake.create", lambda *_: fake)
    planner = FakeProvider(script=script)
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)
    ran, sent, asked = [], [], []
    as_brain_host(monkeypatch, platform)
    async with _client(mode, platform, decider) as (ws, s):
        if mode == "drive":
            s.cfg.provider = "openrouter:test/planner"
        table_payload = elements_payload if elements_payload is not None else payload(*elements)
        await send(ws, "ax.elements", **table_payload)
        if frame_meta is not None:
            await send(ws, "media.frame.meta", seq=17, display=7, **frame_meta)
        for state in states:
            await send(ws, "client.state", **state)
        await asyncio.sleep(0.05)
        for key, value in (cfg or {}).items():
            setattr(s.cfg, key, value)
        if on_ready is not None:
            on_ready(s)
        await send(ws, "input.text.append", text=task)
        async with asyncio.timeout(10):
            while True:
                event = json.loads(await ws.recv())
                kind, data = event["type"], event["data"]
                if kind == "computer.commands":
                    for c in data["cmds"]:
                        sent.append(c)
                        ran.append(c["line"])
                        if on_command is not None:
                            await on_command(ws, s, c)
                        result = dict(cmd_id=c["cmd_id"], at=1, ok=True)
                        if reply is not None:
                            result.update(reply(c) or {})
                        await send(ws, "computer.command.results", results=[result])
                        if after_ack is not None:
                            await after_ack(ws, s, c)
                elif kind == "confirm.request":
                    asked.append(data["summary"])
                    ok = bool(approve and approve(data["summary"]))
                    await send(ws, "confirm.reply", confirm_id=data["confirm_id"], approved=ok)
                elif kind == "task.updated" and data.get("state") in ("done", "failed", "stopped", "cancelled"):
                    return ran, sent, asked, fake, planner


def type_lines(sent):
    return [c["line"] for c in sent if c["line"].startswith("type")]


def element_type_sent(sent, n, text="Caption"):
    return [c for c in sent if c["line"] == f'type #{n} "{text}"']


# --------------------------------------------------------------- prompts
def test_background_hint_uses_type_by_element():
    assert 'use type #N "text" for listed fields' in BACKGROUND_HINT
    assert "click inside a window before bare typing or pressing keys there" in BACKGROUND_HINT


def test_element_prompt_uses_type_by_element_and_scopes_password_exception_to_macos():
    assert 'write type #N "text" directly' in ELEMENT_PROMPT
    assert 'instead of clicking or focusing it and then using bare type "text"' in ELEMENT_PROMPT
    mac_prompt = system_prompt(elements=True, platform="macos")
    assert "Only password fields in Background mode need click then bare type." in mac_prompt
    for other in ("linux", "windows"):
        other_prompt = system_prompt(elements=True, platform=other)
        assert 'write type #N "text" directly' in other_prompt
        assert "password fields in Background mode" not in other_prompt


def test_mac_type_roles_scope():
    from freefall.brain.loop import MAC_TYPE_ROLES

    assert MAC_TYPE_ROLES == frozenset({"AXTextField", "AXTextArea", "AXSearchField"})


# ------------------------------------------------- #2595 core repro
@pytest.mark.parametrize("field", [FIELD, AREA, SEARCH], ids=["textfield", "textarea", "searchfield"])
def test_click_then_bare_type_is_promoted_to_type_by_element(monkeypatch, field):
    click = f"click {field['x'] + field['w'] // 2} {field['y'] + field['h'] // 2}"
    script = f'{click}\ntype "Caption"\ndone "filled"\n'
    ran, sent, asked, decider, _ = asyncio.run(replay(monkeypatch, [field], script))
    typed = element_type_sent(sent, field["n"])
    assert len(typed) == 1
    assert typed[0]["element"] == {"table": "t1", "n": field["n"]}
    assert typed[0].get("ax_only") is None  # never the fast path
    assert asked == []
    # The decider was asked about the bare `type` line (no fast-path bypass).
    risk = [c["text"].split("\n")[0] for c in decider.calls if "risk" in c["questions"]]
    assert 'Proposed action: type "Caption"' in risk


@pytest.mark.parametrize("field", [FIELD, AREA, SEARCH], ids=["textfield", "textarea", "searchfield"])
def test_drive_click_then_bare_type_stays_bare(monkeypatch, field):
    click = f"click {field['x'] + field['w'] // 2} {field['y'] + field['h'] // 2}"
    script = f'{click}\ntype "Caption"\ndone "filled"\n'

    async def after_click(ws, s, c):
        if c["line"] == click:
            await send(
                ws,
                "client.state",
                **_drive_state(after_cmd=c["cmd_id"], focus={"role": field["role"], "title": field["title"]}),
            )
            await _wait_state(s, c["cmd_id"])

    ran, sent, asked, _, _ = asyncio.run(replay(monkeypatch, [field], script, mode="drive", on_command=after_click))
    assert type_lines(sent) == ['type "Caption"']
    assert not element_type_sent(sent, field["n"])
    assert asked == []


@pytest.mark.parametrize("line", ["press #1", "focus #1"], ids=["press", "focus"])
def test_press_or_focus_then_bare_type_is_promoted(monkeypatch, line):
    script = f'{line}\ntype "Caption"\ndone "filled"\n'
    ran, sent, asked, _, _ = asyncio.run(replay(monkeypatch, [FIELD], script))
    typed = element_type_sent(sent, FIELD["n"])
    assert len(typed) == 1
    assert typed[0]["element"] == {"table": "t1", "n": FIELD["n"]}
    assert typed[0].get("ax_only") is None
    assert asked == []


@pytest.mark.parametrize("line", ["press #1", "focus #1"], ids=["press", "focus"])
def test_drive_press_or_focus_then_bare_type_stays_bare(monkeypatch, line):
    script = f'{line}\ntype "Caption"\ndone "filled"\n'

    async def after_line(ws, s, c):
        if c["line"] == line:
            await send(ws, "client.state", **_drive_state(after_cmd=c["cmd_id"]))
            await _wait_state(s, c["cmd_id"])

    ran, sent, asked, _, _ = asyncio.run(replay(monkeypatch, [FIELD], script, mode="drive", on_command=after_line))
    assert type_lines(sent) == ['type "Caption"']
    assert not element_type_sent(sent, FIELD["n"])
    assert asked == []


def test_background_to_drive_transition_stops_promotion(monkeypatch):
    # A Background task can escalate to Drive after its click (the Drive ask's
    # yes runs `_hold_drive`, turning cfg.background False): the bare `type`
    # planned next must stay bare, never promoted to `type #N`.
    script = 'click 44 18\ntype "Caption"\ndone "filled"\n'

    async def escalate(ws, s, c):
        if c["line"] == "click 44 18":
            assert c["mode"] == "background"
            brain = s.planning
            assert brain.cfg.background is True
            s.owner, s.consent = True, True  # the Drive grant's app consent
            brain._hold_drive((str(s.current), "d_0001"))
            assert brain.cfg.background is False

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            script,
            on_command=escalate,
            on_ready=lambda s: setattr(s.cfg, "provider", "openrouter:test/planner"),
        )
    )
    assert type_lines(sent) == ['type "Caption"']
    assert next(c for c in sent if c["line"].startswith("type"))["mode"] == "drive"
    assert not element_type_sent(sent, 1)
    assert asked == []


# ------------------------------------------------------- safety invariants
def test_high_risk_decider_still_asks_promoted_type(monkeypatch):
    ran, sent, asked, decider, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            risk=4,
            approve=lambda summary: "click" in summary,
        )
    )
    assert any(s.startswith('type #1 "Caption"') for s in asked), asked
    assert 'type #1 "Caption"' not in ran
    assert not element_type_sent(sent, 1)
    risk = [c["text"].split("\n")[0] for c in decider.calls if "risk" in c["questions"]]
    assert risk.count('Proposed action: type "Caption"') == 1


def test_offline_scorer_keeps_task_context_on_one_word_promoted_type(monkeypatch):
    # Exercise the real offline fallback path (gate.py:3848): when the primary
    # decider fails on `risk`, the fallback drops Task context for an element
    # command (`el_type` allows here), while bare `type` keeps Task context
    # ("Send the caption" -> confirms). Promoted `type #1` must keep bare
    # `type`'s offline fallback behavior and ask.
    class FailingRiskDecider(FakeDecider):
        async def decide(self, questions, *, images=None, text=None):
            if any(q.name == "risk" for q in questions):
                raise RuntimeError("decider offline")
            return await super().decide(questions, images=images, text=text)

    # First prove the offline fallback itself distinguishes unpromoted el_type
    # (allow) from bare type (confirm) on this exact task and field.
    gate = SafetyGate(decider=FailingRiskDecider({"step_done": 1.0}))
    el_cmd = Command(
        "el_type", {"el": 1, "element": dict(FIELD), "table": "t1", "text": "Caption"}, 'type #1 "Caption"'
    )
    bare_cmd = parse_line('type "Caption"')
    ctx = "Task: Send the caption"
    assert asyncio.run(gate.assess(el_cmd, None, ctx, allow_fast=False)).action == "allow"
    assert asyncio.run(gate.assess(bare_cmd, None, ctx, allow_fast=False)).action == "confirm"

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            task="Send the caption",
            custom_decider=FailingRiskDecider({"step_done": 1.0}),
            approve=lambda summary: "click" in summary,
        )
    )
    assert any(s.startswith('type #1 "Caption"') for s in asked), asked
    assert 'type #1 "Caption"' not in ran
    assert not element_type_sent(sent, 1)


def _drive_brain(front="OtherApp", expected="FixtureApp"):
    s = SimpleNamespace(
        local=False,
        mode="drive",
        platform="macos",
        target_app=expected,
        state={"frontmost_app": front, "ax_focus": {"role": "AXTextField", "title": "Caption", "after_cmd": "c_1"}},
        state_t=time.monotonic() + 10,
        focus_moved_serial=1,
        focus_moved_t=0.0,
        serial=2,
        cmd_id="c_2",
        sent_cmd_id=None,
    )
    b = SessionBrain.__new__(SessionBrain)
    b.executor = SimpleNamespace(s=s, item_mode=lambda: "drive")
    b.telemetry = None
    b._key_app = expected
    b.feedback = []
    b.gate = SimpleNamespace(held_keys=lambda: set())
    b.killswitch = SimpleNamespace(stopped=False)
    b.interrupted = asyncio.Event()
    b._releasing = False
    b.print = lambda *a, **k: None
    return b


def _promoted_type(field=FIELD, text="Caption", promoted=True):
    table = parse_table(payload(field))
    orig = parse_line(f'type "{text}"', width=W, height=H, elements=table)
    args = {"el": field["n"], "element": table.get(field["n"]), "table": table.table, "text": text}
    if promoted:
        args["promoted"] = True
    return Command("el_type", args, f'type #{field["n"]} "{text}"', 1, source=orig.as_written)


def test_drive_keys_elsewhere_refuses_promoted_type_when_another_app_is_in_front(monkeypatch):
    monkeypatch.setattr("freefall.server.dispatch.FOCUS_REPORT_LAG_S", 0.0)
    cmd = _promoted_type()
    b = _drive_brain(front="OtherApp")
    assert asyncio.run(b.keys_elsewhere(cmd)) is True
    assert b._keys_refused is True
    assert any('type #1 "Caption" did not run: OtherApp is in front, not FixtureApp' in line for line in b.feedback), (
        b.feedback
    )
    # A matching fresh front report lets it run, and a non-promoted el_type is unchanged.
    assert asyncio.run(_drive_brain(front="FixtureApp").keys_elsewhere(cmd)) is False
    assert asyncio.run(_drive_brain(front="OtherApp").keys_elsewhere(_promoted_type(promoted=False))) is False


def test_secure_role_field_is_never_promoted(monkeypatch):
    field = dict(n=1, role="AXSecureTextField", title="Password", x=4, y=10, w=80, h=16)
    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [field],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            approve=lambda summary: True,
        )
    )
    assert 'type "Caption"' in ran
    assert not any(line.startswith("type #1") for line in ran)
    assert not element_type_sent(sent, 1)


@pytest.mark.parametrize("mark", ["secret-flag", "subrole"], ids=["secure-flag", "secure-subrole"])
def test_secure_marked_text_field_is_never_promoted(monkeypatch, mark):
    # parse_table drops client-side `secure`/`subrole`, so mark the kept element
    # directly: the promotion check must still refuse it via secure_field().
    def mark_secure(s):
        el = s.elements.latest.elements[1]
        if mark == "secret-flag":
            el["secure"] = True
        else:
            el["subrole"] = "AXSecureTextField"

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            approve=lambda summary: True,
            on_ready=mark_secure,
        )
    )
    assert 'type "Caption"' in ran
    assert not any(line.startswith("type #1") for line in ran)
    assert not element_type_sent(sent, 1)


# ------------------------------------------------ workflow-safety negatives
def test_denied_click_stops_before_type(monkeypatch):
    ran, sent, asked, _, _ = asyncio.run(
        replay(monkeypatch, [FIELD], 'click 44 18\ntype "Caption"\ndone "filled"\n', risk=4)
    )
    assert asked and asked[0].startswith("click 44 18")
    assert not any(line.startswith("type") for line in ran)
    assert not type_lines(sent)


def test_failed_click_stops_before_type(monkeypatch):
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            reply=lambda c: {"ok": False, "error": "bad_command: nope"},
        )
    )
    assert ran == ["click 44 18"]
    assert not type_lines(sent)


def test_two_consecutive_bare_types_only_first_promotes(monkeypatch):
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [FIELD], 'click 44 18\ntype "a"\ntype "b"\ndone "filled"\n'))
    assert type_lines(sent) == ['type #1 "a"', 'type "b"']
    assert ran[:3] == ["click 44 18", 'type #1 "a"', 'type "b"']


@pytest.mark.parametrize(
    "between",
    ["wait 50", "press home", "scroll 44 18 0 10"],
    ids=["wait", "press", "scroll"],
)
def test_non_adjacent_type_stays_bare(monkeypatch, between):
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [FIELD], f'click 44 18\n{between}\ntype "Caption"\ndone "filled"\n')
    )
    assert type_lines(sent) == ['type "Caption"']


@pytest.mark.parametrize(
    "click", ["double 44 18", "click 44 18 right", "click 44 18 x2"], ids=["double", "right", "multi"]
)
def test_unpromotable_click_stays_bare_type(monkeypatch, click):
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [FIELD], f'{click}\ntype "Caption"\ndone "filled"\n'))
    assert type_lines(sent) == ['type "Caption"']


@pytest.mark.parametrize("text", ["a\\nb", "a\\tb"], ids=["newline", "tab"])
def test_multiline_and_tab_text_stays_bare(monkeypatch, text):
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            f'click 44 18\ntype "{text}"\ndone "filled"\n',
            approve=lambda summary: True,
        )
    )
    assert any(line.startswith('type "') for line in ran)
    assert not any(line.startswith("type #") for line in type_lines(sent))


def test_search_field_line_break_still_clears_focus_for_return(monkeypatch):
    # `type "a\nb"` stays bare, and a line break in a search field clears the
    # planned focus so the following Return asks (never promoted to `type #N`).
    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [SEARCH],
            'click 44 78\ntype "a\\nb"\npress return\ndone "x"\n',
            approve=lambda summary: not summary.startswith("press return"),
        )
    )
    assert any(line.startswith('type "') for line in ran)
    assert not any(line.startswith("type #") for line in type_lines(sent))
    assert any(s.startswith("press return") and "focused element is unknown" in s for s in asked), asked


@pytest.mark.parametrize(
    "field",
    [
        dict(n=1, role="AXComboBox", title="Combo", x=4, y=10, w=80, h=16),
        dict(n=1, role="AXTextField", title="Caption", enabled=False, x=4, y=10, w=80, h=16),
    ],
    ids=["combobox", "disabled"],
)
def test_combo_and_disabled_fields_stay_bare(monkeypatch, field):
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [field], 'click 44 18\ntype "Caption"\ndone "filled"\n'))
    assert type_lines(sent) == ['type "Caption"']


def test_covered_field_stays_bare(monkeypatch):
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            elements_payload=dict(payload(FIELD), covered=[1]),
        )
    )
    assert type_lines(sent) == ['type "Caption"']


def test_truncated_table_prevents_promotion(monkeypatch):
    fillers = [dict(n=i, role="AXStaticText", title=f"Row {i}", x=8, y=40, w=20, h=4) for i in range(2, 151)]
    hidden_button = dict(n=151, role="AXButton", title="Delete", x=40, y=10, w=20, h=16)
    data = payload(FIELD, *fillers, hidden_button)
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [], 'click 44 18\ntype "Caption"\ndone "filled"\n', elements_payload=data)
    )
    assert type_lines(sent) == ['type "Caption"']


def test_overlapping_text_fields_stay_bare(monkeypatch):
    other = dict(n=2, role="AXTextField", title="Under", x=4, y=10, w=80, h=16)
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [FIELD, other], 'click 44 18\ntype "Caption"\ndone "filled"\n')
    )
    assert type_lines(sent) == ['type "Caption"']


def test_offscreen_overlapping_control_stays_bare(monkeypatch):
    hidden = dict(n=2, role="AXTextField", title="Hidden", x=4, y=10, w=20, h=8)
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [],
            'click 10 12\ntype "Caption"\ndone "filled"\n',
            elements_payload=dict(payload(FIELD), offscreen=[hidden]),
        )
    )
    assert type_lines(sent) == ['type "Caption"']


@pytest.mark.parametrize(
    "script",
    [
        'hold shift\nclick 44 18\ntype "d"\ndone "x"\n',
        'click 44 18\nhold shift\ntype "d"\ndone "x"\n',
    ],
    ids=["before-click", "after-click"],
)
def test_held_key_keeps_bare_type(monkeypatch, script):
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [FIELD], script))
    assert any(line.startswith('type "d"') for line in ran)
    assert not any(line.startswith("type #") for line in type_lines(sent))


@pytest.mark.parametrize("platform", ["windows", "linux"])
@pytest.mark.parametrize("role", ["field", "combobox"])
def test_windows_and_linux_roles_stay_bare(monkeypatch, platform, role):
    field = dict(n=1, role=role, title="Caption", x=4, y=10, w=80, h=16)
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [field], 'click 44 18\ntype "Caption"\ndone "filled"\n', platform=platform)
    )
    assert type_lines(sent) == ['type "Caption"']


def test_newer_table_after_click_stays_bare(monkeypatch):
    async def after_click(ws, s, c):
        if c["line"] == "click 44 18":
            await send(ws, "ax.elements", **payload(FIELD, table="t2", seq=18))
            for _ in range(200):
                if s.elements.latest is not None and s.elements.latest.table == "t2":
                    break
                await asyncio.sleep(0.01)

    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            on_command=after_click,
        )
    )
    assert type_lines(sent) == ['type "Caption"']


def test_direct_batch_raw_never_promotes_bare_type(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    for key in ("ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY", "OPENROUTER_API_KEY"):
        monkeypatch.delenv(key, raising=False)

    async def run():
        lines = []
        async with background_client(decider="local", platform="macos") as (ws, s):
            await send(ws, "ax.elements", **payload(FIELD))
            await asyncio.sleep(0.05)
            work = asyncio.create_task(s.call("act", lines=["click 44 18", 'type "Caption"']))
            async with asyncio.timeout(5):
                while True:
                    event = json.loads(await ws.recv())
                    if event["type"] == "computer.commands":
                        for c in event["data"]["cmds"]:
                            lines.append(c["line"])
                            if c["line"].startswith("type"):
                                assert "element" not in c
                            await send(
                                ws,
                                "computer.command.results",
                                results=[dict(cmd_id=c["cmd_id"], at=1, ok=True)],
                            )
                        if len(lines) == 2:
                            break
            assert "ok" in (await work)[-1]
        return lines

    lines = asyncio.run(run())
    assert lines == ["click 44 18", 'type "Caption"']


def test_promoted_type_disqualifies_routine_recording(tmp_path, monkeypatch):
    from test_routines import app

    as_brain_host(monkeypatch, "macos")

    async def run():
        async with app(tmp_path, monkeypatch, mode="background", platform="macos") as client:
            planner = FakeProvider(script=['click 44 18\ntype "milk"\ndone "listed"\n'])
            monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)
            done = await client.ask("search for milk")
            assert done["state"] == "done"
            assert client.lines[:2] == ["click 44 18", 'type #1 "milk"']
            # A bare `type` makes the task ineligible for routine capture; the
            # promoted line keeps that exact behavior (never saved as a step).
            assert "routine" not in done

    asyncio.run(run())


@pytest.mark.parametrize("text", ["secret phrase", "secret"], ids=["spaced", "one_word"])
def test_post_click_secure_focus_report_prevents_promotion(monkeypatch, text):
    # Uses production FOCUS_REPORT_LAG_S (1.2 s) without monkeypatching it to 0:
    # a reported password field blocks promotion and forces confirmation right away.
    async def after_click_ack(ws, s, c):
        if c["line"] == "click 44 18":

            async def deliver():
                await asyncio.sleep(0.05)
                await send(
                    ws,
                    "client.state",
                    **_drive_state(
                        after_cmd=c["cmd_id"],
                        focus={"role": "AXSecureTextField", "title": "Password"},
                    ),
                )

            asyncio.create_task(deliver())

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            f'click 44 18\ntype "{text}"\ndone "done"\n',
            mode="background",
            states=[_drive_state(focus={"role": "AXTextField", "title": "Caption"})],
            after_ack=after_click_ack,
            approve=lambda _: False,
        )
    )
    assert asked
    assert not any(line.startswith("type #") for line in type_lines(sent))
    assert not any(line.startswith("type ") for line in type_lines(sent))


def test_unsettled_secure_focus_report_still_asks_before_paste(monkeypatch):
    # An early secure-focus report before FOCUS_REPORT_LAG_S must still block
    # `press cmd+v` with the credential confirmation (never just bare paste).
    async def after_click_ack(ws, s, c):
        if c["line"] == "click 44 18":
            await send(
                ws,
                "client.state",
                **_drive_state(
                    after_cmd=c["cmd_id"],
                    focus={"role": "AXSecureTextField", "title": "Password"},
                ),
            )
            await _wait_state(s, c["cmd_id"])

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ["click 44 18\nwait 50\n", 'press cmd+v\ndone "pasted"\n'],
            after_ack=after_click_ack,
            approve=lambda _: False,
        )
    )
    assert any("credentials" in summary and "cmd+v" in summary for summary in asked), asked
    assert "press cmd+v" not in ran


def test_button_covering_field_centre_prevents_promotion(monkeypatch):
    # Clicking near the left edge of a wide field whose centre is covered by a
    # button must stay bare `type` so macOS fallback centre-clicking cannot hit
    # the covering button.
    wide_field = dict(n=1, role="AXTextField", title="Caption", x=4, y=10, w=100, h=20)
    centre_btn = dict(n=2, role="AXButton", title="Delete", x=48, y=12, w=16, h=16)
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [wide_field, centre_btn], 'click 10 18\ntype "Caption"\ndone "filled"\n')
    )
    assert type_lines(sent) == ['type "Caption"']


def test_clipped_edge_field_prevents_promotion(monkeypatch):
    # The Mac client clips frames to the display edge; an edge-clipped field's
    # true AX centre can land outside the checked clipped centre.
    clipped = dict(n=1, role="AXTextField", title="Caption", x=4, y=10, w=123, h=16)
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [clipped], 'click 20 18\ntype "Caption"\ndone "filled"\n'))
    assert type_lines(sent) == ['type "Caption"']


def test_partial_popover_row_overlap_prevents_promotion(monkeypatch):
    # A larger AXRow in another layer (popover) only partially overlapping the
    # field is not a containing parent row and must prevent promotion.
    field = dict(n=1, role="AXTextField", title="Caption", x=4, y=10, w=80, h=16)
    popover_row = dict(n=2, role="AXRow", title="Menu row", x=20, y=6, w=90, h=30, layer="popover")
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [field, popover_row], 'click 44 18\ntype "Caption"\ndone "filled"\n')
    )
    assert type_lines(sent) == ['type "Caption"']


@pytest.mark.parametrize(
    "offscreen_el",
    [
        dict(role="AXButton", title="Delete", x=4, y=10, w=80, h=16),
        dict(role="AXSecureTextField", title="Password", x=2, y=6, w=100, h=24),
    ],
    ids=["equal_offscreen_button", "larger_offscreen_secure_field"],
)
def test_offscreen_equal_or_larger_overlap_prevents_promotion(monkeypatch, offscreen_el):
    data = dict(payload(FIELD), offscreen=[offscreen_el])
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            elements_payload=data,
        )
    )
    assert type_lines(sent) == ['type "Caption"']


def test_larger_menubar_item_overlap_prevents_promotion(monkeypatch):
    menubar = dict(n=1, role="AXMenuBarItem", title="File", x=2, y=4, w=100, h=30)
    field = dict(n=2, role="AXTextField", title="Caption", x=4, y=10, w=80, h=16)
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [menubar, field], 'click 44 18\ntype "Caption"\ndone "filled"\n')
    )
    assert type_lines(sent) == ['type "Caption"']


def test_field_inside_table_row_still_promotes(monkeypatch):
    # macOS metadata panels (e.g. Lightroom) nest AXTextField inside AXRow.
    row = dict(n=1, role="AXRow", title="Caption row", x=2, y=6, w=110, h=24)
    field = dict(n=2, role="AXTextField", title="Caption", x=4, y=10, w=80, h=16)
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [row, field], 'click 44 18\ntype "Caption"\ndone "filled"\n'))
    assert len(element_type_sent(sent, 2)) == 1


def test_resized_newer_table_prevents_promotion(monkeypatch):
    async def after_click(ws, s, c):
        if c["line"] == "click 44 18":
            resized = dict(payload(FIELD, table="t2", seq=18), frame=[256, 192])
            await send(ws, "ax.elements", **resized)
            for _ in range(200):
                if s.elements.latest is not None and s.elements.latest.table == "t2":
                    break
                await asyncio.sleep(0.01)

    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            on_command=after_click,
        )
    )
    assert type_lines(sent) == ['type "Caption"']


def test_table_change_during_assessment_replans_and_preserves_focus_serial(monkeypatch):
    holder = {}
    final_state = {}

    class TableMutatingDecider(FakeDecider):
        async def decide(self, questions, *, images=None, text=None):
            if any(q.name == "risk" for q in questions) and text and 'type "Caption"' in text:
                ws, s = holder["ws"], holder["s"]
                await ws.send(make_frame(18, color="gray"))
                await send(ws, "media.frame.meta", seq=18, display=7)
                await send(ws, "ax.elements", **payload(FIELD, table="t2", seq=18))
                for _ in range(200):
                    if s.elements.latest is not None and s.elements.latest.table == "t2" and s.ring.newest().seq >= 18:
                        break
                    await asyncio.sleep(0.01)
            return await super().decide(questions, images=images, text=text)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s

    def watch_done(s):
        orig_emit = s.emit

        async def emit(kind, **data):
            if kind == "task.updated" and data.get("state") in ("done", "failed", "stopped", "cancelled"):
                final_state["state"] = data.get("state")
                final_state["focus_moved_serial"] = getattr(s, "focus_moved_serial", None)
                final_state["sent_cmd_id"] = getattr(s, "sent_cmd_id", None)
                final_state["typed_in_task"] = getattr(getattr(s, "active_brain", None), "gate", None)
            return await orig_emit(kind, **data)

        s.emit = emit

    orig_brain = SessionBrain._dispatch
    typed_after_abort = {}

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_brain(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted") and self._promoted_aborted:
            typed_after_abort["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    ran, sent, _, _, planner = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "replanned"\n'],
            on_command=capture,
            on_ready=watch_done,
            custom_decider=TableMutatingDecider({"risk": 0, "step_done": 1.0}),
        )
    )
    assert not element_type_sent(sent, 1)
    assert len(planner.calls) == 2
    assert final_state["state"] == "done"
    # Aborted typing never went out: focus_moved_serial stayed at the click (1)
    # and gate.typed_in_task was restored to False.
    assert final_state["focus_moved_serial"] == 1
    assert typed_after_abort["typed_in_task"] is False


def test_late_held_key_during_assessment_aborts_promoted_type(monkeypatch):
    holder = {}

    class HoldInjectingDecider(FakeDecider):
        async def decide(self, questions, *, images=None, text=None):
            if any(q.name == "risk" for q in questions) and text and 'type "a"' in text:
                ws, s = holder["ws"], holder["s"]
                await send(ws, "client.state", held=["cmd"], frontmost_app="FixtureApp")
                for _ in range(200):
                    if s.state.get("held") == ["cmd"]:
                        break
                    await asyncio.sleep(0.01)
            return await super().decide(questions, images=images, text=text)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s

    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "a"\ndone "filled"\n', 'done "replanned"\n'],
            on_command=capture,
            custom_decider=HoldInjectingDecider({"risk": 0, "step_done": 1.0}),
        )
    )
    assert not element_type_sent(sent, 1, text="a")


def test_table_change_during_keys_elsewhere_aborts_before_wire_send(monkeypatch):
    holder = {}
    orig_keys_elsewhere = SessionBrain.keys_elsewhere

    async def swap_during_keys_elsewhere(self, cmd):
        res = await orig_keys_elsewhere(self, cmd)
        if not res and cmd.verb == "el_type" and cmd.args.get("promoted"):
            ws, s = holder["ws"], holder["s"]
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)
            await send(ws, "ax.elements", **payload(FIELD, table="t2", seq=18))
            for _ in range(200):
                if s.elements.latest is not None and s.elements.latest.table == "t2" and s.ring.newest().seq >= 18:
                    break
                await asyncio.sleep(0.01)
        return res

    monkeypatch.setattr(SessionBrain, "keys_elsewhere", swap_during_keys_elsewhere)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s
        if c["line"] == "click 44 18":
            await send(ws, "client.state", **_drive_state(front="FixtureApp", after_cmd=c["cmd_id"]))
            await _wait_state(s, c["cmd_id"])

    ran, sent, _, _, planner = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "replanned"\n'],
            mode="background",
            states=[_drive_state(front="FixtureApp")],
            on_command=capture,
        )
    )
    assert not type_lines(sent)
    assert len(planner.calls) == 2


def test_secure_focus_arriving_during_keys_elsewhere_aborts_before_wire_send(monkeypatch):
    holder = {}
    orig_keys_elsewhere = SessionBrain.keys_elsewhere

    async def secure_during_keys_elsewhere(self, cmd):
        res = await orig_keys_elsewhere(self, cmd)
        if not res and cmd.verb == "el_type" and cmd.args.get("promoted"):
            ws, s = holder["ws"], holder["s"]
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)
            await send(
                ws,
                "client.state",
                **_drive_state(
                    front="FixtureApp",
                    after_cmd=holder["click_id"],
                    focus={"role": "AXSecureTextField", "title": "Password"},
                ),
            )
            for _ in range(200):
                ax = s.state.get("ax_focus")
                if isinstance(ax, dict) and ax.get("role") == "AXSecureTextField" and s.ring.newest().seq >= 18:
                    break
                await asyncio.sleep(0.01)
        return res

    monkeypatch.setattr(SessionBrain, "keys_elsewhere", secure_during_keys_elsewhere)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s
        if c["line"] == "click 44 18":
            holder["click_id"] = c["cmd_id"]
            await send(ws, "client.state", **_drive_state(front="FixtureApp", after_cmd=c["cmd_id"]))
            await _wait_state(s, c["cmd_id"])

    ran, sent, _, _, planner = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "secret"\ndone "filled"\n', 'done "replanned"\n'],
            mode="background",
            states=[_drive_state(front="FixtureApp")],
            on_command=capture,
        )
    )
    assert not type_lines(sent)
    assert len(planner.calls) == 2


def test_table_change_before_secure_field_retry_aborts_confirmed_resend(monkeypatch):
    holder = {}

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s

    def reply(c):
        if c["line"] == 'type #1 "Caption"' and not c.get("confirmed"):
            # Client refuses with secure_field; simultaneously replace table t1 -> t2
            # before the confirmed retry can be dispatched.
            async def swap():
                ws = holder["ws"]
                await ws.send(make_frame(18, color="gray"))
                await send(ws, "media.frame.meta", seq=18, display=7)
                await send(ws, "ax.elements", **payload(FIELD, table="t2", seq=18))

            asyncio.create_task(swap())
            return {"ok": False, "error": "secure_field"}
        return None

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "replanned"\n'],
            on_command=capture,
            reply=reply,
            approve=lambda _: True,
        )
    )
    assert asked
    # Only the initial unconfirmed attempt was sent; the confirmed stale t1
    # retry must never be dispatched after t2 arrived.
    confirmed_sends = [c for c in sent if c["line"] == 'type #1 "Caption"' and c.get("confirmed")]
    assert confirmed_sends == []


def test_escalate_promoted_preserves_empties_bin_floor(monkeypatch):
    empty_field = dict(n=1, role="AXTextArea", title="Empty", x=4, y=10, w=80, h=16)
    trash_label = dict(n=2, role="AXStaticText", title="Trash", x=4, y=34, w=80, h=16)
    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [empty_field, trash_label],
            'click 44 18\ntype "now"\ndone "done"\n',
            approve=lambda summary: "click" in summary,
        )
    )
    assert any(s.startswith('type #1 "now"') for s in asked), asked
    assert not element_type_sent(sent, 1, text="now")


def test_ordinary_confirmation_does_not_bypass_late_secure_focus(monkeypatch):
    holder = {}
    orig_keys_elsewhere = SessionBrain.keys_elsewhere

    async def late_secure(self, cmd):
        res = await orig_keys_elsewhere(self, cmd)
        if not res and cmd.verb == "el_type" and cmd.args.get("promoted"):
            ws, s = holder["ws"], holder["s"]
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)
            await send(
                ws,
                "client.state",
                **_drive_state(
                    front="FixtureApp",
                    after_cmd=holder["click_id"],
                    focus={"role": "AXSecureTextField", "title": "Password"},
                ),
            )
            for _ in range(200):
                ax = s.state.get("ax_focus")
                if isinstance(ax, dict) and ax.get("role") == "AXSecureTextField" and s.ring.newest().seq >= 18:
                    break
                await asyncio.sleep(0.01)
        return res

    monkeypatch.setattr(SessionBrain, "keys_elsewhere", late_secure)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s
        if c["line"] == "click 44 18":
            holder["click_id"] = c["cmd_id"]
            await send(ws, "client.state", **_drive_state(front="FixtureApp", after_cmd=c["cmd_id"]))
            await _wait_state(s, c["cmd_id"])

    ran, sent, asked, _, planner = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "replanned"\n'],
            mode="background",
            risk=4,
            states=[_drive_state(front="FixtureApp")],
            on_command=capture,
            approve=lambda _: True,
        )
    )
    assert any(s.startswith('type #1 "Caption"') for s in asked), asked
    assert not type_lines(sent)
    assert len(planner.calls) == 2


@pytest.mark.parametrize("text", ["secret phrase", "secret"], ids=["spaced", "one_word"])
def test_delayed_075s_secure_focus_report_blocks_promotion(monkeypatch, text):
    # Matches the Mac client's 0.5 s async read + next-tick publish timing (~0.75 s).
    async def after_click_ack(ws, s, c):
        if c["line"] == "click 44 18":

            async def deliver():
                await asyncio.sleep(0.75)
                await send(
                    ws,
                    "client.state",
                    **_drive_state(
                        after_cmd=c["cmd_id"],
                        focus={"role": "AXSecureTextField", "title": "Password"},
                    ),
                )

            asyncio.create_task(deliver())

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            f'click 44 18\ntype "{text}"\ndone "done"\n',
            mode="background",
            states=[_drive_state(focus={"role": "AXTextField", "title": "Caption"})],
            after_ack=after_click_ack,
            approve=lambda _: False,
        )
    )
    assert asked
    assert not type_lines(sent)


def test_missing_bundle_secure_focus_report_blocks_promotion(monkeypatch):
    # With focus.bundle capability but missing bundle/keys_bundle on the report,
    # a post-click password report still fails closed and blocks promotion.
    async def after_click_ack(ws, s, c):
        if c["line"] == "click 44 18":
            s.capabilities = set(getattr(s, "capabilities", ())) | {"focus.bundle"}

            async def deliver():
                await asyncio.sleep(0.05)
                await send(
                    ws,
                    "client.state",
                    held=[],
                    frontmost_app="FixtureApp",
                    pointer={"x": 10, "y": 10},
                    ax_focus={"role": "AXSecureTextField", "title": "Password", "after_cmd": c["cmd_id"]},
                )

            asyncio.create_task(deliver())

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "secret"\ndone "done"\n',
            mode="background",
            states=[_drive_state(focus={"role": "AXTextField", "title": "Caption"})],
            after_ack=after_click_ack,
            approve=lambda _: False,
        )
    )
    assert asked
    assert not type_lines(sent)


def test_unresolved_post_click_focus_stays_bare(monkeypatch):
    # When the client reports ax_focus before the click and never sends a
    # post-click update, promotion stays conservative (bare `type`).
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            'click 44 18\ntype "Caption"\ndone "filled"\n',
            states=[
                dict(
                    held=[],
                    frontmost_app="FixtureApp",
                    pointer={"x": 10, "y": 10},
                    ax_focus={"role": "AXTextField", "title": "Caption"},
                )
            ],
        )
    )
    assert type_lines(sent) == ['type "Caption"']


def test_centre_rounding_adjacent_button_prevents_promotion(monkeypatch):
    # Field at x=4, w=79 has integer centre x=43, but a float AX frame mapping
    # to the same rect can have its centre at x=44 where the Delete button starts.
    field = dict(n=1, role="AXTextField", title="Caption", x=4, y=10, w=79, h=16)
    btn = dict(n=2, role="AXButton", title="Delete", x=44, y=10, w=20, h=16)
    ran, sent, _, _, _ = asyncio.run(replay(monkeypatch, [field, btn], 'click 10 18\ntype "Caption"\ndone "filled"\n'))
    assert type_lines(sent) == ['type "Caption"']


def test_resized_frame_before_replacement_table_aborts_promoted_type(monkeypatch):
    holder = {}

    class FrameResizingDecider(FakeDecider):
        async def decide(self, questions, *, images=None, text=None):
            if any(q.name == "risk" for q in questions) and text and 'type "Caption"' in text:
                ws, s = holder["ws"], holder["s"]
                await ws.send(make_frame(18, color="gray", size=(256, 192)))
                await send(ws, "media.frame.meta", seq=18, display=7)
                for _ in range(200):
                    newest = s.ring.newest()
                    if newest is not None and newest.seq >= 18 and newest.width == 256:
                        break
                    await asyncio.sleep(0.01)
            return await super().decide(questions, images=images, text=text)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s

    ran, sent, _, _, planner = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "replanned"\n'],
            on_command=capture,
            custom_decider=FrameResizingDecider({"risk": 0, "step_done": 1.0}),
        )
    )
    assert not element_type_sent(sent, 1)
    assert len(planner.calls) == 2


def test_late_held_cmd_paste_abort_restores_typed_unknown(monkeypatch):
    holder = {}
    gate_after_abort = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted") and self._promoted_aborted:
            gate_after_abort["typed_unknown"] = getattr(self.gate, "typed_unknown", None)
            gate_after_abort["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    class CmdInjectingDecider(FakeDecider):
        async def decide(self, questions, *, images=None, text=None):
            if any(q.name == "risk" for q in questions) and text and 'type "v"' in text:
                ws, s = holder["ws"], holder["s"]
                await ws.send(make_frame(18, color="gray"))
                await send(ws, "media.frame.meta", seq=18, display=7)
                await send(ws, "client.state", held=["cmd"], frontmost_app="FixtureApp")
                for _ in range(200):
                    if s.state.get("held") == ["cmd"] and s.ring.newest().seq >= 18:
                        break
                    await asyncio.sleep(0.01)
            return await super().decide(questions, images=images, text=text)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s

    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "v"\ndone "filled"\n', 'done "replanned"\n'],
            on_command=capture,
            custom_decider=CmdInjectingDecider({"risk": 0, "step_done": 1.0}),
        )
    )
    assert not element_type_sent(sent, 1, text="v")
    assert gate_after_abort["typed_unknown"] is False
    assert gate_after_abort["typed_in_task"] is False


def test_frame_hold_refusal_restores_gate_and_focus_serial(monkeypatch):
    holder = {}
    observed = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted"):
            observed["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
            observed["typed_line"] = getattr(self.gate, "typed_line", None)
            observed["focus_moved_serial"] = getattr(self.executor.s, "focus_moved_serial", None)
            # Release the frame hold so turn 2 finishes cleanly.
            ws = holder["ws"]
            await send(ws, "client.state", held=[], frontmost_app="FixtureApp", frames_held=None)
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    class HoldDecider(FakeDecider):
        async def decide(self, questions, *, images=None, text=None):
            if any(q.name == "risk" for q in questions) and text and 'type "Caption"' in text:
                ws, s = holder["ws"], holder["s"]
                await send(ws, "client.state", held=[], frontmost_app="FixtureApp", frames_held="window unavailable")
                for _ in range(200):
                    if s.state.get("frames_held"):
                        break
                    await asyncio.sleep(0.01)
            return await super().decide(questions, images=images, text=text)

    async def capture(ws, s, c):
        holder["ws"], holder["s"] = ws, s

    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "recovered"\n'],
            on_command=capture,
            custom_decider=HoldDecider({"risk": 0, "step_done": 1.0}),
        )
    )
    assert not element_type_sent(sent, 1)
    assert observed["typed_in_task"] is False
    assert observed["typed_line"] == ""
    assert observed["focus_moved_serial"] == 1


def test_stale_keys_bundle_cleared_before_post_click_secure_focus_report(monkeypatch):
    """A stale keys_bundle from an earlier client.state must not hide a later
    secure-focus report whose client.state omits keys_bundle."""

    async def on_command(ws, s, c):
        if c["line"] == "click 44 18":
            await send(
                ws,
                "client.state",
                held=[],
                frontmost_app="FixtureApp",
                ax_focus={
                    "role": "AXSecureTextField",
                    "bundle": "com.adobe.LightroomClassicCC7",
                    "after_cmd": c["cmd_id"],
                },
            )
            await _wait_state(s, c["cmd_id"])

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "SecretPass"\ndone "filled"\n'],
            states=({"held": [], "frontmost_app": "FixtureApp", "keys_bundle": "com.old.StaleApp"},),
            after_ack=on_command,
            approve=lambda _summary: False,
        )
    )
    assert asked, "expected secure-field confirmation when keys_bundle was omitted after an earlier stale keys_bundle"
    assert not element_type_sent(sent, 1, "SecretPass")
    assert 'type "SecretPass"' not in ran


def test_ordinary_confirmation_does_not_set_wire_confirmed_and_still_asks_on_secure_field(monkeypatch):
    """Ordinary risk approval on promoted typing must not set wire confirmed=True,
    so the Mac client still runs mayBeSecure and triggers a secure_field retry."""
    wire_cmds = []

    def reply(c):
        if c["line"] == 'type #1 "Caption"':
            wire_cmds.append(dict(c))
            if len(wire_cmds) == 1:
                return {"ok": False, "error": "secure_field: subrole changed"}
        return None

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n'],
            reply=reply,
            risk=4,
            approve=lambda _summary: True,
        )
    )
    assert len(wire_cmds) == 2
    assert not wire_cmds[0].get("confirmed"), "ordinary risk confirmation must not send wire confirmed=True"
    assert wire_cmds[1].get("confirmed") is True, "explicit secure_field retry must send wire confirmed=True"
    type_asks = [a for a in asked if a.startswith('type #1 "Caption"')]
    assert len(type_asks) == 2
    assert "credentials" in type_asks[1]


def test_declined_secure_field_retry_does_not_advance_focus_moved_serial(monkeypatch):
    """Declining a secure_field retry allocates a retry cmd_id without sending it;
    focus_moved_serial must not advance to the unsent retry so reports for the
    last sent command remain valid."""
    observed = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted"):
            s = self.executor.s
            observed["focus_moved_serial"] = getattr(s, "focus_moved_serial", None)
            observed["sent_cmd_id"] = getattr(s, "sent_cmd_id", None)
            observed["cmd_id"] = getattr(s, "cmd_id", None)
            s.state["ax_focus"] = {"role": "AXSecureTextField", "after_cmd": s.sent_cmd_id}
            observed["secure_after_sent_recognized"] = self._reported_secure_focus() is not None
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    def reply(c):
        if c["line"] == 'type #1 "Secret"':
            return {"ok": False, "error": "secure_field: password"}
        return None

    asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Secret"\ndone "filled"\n'],
            reply=reply,
            approve=lambda _summary: False,
        )
    )
    assert observed["sent_cmd_id"] == "c_000000000002"
    assert observed["cmd_id"] == "c_000000000003"
    assert observed["focus_moved_serial"] <= 2
    assert observed["secure_after_sent_recognized"] is True


def test_click_at_adjacent_field_boundary_stays_bare_type(monkeypatch):
    """A click on the exact boundary pixel shared with an adjacent field stays
    bare type because display-to-shot rounding can target the neighbor."""
    left = {"role": "AXTextField", "name": "Left", "x": 10, "y": 10, "w": 71, "h": 16}
    right = {"role": "AXTextField", "name": "Right", "x": 81, "y": 10, "w": 70, "h": 16}
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [left, right], ['click 81 18\ntype "Caption"\ndone "filled"\n'])
    )
    assert not element_type_sent(sent, 2)
    assert type_lines(sent) == ['type "Caption"']


def test_button_within_element_check_tolerance_of_centre_blocks_promotion(monkeypatch):
    """A button 2px from a field's centre (reachable under ElementCheck.tolerance=1pt)
    prevents promotion so fallback centre-clicking cannot hit the button."""
    field = {"role": "AXTextField", "name": "Caption", "x": 4, "y": 10, "w": 79, "h": 16}  # cx=43
    delete_btn = {"role": "AXButton", "name": "Delete", "x": 45, "y": 14, "w": 12, "h": 10}
    ran, sent, _, _, _ = asyncio.run(
        replay(monkeypatch, [field, delete_btn], ['click 15 18\ntype "Caption"\ndone "filled"\n'])
    )
    assert not element_type_sent(sent, 1)
    assert type_lines(sent) == ['type "Caption"']


def test_paste_with_early_secure_focus_report_still_asks_after_settled_update(monkeypatch):
    """A paste must not bypass credential confirmation when a password-field
    report arrives before FOCUS_REPORT_LAG_S and settles later."""
    monkeypatch.setattr("freefall.server.dispatch.FOCUS_REPORT_LAG_S", 0.25)

    async def after_click_ack(ws, s, c):
        if c["line"] != "click 44 18":
            return
        secure = _drive_state(
            after_cmd=c["cmd_id"],
            focus={"role": "AXSecureTextField", "title": "Password"},
        )
        await send(ws, "client.state", **secure)

        async def settled():
            await asyncio.sleep(0.35)
            await send(ws, "client.state", **secure)

        asyncio.create_task(settled())

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ["click 44 18\n", 'press cmd+v\ndone "pasted"\n'],
            states=[_drive_state(focus={"role": "AXTextField", "title": "Caption"})],
            after_ack=after_click_ack,
            approve=lambda _: False,
            step_done=0.0,
            cfg={"app_response_timeout_s": 0.05},
        )
    )
    assert any(a.startswith("press cmd+v") and "credentials" in a for a in asked), asked
    assert "press cmd+v" not in ran
    assert not any(c["line"] == "press cmd+v" for c in sent)


def test_truncated_table_rejects_promotion(monkeypatch):
    # 150 kept elements plus a 151st Delete button over the field's centre:
    # the cap drops the button, so the incomplete table cannot prove the
    # fallback centre-click safe.
    fillers = [dict(n=i, role="AXStaticText", title="Far", x=90, y=80, w=4, h=4) for i in range(2, 151)]
    dropped_button = dict(n=151, role="AXButton", title="Delete", x=38, y=12, w=12, h=12)
    ran, sent, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD, *fillers, dropped_button],
            'click 10 18\ntype "Caption"\ndone "filled"\n',
            cfg={"app_response_timeout_s": 0.05},
        )
    )
    assert type_lines(sent) == ['type "Caption"']


def test_retina_display_scale_expands_centre_overlap_margin(monkeypatch):
    # A button 4px from the field's centre is outside the unscaled margin.
    # At 2x (128x96 screenshot pixels over a 64x48pt region) the margin grows
    # past +-2px to 4px, catching the button.
    button = dict(n=2, role="AXButton", title="Delete", x=48, y=12, w=16, h=16)
    script = 'click 10 18\ntype "Caption"\ndone "filled"\n'
    _, sent_1x, _, _, _ = asyncio.run(
        replay(monkeypatch, [FIELD, button], script, cfg={"app_response_timeout_s": 0.05})
    )
    assert len(element_type_sent(sent_1x, 1)) == 1
    _, sent_2x, _, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD, button],
            script,
            frame_meta={"region": [0, 0, 64, 48]},
            cfg={"app_response_timeout_s": 0.05},
        )
    )
    assert type_lines(sent_2x) == ['type "Caption"']


def test_two_turn_delete_refuses_early_done_while_deferred_lines_wait(monkeypatch):
    delete = dict(n=2, role="AXButton", title="Delete", x=90, y=10, w=30, h=16)
    sent_frame = []

    async def after_click_ack(ws, s, c):
        if c["line"] == "click 44 18" and not sent_frame:
            sent_frame.append(True)
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)
            for _ in range(200):
                newest = s.ring.newest()
                if newest is not None and newest.seq >= 18:
                    break
                await asyncio.sleep(0.01)

    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD, delete],
            ["click 44 18\n", 'click 44 18\ntype "x"\npress #2\ndone "deleted"\n'],
            task="Delete the caption",
            step_done=0.96,
            after_ack=after_click_ack,
            approve=lambda summary: not summary.startswith("press #2"),
            cfg={"app_response_timeout_s": 0.05},
        )
    )
    assert any(s.startswith("press #2") for s in asked), asked
    assert not any(c["line"] == "press #2" for c in sent)


def test_floor_refusal_restores_unsent_text_so_tab_close_runs(monkeypatch):
    def reply(c):
        if c["line"] == 'type #1 "Caption"':
            return {"ok": False, "error": "element_disabled"}
        return None

    async def after_ack(ws, s, c):
        if c["line"] == "press cmd+w":
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)

    safari = {
        "held": [],
        "frontmost_app": "Safari",
        "frontmost_bundle": "com.apple.Safari",
        "pointer": {"x": 10, "y": 10},
    }
    ran, sent, asked, _, _ = asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\n', 'press cmd+w\ndone "closed"\n'],
            task="Close the tab",
            states=[safari],
            reply=reply,
            after_ack=after_ack,
            cfg={"gate_profile": "floor", "app_response_timeout_s": 0.05},
        )
    )
    assert 'type #1 "Caption"' in ran
    assert asked == []
    assert "press cmd+w" in ran


def test_stale_target_refusal_preserves_gate_typed_state(monkeypatch):
    observed = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted"):
            observed["typed_line"] = getattr(self.gate, "typed_line", None)
            observed["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
            observed["_floor_unsent"] = getattr(self.gate, "_floor_unsent", None)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    def reply(c):
        if c["line"] == 'type #1 "Caption"':
            return {"ok": False, "error": "stale_target"}
        return None

    async def after_type_ack(ws, s, c):
        if c["line"] == 'type #1 "Caption"':
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)

    asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\n', 'done "stopped"\n'],
            reply=reply,
            after_ack=after_type_ack,
            cfg={"gate_profile": "floor", "app_response_timeout_s": 0.05},
        )
    )
    assert observed["typed_line"] == "Caption"
    assert observed["typed_in_task"] is True
    assert observed["_floor_unsent"] is True


def test_stale_target_refusal_with_frame_hold_still_preserves_gate_typed_state(monkeypatch):
    """A client `stale_target` reply must keep typed gate state even if a frame
    hold arrives after dispatch (making generic `posted_nothing()` True)."""
    observed = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted"):
            observed["typed_line"] = getattr(self.gate, "typed_line", None)
            observed["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
            observed["_floor_unsent"] = getattr(self.gate, "_floor_unsent", None)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    async def on_command(ws, s, c):
        if c["line"] == 'type #1 "Caption"':
            s.frame_held = ("Private mode window minimized", time.monotonic())

    def reply(c):
        if c["line"] == 'type #1 "Caption"':
            return {"ok": False, "error": "stale_target"}
        return None

    async def after_type_ack(ws, s, c):
        if c["line"] == 'type #1 "Caption"':
            s.frame_held = None
            await ws.send(make_frame(18, color="gray"))
            await send(ws, "media.frame.meta", seq=18, display=7)

    asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\n', 'done "stopped"\n'],
            on_command=on_command,
            reply=reply,
            after_ack=after_type_ack,
            cfg={"gate_profile": "floor", "app_response_timeout_s": 0.05},
        )
    )
    assert observed["typed_line"] == "Caption"
    assert observed["typed_in_task"] is True
    assert observed["_floor_unsent"] is True


def test_deferred_turn_preserves_prior_confirmed_send_early_done_exception():
    """`_deferred_pending` blocks early completion before a confirmed risky step
    runs, but preserves the existing exception once a confirmed send already
    ran so a deferred repeat turn does not send twice."""
    from freefall.brain import table_proof
    from freefall.brain.loop import RISKY_STEP_PENDING, Brain

    brain = Brain.__new__(Brain)
    brain.task = "Send the reply"
    brain.gate = SimpleNamespace(confirmations=True)
    brain._held_confirm = False
    brain._deferred_pending = True
    brain._compose_still_open = lambda task: None
    rec = table_proof.record_for(brain)
    # Before any confirmed risky step ran: deferred lines must block early done.
    assert brain._risky_step_pending() == RISKY_STEP_PENDING
    # Once a confirmed send already ran: early done is no longer blocked.
    rec.lines.append(SimpleNamespace(verb="el_press", element={"title": "Send"}, ok=True, asked=True))
    assert brain._risky_step_pending() is None


@pytest.mark.parametrize("client_error", ["element_disabled", "off_target_element", "read_only_field"])
def test_definitive_client_refusal_restores_gate_typed_state(monkeypatch, client_error):
    """Definitive pre-typing client refusals on promoted typing must roll back
    typed_line, typed_in_task, and typed_unknown."""
    observed = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted"):
            observed["typed_line"] = getattr(self.gate, "typed_line", None)
            observed["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
            observed["typed_unknown"] = getattr(self.gate, "typed_unknown", None)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    def reply(c):
        if c["line"] == 'type #1 "Caption"':
            return {"ok": False, "error": client_error}
        return None

    asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "stopped"\n'],
            reply=reply,
        )
    )
    assert observed["typed_line"] == ""
    assert observed["typed_in_task"] is False
    assert observed["typed_unknown"] is False


@pytest.mark.parametrize("client_error", ["no acknowledgement from client", "stale_target"])
def test_ambiguous_client_error_preserves_gate_typed_state(monkeypatch, client_error):
    """Ambiguous errors where text may have been posted must preserve gate typed state."""
    observed = {}
    orig_dispatch = SessionBrain._dispatch

    async def spy_dispatch(self, cmd, timing, frame, assessment=None, plan=None):
        res = await orig_dispatch(self, cmd, timing, frame, assessment, plan)
        if cmd.args.get("promoted"):
            observed["typed_line"] = getattr(self.gate, "typed_line", None)
            observed["typed_in_task"] = getattr(self.gate, "typed_in_task", None)
        return res

    monkeypatch.setattr(SessionBrain, "_dispatch", spy_dispatch)

    def reply(c):
        if c["line"] == 'type #1 "Caption"':
            return {"ok": False, "error": client_error}
        return None

    asyncio.run(
        replay(
            monkeypatch,
            [FIELD],
            ['click 44 18\ntype "Caption"\ndone "filled"\n', 'done "stopped"\n'],
            reply=reply,
        )
    )
    assert observed["typed_line"] == "Caption"
    assert observed["typed_in_task"] is True
