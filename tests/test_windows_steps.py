import asyncio

import pytest

from freefall.brain import windows_steps
from freefall.commands import parse_line


@pytest.mark.parametrize(
    "task",
    [
        "Open Notepad and type the words hi",
        "please open the calculator, then add 2 and 2",
        "start a new Paint window and draw",
    ],
)
def test_a_task_that_starts_by_opening_an_app_gets_the_open_line(task):
    assert parse_line(windows_steps.first_line(task)).verb == "open"


@pytest.mark.parametrize(
    "task",
    [
        "In the open Notepad window, type hi",
        "Open Notepad",
        "Open the file report.txt and read it",
        "Open my bank and pay",
    ],
)
def test_other_tasks_go_to_the_model(task):
    assert windows_steps.first_line(task) is None


def test_save_becomes_save_as_keys_the_parser_reads():
    lines = windows_steps.save_lines('save "Desktop\\\\ffnote"')
    assert lines[0] == "press ctrl+shift+s"
    commands = [parse_line(line) for line in lines]
    assert [c.verb for c in commands] == ["press", "wait", "press", "type", "press", "wait"]
    assert commands[3].args["text"] == "%USERPROFILE%\\Desktop\\ffnote"


def test_other_lines_and_bad_names_are_left_alone():
    assert windows_steps.save_lines('type "save \\"x\\""') is None
    assert windows_steps.save_lines('save "a|b"') is None


def test_expand_replaces_a_save_line_split_across_chunks():
    async def chunks():
        for chunk in ('type "a"\nsa', 've "ffnote"\ndone "ok"'):
            yield chunk

    async def read():
        return "".join([part async for part in windows_steps.expand(chunks())])

    text = asyncio.run(read())
    assert text.startswith('type "a"\npress ctrl+shift+s\n')
    assert 'type "ffnote"\n' in text and text.endswith('done "ok"')
