"""ChatGPT plan: a step ends when its lines are complete, not after Codex's
closing message, and a Codex that hit an account error is not used again.
An app-server in memory: no process, no network."""

import asyncio
import json

import pytest

from freefall.providers import chatgpt
from freefall.providers.base import Message, ProviderError

THREAD = {"threadId": "t1"}
USAGE = {"method": "thread/tokenUsage/updated", "params": {**THREAD, "tokenUsage": {"last": {"outputTokens": 7}}}}


def call(n, *lines):
    args = {"lines": list(lines)}
    params = {**THREAD, "callId": f"c{n}", "tool": chatgpt.TOOL_NAME, "arguments": args}
    return {"id": f"s{n}", "method": "item/tool/call", "params": params}


class Codex:
    """Answers each request at once, and a turn/start with `script`."""

    made: list = []

    def __init__(self, script):
        self.script, self.q, self.got = script, asyncio.Queue(), []
        self.closed = False
        self.made.append(self)

    async def send(self, msg):
        self.got.append(msg.get("method"))
        if "method" not in msg or "id" not in msg:
            return
        answers = {
            "account/read": {"account": {"type": "chatgpt"}},
            "thread/start": {"thread": {"id": "t1"}},
            "turn/start": {"turn": {"id": "u1"}},
        }
        self.q.put_nowait({"id": msg["id"], "result": answers.get(msg["method"], {"data": []})})
        if msg["method"] == "turn/start":
            for m in self.script:
                self.q.put_nowait(json.loads(json.dumps(m)))

    async def recv(self):
        return await self.q.get()

    def stderr_tail(self):
        return ""

    async def close(self):
        self.closed = True
        self.q.put_nowait(None)


@pytest.fixture(autouse=True)
def _fresh(monkeypatch):
    monkeypatch.setattr(Codex, "made", [])


def provider(script):
    return chatgpt.ChatGPTProvider(
        "default", argv=["codex-in-memory"], transport_factory=lambda argv, cwd: Codex(script), turn_timeout_s=5
    )


async def lines(p):
    return "".join([str(d) async for d in p.stream([Message("user", "go")])]).split("\n")[:-1]


@pytest.mark.parametrize("late", [False, True])
def test_a_step_ends_with_its_lines(late):
    script = [call(1, "press cmd+t"), USAGE] + ([call(2, 'done "ok"')] if late else [])  # and never turn/completed

    async def run():
        p = provider(script)
        try:
            async with asyncio.timeout(3):
                got = await lines(p)
            await asyncio.sleep(0)
            assert p.timing.output_tokens == 7
            return got, Codex.made[0].got
        finally:
            await chatgpt.close_all()

    got, asked = asyncio.run(run())
    assert got == ["press cmd+t"] + (['done "ok"'] if late else [])
    assert "turn/interrupt" in asked


@pytest.mark.parametrize("info", ["usageLimitExceeded", "unauthorized", "badRequest"])
def test_an_account_error_gets_the_next_request_a_new_codex(info):
    failed = {"status": "failed", "error": {"message": "no", "codexErrorInfo": info}}
    script = [{"method": "turn/completed", "params": {**THREAD, "turn": failed}}]

    async def run():
        p = provider(script)
        try:
            for _ in range(2):
                with pytest.raises(ProviderError):
                    await lines(p)
            await asyncio.sleep(0.5)
            return [c.closed for c in Codex.made]
        finally:
            await chatgpt.close_all()

    assert asyncio.run(run()) == ([False] if info == "badRequest" else [True, True])
