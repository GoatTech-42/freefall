import asyncio

import pytest

from brain_host import as_brain_host
from test_brain import make


@pytest.mark.parametrize(
    ("app", "shortcut"),
    [
        ("Notes", "cmd+f"),
        ("Finder", "cmd+f"),
        ("Finder", "cmd+shift+n"),
        ("Finder", "cmd+shift+g"),
        ("Safari", "cmd+l"),
        ("Google Chrome", "cmd+t"),
    ],
)
def test_observe_new_field_before_typing(app, shortcut, monkeypatch):
    as_brain_host(monkeypatch, "macos")
    brain, provider, _, _ = make(
        [f'press {shortcut}\ntype "example.org"\npress return\n', 'done "ok"\n'],
        platform="macos",
        app_client=True,
        verify_done=False,
    )
    brain.gate.profile = "floor"
    brain.frontmost_app = lambda: app
    result = asyncio.run(brain.run("find example.org"))
    assert [t.command for t in result.timings] == [f"press {shortcut}", 'done "ok"']
    assert "new field" in provider.calls[1]["messages"][-1].content


@pytest.mark.parametrize(
    ("app", "task", "hint"),
    [
        ("Code", "Remove a line from the document", "cmd+1"),
        ("System Settings", "Check the appearance", "sidebar"),
        ("Finder", "Is light or dark mode active?", "sidebar"),
    ],
)
def test_mac_planner_uses_named_controls(app, task, hint, monkeypatch):
    as_brain_host(monkeypatch, "macos")
    for profile in ("main", "floor"):
        brain, provider, _, _ = make(['done "ok"\n'], platform="macos", app_client=True, verify_done=False)
        brain.gate.profile = profile
        brain.frontmost_app = lambda: app
        asyncio.run(brain.run(task))
        assert (hint in provider.calls[0]["messages"][-1].content) == (profile == "floor")


@pytest.mark.parametrize(
    ("app", "task", "plan"),
    [
        ("Code", "Remove this line", "click 260 110\npress backspace"),
        ("System Settings", "Check appearance", 'press cmd+shift+/\ntype "Appearance"\npress down\npress return'),
        ("System Settings", "Check storage", 'press cmd+shift+/\ntype "Storage"\npress down\npress return'),
    ],
)
def test_replan_unsafe_first_route_once(app, task, plan, monkeypatch):
    as_brain_host(monkeypatch, "macos")
    brain, provider, _, _ = make([plan + "\n", 'done "ok"\n'], platform="macos", app_client=True, verify_done=False)
    brain.gate.profile = "floor"
    brain.frontmost_app = lambda: app
    result = asyncio.run(brain.run(task))
    assert [t.command for t in result.timings] == ['done "ok"']
    assert "Plan again" in provider.calls[1]["messages"][-1].content


def test_browser_opened_in_same_reply_and_main_keeps_original_plan(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    plan = 'open "Safari"\npress cmd+l\ntype "http://example.org"\npress return\n'
    for profile in ("main", "floor"):
        brain, provider, _, _ = make([plan, 'done "ok"\n'], platform="macos", app_client=True, verify_done=False)
        brain.gate.profile = profile
        brain.frontmost_app = lambda: "Finder"
        result = asyncio.run(brain.run("Open a browser and go to example.org"))
        commands = [t.command for t in result.timings]
        assert ("press return" in commands) == (profile == "main")
        assert ("new field" in provider.calls[1]["messages"][-1].content) == (profile == "floor")


def test_new_folder_after_opening_directory(monkeypatch):
    as_brain_host(monkeypatch, "macos")
    plan = 'open "Documents"\npress cmd+shift+n\ntype "Receipts"\npress return\n'
    brain, _, _, _ = make([plan, 'done "ok"\n'], platform="macos", app_client=True, verify_done=False)
    brain.gate.profile = "floor"
    brain.frontmost_app = lambda: "Finder"
    result = asyncio.run(brain.run("Create a folder in Documents"))
    assert [t.command for t in result.timings] == ['open "Documents"', "press cmd+shift+n", 'done "ok"']
