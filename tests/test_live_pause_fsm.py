"""Tests for the Epoch-Fenced Live Stream Pause / Idle FSM."""

from __future__ import annotations

import asyncio
import json
from io import BytesIO
from types import SimpleNamespace
from unittest.mock import AsyncMock

from PIL import Image

from freefall.live import TOOLS
from freefall.live.agent import (
    QUEUED_AFTER_CONFIRM,
    StreamState,
)
from freefall.live.base import LiveEvent
from freefall.live.gemini import GeminiLiveBackend
from freefall.types import Frame

from test_live import (
    jpeg,
    live_confirm_session,
    local_session,
    next_of,
    silence,
    tone,
)
from test_live_duplex import FakeSocket, backend as duplex_backend


def _screen(color: str, w: int = 128, h: int = 96) -> bytes:
    buf = BytesIO()
    Image.new("RGB", (w, h), color).save(buf, "JPEG")
    return buf.getvalue()


def test_idle_pause_closes_valve_and_sends_zero_frames_and_zero_silent_audio():
    """IDLE_PAUSED: moving screen frames and silent mic chunks emit 0 frames
    and 0 cloud audio bytes; voiced speech wakes cleanly with pre-roll and a
    fresh re-anchor keyframe."""

    async def run():
        now = [0.0]
        s, _ = local_session()
        s.clock.now = lambda: now[0]
        await s.live_start()
        agent = s.live
        assert agent is not None
        agent.idle_pause_s = 2.0
        agent.last_activity_t = 0.0

        sent_audio: list[bytes] = []
        sent_frames: list[Frame] = []
        paused_states: list[bool] = []

        async def record_audio(pcm, rate):
            sent_audio.append(pcm)

        async def record_frame(frame, note=""):
            sent_frames.append(frame)
            return True

        async def record_paused(paused: bool):
            paused_states.append(paused)

        agent.backend.send_audio = record_audio
        agent.backend.send_frame = record_frame
        agent.backend.set_paused = record_paused

        # Advance past idle_pause_s with no speech or task: silent audio triggers IDLE_PAUSED.
        now[0] = 3.0
        agent.feed_audio(silence(0.1))
        await asyncio.sleep(0.05)
        assert agent.stream_state == StreamState.IDLE_PAUSED
        assert paused_states == [True]
        assert sent_audio == []

        # Push multiple changing screen frames (e.g. watching video / reading mail): 0 frames leave!
        for seq, color in enumerate(("red", "green", "blue", "yellow"), start=1):
            s.ring.push(Frame(_screen(color), 128, 96, now[0] + seq * 0.1, seq=seq))
            await asyncio.sleep(0.03)
        assert sent_frames == []
        assert agent.metrics.frames_sent == 0

        # More silent mic chunks stay local in pre-roll ring; 0 bytes sent to cloud.
        silent_chunk = silence(0.05)
        agent.feed_audio(silent_chunk)
        await asyncio.sleep(0.03)
        assert sent_audio == []

        # Speech onset wakes IDLE_PAUSED -> STREAMING, flushes pre-roll + voiced chunk,
        # unpauses backend, and pushes a fresh re-anchor frame immediately!
        now[0] = 4.0
        voiced_chunk = tone(0.05)
        agent.feed_audio(voiced_chunk)
        await asyncio.sleep(0.05)
        assert agent.stream_state == StreamState.STREAMING
        assert paused_states == [True, False]
        # Pre-roll + voiced chunk were both flushed without clipping.
        assert len(sent_audio) >= 2
        assert sent_audio[-1] == voiced_chunk

        # Push one fresh frame after resume: re-anchor sends it immediately.
        reanchor = Frame(_screen("purple"), 128, 96, now[0] + 0.1)
        s.ring.push(reanchor)
        await asyncio.sleep(0.08)
        assert len(sent_frames) == 1
        assert sent_frames[0].seq == reanchor.seq

        await s.live_stop()

    asyncio.run(asyncio.wait_for(run(), 5))


def test_duplex_backend_stops_zero_pcm_keepalive_while_paused():
    """GeminiInteractionsBackend must not burn zero-PCM keepalives or frames
    while paused (IDLE_PAUSED / SAFETY_PAUSED)."""

    async def run():
        sock = FakeSocket()
        b, _ = duplex_backend(sock)
        await b.connect("be brief", TOOLS)
        await b.set_paused(True)
        assert b.paused is True
        before = len(sock.sent)

        # Wait longer than 3 keepalive ticks (3 * 100 ms): zero keepalives sent!
        await asyncio.sleep(0.35)
        # Explicit audio/frame sends while paused are suppressed too.
        await b.send_audio(tone(0.04), 24000)
        assert await b.send_frame(Frame(jpeg(320, 240), 320, 240, 1.0)) is False
        assert len(sock.sent) == before

        # Unpausing resumes keepalive and frame/audio egress cleanly.
        await b.set_paused(False)
        assert b.paused is False
        assert await b.send_frame(Frame(jpeg(320, 240), 320, 240, 2.0)) is True
        assert any(e["event_type"] == "input.video.append" for e in sock.sent[before:])
        await b.close()

    asyncio.run(asyncio.wait_for(run(), 5))


def test_gemini_live_backend_sends_audio_stream_end_and_suppresses_egress_when_paused():
    async def run():
        b = GeminiLiveBackend(api_key="synthetic-key")
        b.session = SimpleNamespace(
            send_audio_end=AsyncMock(),
            send_audio=AsyncMock(),
            send_frame=AsyncMock(return_value=True),
        )
        await b.set_paused(True)
        assert b.paused is True
        b.session.send_audio_end.assert_awaited_once()
        await b.send_audio(tone(0.04), 24000)
        assert await b.send_frame(Frame(jpeg(320, 240), 320, 240, 1.0)) is False
        b.session.send_audio.assert_not_called()
        b.session.send_frame.assert_not_called()

        await b.set_paused(False)
        assert b.paused is False
        await b.send_audio(tone(0.04), 24000)
        assert await b.send_frame(Frame(jpeg(320, 240), 320, 240, 2.0)) is True
        b.session.send_audio.assert_awaited_once()
        b.session.send_frame.assert_awaited_once()

    asyncio.run(run())


def test_safety_confirm_freezes_frames_and_audio_and_fences_queued_calls_even_when_confirmed(monkeypatch):
    """SAFETY_PAUSED + epoch fencing:
    - Pausing on confirm.request freezes frames (0 sent) and mic VAD egress (0 sent),
      and increments epoch.
    - When Call #1 is CONFIRMED (approved=True), parallel queued Call #2 (act)
      and Call #3 (draw) with call_epoch < current_epoch are fenced and dropped
      with QUEUED_AFTER_CONFIRM instead of running blindly on stale state.
    - After confirm resolves, StreamValve resumes cleanly at the new epoch,
      and a fresh Call #4 emitted after confirm runs normally."""

    async def run():
        from freefall.safety.gate import SafetyGate, Verdict

        s, sent = live_confirm_session(monkeypatch)

        async def gate_assess(
            self,
            cmd,
            frame=None,
            context="",
            under="",
            targets=(),
            held=(),
            app=None,
            screen=(),
            blind="",
            focus=(),
            request=None,
        ):
            if cmd.verb == "wait":
                return Verdict("allow", "wait is safe", 0.0, backend="test", decision_ms=1.0)
            return Verdict("confirm", "risk 0.90 >= 0.6", 0.9, backend="test", decision_ms=5.0)

        monkeypatch.setattr(SafetyGate, "assess", gate_assess)
        await s.live_start()
        agent = s.live
        assert agent is not None
        assert agent.epoch == 0
        assert agent.stream_state == StreamState.STREAMING

        sent_frames: list[Frame] = []
        sent_audio: list[bytes] = []
        paused_states: list[bool] = []

        async def record_frame(frame, note=""):
            sent_frames.append(frame)
            return True

        async def record_audio(pcm, rate):
            sent_audio.append(pcm)

        async def record_paused(paused: bool):
            paused_states.append(paused)

        agent.backend.send_frame = record_frame
        agent.backend.send_audio = record_audio
        agent.backend.set_paused = record_paused

        # Override executor to acknowledge confirmed commands immediately.
        async def approve_and_ack(kind, **data):
            await sent.put((kind, data))
            if kind == "computer.commands":
                results = [dict(cmd_id=c["cmd_id"], ok=True, at=1.0, observed={"via": "test"}) for c in data["cmds"]]
                asyncio.create_task(
                    s.receive(json.dumps(dict(type="computer.command.results", data=dict(results=results))))
                )

        s.emit = approve_and_ack

        try:
            async with asyncio.timeout(5):
                # Emit 3 parallel calls at epoch 0: Call #1 triggers confirm, #2 and #3 queue behind act_lock.
                for cid, name, lines in (
                    ("a1", "act", ['type "pay now"']),
                    ("a2", "act", ["press return"]),
                    ("d1", "draw", ["box 1 1 20 20"]),
                ):
                    await agent._on_event(LiveEvent("tool_call", call_id=cid, name=name, args={"lines": lines}))

                ask = await next_of(sent, "confirm.request")
                assert agent.stream_state == StreamState.SAFETY_PAUSED
                assert agent.epoch == 1
                assert paused_states == [True]

                # During confirmation wait: changing screen frames and voiced mic audio send ZERO data!
                frames_before = len(sent_frames)
                audio_before = len(sent_audio)
                s.ring.push(Frame(_screen("blue", 1280, 831), 1280, 831, s.clock.now() + 0.1, seq=50))
                s.ring.push(Frame(_screen("green", 1280, 831), 1280, 831, s.clock.now() + 0.2, seq=51))
                agent.feed_audio(tone(0.1))
                await asyncio.sleep(0.08)
                assert len(sent_frames) == frames_before
                assert len(sent_audio) == audio_before
                assert agent.stream_state == StreamState.SAFETY_PAUSED

                # User CONFIRMS Call #1!
                await s.receive(
                    json.dumps(dict(type="confirm.reply", data=dict(confirm_id=ask["confirm_id"], approved=True)))
                )
                await asyncio.gather(*agent.tasks, return_exceptions=True)

                assert agent.stream_state == StreamState.STREAMING
                assert agent.epoch == 1
                assert paused_states == [True, False]

                # Call #1 ran; Call #2 and Call #3 were FENCED and DROPPED despite Call #1 succeeding!
                by_id = agent._answered
                assert by_id["a1"]["ok"] is True
                assert by_id["a2"] == {"ok": False, "done": [], "error": QUEUED_AFTER_CONFIRM}
                assert by_id["d1"] == {"ok": False, "done": [], "error": QUEUED_AFTER_CONFIRM}
                # Only Call #1's command reached the app (never Call #2's press return or Call #3's draw).
                assert [line for _, _, line in s.acted] == ['type "pay now"']

                # Clean resume: a fresh frame pushes immediately as re-anchor, and a new Call #4 at epoch 1 runs!
                reanchor = Frame(_screen("orange", 1280, 831), 1280, 831, s.clock.now() + 0.5)
                s.ring.push(reanchor)
                await asyncio.sleep(0.08)
                assert len(sent_frames) == frames_before + 1
                assert sent_frames[-1].seq == reanchor.seq

                await agent._on_event(LiveEvent("tool_call", call_id="a4", name="act", args={"lines": ["wait 10"]}))
                await asyncio.gather(*agent.tasks, return_exceptions=True)
                assert agent._answered["a4"]["ok"] is True
        finally:
            await s.close()

    asyncio.run(run())


def test_spoken_stop_enters_idle_pause_and_blocks_frames():
    async def run():
        s, _ = local_session()
        await s.live_start()
        agent = s.live
        assert agent is not None
        agent.duplex = True
        sent_frames: list[Frame] = []

        async def record_frame(frame, note=""):
            sent_frames.append(frame)
            return True

        agent.backend.send_frame = record_frame
        await agent._on_event(LiveEvent("transcript_in", text="stop", final=True))
        assert agent.stream_state == StreamState.IDLE_PAUSED
        s.ring.push(Frame(_screen("red"), 128, 96, s.clock.now() + 0.1, seq=99))
        await asyncio.sleep(0.08)
        assert sent_frames == []
        await s.live_stop()

    asyncio.run(asyncio.wait_for(run(), 5))


def test_parallel_task_delegate_and_add_are_epoch_fenced_while_status_stays_unblocked(monkeypatch):
    """Mutating task ops (delegate, add) queued in parallel with a confirm-gated
    act are epoch-fenced when Call #1 is confirmed, while status stays unblocked
    during the pause and post-confirm task calls succeed at the new epoch."""

    async def run():
        from freefall.safety.gate import SafetyGate, Verdict

        s, sent = live_confirm_session(monkeypatch)

        async def gate_assess(
            self,
            cmd,
            frame=None,
            context="",
            under="",
            targets=(),
            held=(),
            app=None,
            screen=(),
            blind="",
            focus=(),
            request=None,
        ):
            return Verdict("confirm", "risk 0.90 >= 0.6", 0.9, backend="test", decision_ms=5.0)

        monkeypatch.setattr(SafetyGate, "assess", gate_assess)
        await s.live_start()
        agent = s.live
        assert agent is not None

        async def approve_and_ack(kind, **data):
            await sent.put((kind, data))
            if kind == "computer.commands":
                results = [dict(cmd_id=c["cmd_id"], ok=True, at=1.0, observed={"via": "test"}) for c in data["cmds"]]
                asyncio.create_task(
                    s.receive(json.dumps(dict(type="computer.command.results", data=dict(results=results))))
                )

        s.emit = approve_and_ack
        delegated_starts: list[str] = []
        orig_start = s.start

        async def spy_start(text, **kw):
            delegated_starts.append(text)
            return await orig_start(text, **kw)

        s.start = spy_start  # type: ignore[method-assign]

        try:
            async with asyncio.timeout(5):
                # Queue confirm-gated act + parallel delegate + parallel add at epoch 0.
                await agent._on_event(
                    LiveEvent("tool_call", call_id="a1", name="act", args={"lines": ['type "pay now"']})
                )
                await agent._on_event(
                    LiveEvent(
                        "tool_call",
                        call_id="t_del",
                        name="task",
                        args={"op": "delegate", "text": "send follow-up email"},
                    )
                )
                await agent._on_event(
                    LiveEvent(
                        "tool_call",
                        call_id="t_add",
                        name="task",
                        args={"op": "add", "text": "archive receipt"},
                    )
                )

                ask = await next_of(sent, "confirm.request")
                assert agent.stream_state == StreamState.SAFETY_PAUSED
                assert agent.epoch == 1

                # Read-only status remains unblocked even during SAFETY_PAUSED!
                status_res = await agent.tool_task("status")
                assert status_res["ok"] is True

                # User CONFIRMS Call #1!
                await s.receive(
                    json.dumps(dict(type="confirm.reply", data=dict(confirm_id=ask["confirm_id"], approved=True)))
                )
                await asyncio.gather(*agent.tasks, return_exceptions=True)

                assert agent._answered["a1"]["ok"] is True
                assert agent._answered["t_del"] == {"ok": False, "error": QUEUED_AFTER_CONFIRM}
                assert agent._answered["t_add"] == {"ok": False, "error": QUEUED_AFTER_CONFIRM}
                assert delegated_starts == []
                assert s.tasks.recent(8) == []

                # A fresh task(op="add") arriving AFTER confirm resolves at epoch 1 runs cleanly.
                await agent._on_event(
                    LiveEvent(
                        "tool_call",
                        call_id="t_add_after",
                        name="task",
                        args={"op": "add", "text": "post-confirm note"},
                    )
                )
                await asyncio.gather(*agent.tasks, return_exceptions=True)
                assert agent._answered["t_add_after"]["ok"] is True
                assert len(s.tasks.recent(8)) == 1
        finally:
            await s.close()

    asyncio.run(run())
