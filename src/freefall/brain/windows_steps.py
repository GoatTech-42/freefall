"""Steps a small model gets wrong on Windows, done for it.

A small local planner types a task's text before the app it names is open,
and cannot work a Save dialog. So on Windows:

- a task that starts "open <app> and ..." gets its `open` line written for it
  on the first turn, without asking the model;
- `save "Desktop\\name"` in a reply becomes the keys that work the Save As
  dialog.

Both only write ordinary command lines: every one of them is parsed, checked
by the safety gate and confirmed like a line the model wrote.
"""

from __future__ import annotations

import re
from collections.abc import AsyncIterator

_OPEN_FIRST = re.compile(
    r"^\s*(?:please\s+)?(?:open|start|launch)\s+(?:the\s+|a\s+|an\s+)?(?:new\s+)?"
    r"(notepad|wordpad|paint|calculator|file explorer|settings|microsoft edge|edge|word|excel)"
    r"(?:\s+window)?\s*(?:,\s*(?:and\s+then\s+|and\s+|then\s+)?|\s+and\s+then\s+|\s+and\s+|\s+then\s+)\S",
    re.IGNORECASE,
)
_SAVE = re.compile(r'^\s*save\s+"([^"<>|?*\r\n]{1,200})"\s*$')
_USER_FOLDERS = {"desktop": "Desktop", "documents": "Documents", "downloads": "Downloads"}


def first_line(task: str) -> str | None:
    """The `open` line a task starts with, or None."""
    found = _OPEN_FIRST.match(task or "")
    return f'open "{found.group(1).lower()}"' if found else None


def save_lines(line: str) -> list[str] | None:
    """The lines a `save "name"` line stands for, or None for any other line.
    Desktop, Documents and Downloads mean the user's folders; another name is
    typed as written."""
    found = _SAVE.match(line)
    if not found:
        return None
    path = found.group(1).replace("\\\\", "\\").replace("/", "\\").strip()
    head, sep, rest = path.partition("\\")
    if sep and rest and head.lower() in _USER_FOLDERS:
        path = f"%USERPROFILE%\\{_USER_FOLDERS[head.lower()]}\\{rest}"
    typed = path.replace("\\", "\\\\")
    # Save As, not Save: on a file that already has a name, ctrl+s would save
    # silently and the path would be typed into the document.
    return ["press ctrl+shift+s", "wait 1500", "press ctrl+a", f'type "{typed}"', "press return", "wait 1000"]


async def expand(stream: AsyncIterator[str]) -> AsyncIterator[str]:
    """`stream` with each `save` line replaced, given out line by line."""
    held = ""
    async for chunk in stream:
        held += chunk
        while "\n" in held:
            line, held = held.split("\n", 1)
            steps = save_lines(line)
            yield "".join(f"{step}\n" for step in steps) if steps else line + "\n"
    if held:
        steps = save_lines(held)
        yield "\n".join(steps) if steps else held


async def only(line: str) -> AsyncIterator[str]:
    yield line + "\n"
