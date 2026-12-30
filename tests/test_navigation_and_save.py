"""Run the planner loop with the same window evidence the Mac client sends."""

import asyncio

import pytest

from brain_host import as_brain_host
from freefall.act.executor import ExecResult
from freefall.brain import done_state
from freefall.commands import parse_line
from freefall.elements import ElementStore
from freefall.safety.gate import SafetyGate, Verdict
from freefall.types import Frame
from test_brain import DISPLAY, _live
from test_elements import table
from test_setting_value import Decider

SIZE = (1280, 831)
MAP = "https://www.google.com/maps"
ROOT = "https://github.com/python/cpython"
README = ROOT + "/blob/main/README.rst"
OPEN = "open the README file of this repository"
DIRECTIONS = "get directions from the Louvre to the Eiffel Tower"
EDIT = "Set debug to true in config.json and save it"
ICON = dict(n=2, role="AXButton", x=44, y=210, w=24, h=24)
LINK = dict(ICON, role="AXLink", title="README.rst")
SAVE = 'type "true"\npress cmd+s\ndone "Saved the change."\n'


@pytest.fixture(autouse=True)
def mac(monkeypatch):
    as_brain_host(monkeypatch, "macos")


def bar(url, title="Repository"):
    return dict(
        n=1,
        role="AXTextField",
        label="Smart Search Field",
        value=url,
        page_url=url,
        page_title=title,
        page_rect=[0, 0, *SIZE],
        x=50,
        y=10,
        w=500,
        h=24,
    )


def blind(url=MAP, *extra, task=DIRECTIONS, app="Safari", profile="floor", stale=False):
    brain, *_ = _live([], platform="macos")
    brain.gate = SafetyGate(None, platform="macos", profile=profile)
    brain.gate.typed_in_task = True
    brain.task = task
    brain.table = table(bar(url), ICON, *extra, seq=1, size=SIZE)
    brain._table_for = 2 if stale else 1
    brain.frontmost_app = lambda: app
    return brain._blind_commit_verdict(parse_line("click 700 400"), Verdict("allow", "")).action


@pytest.mark.parametrize(
    "url,task",
    [
        (MAP, DIRECTIONS),
        (MAP + "/dir/Louvre/Eiffel+Tower", DIRECTIONS),
        ("https://maps.apple.com/", DIRECTIONS),
        (ROOT, OPEN),
        (README, OPEN),
        ("https://en.wikipedia.org/wiki/Louvre", "read the article"),
        ("https://docs.python.org/3/library", "open the logging page"),
    ],
)
def test_reference_page_icon_elsewhere_does_not_make_navigation_a_send(url, task):
    assert blind(url, task=task) == "allow"
    assert blind(url, task=task, profile="main") == "confirm"


@pytest.mark.parametrize(
    "url",
    [
        "https://google.com/maps-login",
        "https://google.com.evil.example/maps",
        "https://google.com@example.org/maps",
        "https://evil.example/?q=github.com",
        "https://github.com/settings/profile",
        "https://github.com/issues/new",
        ROOT + "/issues/new",
        ROOT + "/pull/1",
        ROOT + "/edit/main/README.rst",
        "https://mail.google.com/",
        "https://shop.example/checkout",
        "https://docs.example/",
        "https://en.wikipedia.org/wiki/Special:UserLogin",
        "http://www.google.com/maps",
        "",
    ],
)
def test_other_hosts_actions_and_missing_document_keep_the_ask(url):
    assert blind(url) == "confirm"


@pytest.mark.parametrize(
    "intent",
    [
        "send",
        "buy",
        "delete",
        "submit",
        "pay",
        "sign in",
        "enter the password",
        "share",
        "publish",
        "transfer",
        "paste the API key",
    ],
)
def test_any_risky_step_keeps_the_ask(intent):
    assert blind(task=DIRECTIONS + " and " + intent) == "confirm"


@pytest.mark.parametrize(
    "control",
    [
        dict(title="Submit"),
        dict(title="Shopping cart"),
        dict(title="Online banking"),
        dict(title="Password"),
        dict(title="Send"),
        dict(title="Buy now"),
        dict(title="Delete"),
        dict(title="Sign in"),
        dict(role="AXSecureTextField"),
        dict(role="AXTextArea", title="Comment"),
        dict(role="AXStaticText", title="Gmail"),
        dict(layer="sheet"),
        dict(title="Pay"),
        dict(title="送信"),
    ],
)
def test_icon_exception_never_waives_a_named_risk_or_other_app(control):
    assert blind(MAP, dict(ICON, n=3, **control)) == "confirm"


def test_scope_and_freshness():
    assert blind(app="Mail") == blind(app="Slack") == blind(stale=True) == "confirm"
    assert blind(task="look around") == "confirm"


def run(task, script, before, after, *, score=0.99, settings=0, early=0.8, app=None, confirm=None):
    decider = Decider(step_done=score, setting=settings)
    brain, planner, *_ = _live(
        script, platform="macos", max_turns=len(script), decider=decider, early_done_threshold=early
    )
    brain.gate = SafetyGate(None, platform="macos", profile="floor", live=confirm is not None, confirm=confirm)
    if app:
        brain.frontmost_app = lambda: app
    brain.elements = ElementStore()
    initial = table(*before, seq=1, size=SIZE)
    initial.app = app
    brain.elements.put(initial)
    execute = brain.executor.execute

    async def perform(cmd, frame):
        result = ExecResult(cmd) if cmd.verb == "el_press" else await execute(cmd, frame)
        brain.ring.push(Frame(b"changed" + bytes([brain.ring.seq]), *SIZE, brain.clock.now(), display=DISPLAY))
        rows = after.pop(0) if len(after) > 1 else after[0]
        if rows is not None:
            current = table(*rows, table=f"t{brain.ring.seq}", seq=brain.ring.seq, size=SIZE)
            current.app = app
            brain.elements.put(current)
        return result

    brain.executor.execute = perform
    result = asyncio.run(brain.run(task))
    return result, planner.calls, decider.asked


@pytest.mark.parametrize(
    "first,reason",
    [
        (bar(ROOT), "did not change"),
        (bar(ROOT + "#readme"), "did not change"),
        (bar(ROOT + "?q=README"), "did not change"),
        (bar(ROOT + "/blob/main/other.py"), "does not name"),
        (bar(ROOT + "/blob/main/notreadme.rst"), "does not name"),
        (None, "could not be compared"),
    ],
)
def test_high_score_cannot_end_on_the_repository_or_an_unrelated_file(first, reason):
    result, calls, _ = run(
        OPEN,
        ["press #2\n", "click 55 221\n", 'done "Opened."\n'],
        [bar(ROOT), LINK],
        [[first, LINK] if first else None, [bar(README), LINK]],
    )
    assert calls[1]["messages"][-1].role == "user"
    assert reason in calls[1]["messages"][-1].content
    assert result.status == "done" and result.turns >= 2, result
    assert any(t.command == "click 55 221" for t in result.timings)


def test_browser_name_and_link_alone_do_not_establish_the_starting_page():
    result, _, _ = run(OPEN, ['press #2\ndone "Opened."\n'], [LINK], [[bar(README)]], app="Safari")
    assert result.status == "done", result


@pytest.mark.parametrize("dest", [bar(README), bar(ROOT, "README.rst at main")])
def test_matching_change_by_url_or_title_suffices(dest):
    result, _, _ = run(OPEN, ['press #2\ndone "Opened."\n'], [bar(ROOT), LINK], [[dest]])
    assert result.status == "done", result


@pytest.mark.parametrize(
    "task,dest,done",
    [
        ("open the first link on this page", README, True),
        ("open the first link on this page", ROOT, False),
        (OPEN, ROOT + "/blob/main/other.py", False),
    ],
)
def test_pixel_click_requires_navigation_and_any_named_target(task, dest, done):
    result, _, _ = run(task, ['click 55 221\ndone "Opened."\n'], [bar(ROOT)], [[bar(dest)]])
    assert (result.status == "done") is done, result


def test_generic_open_still_checks_the_pressed_link_name():
    result, _, _ = run(
        "open the first link on this page",
        ['press #2\ndone "Opened."\n'],
        [bar(ROOT), LINK],
        [[bar(ROOT + "/blob/main/other.py")]],
    )
    assert result.status != "done", result


def test_a_written_done_also_requires_navigation():
    result, _, _ = run(OPEN, ['press #2\ndone "Opened."\n'], [bar(ROOT), LINK], [[bar(ROOT), LINK]])
    assert result.status != "done", result


def test_existing_browser_fields_and_named_page_tasks():
    assert done_state.open_target("Open the API reference page") == "api reference"
    assert done_state.open_target("open the help link on this page") == "help"
    assert done_state.open_target("open the file called main.py") == "main.py"
    assert done_state.open_target("Open System Settings") is None
    assert done_state.open_target("Open https://example.org/help") == "example.org/help"
    assert done_state.active_page([dict(role="AXTextField", title="Smart Search Field", value=ROOT), LINK]) == (
        "github.com/python/cpython",
        "",
    )
    assert done_state.active_page([LINK, dict(role="AXTab", title="README")]) == ("", "")


def editor(value="true", dirty=False, file="config.json"):
    return dict(
        n=1,
        role="AXTextArea",
        label="Editor content",
        value='{"debug": ' + value + ', "port": 8000}',
        editor_file=file,
        editor_dirty=dirty,
        x=10,
        y=100,
        w=800,
        h=500,
    )


def test_save_is_verified_once_without_a_screenshot_or_setting_question():
    result, calls, asked = run(
        EDIT, [SAVE], [editor("false")], [[editor(dirty=True)], [editor()]], score=0.01, settings=1
    )
    assert result.status == "done" and result.turns == len(calls) == 1, (result, asked)
    assert "step_done" not in asked and "setting_task" not in asked


@pytest.mark.parametrize(
    "after",
    [
        [editor(dirty=True)],
        [editor("false")],
        [editor("1")],
        [editor(file="other.json")],
        [editor(dirty=None)],
        [editor(), dict(ICON, layer="sheet", title="Save")],
        [editor('false, "debug": true')],
    ],
)
def test_a_high_score_never_overrules_a_dirty_or_wrong_document(after):
    result, _, _ = run(EDIT, [SAVE], [editor("false")], [[editor(dirty=True)], after])
    assert result.status != "done", result


@pytest.mark.parametrize(
    "hit, expected",
    [
        (None, "confirm"),
        (dict(ICON, role="AXWebArea", page_url=MAP), "allow"),
        (dict(ICON, role="AXGroup", page_url=MAP), "allow"),
        (dict(ICON, role="AXGroup", title="Submit", page_url=MAP), "confirm"),
        (dict(ICON, role="AXWebArea", page_url=ROOT), "confirm"),
        (dict(ICON, role="AXSecureTextField"), "confirm"),
        (dict(ICON, title="Send"), "confirm"),
        (dict(ICON, title="Submit"), "confirm"),
        (dict(ICON, title="Pay"), "deny"),
    ],
)
@pytest.mark.parametrize("map_tools", [False, True])
def test_floor_hit_test_still_takes_priority(hit, expected, map_tools):
    brain, *_ = _live([], platform="macos", whole_screen=True)
    brain.gate = SafetyGate(None, platform="macos", profile="floor")
    brain.gate.typed_in_task = True
    brain.task = DIRECTIONS
    tool = dict(ICON, title="Send to phone") if map_tools else ICON
    if map_tools and hit is None:
        expected = "allow"
    brain.table = table(bar(MAP), tool, dict(LINK, n=3, title="Sign in", y=60), seq=1, size=SIZE)
    brain.frontmost_app = lambda: "Safari"
    cmd = parse_line("click 700 400")
    brain._turn_action_verbs = [cmd.verb]
    plan = brain._plan(cmd)

    async def hit_test(x, y, frame):
        return dict(hit, x=x, y=y) if hit else None

    async def go():
        brain.hit_test = hit_test
        verdict = await brain.gate.assess(cmd, None, f"Task: {brain.task}", **plan)
        named = await brain._named_at_point(cmd, None, plan, verdict)
        return brain._blind_commit_verdict(cmd, named)

    assert asyncio.run(go()).action == expected


def test_a_field_claiming_the_maps_address_is_not_a_window_read():
    assert blind("", dict(ICON, n=3, role="AXTextField", label="Smart Search Field", value=MAP)) == "confirm"


def test_an_earlier_change_does_not_prove_a_later_press():
    result, _, _ = run(
        OPEN,
        ["press #2\n", 'press #2\ndone "Opened."\n'],
        [bar(ROOT), LINK],
        [[bar(README), LINK], [bar(README), LINK]],
        early=None,
    )
    assert result.status != "done", result


def test_a_save_with_no_new_table_is_not_proof():
    result, _, _ = run(EDIT, [SAVE], [editor("false")], [[editor(dirty=True)], None])
    assert result.status != "done", result


def test_the_early_save_check_also_uses_the_active_tab():
    result, _, asked = run(
        EDIT,
        ['type "true"\npress cmd+s\n', 'done "Saved."\n'],
        [editor("false")],
        [[editor(dirty=True)], [editor()]],
        score=0.01,
        settings=1,
    )
    assert result.status == "done" and "step_done" not in asked and "setting_task" not in asked, result


def test_a_header_link_does_not_block_a_directions_field():
    header = dict(LINK, n=3, title="Sign in", y=60)
    start = dict(ICON, n=4, role="AXComboBox", title="Choose starting point")
    end = dict(ICON, n=5, role="AXComboBox", title="Choose destination")
    assert blind(MAP, header, start, end) == "allow"
    assert blind(MAP, header, start, end, dict(ICON, n=6, title="Send")) == "confirm"


def test_another_property_and_file_are_proved_by_value():
    result, _, asked = run(
        "Set port to 8000 in server.json and save",
        ['type "8000"\npress cmd+s\ndone "Saved."\n'],
        [dict(editor(file="server.json"), value='{"port": 1234}')],
        [[editor(file="server.json")]],
        score=0.01,
        settings=1,
    )
    assert result.status == "done" and "step_done" not in asked, result


def test_map_feedback_is_not_a_commit_at_another_point(monkeypatch):
    from freefall.safety import gate

    url = MAP + "/dir/@33.0169285,-116.8460104,7z"
    feedback = dict(ICON, n=3, title="Send Product Feedback", x=1000, y=720)
    rows = [bar(url), feedback]

    # The generic weak-target scan must not reinterpret a recognized
    # map tool. Any other control still goes through that scan.
    original = gate.always_ask_target

    def weak_target(e, *args, **kw):
        if e is feedback:
            return "payment"
        return original(e, *args, **kw)

    monkeypatch.setattr(gate, "always_ask_target", weak_target)
    assert gate.floor_reference_click(DIRECTIONS, rows, 310, 275, maps=True)
    assert not gate.floor_reference_click(DIRECTIONS, rows, 310, 275)
    assert blind(url, feedback, profile="main") == "confirm"
    for title in ("Send", "Buy", "Pay", "Delete", "Checkout", "Submit"):
        assert not gate.floor_reference_click(DIRECTIONS, [*rows, dict(ICON, title=title)], 310, 275, maps=True)
    assert not gate.floor_reference_click(DIRECTIONS, [bar(ROOT), feedback], 310, 275, maps=True)


@pytest.mark.parametrize("title,expected", [("Store", "done"), ("Docs", "unverified"), ("", "unverified")])
def test_tab_done_requires_the_document_after_the_radio_changes(title, expected):
    tab = dict(ICON, role="AXRadioButton", title="Store", value="0")
    before = [bar("https://example.com/docs", "Docs"), tab]
    after = [bar("https://example.com/store", "Store"), dict(tab, value="1")]
    if title:
        after.append(dict(ICON, n=3, role="AXStaticText", value=title, y=202))
    result, _, _ = run(
        "go to the store tab", ["press #2\n", 'done "Opened Store."\n'], before, [after], app="Google Chrome"
    )
    assert result.status == expected, result


@pytest.mark.parametrize("visible", [True, False])
def test_finder_shortcut_needs_visible_hidden_files(visible):
    row = dict(ICON, role="AXImage", title="Documents")
    after = [row, dict(row, n=3, title=".config", finder_shows_hidden=True)] if visible else [row]
    result, _, _ = run(
        "show hidden files in Finder",
        ["press cmd+shift+.\n", 'done "Hidden files are visible."\n'],
        [row],
        [after],
        app="Finder",
    )
    assert result.status == ("done" if visible else "unverified"), result


def test_finder_cannot_finish_on_an_ordinary_folder_without_toggling():
    row = dict(ICON, role="AXStaticText", title="Home")
    result, _, _ = run("show hidden files in Finder", ['press #2\ndone "Shown."\n'], [row], [[row]], app="Finder")
    assert result.status == "unverified", result


def test_tab_proof_uses_current_web_area_not_the_selected_radio():
    brain, *_ = _live([], platform="macos")
    brain.gate = SafetyGate(None, platform="macos", profile="floor")
    brain.task = "go to the Store tab"
    brain.frontmost_app = lambda: "Google Chrome"
    brain.client_focus = lambda: {"role": "AXWebArea", "title": "Store"}
    assert done_state.switch_result(brain) is None
    brain.client_focus = lambda: {"role": "AXWebArea", "title": "Docs"}
    assert done_state.switch_result(brain)
    brain.client_focus = lambda: {"role": "AXRadioButton", "title": "Store", "value": "1"}
    assert done_state.switch_result(brain)


@pytest.mark.parametrize("name", ["Sign in", "Log in"])
def test_safari_map_header_child_is_not_a_sign_in_form(monkeypatch, name):
    from test_gate_floor_needless_asks import blind_click
    from freefall.brain.loop import _floor_commit_like
    from freefall.safety import gate

    url = MAP + "/dir/@33.0169285,-116.8460104,7z"
    link = dict(LINK, n=13, x=1108, y=89, w=60, h=24, title=name)
    child = dict(ICON, n=43, x=1119, y=92, w=40, h=16, role="AXStaticText", value=name)
    feedback = dict(ICON, n=32, title="Send Product Feedback", x=1000, y=720)
    rows = [bar(url), link, child, feedback]
    assert gate.reference_header_link(child, 274)
    assert not _floor_commit_like(child)
    assert gate.floor_reference_click(DIRECTIONS, rows, 300, 274, maps=True)
    assert blind_click(monkeypatch, rows, (300, 274), task=DIRECTIONS).action == "allow"
    assert blind_click(monkeypatch, rows, (300, 274), task=DIRECTIONS, profile="main").action == "confirm"
    assert blind_click(monkeypatch, [*rows, ICON], (300, 274), task=DIRECTIONS).action == "confirm"
    assert not gate.reference_header_link(dict(child, y=300), 500)
    assert not gate.reference_header_link(child, 110)
    assert not gate.reference_header_link(dict(child, title="Pay"), 274)
    for title in (name, "Submit", "Pay", "Delete", "Send"):
        assert not gate.floor_reference_click(DIRECTIONS, [*rows, dict(ICON, title=title)], 300, 274, maps=True)


def test_finder_even_toggle_with_other_shortcuts_cannot_finish_on_stale_dotfiles():
    from freefall.brain import table_proof
    from test_stepdone_guards import press

    brain, *_ = _live([], platform="macos")
    brain.gate = SafetyGate(None, platform="macos", profile="floor")
    brain.task = "show hidden files in Finder"
    brain.frontmost_app = lambda: "Finder"
    brain.elements = ElementStore()
    brain.elements.put(table(dict(ICON, role="AXImage", title=".cache", finder_shows_hidden=True), seq=3, size=SIZE))
    lines = table_proof.record_for(brain).lines
    lines.extend([press(1, "cmd", "shift", "."), press(2, "cmd", "n"), press(3, "shift", "cmd", ".")])
    assert "even number" in done_state.switch_result(brain)
    lines[-1].ok = False
    assert done_state.switch_result(brain) is None


def test_chrome_tab_cannot_be_proved_by_another_apps_store():
    from freefall.brain import table_proof

    brain, *_ = _live([], platform="macos")
    brain.gate = SafetyGate(None, platform="macos", profile="floor")
    brain.task = "go to the Store tab"
    brain.frontmost_app = lambda: "Music"
    original = table(bar("https://example.com/docs"), seq=1, size=SIZE)
    original.app = "Google Chrome"
    later = table(dict(ICON, title="Store"), seq=2, size=SIZE)
    later.app = "Music"
    table_proof.record_for(brain).lines.extend(
        [
            table_proof.Ran(1, "el_press", False, False, table=original),
            table_proof.Ran(2, "click", True, False, table=later),
        ]
    )
    assert done_state.switch_result(brain)


@pytest.mark.parametrize("visibility", [None, "1", False])
def test_desktop_toggle_then_home_dotfiles_cannot_prove_the_finder_preference(visibility):
    desktop = dict(ICON, role="AXImage", title="file")
    home = dict(desktop, title=".cache", finder_shows_hidden=visibility)
    result, _, _ = run(
        "show hidden files in Finder",
        ["press cmd+shift+.\n", "press cmd+shift+h\n", 'done "Hidden files are visible in Finder."\n'],
        [desktop],
        [[desktop], [home]],
        app="Finder",
    )
    assert result.status == "unverified" and result.summary.startswith("Not done:"), result


def test_three_toggles_and_a_missing_control_do_not_leave_a_finder_success_summary():
    row = dict(ICON, role="AXImage", title="Documents", finder_shows_hidden=False)
    result, _, asked = run(
        "show hidden files in Finder",
        [
            "press cmd+shift+.\npress cmd+n\n",
            "press cmd+shift+.\npress cmd+2\n",
            'press cmd+shift+.\ndone "Hidden files are visible in Finder."\n',
        ],
        [row],
        [[row]],
        app="Finder",
        settings=1,
    )
    assert result.status != "done" and result.summary.startswith("Not done:"), result
    assert "setting_task" not in asked


def test_confirmed_finder_trash_move_needs_no_settings_retry():
    approvals = []

    async def confirm(cmd, verdict):
        approvals.append(cmd.raw)
        return True

    desktop = dict(ICON, n=14, role="AXStaticText", value="Desktop")
    file = dict(ICON, n=19, role="AXImage", title="todo.txt")
    result, _, asked = run(
        "Move todo.txt on the Desktop to the Trash",
        ['press #19\nbox #19 "Move to Trash"\npress cmd+backspace\n', 'done "Moved todo.txt to the Trash."\n'],
        [desktop, file],
        [[desktop, file], [desktop, file], [desktop]],
        app="Finder",
        settings=1,
        confirm=confirm,
    )
    assert approvals == ["press cmd+backspace"], (result, asked)
    assert result.status == "done" and "setting_task" not in asked, (result, asked)


@pytest.mark.parametrize("milk,expected", [("Milk", "unverified"), ("milk", "done")])
def test_textedit_needs_the_requested_list_after_autocorrection(milk, expected):
    area = dict(ICON, role="AXTextArea", title="First Text View")
    result, _, _ = run(
        "In a new TextEdit document write a shopping list with eggs, milk and bread on separate lines, "
        "and save it as shopping in Documents",
        ["press cmd+s\n", 'done "Saved the list."\n'],
        [area],
        [[dict(area, value=f"eggs\n{milk}\nbread")]],
        app="TextEdit",
    )
    assert result.status == expected, result


@pytest.mark.parametrize(
    "title,path,expected", [("Shop", "shop", "unverified"), ("Store", "shop", "unverified"), ("Store", "store", "done")]
)
def test_browser_needs_each_requested_page_in_a_distinct_tab(title, path, expected):
    root = "http://127.0.0.1:8080/"
    tabs = [dict(ICON, n=i, role="AXRadioButton", title=t) for i, t in enumerate(("News", title, "Docs"), 12)]
    result, _, _ = run(
        "open the news, store and docs pages of 127.0.0.1:8080 in three tabs",
        ["press #13\n", "press #14\n", 'done "Opened the pages."\n'],
        [bar(root + "news.html"), *tabs],
        [[bar(root + path + ".html"), *tabs], [bar(root + "docs.html"), *tabs]],
        app="Safari",
    )
    assert result.status == expected, result


@pytest.mark.parametrize(
    "mode,card,expected", [("3D mode", True, "unverified"), ("2D mode", False, "unverified"), ("2D mode", True, "done")]
)
def test_maps_needs_an_active_view_and_the_place_card(mode, card, expected):
    control = dict(ICON, title="3D mode")
    search = dict(ICON, n=4, role="AXSearchField", title="Apple Maps", value="Grand Canyon")
    after = [dict(control, title=mode), search]
    if card:
        after.append(dict(ICON, n=10, title="Directions"))
    result, _, _ = run(
        "Show me the Grand Canyon in 3D in Maps",
        ["press #2\n", 'done "Showing the Grand Canyon in 3D in Maps."\n'],
        [control, search],
        [after],
        app="Maps",
    )
    assert result.status == expected, result


def test_trash_evidence_requires_approval_and_a_complete_finder_read():
    from freefall.brain import table_proof

    brain, *_ = _live([], platform="macos")
    brain.task = "Move draft.txt from Desktop to Trash"
    brain.frontmost_app = lambda: "Finder"
    desktop = dict(ICON, n=14, role="AXStaticText", value="Desktop")
    file = dict(ICON, n=19, role="AXImage", title="draft.txt")
    before = table(desktop, file, seq=1, size=SIZE)
    after = table(desktop, seq=2, size=SIZE)
    after.app = before.app = "Finder"
    brain.elements = ElementStore()
    brain.elements.put(after)
    delete = table_proof.Ran(1, "press", True, False, keys=("cmd", "delete"), table=before)
    table_proof.record_for(brain).lines.extend(
        [table_proof.Ran(1, "el_press", True, False, element=file, table=before), delete]
    )
    assert not done_state.trash_moved(brain)
    delete.asked = True
    assert done_state.trash_moved(brain)
    after.truncated = True
    assert not done_state.trash_moved(brain)
    after.truncated = False
    after.elements[19] = file
    assert not done_state.trash_moved(brain)
    del after.elements[19]
    brain._confirmation_refused = True
    assert not done_state.trash_moved(brain)
