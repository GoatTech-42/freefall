"""Planner turns send a run of byte-identical neighbouring screenshots once.

With frames_per_turn > 1 a still screen repeats the same JPEG in the ring;
each copy was encoded into the request again (public #3526). Only exact
neighbours collapse, the newest of a run stays, and a single-frame turn is
unchanged. Fake provider and synthetic frames only: no capture, input or model.
"""

import asyncio

import pytest

from brain_host import as_brain_host
from freefall.brain import loop
from freefall.brain.loop import Brain, BrainConfig, distinct_frames
from freefall.capture.ring import FrameRing
from freefall.providers import chatgpt
from freefall.providers.fake import FakeProvider
from freefall.safety.gate import SafetyGate
from freefall.clock import SessionClock
from freefall.types import Frame

from test_guide import H, W, Recorder
from test_server import frame as wire_frame


@pytest.fixture(autouse=True)
def _mac_brain(monkeypatch):
    as_brain_host(monkeypatch, "macos")


def jpeg(color):
    return wire_frame(color=color)[13:]


A, B = jpeg("white"), jpeg("gray")


def push(ring, pattern, t0=0.1):
    for i, image in enumerate(pattern):
        ring.push(Frame(image, W, H, t0 + i))


class Recording(FakeProvider):
    """A fake provider that keeps the images of every request."""

    def __init__(self, script):
        super().__init__(script=script)
        self.sent: list[list[Frame]] = []

    async def stream(self, messages, *, images=(), **kwargs):
        self.sent.append(list(images))
        async for chunk in super().stream(messages, images=images, **kwargs):
            yield chunk


def brain_for(pattern, frames_per_turn, script, executor=None, guide=True, **kw):
    ring = FrameRing(8)
    push(ring, pattern)
    brain = Brain(
        provider=Recording(script),
        decider=None,
        ring=ring,
        executor=executor or Recorder(),
        gate=SafetyGate(None, platform="macos"),
        clock=SessionClock(),
        printer=lambda _: None,
        config=BrainConfig(guide=guide, dry_run=False, max_turns=3, verify_done=False, frames_per_turn=frames_per_turn),
        **kw,
    )
    return brain


def wire_images(brain, call=0):
    """The image data URLs one request carries, as a real provider encodes them."""
    _, items = chatgpt.build_input(brain.provider.calls[call]["messages"], brain.provider.sent[call])
    return [item["url"] for item in items if item["type"] == "image"]


# The helper on its own.


def frames(pattern):
    return [Frame(image, W, H, float(i), seq=i + 1) for i, image in enumerate(pattern)]


@pytest.mark.parametrize(
    ("pattern", "kept"),
    [
        ([], []),
        ([A], [1]),
        ([A, A, A], [3]),
        ([A, B, A], [1, 2, 3]),
        ([A, A, A, B, B, A], [3, 5, 6]),
        ([B, A, A], [1, 3]),
    ],
    ids=["none", "A", "AAA", "ABA", "AAABBA", "BAA"],
)
def test_only_byte_identical_neighbours_collapse_to_the_newest(pattern, kept):
    given = frames(pattern)
    out = distinct_frames(given)
    assert [f.seq for f in out] == kept
    # The very frames from the ring: their seq, time and metadata unchanged.
    assert all(any(f is g for g in given) for f in out)
    if given:
        assert out[-1] is given[-1]


def test_equal_looking_but_different_bytes_are_both_kept():
    # One byte apart (a JPEG comment): not the same image as far as bytes go.
    other = A[:2] + b"\xff\xfe\x00\x03x" + A[2:]
    assert [f.seq for f in distinct_frames(frames([A, other]))] == [1, 2]


# Through a planner turn.


@pytest.mark.parametrize(
    ("pattern", "seqs"),
    [("AAA", [3]), ("ABA", [1, 2, 3]), ("AAABBA", [3, 5, 6])],
)
def test_a_turn_sends_each_run_of_identical_frames_once(pattern, seqs):
    images = {"A": A, "B": B}
    brain = brain_for([images[c] for c in pattern], 6, ['say "OK"\n'])
    asyncio.run(brain.run("Explain the screen"))
    sent = brain.provider.sent[0]
    assert [f.seq for f in sent] == seqs
    assert sent[-1] is brain.ring.newest()
    urls = wire_images(brain)
    assert len(urls) == len(seqs)
    # Every URL that went out is a different image, except a screen that went back (A-B-A).
    assert urls == [f.data_url() for f in sent]


def test_zooms_are_numbered_after_the_screenshots_actually_sent():
    brain = brain_for([A, A, B, B], 4, ["inspect 96 64 80 70\n", 'say "OK"\n'])
    asyncio.run(brain.run("Explain the field"))
    second = brain.provider.sent[1]
    context = brain.provider.calls[1]["messages"][1].content
    assert len(second) == 3  # A, B and the zoom
    assert "Use image 2 for screen coordinates" in context
    assert "Image 3 shows inspect (96, 64, 128, 96)" in context


def test_one_frame_per_turn_sends_the_same_request_as_before(monkeypatch):
    # The default: the request must come out byte for byte as it did without
    # the filter, even when the ring holds identical frames.
    def request(filtered):
        if not filtered:
            monkeypatch.setattr(loop, "distinct_frames", list)
        brain = brain_for([A, A, B, B], 1, ["inspect 96 64 80 70\n", 'say "OK"\n'])
        asyncio.run(brain.run("Explain the field"))
        monkeypatch.undo()
        as_brain_host(monkeypatch, "macos")
        out = []
        for i in range(len(brain.provider.calls)):
            system, items = chatgpt.build_input(brain.provider.calls[i]["messages"], brain.provider.sent[i])
            out.append((system, items))
        return brain, out

    brain, filtered = request(True)
    _, unfiltered = request(False)
    assert len(filtered) == 2
    assert filtered == unfiltered
    assert [len(s) for s in brain.provider.sent] == [1, 2]
    assert brain.provider.sent[0][0] is brain.ring.newest()


# The frame freshness rules still hold with several frames per turn.


def test_no_turn_starts_while_frames_are_held_with_identical_frames():
    # The planner refuses held frames (_wait_frames): the filter runs only once a turn starts.
    held = ("password field", 0.0)
    brain = brain_for([A, A, A], 3, ['say "OK"\n'], frames_held=lambda: held)
    brain.cfg.frames_held_max_s = 0.3
    result = asyncio.run(brain.run("Explain the screen"))
    assert brain.provider.sent == []
    assert result.status != "done"


def test_a_stale_frame_after_a_hold_is_not_planned_on_even_when_a_fresh_one_looks_the_same():
    # After a hold the ring still holds frames from before it (frame_ready is
    # False for them). The fresh frame shows the same screen, byte for byte:
    # the turn waits for it and the one screenshot sent is the fresh frame.
    brain = brain_for([A, A], 3, ['say "OK"\n'], frame_ready=lambda f: f.meta.get("fresh", False))
    brain.cfg.frames_held_max_s = 2.0

    async def run():
        work = asyncio.create_task(brain.run("Explain the screen"))
        await asyncio.sleep(0.2)
        assert brain.provider.sent == []
        fresh = Frame(A, W, H, 5.0, meta={"fresh": True})
        brain.ring.push(fresh)
        await work
        return fresh

    fresh = asyncio.run(run())
    sent = brain.provider.sent[0]
    assert sent == [fresh] and sent[0] is fresh


class Unchanged(Recorder):
    """The input lands but the screen does not change: the client sends a new
    frame with the same JPEG bytes as before the input."""

    def __init__(self, ring):
        super().__init__()
        self.ring = ring

    async def execute(self, cmd, frame):
        result = await super().execute(cmd, frame)
        old = self.ring.newest()
        self.ring.push(Frame(old.jpeg, old.width, old.height, old.t + 1, meta={"after_input": True}))
        return result


def test_the_screenshot_after_an_input_is_the_frame_from_after_it():
    # The next turn needs a frame from after the last input. When that frame
    # looks exactly like the ones before, the copy kept is the new one.
    brain = brain_for([A, A], 3, ["click 40 18\n", 'done "clicked"\n'], guide=False)
    brain.executor = Unchanged(brain.ring)
    result = asyncio.run(brain.run("Click the search box"))
    assert result.status == "done" and brain.executor.seen[0] == "click 40 18"
    second = brain.provider.sent[1]
    assert len(second) == 1
    assert second[0].meta.get("after_input")
    assert second[0].seq > brain._seq_at_mutation  # newer than the ring's newest frame before the click
