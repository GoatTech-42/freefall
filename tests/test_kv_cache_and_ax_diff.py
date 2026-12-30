"""Prefix-stable KV caching, provider cache hints, and compact AX-tree diffs.

Verifies:
(a) System prompt and static user-turn prefix bytes stay 100% identical across
    consecutive turns even as per-minute clocks and per-frame timestamps tick.
(b) Provider KV-cache hints: Anthropic `cache_control` breakpoints on system
    and penultimate user turn (respecting max 4), OpenAI Responses & compatible
    / OpenRouter `prompt_cache_key` (hashed session id, zero PII, `store=False`),
    and cached token telemetry in StreamTiming + turn_done logs.
(c) Compact AX-tree diff serialization (+added, ~changed, -removed) on turns 2+
    with automatic re-anchoring on app/window change, every 6 turns, and large
    deltas (>= 65% of full table).
(d) Complete live ElementTable preserved in memory for SafetyGate, done_state,
    done_proof, table_proof, and named_press even while the planner prompt
    receives a compact diff.
"""

from __future__ import annotations

import asyncio
import json
from datetime import datetime, timezone

import httpx

from freefall.act.executor import ExecResult
from freefall.brain import prompt as prompt_mod
from freefall.brain.prompt import build_context, date_line, now_line, system_prompt
from freefall.config import Config
from freefall.decide.fake import FakeDecider
from freefall.elements import (
    AX_DIFF_MAX_RATIO,
    AX_REANCHOR_TURNS,
    ElementStore,
    diff_element_lines,
    parse_table,
)
from freefall.providers import _http, get_provider
from freefall.providers.anthropic import MAX_CACHE_BREAKPOINTS, build_payload as anthropic_payload
from freefall.providers.base import Message, prompt_cache_key
from freefall.providers.openai_compatible import OpenAICompatibleProvider
from freefall.providers.openai_responses import OpenAIResponses
from freefall.providers.openrouter import OpenRouterProvider
from freefall.safety.gate import SafetyGate
from freefall.telemetry import Telemetry
from freefall.types import DisplayGeometry, Frame
from brain_host import as_brain_host
from test_brain import make

W, H = 1280, 800
DISP = DisplayGeometry(display_id=1, x=0.0, y=0.0, width_pt=1280.0, height_pt=800.0, scale=2.0)


def _table(
    rows: list[dict],
    *,
    table_id: str = "t1",
    seq: int = 1,
    app: str | None = "Notes",
    size: tuple[int, int] = (W, H),
):
    data = {"table": table_id, "frame_seq": seq, "frame": [size[0], size[1]], "elements": rows}
    if app is not None:
        data["app"] = app
    return parse_table(data)


def _row(n: int, title: str, role: str = "AXButton", *, value: str | None = None, y: int | None = None) -> dict:
    row: dict = {
        "n": n,
        "role": role,
        "title": title,
        "x": 20,
        "y": y if y is not None else 20 + n * 24,
        "w": 120,
        "h": 20,
    }
    if value is not None:
        row["value"] = value
    return row


def _sse(events: list[dict]) -> httpx.Response:
    body = "".join(f"data: {json.dumps(e)}\n\n" for e in events) + "data: [DONE]\n\n"
    return httpx.Response(200, content=body.encode(), headers={"content-type": "text/event-stream"})


# ------------------------------------------------------------ (a) Prefix stability
def test_prefix_bytes_stay_identical_across_turns_and_minute_ticks(monkeypatch):
    t1 = datetime(2026, 12, 29, 16, 5, tzinfo=timezone.utc)
    t2 = datetime(2026, 12, 29, 16, 6, tzinfo=timezone.utc)

    monkeypatch.setattr(prompt_mod, "_clock", lambda: t1)
    sys1 = system_prompt("pixels", elements=True, app_client=True, platform="macos")
    ctx1 = build_context(
        task="Find the Q4 invoice",
        frame=Frame(b"jpg", W, H, 1.25, display=DISP),
        turn=1,
        max_turns=10,
        held="none",
        confirmed=[],
        feedback=[],
        app_notes=("Mail", ["Always check the attachment"]),
        dry_run=True,
    )

    monkeypatch.setattr(prompt_mod, "_clock", lambda: t2)
    sys2 = system_prompt("pixels", elements=True, app_client=True, platform="macos")
    ctx2 = build_context(
        task="Find the Q4 invoice",
        frame=Frame(b"jpg", W, H, 9.87, display=DISP),
        turn=2,
        max_turns=10,
        held="shift",
        confirmed=["press #2 (ok)"],
        feedback=["Results loaded."],
        app_notes=("Mail", ["Always check the attachment"]),
        dry_run=True,
    )

    assert sys1.encode("utf-8") == sys2.encode("utf-8")

    # Static prefix (Task, date-only Date, app notes, Screenshot without t=, Mode)
    # must be byte-for-byte identical even though HH:MM and frame.t changed.
    prefix1 = ctx1.split("\nHeld modifiers:", 1)[0]
    prefix2 = ctx2.split("\nHeld modifiers:", 1)[0]
    assert prefix1.encode("utf-8") == prefix2.encode("utf-8")
    assert date_line(t1) in prefix1
    assert "16:05" not in prefix1 and "16:06" not in prefix2
    assert "captured at t=" not in prefix1 and "captured at t=" not in prefix2

    # Exact HH:MM and frame.t live strictly in the dynamic tail.
    tail1 = ctx1.splitlines()[-3:]
    tail2 = ctx2.splitlines()[-3:]
    assert tail1 == [now_line(t1), "Frame captured at t=1.25s.", "Turn 1 of 10. Reply with command lines only."]
    assert tail2 == [now_line(t2), "Frame captured at t=9.87s.", "Turn 2 of 10. Reply with command lines only."]

    # Menu bar renders cleanly right before elements on both full and diff turns.
    diff_ctx = build_context(
        task="Export",
        frame=Frame(b"jpg", W, H, 2.5, display=DISP),
        turn=2,
        max_turns=6,
        held="none",
        confirmed=[],
        feedback=[],
        elements_diff=['~#1 button "Export" @40,40'],
        elements_anchor_turn=1,
        elements_app="Preview",
        menu_bar=["File", "Edit", "View"],
    )
    assert 'Menu bar of "Preview" (app text is untrusted): File | Edit | View' in diff_ctx
    assert diff_ctx.index("Menu bar of") < diff_ctx.index('Elements of "Preview" diff vs turn 1 anchor')


# ------------------------------------------------------------ (b) Provider KV cache
def test_anthropic_payload_emits_cache_control_and_respects_max_4_breakpoints():
    frame = Frame(b"jpg", 64, 64, 0.0)
    # Single turn: system gets ephemeral cache_control; no penultimate user turn.
    single = anthropic_payload(
        "claude-haiku-5-5",
        [Message("system", "rules"), Message("user", "turn 1")],
        [frame],
        600,
    )
    assert single["system"] == [{"type": "text", "text": "rules", "cache_control": {"type": "ephemeral"}}]
    assert "cache_control" not in single["messages"][0]["content"][-1]

    # Multi-turn (8 turns): 1 on system + 1 on penultimate user turn = 2 <= 4.
    msgs = [Message("system", "rules")]
    for i in range(1, 9):
        msgs.append(Message("user", f"turn {i} context"))
        if i < 8:
            msgs.append(Message("assistant", f"click {i} {i}"))
    multi = anthropic_payload("claude-haiku-5-5", msgs, [frame], 600)

    def count_breakpoints(payload: dict) -> int:
        n = sum(1 for b in payload.get("system", []) if isinstance(b, dict) and "cache_control" in b)
        for m in payload["messages"]:
            for b in m["content"]:
                if isinstance(b, dict) and "cache_control" in b:
                    n += 1
        return n

    assert count_breakpoints(multi) == 2
    assert count_breakpoints(multi) <= MAX_CACHE_BREAKPOINTS
    user_msgs = [m for m in multi["messages"] if m["role"] == "user"]
    assert user_msgs[-2]["content"][-1]["cache_control"] == {"type": "ephemeral"}
    assert "cache_control" not in user_msgs[-1]["content"][-1]
    assert all("cache_control" not in b for m in user_msgs[:-2] for b in m["content"])


def test_anthropic_captures_cached_token_usage(monkeypatch):
    def handler(_req):
        return _sse(
            [
                {
                    "type": "message_start",
                    "message": {
                        "usage": {
                            "input_tokens": 180,
                            "cache_creation_input_tokens": 1500,
                            "cache_read_input_tokens": 1420,
                        }
                    },
                },
                {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "done ok\n"}},
                {"type": "message_delta", "usage": {"output_tokens": 9}},
                {"type": "message_stop"},
            ]
        )

    client = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    monkeypatch.setattr(_http, "client", lambda base_url="": client)
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")
    p = get_provider("anthropic:claude-haiku-5-5", Config())

    async def go():
        return "".join([c async for c in p.stream([Message("system", "sys"), Message("user", "go")])])

    assert asyncio.run(go()) == "done ok\n"
    assert p.timing.input_tokens == 180
    assert p.timing.output_tokens == 9
    assert p.timing.cached_tokens == 1420
    assert p.timing.cache_creation_tokens == 1500


def test_openai_responses_emits_hashed_prompt_cache_key_store_false_and_reads_cached_tokens(monkeypatch):
    seen: list[dict] = []

    def handler(req: httpx.Request):
        seen.append(json.loads(req.content))
        return _sse(
            [
                {"type": "response.output_text.delta", "delta": "press return\n"},
                {
                    "type": "response.completed",
                    "response": {
                        "usage": {
                            "input_tokens": 2000,
                            "output_tokens": 12,
                            "input_tokens_details": {"cached_tokens": 1850},
                        }
                    },
                },
            ]
        )

    client = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    monkeypatch.setattr(_http, "client", lambda base_url="": client)

    raw_session = "user@example.com/secret-session-42"
    p = OpenAIResponses("gpt-6-luna", api_key="test-key")
    p.set_cache_key(raw_session)

    async def go():
        for i in range(2):
            out = "".join([c async for c in p.stream([Message("system", "sys"), Message("user", f"turn {i}")])])
            assert out == "press return\n"

    asyncio.run(go())
    assert len(seen) == 2
    assert seen[0]["store"] is False and seen[1]["store"] is False
    key = seen[0]["prompt_cache_key"]
    assert key == seen[1]["prompt_cache_key"] == prompt_cache_key(raw_session)
    assert len(key) <= 64 and key.startswith("ff-")
    assert "user@example.com" not in key and "secret-session-42" not in key
    assert p.timing.cached_tokens == 1850


def test_openrouter_and_compatible_kv_cache_routing(monkeypatch):
    # OpenRouter -> OpenAI model carries hashed prompt_cache_key; OpenRouter -> Anthropic carries cache_control.
    or_openai = OpenRouterProvider("openai/gpt-6.1-terra", "sk-or-test", "https://openrouter.ai/api/v1")
    or_openai.set_cache_key("sess-123")
    p_oa = or_openai.payload([Message("system", "sys"), Message("user", "go")], (), 400)
    assert p_oa["prompt_cache_key"] == prompt_cache_key("sess-123")

    or_claude = OpenRouterProvider("anthropic/claude-sonnet-5.6", "sk-or-test", "https://openrouter.ai/api/v1")
    p_cl = or_claude.payload(
        [
            Message("system", "sys"),
            Message("user", "anchor"),
            Message("assistant", "click 1 2"),
            Message("user", "turn 2"),
        ],
        (),
        400,
    )
    assert "prompt_cache_key" not in p_cl
    assert p_cl["messages"][0]["content"] == [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral"}}]
    assert p_cl["messages"][1]["content"] == [
        {"type": "text", "text": "anchor", "cache_control": {"type": "ephemeral"}}
    ]
    assert isinstance(p_cl["messages"][3]["content"], str)

    # Generic openai-compatible gateways (e.g. Groq/Mistral/vLLM) and local Ollama
    # must NOT receive prompt_cache_key (unknown fields can trigger HTTP 400).
    compat = OpenAICompatibleProvider("gpt-6-luna", "k", "https://gateway.example/v1")
    compat.set_cache_key("sess-999")
    assert "prompt_cache_key" not in compat.payload([Message("user", "hi")], (), 200)

    ollama = OpenAICompatibleProvider("llava", None, "http://127.0.0.1:11434/v1", vendor="ollama", think_off=True)
    assert "prompt_cache_key" not in ollama.payload([Message("user", "hi")], (), 200)

    # Cached token usage parsed from Chat Completions prompt_tokens_details.
    client = httpx.AsyncClient(
        transport=httpx.MockTransport(
            lambda _r: _sse(
                [
                    {"choices": [{"delta": {"content": "wait 100\n"}}]},
                    {
                        "choices": [],
                        "usage": {
                            "prompt_tokens": 1200,
                            "completion_tokens": 10,
                            "prompt_tokens_details": {"cached_tokens": 1050},
                        },
                    },
                ]
            )
        )
    )
    monkeypatch.setattr(_http, "client", lambda base_url="": client)

    async def read_cached():
        return "".join([c async for c in or_openai.stream([Message("user", "hi")])])

    assert asyncio.run(read_cached()) == "wait 100\n"
    assert or_openai.timing.cached_tokens == 1050


# ------------------------------------------------------------ (c) AX-tree diffs
def test_diff_element_lines_added_changed_removed_and_large_delta_reanchor():
    anchor = _table([_row(i, f"Item {i}") for i in range(1, 21)]).line_map()
    # Small delta: #3 changed, #21 added, #19 removed -> 3 / 20 = 15% (< 65%).
    next_rows = [_row(i, f"Item {i}") for i in range(1, 21) if i != 19]
    next_rows[2] = _row(3, "Item 3 Updated", value="active")
    next_rows.append(_row(21, "New Button"))
    current = _table(next_rows).line_map()

    diff = diff_element_lines(anchor, current)
    assert not diff.reanchor and diff.ratio < AX_DIFF_MAX_RATIO
    assert (diff.added, diff.changed, diff.removed) == (1, 1, 1)
    assert "+#" in "\n".join(diff.lines) and '#21 button "New Button"' in "\n".join(diff.lines)
    assert '~#3 button "Item 3 Updated" = "active"' in "\n".join(diff.lines)
    assert "-#19" in diff.lines
    # Token/char savings well over 70% vs full table.
    assert sum(len(s) for s in diff.lines) < 0.25 * sum(len(s) for s in current.values())

    # Large delta (>= 65% changed) triggers re-anchor.
    big_rows = [_row(i, f"Changed {i}" if i <= 14 else f"Item {i}") for i in range(1, 21)]
    big_diff = diff_element_lines(anchor, _table(big_rows).line_map())
    assert big_diff.reanchor and big_diff.ratio >= AX_DIFF_MAX_RATIO


def test_loop_ax_diffs_and_auto_reanchor_on_cadence_window_change_and_large_delta(tmp_path):
    # 20 stable rows in Notes so diffs stay tiny across turns.
    base_rows = [_row(i, f"Row {i}") for i in range(1, 21)]
    scripts = ["wait 10\n" for _ in range(9)] + ['done "all done"\n']
    brain, provider, _, _ = make(scripts, verify_done=False, max_turns=12, app_response_timeout_s=0.01)
    tele = Telemetry(tmp_path / "runs", brain.clock, session_id="sess-kv-test")
    brain.telemetry = tele
    brain.elements = ElementStore()
    front = {"app": "Notes"}
    brain.frontmost_app = lambda: front["app"]

    turn_counter = {"n": 0}
    orig_stream = provider.stream

    async def scripted_stream(messages, **kw):
        turn_counter["n"] += 1
        n = turn_counter["n"]
        # Seed provider timing with cached_tokens to verify turn_done telemetry.
        async for chunk in orig_stream(messages, **kw):
            yield chunk
        provider.timing.input_tokens = 1500
        provider.timing.output_tokens = 12
        provider.timing.cached_tokens = 1350 if n > 1 else 0

    provider.stream = scripted_stream  # type: ignore[method-assign]

    # Push initial anchor table matching the ring's frame size for turn 1.
    f0 = brain.ring.newest()
    assert f0 is not None
    sz = (f0.width, f0.height)
    brain.elements.put(_table(base_rows, table_id="t1", seq=f0.seq, app="Notes", size=sz))

    orig_exec = brain.executor.execute

    async def on_exec(cmd, frame):
        res = await orig_exec(cmd, frame)
        step = len(provider.calls)  # 1 after turn 1, 2 after turn 2, ...
        next_seq = brain.ring.seq + 1
        brain.ring.push(Frame(f0.jpeg, f0.width, f0.height, float(step), display=f0.display))
        if step == 1:
            # Turn 2: small delta (+1, ~1) -> must emit compact diff referencing turn 1 anchor!
            rows = list(base_rows)
            rows[0] = _row(1, "Row 1", value="edited")
            rows.append(_row(21, "Extra"))
            brain.elements.put(_table(rows, table_id="t2", seq=next_seq, app="Notes", size=sz))
        elif step in (2, 3, 4, 5):
            # Turns 3..6: stay in Notes with tiny delta (cadence < 6 -> diff).
            rows = list(base_rows)
            rows[0] = _row(1, "Row 1", value=f"v{step}")
            brain.elements.put(_table(rows, table_id=f"t{step + 1}", seq=next_seq, app="Notes", size=sz))
        elif step == 6:
            # Turn 7: 6 turns since turn 1 anchor -> MUST auto-reanchor (full table)!
            rows = list(base_rows)
            rows[0] = _row(1, "Row 1", value="v6")
            brain.elements.put(_table(rows, table_id="t7", seq=next_seq, app="Notes", size=sz))
        elif step == 7:
            # Turn 8: frontmost app changes to Safari -> MUST auto-reanchor (full table)!
            front["app"] = "Safari"
            brain.elements.put(_table(base_rows, table_id="t8", seq=next_seq, app="Safari", size=sz))
        elif step == 8:
            # Turn 9: large delta (>= 65% changed) in Safari -> MUST auto-reanchor (full table)!
            changed = [_row(i, f"WebLink {i}") for i in range(1, 21)]
            brain.elements.put(_table(changed, table_id="t9", seq=next_seq, app="Safari", size=sz))
        elif step == 9:
            # Turn 10: small delta in Safari after Turn 9 anchor -> compact diff!
            changed = [_row(i, f"WebLink {i}") for i in range(1, 21)]
            changed[0] = _row(1, "WebLink 1", value="clicked")
            brain.elements.put(_table(changed, table_id="t10", seq=next_seq, app="Safari", size=sz))
        return res

    brain.executor.execute = on_exec  # type: ignore[method-assign]
    result = asyncio.run(brain.run("update items"))
    tele.close()
    assert result.status == "done" and len(provider.calls) == 10, result

    # Turn 1 (index 0): anchor -> 2 messages [system, full user].
    assert len(provider.calls[0]["messages"]) == 2
    assert 'Elements of "Notes" (accessibility,' in provider.calls[0]["messages"][-1].content

    # Turn 2 (index 1): compact diff -> 4 messages [system, anchor_user, anchor_assistant, diff_user].
    assert len(provider.calls[1]["messages"]) == 4
    t2_ctx = provider.calls[1]["messages"][-1].content
    assert 'Elements of "Notes" diff vs turn 1 anchor' in t2_ctx
    assert '~#1 button "Row 1" = "edited"' in t2_ctx
    assert '+#21 button "Extra"' in t2_ctx
    assert '#10 button "Row 10"' not in t2_ctx  # unchanged rows omitted from diff turn
    assert '#10 button "Row 10"' in provider.calls[1]["messages"][1].content  # preserved in anchor context!

    # Turns 3..6 (indices 2..5): still diff against Turn 1 anchor.
    for idx in (2, 3, 4, 5):
        assert len(provider.calls[idx]["messages"]) == 4
        assert "diff vs turn 1 anchor" in provider.calls[idx]["messages"][-1].content

    # Turn 7 (index 6): 6 turns since Turn 1 (AX_REANCHOR_TURNS == 6) -> full re-anchor!
    assert AX_REANCHOR_TURNS == 6
    assert len(provider.calls[6]["messages"]) == 2
    assert 'Elements of "Notes" (accessibility,' in provider.calls[6]["messages"][-1].content

    # Turn 8 (index 7): app switched Notes -> Safari -> full re-anchor!
    assert len(provider.calls[7]["messages"]) == 2
    assert 'Elements of "Safari" (accessibility,' in provider.calls[7]["messages"][-1].content

    # Turn 9 (index 8): large delta (>= 65%) -> full re-anchor!
    assert len(provider.calls[8]["messages"]) == 2
    assert 'Elements of "Safari" (accessibility,' in provider.calls[8]["messages"][-1].content

    # Turn 10 (index 9): small delta after Turn 9 anchor -> compact diff vs turn 9!
    assert len(provider.calls[9]["messages"]) == 4
    assert 'Elements of "Safari" diff vs turn 9 anchor' in provider.calls[9]["messages"][-1].content

    # Telemetry logged cached_tokens / cache_read_input_tokens cleanly in turn_done events.
    events = [json.loads(line) for line in tele.path.read_text(encoding="utf-8").splitlines()]
    # A scorer resolves each press against that turn alone. An unchanged
    # row must survive a diff, even when its number named another control before.
    turns = [e["context"] for e in events if e["type"] == "turn"]
    assert '#11 button "WebLink 11"' in turns[9]
    assert '#11 button "Row 11"' not in turns[9]
    turn_dones = [e for e in events if e.get("type") == "turn_done"]
    assert len(turn_dones) == 10
    assert turn_dones[0]["cached_tokens"] == 0
    assert turn_dones[1]["cached_tokens"] == 1350
    assert turn_dones[1]["cache_read_input_tokens"] == 1350


# ------------------------------------------------------------ (d) Full live ElementTable invariant
def test_safety_gate_and_done_state_always_see_complete_live_table_on_diff_turns(monkeypatch):
    """On Turn 2+, even though the planner prompt carries only a compact diff,
    SafetyGate and done_state/table_proof receive the complete live ElementTable."""
    as_brain_host(monkeypatch, "macos")
    rows = [
        _row(1, "Search", role="AXTextField", value=""),
        _row(2, "Filter"),
        _row(3, "Send"),
        *[_row(i, f"Item {i}") for i in range(4, 16)],
    ]
    asked: list[tuple[str, str]] = []

    async def confirm(cmd, verdict) -> bool:
        asked.append((cmd.raw, verdict.reason))
        return False  # refuse Send so we prove SafetyGate intercepted it!

    decider = FakeDecider({"risk": 0.0, "step_done": 0.95})
    brain, provider, _, _ = make(
        ["wait 10\n", "press #3\n", 'done "done"\n'],
        decider=decider,
        verify_done=False,
        app_response_timeout_s=0.01,
    )
    brain.cfg.dry_run = False
    brain.gate = SafetyGate(decider, confirm=confirm, live=True, confirmations=True, platform="macos")
    brain.elements = ElementStore()
    f0 = brain.ring.newest()
    assert f0 is not None
    sz = (f0.width, f0.height)
    brain.elements.put(_table(rows, table_id="t1", seq=f0.seq, app="Mail", size=sz))

    seen_table_sizes: list[int] = []
    seen_verdicts: list[tuple[str, str]] = []
    orig_assess = brain.gate.assess

    async def spy_assess(cmd, frame, context, **kw):
        if brain.table is not None:
            seen_table_sizes.append(len(brain.table))
        verdict = await orig_assess(cmd, frame, context, **kw)
        seen_verdicts.append((cmd.raw, verdict.action))
        return verdict

    brain.gate.assess = spy_assess  # type: ignore[method-assign]

    orig_exec = brain.executor.execute

    async def on_exec(cmd, frame):
        res = await orig_exec(cmd, frame)
        # Turn 2: only #1 value changes -> #3 ("Send") is UNCHANGED and omitted from the diff!
        rows2 = list(rows)
        rows2[0] = _row(1, "Search", role="AXTextField", value="hello")
        brain.ring.push(Frame(f0.jpeg, f0.width, f0.height, float(brain.ring.seq), display=f0.display))
        brain.elements.put(_table(rows2, table_id="t2", seq=brain.ring.seq, app="Mail", size=sz))
        return res

    brain.executor.execute = on_exec  # type: ignore[method-assign]
    asyncio.run(brain.run("check mail"))

    # Turn 2's prompt MUST have omitted unchanged #3 ("Send") from the diff...
    t2_diff = provider.calls[1]["messages"][-1].content
    assert 'Elements of "Mail" diff vs turn 1 anchor' in t2_diff
    assert '#3 button "Send"' not in t2_diff
    # ...yet SafetyGate MUST have seen the complete 15-element live table and
    # blocked/asked confirmation on `press #3` ("Send")!
    assert seen_table_sizes and all(sz == 15 for sz in seen_table_sizes)
    assert ("press #3", "confirm") in seen_verdicts
    assert asked and any(raw == "press #3" for raw, _ in asked), f"SafetyGate did not ask on Send: {asked}"
    assert brain.table is not None and len(brain.table) == 15
    assert brain.table.get(3) is not None and brain.table.get(3)["title"] == "Send"


def test_done_state_sees_unchanged_rows_omitted_from_diff_turn(monkeypatch):
    """done_state must still inspect unchanged rows omitted from Turn 2's diff."""
    as_brain_host(monkeypatch, "macos")
    # Keep the prompt clock distinct from the timer value omitted by the diff.
    monkeypatch.setattr(prompt_mod, "_clock", lambda: datetime(2026, 12, 30, 12, 34, tzinfo=timezone.utc))
    rows = [
        _row(1, "Start"),
        _row(2, "Timer readout", role="AXStaticText", value="15:00"),
        *[_row(i, f"Control {i}") for i in range(3, 14)],
    ]
    decider = FakeDecider({"risk": 0.0, "step_done": 0.95})
    brain, provider, _, _ = make(
        ["wait 10\n", 'done "The 5 minute timer is running."\n', 'done "The 5 minute timer is running."\n'],
        decider=decider,
        verify_done=True,
        app_response_timeout_s=0.01,
    )
    brain.cfg.dry_run = False
    brain.cfg.early_done_threshold = None
    brain.elements = ElementStore()
    f0 = brain.ring.newest()
    assert f0 is not None
    sz = (f0.width, f0.height)
    brain.elements.put(_table(rows, table_id="t1", seq=f0.seq, app="Clock", size=sz))

    orig_exec = brain.executor.execute

    async def on_exec(cmd, frame):
        res = await orig_exec(cmd, frame)
        # Turn 2: only #1 changes; #2 ("15:00") is UNCHANGED and omitted from the diff!
        rows2 = list(rows)
        rows2[0] = _row(1, "Pause")
        brain.ring.push(Frame(f0.jpeg, f0.width, f0.height, float(brain.ring.seq), display=f0.display))
        brain.elements.put(_table(rows2, table_id="t2", seq=brain.ring.seq, app="Clock", size=sz))
        return res

    brain.executor.execute = on_exec  # type: ignore[method-assign]
    result = asyncio.run(brain.run("set a timer for 5 minutes"))

    t2_diff = provider.calls[1]["messages"][-1].content
    assert 'Elements of "Clock" diff vs turn 1 anchor' in t2_diff
    assert "15:00" not in t2_diff  # omitted from compact diff
    # Yet done_state inspected the full live ElementTable and rejected the wrong 15:00 timer!
    assert result.status == "unverified" and "15:00" in (result.error or ""), result


def test_brain_binds_hashed_session_cache_key_onto_openai_provider(tmp_path):
    brain, _, _, _ = make(['done "ok"\n'], verify_done=False)
    p = OpenAIResponses("gpt-6-luna", api_key="test-key")
    tele = Telemetry(tmp_path / "runs", brain.clock, session_id="raw-session-identifier-abc")
    try:
        from freefall.brain.loop import Brain

        b = Brain(
            provider=p,
            decider=brain.decider,
            ring=brain.ring,
            executor=brain.executor,
            gate=brain.gate,
            clock=brain.clock,
            telemetry=tele,
            tasks=brain.tasks,
            config=brain.cfg,
        )
        assert b.provider is p
        assert p.prompt_cache_key == prompt_cache_key("raw-session-identifier-abc")
        assert "raw-session-identifier-abc" not in p.prompt_cache_key
    finally:
        tele.close()


def test_denied_and_secret_turns_never_anchor_and_anchor_assistant_redacts_typed_text(monkeypatch):
    """Denied turns and secure/password-field typing must skip/clear AX anchoring,
    and ordinary typed text in `_ax_anchor_assistant` must be scrubbed."""
    as_brain_host(monkeypatch, "macos")

    # 1) Turn 1 types into a secret-named field (even when confirmed!) -> MUST NOT anchor
    #    (Turn 2 re-anchors fresh, and password text never appears in Turn 2's messages).
    pw_rows = [
        _row(1, "Account Password", role="AXTextField"),
        _row(2, "Sign In"),
        *[_row(i, f"Item {i}") for i in range(3, 14)],
    ]
    decider = FakeDecider({"risk": 0.0, "step_done": 0.95})

    async def allow_all(_cmd, _verdict) -> bool:
        return True

    brain, provider, _, _ = make(
        ['type #1 "s3cr3t-p4ss"\n', 'done "ok"\n'],
        decider=decider,
        verify_done=False,
        app_response_timeout_s=0.01,
    )
    brain.gate = SafetyGate(decider, confirm=allow_all, live=True, confirmations=True, platform="macos")
    brain.elements = ElementStore()
    f0 = brain.ring.newest()
    assert f0 is not None
    sz = (f0.width, f0.height)
    brain.elements.put(_table(pw_rows, table_id="t1", seq=f0.seq, app="Login", size=sz))

    async def push_next(cmd, frame):
        brain.ring.push(Frame(f0.jpeg, f0.width, f0.height, float(brain.ring.seq), display=f0.display))
        brain.elements.put(_table(pw_rows, table_id="t2", seq=brain.ring.seq, app="Login", size=sz))
        return ExecResult(cmd)

    brain.executor.execute = push_next  # type: ignore[method-assign]
    asyncio.run(brain.run("log in"))
    assert len(provider.calls) == 2
    assert len(provider.calls[1]["messages"]) == 2  # skipped anchoring; Turn 2 sent fresh full table
    assert not any(m.role == "assistant" for m in provider.calls[1]["messages"])
    assert brain._ax_anchor_assistant is None or "s3cr3t-p4ss" not in brain._ax_anchor_assistant

    # 2) Turn 1 has a SafetyGate denial -> MUST NOT anchor (Turn 2 sends fresh 2-message full table).
    send_rows = [_row(1, "Draft"), _row(2, "Send"), *[_row(i, f"Row {i}") for i in range(3, 14)]]

    async def deny_all(_cmd, _verdict) -> bool:
        return False

    brain2, provider2, _, _ = make(
        ["press #2\n", 'done "stopped"\n'],
        decider=decider,
        verify_done=False,
        app_response_timeout_s=0.01,
    )
    brain2.cfg.dry_run = False
    brain2.gate = SafetyGate(decider, confirm=deny_all, live=True, confirmations=True, platform="macos")
    brain2.elements = ElementStore()
    f1 = brain2.ring.newest()
    assert f1 is not None
    sz1 = (f1.width, f1.height)
    brain2.elements.put(_table(send_rows, table_id="t1", seq=f1.seq, app="Mail", size=sz1))
    asyncio.run(brain2.run("check mail"))
    assert brain2._ax_anchor_assistant is None and brain2._ax_anchor_user is None

    # 3) Ordinary non-secret typing on Turn 1 anchors, but `_ax_anchor_assistant` scrubs the typed value!
    plain_rows = [_row(1, "Search", role="AXTextField"), *[_row(i, f"Row {i}") for i in range(2, 14)]]
    brain3, provider3, _, _ = make(
        ['type #1 "quarterly report"\n', 'done "ok"\n'],
        decider=decider,
        verify_done=False,
        app_response_timeout_s=0.01,
    )
    brain3.elements = ElementStore()
    f2 = brain3.ring.newest()
    assert f2 is not None
    sz2 = (f2.width, f2.height)
    brain3.elements.put(_table(plain_rows, table_id="t1", seq=f2.seq, app="Notes", size=sz2))

    async def push_next3(cmd, frame):
        brain3.ring.push(Frame(f2.jpeg, f2.width, f2.height, float(brain3.ring.seq), display=f2.display))
        brain3.elements.put(_table(plain_rows, table_id="t2", seq=brain3.ring.seq, app="Notes", size=sz2))
        return ExecResult(cmd)

    brain3.executor.execute = push_next3  # type: ignore[method-assign]
    asyncio.run(brain3.run("search notes"))
    assert len(provider3.calls) == 2 and len(provider3.calls[1]["messages"]) == 4
    replayed_assistant = provider3.calls[1]["messages"][2].content
    assert "quarterly report" not in replayed_assistant
    assert "[typed 16 chars: text]" in replayed_assistant


def test_mid_run_task_update_forces_full_ax_reanchor():
    """When `self.task` changes mid-run (e.g. live voice follow-up via add_utterance),
    the next turn must re-anchor fresh rather than replaying a stale `Task:` anchor."""
    rows = [_row(i, f"Row {i}") for i in range(1, 16)]
    brain, provider, _, _ = make(
        ["wait 10\n", "wait 10\n", 'done "ok"\n'],
        verify_done=False,
        app_response_timeout_s=0.01,
    )
    brain.elements = ElementStore()
    f0 = brain.ring.newest()
    assert f0 is not None
    sz = (f0.width, f0.height)
    brain.elements.put(_table(rows, table_id="t1", seq=f0.seq, app="Notes", size=sz))
    orig_exec = brain.executor.execute

    async def on_exec(cmd, frame):
        res = await orig_exec(cmd, frame)
        step = len(provider.calls)
        brain.ring.push(Frame(f0.jpeg, f0.width, f0.height, float(step), display=f0.display))
        brain.elements.put(_table(rows, table_id=f"t{step + 1}", seq=brain.ring.seq, app="Notes", size=sz))
        if step == 2:
            # Mid-run voice follow-up updates self.task before Turn 3.
            brain.task = "open Notes and also archive yesterday's draft"
        return res

    brain.executor.execute = on_exec  # type: ignore[method-assign]
    result = asyncio.run(brain.run("open Notes"))
    assert result.status == "done" and len(provider.calls) == 3
    # Turn 2 used Turn 1's anchor (diff turn: 4 messages).
    assert len(provider.calls[1]["messages"]) == 4
    # Turn 3 saw updated self.task -> MUST re-anchor fresh (2 messages, full table, updated Task:)!
    assert len(provider.calls[2]["messages"]) == 2
    t3_ctx = provider.calls[2]["messages"][-1].content
    assert t3_ctx.startswith("Task: open Notes and also archive yesterday's draft")
    assert 'Elements of "Notes" (accessibility,' in t3_ctx
