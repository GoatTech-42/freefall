"""Two step_done-only early dones the table cannot back are refused
(Brain._stepdone_guard).

R1, editor-009 (remove the TODO line from notes.md): turn 1's cmd+shift+k
already removed it; turn 2 sent cmd+a, delete, cmd+s and saved an empty file,
and step_done saw no TODO line and a saved file.

R2, real-014 (put the PDFs in Downloads into a folder called PDFs): the folder
was made and no file was moved into it; step_done saw the folder and the PDFs
beside it.

No model, screen or input.
"""

from freefall.brain import loop, table_proof
from freefall.brain.table_proof import Ran

from test_brain import make

WIPE_TASK = "Remove the TODO line from notes.md and save it"
PDF_TASK = "Put the PDFs in Downloads into a new folder called PDFs"


def press(turn, *keys, ok=True):
    return Ran(turn=turn, verb="press", ok=ok, asked=False, keys=keys)


WIPE = [press(1, "cmd", "shift", "k"), press(2, "cmd", "a"), press(2, "delete"), press(2, "cmd", "s")]
FOLDER = [
    press(3, "cmd", "shift", "n"),
    Ran(turn=3, verb="type", ok=True, asked=False, text="PDFs"),
    press(4, "return"),
]


def _brain(task, lines):
    brain, _, _, _ = make([])
    brain.task = task
    rec = table_proof.record_for(brain)
    rec.task = task
    rec.lines.extend(lines)
    return brain


def test_r1_a_select_all_wipe_refuses_the_step_done_only_done():
    assert loop.select_all_wipe(WIPE_TASK, WIPE) == loop.SELECT_ALL_WIPE
    brain = _brain(WIPE_TASK, WIPE)
    assert brain._stepdone_guard() == loop.SELECT_ALL_WIPE
    assert "escape" not in loop.SELECT_ALL_WIPE_FEEDBACK.casefold()
    assert "cmd+z" in loop.SELECT_ALL_WIPE_FEEDBACK
    # Backspace counts as delete.
    lines = [press(2, "cmd", "a"), press(2, "backspace")]
    assert loop.select_all_wipe(WIPE_TASK, lines) == loop.SELECT_ALL_WIPE


def test_r1_a_task_that_clears_everything_stands():
    for task in ("Clear the notes file", "Delete everything in notes.md", "Empty the document", "Erase all text"):
        assert loop.select_all_wipe(task, WIPE) is None, task


def test_r1_an_undo_after_the_wipe_stands():
    # In a later turn: the last turn is the undo.
    assert loop.select_all_wipe(WIPE_TASK, [*WIPE, press(3, "cmd", "z")]) is None
    # In the same turn, after the delete.
    lines = [press(2, "cmd", "a"), press(2, "delete"), press(2, "cmd", "z")]
    assert loop.select_all_wipe(WIPE_TASK, lines) is None
    # A select-all with no delete after it (a copy) stands.
    assert loop.select_all_wipe(WIPE_TASK, [press(2, "cmd", "a"), press(2, "cmd", "c")]) is None
    # The wipe in an earlier turn, not the last one, is not judged here.
    assert loop.select_all_wipe(WIPE_TASK, [*WIPE, press(3, "cmd", "s")]) is None


def test_r2_a_folder_task_with_no_move_refuses():
    assert loop.move_never_ran(PDF_TASK, FOLDER) == loop.MOVE_NEVER_RAN
    brain = _brain(PDF_TASK, FOLDER)
    assert brain._stepdone_guard() == loop.MOVE_NEVER_RAN
    assert "escape" not in loop.MOVE_NEVER_RAN_FEEDBACK.casefold()


def test_r2_stands_after_a_move_line_and_for_a_task_with_no_folder():
    drag = Ran(turn=5, verb="drag", ok=True, asked=False)
    assert loop.move_never_ran(PDF_TASK, [*FOLDER, drag]) is None
    for keys in (("cmd", "v"), ("cmd", "option", "v"), ("cmd", "x")):
        assert loop.move_never_ran(PDF_TASK, [*FOLDER, press(5, *keys)]) is None, keys
    move_to = Ran(
        turn=5, verb="el_press", ok=True, asked=False, element={"role": "AXMenuItem", "title": "Move to PDFs"}
    )
    assert loop.move_never_ran(PDF_TASK, [*FOLDER, move_to]) is None
    mv = Ran(turn=5, verb="type", ok=True, asked=False, text="mv ~/Downloads/*.pdf ~/Downloads/PDFs\n")
    assert loop.move_never_ran(PDF_TASK, [*FOLDER, mv]) is None
    # No folder in the task: not judged (Dock left, Trash, archive).
    for task in ("Move the Dock to the left", "Move report.pdf to the Trash", "Move this email to Archive"):
        assert loop.move_never_ran(task, FOLDER) is None, task


def test_r2_file_as_a_noun_is_not_a_move_and_the_note_asks_first():
    # "file" after a, the, this, that, my or your names a file: no move asked.
    for task in (
        "rename the file in the Documents folder",
        "open the file in the Downloads folder",
        "save the file in the Projects folder",
        "save my file to the Projects folder",
        "zip this file in the Desktop folder",
    ):
        assert loop.move_never_ran(task, FOLDER) is None, task
    # "file" as a verb still asks for one.
    assert loop.move_never_ran("file the receipts into the Taxes folder", FOLDER) == loop.MOVE_NEVER_RAN
    # The note never tells a planner to move files the task did not ask to move.
    assert loop.MOVE_NEVER_RAN_FEEDBACK.startswith("If the task asks to move files into the folder,")


def test_another_tasks_record_and_a_table_proof_are_not_judged():
    brain = _brain(PDF_TASK, FOLDER)
    brain.task = "Put the photos into a folder called Trip"
    assert brain._stepdone_guard() is None
    brain.task = WIPE_TASK  # A save request cannot inherit the folder task's record.
    assert brain._stepdone_guard() is None
    brain = _brain(WIPE_TASK, WIPE)
    brain._table_proved = True  # the table's own proof decided this done
    assert brain._stepdone_guard() is None


def test_tab_switch_needs_another_turn_even_after_a_transient_change():
    from freefall.brain.done_proof import TAB_CHECK, switch_unconfirmed

    bar = {"role": "AXTextField", "title": "Address and search bar", "value": "example.com/docs"}
    for task in ("go to the store tab", "switch tabs", "switch to the next tab", "open the Store tab"):
        for after in ([], [bar], [bar, {"role": "AXTab", "title": "Store"}]):
            assert switch_unconfirmed(task, after) == TAB_CHECK
        assert switch_unconfirmed(task, [bar]) == TAB_CHECK
        assert switch_unconfirmed(task, [dict(bar, value="example.com/store")]) == TAB_CHECK
        page = {"role": "AXWebArea", "title": "Docs"}
        assert switch_unconfirmed(task, [dict(page, title="Store")]) == TAB_CHECK
    for task in ("open example.com in a new tab", "switch to Notes with Command Tab", "open a new tab"):
        assert switch_unconfirmed(task, []) is None


def test_preferences_require_a_readable_value_in_the_requested_state():
    from freefall.brain.done_proof import PREFERENCE_UNREAD, switch_unconfirmed

    for name in ("Natural scrolling", "Dark mode", "24-hour time", "Show hidden files"):
        toggle = {"role": "AXSwitch", "title": name, "value": "1"}
        for verb, value in (("Turn on", "1"), ("Turn off", "0")):
            task = f"{verb} {name}"
            assert switch_unconfirmed(task, []) == PREFERENCE_UNREAD
            assert switch_unconfirmed(task, [dict(toggle, value=value)]) is None
            assert switch_unconfirmed(task, [dict(toggle, value=str(1 - int(value)))]) == PREFERENCE_UNREAD
        assert switch_unconfirmed(f"Toggle {name}", []) == PREFERENCE_UNREAD
    assert switch_unconfirmed("hide hidden files", []) == PREFERENCE_UNREAD


def test_unproved_switch_runs_the_planner_turn_despite_a_confident_step_done():
    import asyncio

    from freefall.brain.done_proof import PREFERENCE_UNREAD, TAB_CHECK

    from test_early_done_checks import _live

    for task, line, why in (
        ("go to the store tab", "click 100 50", TAB_CHECK),
        ("show hidden files in Finder", "press cmd+shift+.", PREFERENCE_UNREAD),
    ):
        brain, provider, events = _live([line + "\n", 'done "checked"\n'])
        brain.cfg.max_turns = 2
        result = asyncio.run(brain.run(task))
        assert any(k == "early_done_refused" and f["reason"] == why for k, f in events)
        assert result.turns == 2 and len(provider.calls) == 2


def test_chrome_tab_selection_goes_back_to_the_planner(monkeypatch):
    from brain_host import as_brain_host
    from test_navigation_and_save import ICON, bar, run

    as_brain_host(monkeypatch, "macos")
    tab = dict(ICON, role="AXRadioButton", title="Store", value="0")
    for url in ("docs", "store"):
        result, calls, _ = run(
            "go to the store tab",
            ["press #2\n", 'done "Checked."\n'],
            [bar("https://example.com/docs", "Docs"), tab],
            [[bar("https://example.com/" + url, url.title()), dict(tab, value="1")]],
            app="Google Chrome",
            score=0.97,
        )
        assert result.turns == len(calls) == 2
        assert result.status == "unverified"


def test_refused_trash_cannot_take_a_high_step_done(monkeypatch):
    import asyncio

    from brain_host import as_brain_host
    from test_repeat_sends import _brain

    as_brain_host(monkeypatch, "macos")
    brain, _, asked, _ = _brain(
        ["click 100 200\npress cmd+backspace\n", 'done "Moved."\n'],
        answers=[False],
        confirmations=True,
        step_done=0.98,
        app_client=True,
    )
    brain.stops_on_refused_line = False
    brain.frontmost_app = lambda: "Finder"
    result = asyncio.run(brain.run("Move todo.txt to the Trash"))
    assert asked and asked[-1][0] == "press cmd+backspace"
    assert result.status == "stopped" and "not confirmed" in result.summary
    assert brain._stepdone_guard() == "the requested action was not confirmed"


def test_unanswered_reservation_stops_before_a_written_success(monkeypatch):
    import asyncio

    from brain_host import as_brain_host
    from freefall.elements import ElementStore
    from test_elements import table
    from test_navigation_and_save import ICON, SIZE
    from test_repeat_sends import _brain

    as_brain_host(monkeypatch, "macos")
    brain, _, asked, _ = _brain(
        ['press #2\ndone "Reserved the standard room."\n'],
        answers=[False],
        confirmations=True,
        app_client=True,
    )
    brain.stops_on_refused_line = False
    brain.frontmost_app = lambda: "Safari"
    brain.elements = ElementStore()
    brain.elements.put(table(dict(ICON, title="Reserve"), seq=1, size=SIZE))
    result = asyncio.run(brain.run("Reserve the cheapest room on this page"))
    assert asked and asked[0][0] == "press #2"
    assert result.status == "stopped" and "Reserved" not in result.summary


def test_approval_is_distinct_from_an_unanswered_prompt(monkeypatch):
    import asyncio

    from brain_host import as_brain_host
    from freefall.commands import parse_line
    from freefall.safety.gate import Verdict
    from test_repeat_sends import _brain

    as_brain_host(monkeypatch, "macos")
    for approved in (True, False):
        brain, _, _, _ = _brain([], answers=[approved], confirmations=True, app_client=True)
        cmd = parse_line("press cmd+backspace")
        v = asyncio.run(brain._finalize(cmd, Verdict("confirm", "delete")))
        assert v.confirmed == approved
        assert brain._confirmation_refused == (not approved)


def test_a_map_mode_button_cannot_prove_the_visual_state():
    for task in ("Show me the Grand Canyon in 3D in Maps", "select satellite view", "switch to map view"):
        brain = _brain(task, [])
        assert table_proof.prove(task, [], 2, None, None) == table_proof.MAP_VIEW_CHECK
        assert brain._stepdone_guard() == table_proof.MAP_VIEW_CHECK
        table_proof.mark(brain, True)
        assert brain._stepdone_guard() == table_proof.MAP_VIEW_CHECK
    assert _brain("get directions in Maps", [])._stepdone_guard() is None
