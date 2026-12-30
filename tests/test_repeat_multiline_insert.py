"""A multiline insert that succeeded is not typed again by the next turn.

Reported in public #3658: a planner wrote the same multiline `type`
line on two consecutive turns, both were confirmed and both ran, so the text
was in the document twice. The turn repeat guard lets the second copy run
(only a third is skipped), and `_repeats_typing` leaves typing with a line
break alone, since an installer's `y` then Return is progress. Real multiline
text (text on both sides of a line break) is the case here: the same insert
at the start of the next turn is skipped, unless something ran in between.
"""

import asyncio

import pytest

from freefall.commands import Command
from freefall.act.executor import ExecResult
from test_brain import _live, _screen_moves_after_each_action

INSERT = 'type "First change\\nSecond change"\n'
TEXT = "First change\nSecond change"


def _typed(backend):
    return "".join(e.text for e in backend.posted if e.kind == "unicode")


@pytest.mark.parametrize(
    "text, multiline",
    [
        ("a\nb", True),
        ("a\rb", True),
        ("a\r\nb", True),
        ("one\n\ntwo\n", True),
        ("y\n", False),
        ("\ny", False),
        ("y\r", False),
        ("  y \n ", False),
        ("plain", False),
        ("a\tb", False),
        ("", False),
    ],
)
def test_multiline_means_text_on_both_sides_of_a_line_break(text, multiline):
    from freefall.brain.loop import is_multiline_insert

    assert is_multiline_insert(text) is multiline


def test_the_same_multiline_insert_on_the_next_turn_is_skipped():
    brain, provider, backend, _ = _live([INSERT, INSERT + 'done "inserted"\n'], max_turns=2)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("append the release notes once"))
    assert _typed(backend) == TEXT
    skipped = [line for line in brain.confirmed if "already typed" in line]
    assert len(skipped) == 1 and "First change" not in skipped[0]


def test_the_skipped_insert_is_told_to_the_planner():
    brain, provider, backend, _ = _live([INSERT, INSERT, 'done "inserted"\n'], max_turns=3)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("append the release notes once"))
    assert _typed(backend) == TEXT
    told = provider.calls[2]["messages"][1].content
    assert "type [redacted] (skipped: the last turn already typed" in told


def test_a_click_between_the_inserts_lets_the_second_run():
    line = 'type "one\\ntwo"\n'
    brain, _, backend, _ = _live([line, "click 10 20\n" + line], max_turns=2)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("fill both fields"))
    assert _typed(backend) == "one\ntwo" * 2


@pytest.mark.parametrize("between", ["press tab\n", "scroll 640 400 0 300\n", 'open "TextEdit"\n'])
def test_any_other_action_between_the_inserts_lets_the_second_run(between):
    line = 'type "one\\ntwo"\n'
    brain, _, backend, _ = _live([line, between + line], max_turns=2)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("fill both fields"))
    assert _typed(backend) == "one\ntwo" * 2


def test_an_action_on_its_own_turn_between_the_inserts_lets_the_second_run():
    line = 'type "one\\ntwo"\n'
    brain, _, backend, _ = _live([line, "click 10 20\n", line], max_turns=3)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("fill both fields"))
    assert _typed(backend) == "one\ntwo" * 2


def test_another_text_on_the_next_turn_still_runs():
    brain, _, backend, _ = _live([INSERT, 'type "Third\\nFourth"\n'], max_turns=2)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("append the release notes"))
    assert _typed(backend) == TEXT + "Third\nFourth"


def test_a_repeated_answer_with_return_still_runs():
    """An installer asks the same question again: `y` then Return each turn
    is progress when the screen moves (the `_repeats_typing` rule)."""
    brain, _, backend, _ = _live(['type "y\\n"\n'] * 2, max_turns=2)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("answer the installer"))
    assert _typed(backend) == "y\ny\n"


def test_the_same_insert_twice_in_one_reply_is_not_this_guard():
    """Only a later turn's copy is skipped: two copies in one reply are the
    model's plan for this turn, judged by the other repeat guards."""
    brain, _, backend, _ = _live([INSERT + INSERT], max_turns=1)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("type the notes twice"))
    assert _typed(backend) == TEXT * 2


def test_another_app_in_front_lets_the_insert_run_again():
    brain, provider, backend, _ = _live([INSERT, INSERT], max_turns=2)
    _screen_moves_after_each_action(brain)
    # The user brings Notes forward between the turns.
    brain.frontmost_app = lambda: "TextEdit" if len(provider.calls) < 2 else "Notes"
    asyncio.run(brain.run("put the notes in both apps"))
    assert _typed(backend) == TEXT * 2


def test_the_same_app_in_front_still_skips():
    brain, provider, backend, _ = _live([INSERT, INSERT], max_turns=2)
    _screen_moves_after_each_action(brain)
    brain.frontmost_app = lambda: "TextEdit"
    asyncio.run(brain.run("append the release notes once"))
    assert _typed(backend) == TEXT


def test_a_new_task_forgets_the_insert():
    brain, _, backend, _ = _live([INSERT, INSERT], max_turns=1)
    _screen_moves_after_each_action(brain)
    asyncio.run(brain.run("write the notes"))
    asyncio.run(brain.run("write the notes in the next document"))
    assert _typed(backend) == TEXT * 2


def test_a_failed_insert_is_not_remembered():
    brain, _, _, _ = _live([INSERT], max_turns=1)
    run = brain.executor.execute

    async def execute(cmd, frame):
        res = await run(cmd, frame)
        res.error = "app_not_responding"
        return res

    brain.executor.execute = execute
    asyncio.run(brain.run("append the release notes"))
    assert getattr(brain, "_last_insert", None) is None


def test_a_dry_run_does_not_skip():
    brain, _, _, _ = _live([INSERT, INSERT], max_turns=2)
    brain.cfg.dry_run = True
    asyncio.run(brain.run("append the release notes"))
    assert not any("already typed" in line for line in brain.confirmed)
    assert getattr(brain, "_last_insert", None) is None


@pytest.mark.parametrize("first", ["type", "el_type", "promoted"])
@pytest.mark.parametrize("again", ["type", "el_type"])
def test_element_inserts_count_like_type(first, again):
    """`type #N`, and a bare `type` promoted to one, type the same text as
    `type`: either form, then either again, is the same insert."""
    brain, _, _, _ = _live([], max_turns=1)

    def line(verb, promoted=False):
        args = {"text": TEXT}
        if verb == "el_type":
            args |= {"el": 4, "promoted": True} if promoted else {"el": 4}
        return Command(verb, args, f"{verb} [redacted]", 0)

    def ran(cmd):
        brain._note_insert(cmd, ExecResult(cmd))

    brain._turn_no = 1
    ran(line("el_type" if first != "type" else "type", first == "promoted"))
    assert brain._skips_inserted(line(again)) is False  # same turn
    brain._turn_no = 2
    assert brain._skips_inserted(line(again)) is True
    ran(Command("move", {"x": 1, "y": 1}, "move 1 1", 0))
    assert brain._skips_inserted(line(again)) is False
