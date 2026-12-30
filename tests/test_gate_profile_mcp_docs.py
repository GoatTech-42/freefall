"""Public #3611: agent use over MCP in Drive, confirmations off in the app.

Six of seven agent tasks stopped on "always asks: no element names what this
click lands on", and the app's confirmation switch did not change it. These
tests pin what the switch does and does not reach (no ask changes here), verify
that runtime stop notes stay free of `gate_profile` / `config.toml` hints, and
check the MCP and safety documentation for the unnamed-click ask.

Offline: fake or no decider, no model, no key, no OS input.
"""

from __future__ import annotations

import asyncio
import re
from pathlib import Path
from types import SimpleNamespace

import pytest

from freefall.brain.loop import UNNAMED_POINT
from freefall.commands import parse_line
from freefall.config import Config
from freefall.decide.fake import FakeDecider
from freefall.safety.gate import SafetyGate
from freefall.server.dispatch import WireGate, refusal_reason

ROOT = Path(__file__).resolve().parent.parent
BENIGN = "Open the Downloads folder in Finder"
ASK = f"always asks: {UNNAMED_POINT}"


async def _ask_once(*, confirmations, profile="main", blind=UNNAMED_POINT, decider=None, answer=False):
    """One live line through assess and finalize; returns the verdict and
    the confirmations the gate put to the user."""
    asked = []

    async def confirm(cmd, v):
        asked.append(v.reason)
        return answer

    gate = SafetyGate(
        decider, live=True, confirm=confirm, confirmations=confirmations, platform="macos", profile=profile
    )
    cmd = parse_line("click 40 40")
    v = await gate.assess(cmd, None, f"Task: {BENIGN}", blind=blind, request=BENIGN)
    return await gate.finalize(cmd, v), asked


# ------------------------------------------------ step 1: the switch vs the gate
@pytest.mark.parametrize("confirmations", [True, False])
def test_the_unnamed_point_ask_is_forced_whatever_the_switch(confirmations):
    """What the gate reads: the brain's `blind` reason for a whole-screen
    pixel click no table element names. It asks as a forced ask, so the
    confirmations switch (SafetyGate.confirmations) never turns it into an
    allow; unanswered, it is denied "(not confirmed)" and the task stops."""
    v, asked = asyncio.run(_ask_once(confirmations=confirmations))
    assert asked == [ASK]
    assert v.action == "deny" and v.reason == f"{ASK} (not confirmed)"


def test_the_switch_turns_an_unforced_ask_into_an_allow():
    """What the switch controls: an ask that is not forced (here the risk
    score at its top level) runs unasked with confirmations off."""
    v, asked = asyncio.run(_ask_once(confirmations=False, blind="", decider=FakeDecider({"risk": 4})))
    assert asked == [] and v.action == "allow" and v.reason.endswith("(confirmations off)")
    on, asked_on = asyncio.run(_ask_once(confirmations=True, blind="", decider=FakeDecider({"risk": 4})))
    assert len(asked_on) == 1 and on.action == "deny"


def test_the_app_switch_reaches_the_gate_as_confirmations():
    """The app's switch is session.create `confirmations: false` (owner app
    only); the session's gate takes it as SafetyGate.confirmations."""
    session = SimpleNamespace(
        cfg=Config(), mode="drive", confirmations=False, platform="macos", held=set(), typed_line=None
    )
    assert WireGate(session, None).confirmations is False
    session.confirmations = True
    assert WireGate(session, None).confirmations is True


def test_the_floor_profile_runs_the_same_click_unasked():
    """gate_profile = "floor": the same click in a task that sends, deletes,
    buys, pays or signs in nothing runs without asking."""
    v, asked = asyncio.run(_ask_once(confirmations=True, profile="floor"))
    assert asked == [] and v.action == "allow"


# ----------------------------- no runtime self-downgrade hints in stop notes
@pytest.mark.parametrize("line", ["click 40 40", "drag 1234 1234 1234 1234"])
def test_unnamed_point_refusal_reason_has_no_gate_profile_hint(line):
    """refusal_reason() on an unconfirmed unnamed-point ask must never
    advertise gate_profile or config.toml at runtime."""
    note = refusal_reason(parse_line(line), None, f"{ASK} (not confirmed)")
    assert note == f"{line} did not run: it needed your confirmation and was not confirmed ({ASK}). Nothing was sent"
    assert "gate_profile" not in note.lower()
    assert "config.toml" not in note.lower()


# ------------------------------------------------------------------------ docs
def test_the_mcp_docs_have_an_agent_section_naming_the_setting():
    mcp_doc = ROOT / "docs" / "mcp.md"
    if not mcp_doc.is_file():
        pytest.skip("dev docs are not present in this tree")
    text = mcp_doc.read_text(encoding="utf-8")
    m = re.search(r"^## Agents and the unnamed-click ask\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    assert m, "mcp.md: no agent/MCP section"
    body = m.group(1)
    for want in (UNNAMED_POINT, 'gate_profile = "floor"', "~/.config/freefall/config.toml", "confirmations"):
        assert want in body, want
    assert "not an instruction for an agent" in body
    assert "does not edit `config.toml`" in body
    assert "stop note" not in text.lower()
    assert "User setting: gate_profile" not in text


def test_the_safety_docs_link_to_mcp_unnamed_click_section():
    safety_doc = ROOT / "docs" / "safety.md"
    if not safety_doc.is_file():
        pytest.skip("dev docs are not present in this tree")
    text = safety_doc.read_text(encoding="utf-8")
    assert "[Agents and the unnamed-click ask](mcp.md#agents-and-the-unnamed-click-ask)" in text
    assert "stop note" not in text.lower()
