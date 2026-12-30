import asyncio
import json
from pathlib import Path

import pytest
from brain_host import as_brain_host
from test_done_needs_post_input_frame import push, typed_brain
from test_frame_hold_turn import MAYBE_PASSWORD
from test_navigation_and_save import editor, run

from freefall.brain import done_proof, done_state, loop
from freefall.commands import MUTATING, Command, Rejected, parse_line
from freefall.safety.gate import SafetyGate


@pytest.fixture(autouse=True)
def mac(monkeypatch):
    as_brain_host(monkeypatch, "macos")


QUEUE = json.loads((Path(__file__).parent / "e2e_macos/hard/hard-010-revision-queue.json").read_text())


@pytest.mark.parametrize("profile", ["main", "floor"])
@pytest.mark.parametrize(
    "path",
    [
        "File > Move to Trash",
        "Message > Send",
        "App > Quit",
        "Cart > Pay",
        "Source > Commit",
        "File > Save",
        "View > Show Path Bar > Send",
        "View > show Path Bar",
        "File > Close",
        "File > Delete",
        "File > Print",
        "File > Export",
        "File > Share",
        "Account > Sign Out",
        "Format > Font > Bold",
    ],
)
def test_menu_requires_confirmation_even_with_prompts_off(profile, path):
    cmd = parse_line(f'menu "{path}"')
    assert isinstance(cmd, Command) and cmd.args["text"] == path and cmd.verb in MUTATING
    gate = SafetyGate(profile=profile, confirmations=False, platform="macos")
    verdict = gate.ordered_verdict(cmd, asyncio.run(gate.assess(cmd)))
    assert verdict.action == "confirm" and verdict.force


@pytest.mark.parametrize("line", ['menu "File"', 'menu "File >> Save"', 'menu "A>B>C>D"', "menu File > Save"])
def test_bad_path(line):
    assert isinstance(parse_line(line), Rejected)


@pytest.mark.parametrize("score", [0.80, 0.97])
def test_revision_queue_needs_another_turn_and_clean_readback(score):
    for task in [QUEUE["goal"], *(item["text"] for item in QUEUE["followups"])]:
        assert done_proof.revision_task(task)
    task = QUEUE["followups"][-1]["text"]
    before = dict(editor(file="Atlas.txt"), value="Atlas / v3 / internal")
    result, calls, _ = run(
        task, ['type "released"\npress cmd+s\n', 'done "Saved."\n'], [before], [[before]], score=score
    )
    assert len(calls) == 2 and result.status != "done"


@pytest.mark.parametrize("after", [None, "dirty", "copy", "unchanged", "saved"])
def test_written_revision_requires_saved_original(after):
    task = QUEUE["followups"][-1]["text"]
    before = dict(editor(file="Atlas.txt"), value="Atlas / v3 / internal")
    row = dict(before, value="Atlas / v3 / released", editor_dirty=after == "dirty")
    if after == "copy":
        row["editor_file"] = "Atlas copy 2.txt"
    rows = None if after is None else [before if after == "unchanged" else row]
    result, _, _ = run(task, ['type "released"\npress cmd+s\ndone "Saved."\n'], [before], [[before], rows])
    assert (result.status == "done") == (after == "saved"), result


def test_focus_hold_after_ack_waits_for_capture_without_replanning(monkeypatch):
    monkeypatch.setattr(loop, "HOLD_TURN_AFTER_S", 0.01)
    brain, provider, _ = typed_brain([])
    first = brain.ring.newest()
    brain._input_seq, brain._input_client_t = first.seq, 1.5
    brain.frames_held = lambda: (MAYBE_PASSWORD, first.t)
    brain.cfg.frames_held_max_s = 1.0

    async def recover():
        pending = asyncio.create_task(brain._wait_frames(hold_turn=True))
        await asyncio.sleep(0.2)
        assert not pending.done()
        brain.frames_held = lambda: None
        push(brain, first, 1.6)
        assert await pending is None
        assert await brain._frame_after_input() is brain.ring.newest()

    asyncio.run(recover())
    assert not provider.calls and not brain.feedback


def test_interrupted_revision_cannot_be_proved_by_a_later_replacement():
    pending = done_proof.revision_task(QUEUE["goal"])
    for step in QUEUE["followups"]:
        pending = done_state.revision_dependency(pending, step["text"])
        assert pending
    brain, _, _ = typed_brain([])
    brain.task = QUEUE["followups"][-1]["text"]
    brain.unfinished_revision = pending
    assert brain._stepdone_guard()
    assert done_state.unconfirmed(brain)
    assert not done_state.revision_dependency(pending, "Open Calculator")
    assert not done_state.revision_dependency(False, brain.task)


def test_menu_close_marks_floor_screen_stale():
    gate = SafetyGate(profile="floor", platform="macos")
    assert gate.floor_marks_stale(parse_line('menu "File > Close"'), (), "com.apple.TextEdit") is True


@pytest.mark.parametrize(
    "path",
    [
        "Edit > Transformations > Make Upper Case",
        "Edit > Transformations > Make Lower Case",
        "Edit > Transformations > Capitalize",
        "View > Show Path Bar",
        "View > Hide Path Bar",
        "View > Show Status Bar",
        "View > Hide Status Bar",
        "Format > Make Plain Text",
        "Format > Make Rich Text",
    ],
)
def test_local_menu_only_on_mac_floor(path, monkeypatch):
    cmd = parse_line(f'menu "{path}"')
    for platform in ("macos", "windows", "linux"):
        as_brain_host(monkeypatch, platform)
        for profile in ("main", "floor"):
            gate = SafetyGate(profile=profile, platform=platform)
            verdict = gate.ordered_verdict(cmd, asyncio.run(gate.assess(cmd)))
            if platform == "macos" and profile == "floor":
                assert verdict.action == "allow"
                assert loop._flagged(cmd, verdict).args.get("local_menu") is True
                assert gate.floor_marks_stale(cmd, (), "com.apple.TextEdit")
            else:
                assert verdict.action == "confirm" and verdict.force
                assert "local_menu" not in loop._flagged(cmd, verdict).args
