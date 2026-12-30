"""A read of the app's controls that failed or left something out is not an app
without that control: the client says so (`truncated` in `ax.result`) and the
brain treats what is missing as unknown."""

import asyncio
from types import SimpleNamespace

from freefall.brain import readback, setting_value
from freefall.decide.base import Answer
from freefall.server.dispatch import SessionBrain
from freefall.server.session import Session

SAVE = {"role": "button", "title": "Save", "x": 5, "y": 5, "w": 20, "h": 20}
WIFI = {"role": "checkbox", "title": "Wi-Fi", "value": "0", "x": 5, "y": 5, "w": 20, "h": 20}


def query(**reply):
    async def request(*args, **kwargs):
        return {"app": "FixtureApp", "frame": [100, 100], **reply}

    s = SimpleNamespace(request=request, frame_guard=None)
    return asyncio.run(Session.ax_query(s)), s


def test_a_read_that_failed_is_unknown_and_not_an_empty_app():
    assert query(elements=[], truncated=True)[0] is None
    assert query(elements=[])[0] == []
    # Private mode still learns the window rects of that answer.
    assert query(elements=[], truncated=True, windows=[[0, 0, 9, 9]])[1].ax_windows == [[0, 0, 9, 9]]


def test_a_partial_read_keeps_what_it_found_and_says_so():
    elements, s = query(elements=[SAVE], truncated=True)
    assert elements == [SAVE] and s.ax_partial is True
    elements, s = query(elements=[SAVE])
    assert elements == [SAVE] and s.ax_partial is False


def test_the_brain_hears_that_a_read_was_partial():
    async def ax_query():
        return [SAVE]

    s = SimpleNamespace(capabilities=("ax.query",), ax_query=ax_query, ax_app="A", ax_partial=True, state={})
    brain = SimpleNamespace(executor=SimpleNamespace(s=s))
    assert asyncio.run(SessionBrain.read_controls(brain)) == [SAVE]
    assert brain.controls_partial is True


def unconfirmed(controls, partial, choice=setting_value.NOT_LISTED):
    async def read_controls():
        return controls

    async def decide(questions, text):
        return [Answer(name=q.name, kind=q.kind, choice=choice, probability=0.0) for q in questions]

    brain = SimpleNamespace(
        decider=SimpleNamespace(decide=decide),
        cfg=SimpleNamespace(dry_run=False),
        gate=SimpleNamespace(platform="windows"),
        task="Turn on Bluetooth",
        read_controls=read_controls,
        controls_partial=partial,
        _setting_task=True,
        _log=lambda *a, **k: None,
    )
    return asyncio.run(setting_value.unconfirmed(brain))


def test_a_control_missing_from_a_partial_read_does_not_refuse_a_done():
    assert unconfirmed([WIFI], partial=False) == "the control the task names is not on screen"
    assert unconfirmed([WIFI], partial=True) is None
    assert unconfirmed([SAVE], partial=False) and unconfirmed([SAVE], partial=True) is None
    # One that is listed and reads wrong still does.
    assert unconfirmed([WIFI], partial=True, choice="1").endswith(setting_value.NOT_STATE)


def test_the_same_partial_list_does_not_say_that_a_click_did_nothing():
    async def read():
        return [SAVE]

    def click(partial):
        ctx = readback.Context(
            read=read,
            stopping=lambda: False,
            changes=lambda: 0,
            before=[SAVE],
            changes0=0,
            target=None,
            partial=lambda: partial,
            wait_s=1.0,
        )
        return asyncio.run(readback.read_back("change", "click 9 9", "", ctx)).status

    assert click(partial=False) == readback.FAILED
    assert click(partial=True) == readback.UNREAD
