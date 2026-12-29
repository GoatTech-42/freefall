"""A trailing `# comment` never reaches the client.

The brain drops the comment before it parses the line, and the line it sends
in computer.commands is that same line. A client parses the line again and
has no comment rule: had the comment stayed, `type "ok" # x` would be judged
as typing ok and the client would type the whole tail. Real WebSocket frames,
a made-up model, no app, no input.
"""

import asyncio

import pytest

from brain_host import as_brain_host
from test_background_recovery import planner
from test_server import client, send, until


@pytest.mark.parametrize(
    "line, sent",
    [
        ('type "ok" # x', 'type "ok"'),
        ('open "https://example.com" # x', 'open "https://example.com"'),
        ("click 10 10 # x", "click 10 10"),
        ("click 10 10 // x", "click 10 10"),
    ],
)
def test_the_line_sent_to_the_client_has_no_comment(monkeypatch, line, sent):
    as_brain_host(monkeypatch, "macos")
    planner(monkeypatch, [[line], ['done "x"']], [])

    async def run():
        async with client("dry-run", platform="macos") as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="do it")
            return (await until(ws, "computer.commands"))["cmds"][0]["line"]

    assert asyncio.run(asyncio.wait_for(run(), 20)) == sent
