"""Two failures shown in two public video reviews (18 Dec).

1. "Double click and open up the video with the most views": Freefall went to
   the video and never double-clicked. Models write `double click X Y` (or
   `double-click X Y`); the grammar spells it `double X Y`, and the parser
   read the two-word form as prose, so nothing ran and nobody said why.
2. "Open a new tab and head over to notion.com": the address was typed and
   Return never pressed. A model that writes `type "notion.com" press return`
   on one line had the whole tail typed into the address bar as text, quotes
   and all, and no Return ran (the same family as public #1052).

Offline: the fake planner and decider, no API key, no real app.
"""

import pytest

from freefall.commands import Command, Rejected, parse_line

from test_planner_chat_return import ADDRESS, el, run

W, H = 1280, 800
ROW = el(9, "AXCell", "Most viewed video", 4, 20, w=100, h=20)


def parse(line, **kw):
    return parse_line(line, width=W, height=H, **kw)


@pytest.mark.parametrize(
    "line",
    [
        "double click 300 400",
        "double-click 300 400",
        "Double click 300 400",
        "Double-Click 300, 400",
        "double  click 300 400",
    ],
)
def test_double_click_in_two_words_runs_as_a_double_click(line):
    out = parse(line)
    assert isinstance(out, Command), out
    assert (out.verb, out.args) == ("double", {"x": 300, "y": 400})
    # The clients get the grammar's spelling; the model's own is kept.
    assert out.raw == "double 300 400" and out.source == line


@pytest.mark.parametrize("line", ["right click 300 400", "right-click 300 400", "Right click 300 400"])
def test_right_click_in_two_words_runs_as_a_right_click(line):
    out = parse(line)
    assert isinstance(out, Command), out
    assert out.args == {"x": 300, "y": 400, "button": "right", "count": 1}
    assert out.raw == "click 300 400 right"


@pytest.mark.parametrize("line", ["double #5", "double click #5", "right click #5"])
def test_a_double_or_right_click_on_an_element_is_refused_with_a_reason(line):
    out = parse(line, elements={5: {"role": "AXCell", "title": "video"}})
    assert isinstance(out, Rejected), out
    assert "@X,Y" in out.reason


def test_two_word_clicks_keep_the_old_checks():
    assert isinstance(parse("double click 3000 400"), Rejected)  # outside the screenshot
    assert isinstance(parse("double click 300 400 press return"), Rejected)  # two commands
    # Prose stays prose.
    assert parse("Double click the video with the most views") is None
    assert parse("right now the page is loading") is None
    # The grammar's own forms are unchanged.
    assert parse("double 300 400").raw == "double 300 400"
    assert parse("click 300 400 right").args["button"] == "right"


@pytest.mark.parametrize(
    "line",
    [
        'type "notion.com" press return',
        'type "notion.com" press enter',
        'type "notion.com"; press return',
        'type "notion.com" then press return',
        'type "notion.com", press return',
        'open "Safari" press cmd+t',
        'say "on it" press return',
    ],
)
def test_text_then_a_second_command_on_one_line_is_refused(line):
    out = parse(line)
    assert isinstance(out, Rejected), out
    assert "one command per line" in out.reason


def test_quoted_text_alone_still_types():
    assert parse('type "notion.com"').args == {"text": "notion.com"}
    assert parse('type "notion.com"   ').args == {"text": "notion.com"}
    assert parse('type "a\\"b"').args == {"text": 'a"b'}
    assert parse("type notion.com").args == {"text": "notion.com"}  # unquoted: the whole tail, as before
    # A done summary with a remark after it is no second command.
    assert parse('done "opened" - finished').verb == "done"


def test_the_planner_double_click_reaches_the_client(monkeypatch):
    """Before: the line read as prose, nothing ran, and done ended the task."""
    ran, asked = run(
        monkeypatch,
        [ROW],
        ['double click 40 30\ndone "opened the video"\n'],
        task="Double click and open up the video with the most views",
        decider="fake",
        risk=0.1,
    )
    assert asked == []
    assert ran[:1] == ["double 40 30"]


def test_a_return_written_after_the_address_is_not_typed_into_the_address_bar(monkeypatch):
    """Before: `type "\\"notion.com\\" press return"` went to the client and
    no Return ran. Now the line is refused, nothing is typed, and the model's
    next turn writes the two lines apart."""
    focus = {"role": "AXTextField", "title": "Address and search bar"}
    state = dict(held=[], frontmost_app="FixtureApp", pointer={"x": 10, "y": 10}, ax_focus=focus)
    ran, asked = run(
        monkeypatch,
        [ADDRESS],
        [
            'click 20 18\ntype "notion.com" press return\n',
            'type "notion.com"\npress return\ndone "opened notion.com"\n',
        ],
        task="Open a new tab and head over to notion.com",
        decider="fake",
        risk=0.1,
        states=[state],
        after={"click 20 18": state},
        step_done=0.6,  # under the early-done bar (0.8), so the second turn is planned
    )
    assert all("press return" not in line for line in ran if line.startswith("type"))
    assert ran[:4] == ["click 20 18", 'type "notion.com"', "press return", 'done "opened notion.com"'], ran
    # Return in the address bar ran without asking. (This fixture's frame
    # never changes, so done is refused and the script's last turn repeats;
    # what happens after that is not this test's business.)
    assert all(i >= 4 for i, _ in asked), asked
