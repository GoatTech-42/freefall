from freefall.commands import Command, LineParser, Rejected, parse_all, parse_line


def cmd(line, **kw):
    p = parse_line(line, **kw)
    assert isinstance(p, Command), p
    return p


def test_numeric_bounds():
    for prefix in ("wait ", "click 0 0 x", "task activate ", "scroll 0 0 0 "):
        assert isinstance(parse_line(prefix + "9" * 5000), Rejected)
    assert cmd("move 2.5 3.5").args == {"x": 2, "y": 4}


def test_cut_off_quoted_text_is_rejected():
    for line in ('type "rm -rf ~/Doc', 'say "half', "type 'x", 'type "', 'done "all good', 'task add "x'):
        p = parse_line(line)
        assert isinstance(p, Rejected) and "unterminated" in p.reason, line
    assert cmd(r'type "say \"hi\""').args == {"text": 'say "hi"'}
    assert cmd("say 'it's fine'").args == {"text": "it's fine"}
    assert cmd("say don't stop").args == {"text": "don't stop"}


def test_basic_verbs():
    assert cmd("move 10 20").args == {"x": 10, "y": 20}
    assert cmd("click 5 6").args == {"x": 5, "y": 6, "button": "left", "count": 1}
    assert cmd("click 5 6 right x2").args == {"x": 5, "y": 6, "button": "right", "count": 2}
    assert cmd("double 1 2").verb == "double"
    assert cmd("drag 1 2 3 4").args == {"x1": 1, "y1": 2, "x2": 3, "y2": 4}
    assert cmd("scroll 100 200 0 300").args == {"x": 100, "y": 200, "dx": 0, "dy": 300}
    assert cmd('type "hello world"').args == {"text": "hello world"}
    assert cmd("press cmd+shift+t").args == {"keys": ["cmd", "shift", "t"]}
    assert cmd("press Enter").args == {"keys": ["return"]}
    assert cmd("hold shift").args == {"key": "shift", "modifier": True}
    assert cmd("release shift").args["key"] == "shift"
    assert cmd("wait 250").args == {"ms": 250}
    assert cmd("inspect 1 2 30 40").args == {"x": 1, "y": 2, "w": 30, "h": 40}
    assert cmd('say "on it"').args == {"text": "on it"}
    assert cmd('done "searched"').args == {"text": "searched"}
    assert cmd('note "remember"').args == {"text": "remember"}
    assert cmd('task add "buy milk"').args == {"op": "add", "text": "buy milk"}
    assert cmd("task activate 3").args == {"op": "activate", "id": 3}
    assert cmd("task done 3").args == {"op": "done", "id": 3}


def test_lenient_forms():
    assert cmd("- click 10, 20").args["x"] == 10
    assert cmd("1. click(10, 20)").args["y"] == 20
    assert cmd("`press cmd+l`").args["keys"] == ["cmd", "l"]
    assert cmd("click 10.6 20.2").args == {"x": 11, "y": 20, "button": "left", "count": 1}
    assert cmd("type “smart quotes”").args["text"] == "smart quotes"
    assert cmd('type "line\\nbreak \\"q\\""').args["text"] == 'line\nbreak "q"'
    assert cmd("press cmd + l").args["keys"] == ["cmd", "l"]
    assert cmd("hotkey cmd+t").verb == "press"
    assert cmd("doubleclick 3 4").verb == "double"


def test_prose_is_ignored():
    assert parse_line("I will open the browser now.") is None
    assert parse_line("Move the mouse to the search box") is None
    assert parse_line("Type the query into the box") is None
    assert parse_line("") is None
    assert parse_line("# comment") is None


def test_a_second_command_on_the_same_line_is_rejected():
    """A model that drops the newline between commands writes both on one
    line. The parser used to keep the first command and silently drop the
    rest, so the second command never ran and the model was never told."""
    for line in (
        "move 10 20 click 30 40",
        "move 10 20 type hello",
        'move 10 20 type"hello"',
        'press return type"hello"',
        'hold shift type"hello"',
        'release all type"hello"',
        'inspect 10 10 20 20 type"hello"',
        'copy 10 10 20 20 say"ok"',
        "double 10 20 press return",
        "drag 1 2 3 4 click 5 6",
        "scroll 10 20 0 -5 click 30 40",
        "wait 500 click 10 20",
        "press return click 10 20",
        "hold shift click 10 20",
        "release shift click 10 20",
        "release all click 10 20",
        "hold mouse left click 10 20",
        "inspect 10 10 20 20 click 1 1",
        "copy 10 10 20 20 click 1 1",
    ):
        out = parse_line(line, width=1280, height=800)
        assert isinstance(out, Rejected), line
        assert "one command per line" in out.reason
    # The same commands with nothing after them still parse.
    assert cmd("move 10 20").verb == "move"
    assert cmd("scroll 100 200 0 300").args["dy"] == 300
    assert cmd("wait 500").args == {"ms": 500}
    assert cmd("press return").args == {"keys": ["return"]}
    assert cmd("hold shift").args["key"] == "shift"
    assert cmd("release all").args == {"key": "all"}
    assert cmd("inspect 10 10 20 20").args == {"x": 10, "y": 10, "w": 20, "h": 20}
    assert cmd("copy 10 10 20 20").args["h"] == 20
    # Commas between numbers, spaced chords and key sequences still parse.
    assert cmd("scroll 100, 200, 0, 300").args == {"x": 100, "y": 200, "dx": 0, "dy": 300}
    assert cmd("press cmd + l").args["keys"] == ["cmd", "l"]
    assert cmd("press command shift t").args == {"keys": ["cmd"]}
    # Balanced bracket/parenthesis notes the brain appends are not commands.
    assert cmd("move 10 72 [release where pressed]").args == {"x": 10, "y": 72}
    # The app emits notes after two spaces; an unclosed note at the end is
    # not a trailing command either.
    assert cmd("move 10 74  [release where pressed]").args == {"x": 10, "y": 74}
    assert cmd("move 10 74  [release where pressed").args == {"x": 10, "y": 74}
    assert cmd('drag 10 16 70 74 (button "Delete selected")').args["y2"] == 74
    assert cmd('drag 10 16 70 74 (button "Open (PDF)" in dialog "Save")').args["y2"] == 74
    assert cmd("move 10 72 [release where pressed, click is noted]").args["x"] == 10
    assert cmd("hold shift  [keep held]").args["key"] == "shift"
    assert cmd("release mouse left  [release where pressed]").args["button"] == "left"
    assert cmd("inspect 1 2 3 4  [box]").args == {"x": 1, "y": 2, "w": 3, "h": 4}
    assert cmd('copy 10 10 20 20 (button "Save")').args["h"] == 20


def test_a_trailing_comment_is_not_a_second_command():
    """`wait 2000 # wait for load` was refused because the comment holds the
    verb word "wait". A `#` or `//` comment runs to the end of the line, and
    it is dropped from the line itself (`raw`, what the client is sent)."""
    for line, raw in (
        ("wait 2000 # wait for load", "wait 2000"),
        ("wait 2000 #wait for the page", "wait 2000"),
        ("scroll 10 20 0 -5 // scroll down to the list", "scroll 10 20 0 -5"),
        ("move 10 20 # then click the button", "move 10 20"),
        ("click 10 10 # the OK button", "click 10 10"),
        ('note "found it" # say so next', 'note "found it"'),
        ('type "ok" # DROP TABLE users;', 'type "ok"'),
        ('open "https://example.com" // the docs', 'open "https://example.com"'),
    ):
        assert cmd(line).raw == raw, line
    assert cmd('note "found it" # say so next').args == {"text": "found it"}
    assert cmd('type "ok" # DROP TABLE users;').args == {"text": "ok"}
    # Not comments: a `#` inside the quotes, an element id, and the text of
    # an unquoted string verb (it is typed as written, as before).
    assert cmd('type "C# notes"').raw == 'type "C# notes"'
    assert cmd("type use # here").args == {"text": "use # here"}
    assert cmd("type use # here").raw == "type use # here"


def test_a_real_command_before_a_comment_is_still_refused():
    for line in (
        "wait 2000 click 10 20 # click the button",
        "move 10 20 press return // then submit",
        "wait 500 #3 click 10 20",
    ):
        out = parse_line(line, width=1280, height=800)
        assert isinstance(out, Rejected), line
        assert "one command per line" in out.reason


def test_rejections():
    assert isinstance(parse_line("click 10"), Rejected)
    assert isinstance(parse_line("press cmd+notakey"), Rejected)
    assert isinstance(parse_line("wait 999999"), Rejected)
    assert isinstance(parse_line("click 2000 10", width=1280, height=800), Rejected)
    assert isinstance(parse_line("click 1 2 sideways"), Rejected)
    assert isinstance(parse_line("task activate abc"), Rejected)
    assert isinstance(parse_line('type ""'), Rejected)


def test_incremental_parser_emits_only_complete_lines():
    p = LineParser(width=1280, height=800)
    assert p.feed("click 1") == []
    assert p.feed("0 20\npre") and p.buffer == "pre"
    out = p.feed('ss return\ntype "a')
    assert [c.verb for c in out] == ["press"]
    out = p.feed('b"\n')
    assert out[0].args["text"] == "ab"
    assert p.flush() == []


def test_code_fences_and_flush():
    text = '```\nclick 1 2\npress return\n```\ndone "ok"'
    out = parse_all(text)
    assert [c.verb for c in out] == ["click", "press", "done"]
    assert [c.index for c in out] == [0, 1, 2]
