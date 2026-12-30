"""False dones on an explicit address, a JSON save and two named tabs.

Public #3653: an explicit URL was accepted on another host, a reversed path or
a subpage. Public #3654: a JSON save was accepted in another tab, or after it
dropped the other settings. Public #3656: two tabs with multiword titles stayed
unverified because the title was compared to the literal URL basename.
"""

import json

import pytest

from brain_host import as_brain_host
from test_navigation_and_save import ICON, LINK, bar, editor, run

GUIDE = "https://docs.example.org/team/guide"
OPEN_URL = "Open " + GUIDE
EDIT = "Set debug to true in config.json and save it"
SAVE = 'type "true"\npress cmd+s\ndone "Saved the change."\n'


@pytest.fixture(autouse=True)
def mac(monkeypatch):
    as_brain_host(monkeypatch, "macos")


def open_url(dest, title="Team guide", task=OPEN_URL):
    result, _, _ = run(
        task,
        ['press #2\ndone "Opened."\n'],
        [bar("https://docs.example.org/", "Docs home"), LINK],
        [[bar(dest, title)]],
    )
    return result.status


@pytest.mark.parametrize(
    "dest",
    [
        "https://docs.example.org/guide/team",
        "https://old.docs.example.org/team/guide",
        "https://docs.example.org/team/guide/archive",
        "https://docs.example.org/team",
        "https://example.org/team/guide",
        "https://docs.example.org.evil.example/team/guide",
        "https://docs.example.org/team/guides",
    ],
)
def test_explicit_address_refuses_another_host_order_or_page(dest):
    assert open_url(dest) != "done"


@pytest.mark.parametrize(
    "dest",
    [
        GUIDE,
        GUIDE + "/",
        "http://docs.example.org/team/guide",
        "https://www.docs.example.org/team/guide",
        "https://DOCS.example.org/team/guide",
        GUIDE + "?ref=nav",
        GUIDE + "#intro",
    ],
)
def test_explicit_address_allows_harmless_normalization(dest):
    assert open_url(dest) == "done"


def test_explicit_address_is_not_proved_by_a_matching_title_alone():
    assert open_url("https://docs.example.org/blog", title="Team guide docs example org") != "done"


@pytest.mark.parametrize(
    "task", [OPEN_URL + ".", "open " + GUIDE + "/ in Safari", "Open " + GUIDE.upper()[:8] + GUIDE[8:]]
)
def test_explicit_address_task_wording(task):
    assert open_url(GUIDE, task=task) == "done"
    assert open_url("https://docs.example.org/guide/team", task=task) != "done"


def doc(text, dirty=False, file="config.json"):
    return dict(editor(), value=text, editor_dirty=dirty, editor_file=file)


START = '{"debug": false, "port": 8000}'


def save(script, before, after, task=EDIT):
    result, _, _ = run(task, script, before, after)
    return result.status


def test_json_save_in_another_tab_is_not_proof():
    # Typing and Cmd+S ran while draft.json was the active document.
    before = [doc(START, file="draft.json")]
    after = [
        [doc('{"debug": true, "port": 8000}', dirty=True, file="draft.json")],
        [doc('{"debug": true, "port": 8000}')],
    ]
    assert save([SAVE], before, after) != "done"


@pytest.mark.parametrize("switch", ["press cmd+2", "click 300 20", "press ctrl+tab"])
def test_json_save_after_a_tab_switch_in_the_same_turn_is_not_proof(switch):
    script = [f'type "true"\n{switch}\npress cmd+s\ndone "Saved."\n']
    after = [[doc('{"debug": true, "port": 8000}')]]
    assert save(script, [doc(START)], after) != "done"


def test_json_save_after_a_tab_switch_in_an_earlier_turn_is_not_proof():
    script = ['type "true"\n', "press cmd+2\n", 'press cmd+s\ndone "Saved."\n']
    after = [[doc(START, dirty=True)], [doc('{"debug": true, "port": 8000}')], [doc('{"debug": true, "port": 8000}')]]
    assert save(script, [doc(START)], after) != "done"


@pytest.mark.parametrize(
    "readback",
    [
        '{"debug": true}',
        '{"debug": true, "port": 8001}',
        '{"debug": true, "port": "8000"}',
        '{"debug": true, "port": 8000.5}',
    ],
)
def test_json_save_preserves_the_other_settings(readback):
    after = [[doc(readback, dirty=True)], [doc(readback)]]
    assert save([SAVE], [doc(START)], after) != "done"


@pytest.mark.parametrize(
    "readback",
    [
        '{"debug": true, "port": 8000}',
        '{"port": 8000, "debug": true}',
        '{\n  "debug": true,\n  "port": 8000\n}\n',
    ],
)
def test_json_save_allows_reordered_or_reformatted_settings(readback):
    after = [[doc(readback, dirty=True)], [doc(readback)]]
    assert save([SAVE], [doc(START)], after) == "done"


def test_json_save_keeps_nested_settings_by_value():
    start = '{"debug": false, "db": {"host": "a", "port": 1}}'
    same = '{"db": {"port": 1, "host": "a"}, "debug": true}'
    lost = '{"debug": true, "db": {"host": "a"}}'
    assert save([SAVE], [doc(start)], [[doc(same, dirty=True)], [doc(same)]]) == "done"
    assert save([SAVE], [doc(start)], [[doc(lost, dirty=True)], [doc(lost)]]) != "done"


def test_json_save_select_all_before_typing_still_proves():
    script = ['press cmd+a\ntype "{\\"debug\\": true, \\"port\\": 8000}"\npress cmd+s\ndone "Saved."\n']
    text = '{"debug": true, "port": 8000}'
    assert save(script, [doc(START)], [[doc(text, dirty=True)], [doc(text, dirty=True)], [doc(text)]]) == "done"


@pytest.mark.parametrize(
    "task,readback",
    [
        ("Set debug to true and port to 8001 in config.json and save it", {"debug": True, "port": 8001}),
        ("Set debug to true and remove port in config.json and save it", {"debug": True}),
        ("Remove the port and host keys from config.json and save it", {"debug": False}),
    ],
)
def test_tasks_that_edit_or_remove_several_keys_are_not_refused(task, readback):
    text = json.dumps(readback)
    start = '{"debug": false, "port": 8000, "host": "x"}'
    assert save([SAVE], [doc(start)], [[doc(text, dirty=True)], [doc(text)]], task=task) == "done"


TABS_TASK = "open the user guide and release notes pages of docs.example.org in two tabs"


def tabs(titles, first, second, task=TABS_TASK):
    radios = [dict(ICON, n=i, role="AXRadioButton", title=t) for i, t in enumerate(titles, 12)]
    result, _, _ = run(
        task,
        ["press #13\n", 'done "Opened both pages."\n'],
        [bar(first, titles[0]), *radios],
        [[bar(second, titles[1]), *radios]],
        app="Safari",
    )
    return result.status


@pytest.mark.parametrize(
    "first,second",
    [
        ("https://docs.example.org/user-guide", "https://docs.example.org/release-notes.html"),
        ("https://docs.example.org/User%20Guide/", "https://docs.example.org/Release%20Notes.htm"),
        ("https://docs.example.org/user_guide", "https://docs.example.org/release_notes"),
    ],
)
def test_multiword_tab_pages_are_verified(first, second):
    assert tabs(("User Guide", "Release Notes"), first, second) == "done"


@pytest.mark.parametrize(
    "first,second",
    [
        ("https://other.example.org/user-guide", "https://other.example.org/release-notes"),
        ("https://docs.example.org/user-guide", "https://docs.example.org/user-guide"),
        ("https://docs.example.org/user-guide-old", "https://docs.example.org/release-notes"),
        ("https://docs.example.org/userguide", "https://docs.example.org/release-notes"),
    ],
)
def test_multiword_tab_pages_still_need_the_host_and_each_page(first, second):
    assert tabs(("User Guide", "Release Notes"), first, second) == "unverified"


def test_one_url_cannot_verify_two_requested_tabs():
    task = "open the User Guide and User-Guide pages of docs.example.org in two tabs"
    url = "https://docs.example.org/user-guide"
    assert tabs(("User Guide", "User-Guide"), url, url, task=task) == "unverified"
    assert tabs(("User Guide", "User-Guide"), url, "https://docs.example.org/User%20Guide", task=task) == "unverified"
