"""A trailing comment cut from a line stays in the gate's risk question.

The parser cuts `# ...` and `// ...` from a line so the client gets only the
command (test_comment_not_sent.py). The comment still says what the model
means the line to do, so the risk question shows it after the line:
`click 100 200 # the Delete account button` is asked about as written, and
the client is sent `click 100 200`. Offline: a made-up decider, no app.
"""

import asyncio

import pytest

from freefall.commands import grid_to_frame, parse_line
from freefall.decide.fake import FakeDecider
from freefall.safety.gate import SafetyGate

from brain_host import as_brain_host
from test_elements import FIELD, SEND, table


@pytest.fixture(autouse=True)
def _mac_brain(monkeypatch):
    as_brain_host(monkeypatch, "macos")


def asked(cmd, task="Task: tidy"):
    """The first line of the risk question the decider was asked."""
    d = FakeDecider()
    asyncio.run(SafetyGate(d, platform="macos").check(cmd, None, task))
    assert d.calls, "the decider was not asked"
    return d.calls[0]["text"].split("\n")[0]


def risk_line(cmd, targets=()):
    """The first line of the risk question for `cmd`, also for a line a rule
    decides before any decider is asked (`press cmd+return`)."""
    _, action, _ = SafetyGate(FakeDecider(), platform="macos")._risk_text(cmd, "Task: tidy", "", targets)
    return action.split("\n")[0]


def test_a_click_is_asked_about_with_its_comment_and_sent_without_it():
    cmd = parse_line("click 100 200 # the Delete account button")
    assert cmd.raw == "click 100 200" and cmd.comment == "# the Delete account button"
    assert asked(cmd) == "Proposed action: click 100 200 # the Delete account button"


def test_a_key_line_keeps_its_comment_in_the_risk_question():
    cmd = parse_line("press cmd+return // send it")
    assert cmd.raw == "press cmd+return" and cmd.comment == "// send it"
    assert risk_line(cmd) == "Proposed action: press cmd+return // send it"


def test_an_element_line_keeps_its_comment_in_the_risk_question():
    cmd = parse_line("press #3 # the Send button", elements=table(FIELD, SEND))
    assert cmd.raw == "press #3" and cmd.verb == "el_press"
    assert asked(cmd) == "Proposed action: press #3 # the Send button"


def test_a_line_with_no_comment_is_asked_about_as_before():
    cmd = parse_line("click 100 200")
    assert cmd.comment is None
    assert asked(cmd) == "Proposed action: click 100 200"


def test_the_comment_survives_the_grid_and_the_two_word_click():
    cmd = grid_to_frame(parse_line("click 500 500 # Delete"), 200, 100)
    assert cmd.raw == "click 100 50 left" and cmd.comment == "# Delete"
    assert risk_line(cmd) == "Proposed action: click 100 50 left # Delete"
    two = parse_line("double click 10 20 // open it")
    assert two.raw == "double 10 20" and two.source == "double click 10 20" and two.comment == "// open it"
    assert risk_line(two) == "Proposed action: double 10 20 // open it"
