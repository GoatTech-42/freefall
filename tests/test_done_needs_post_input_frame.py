"""A done check and a new plan need a frame captured after the last input.

Ported from public #2840 (MJ94): the frame the planner or the done check reads
must have been captured after the client posted the input, not merely have
arrived after its acknowledgement. When no such frame exists, the run stops as
unverified instead of judging, or planning again from, a screen that cannot
show the input: the input may already have worked, and doing it again is worse
than saying it was not checked.

Stricter only: these cases ended as done (or replanned) before. A fresh frame
that did not change is left to the no-change rules (#231); it is not here.

No TCP, model or OS input: a fake planner and decider against the brain.
"""

import asyncio

import pytest

from freefall.decide.fake import FakeDecider
from freefall.types import Frame
from test_brain import DISPLAY, _live

POSTED = 1.5  # when the client posted the type, on the client clock


def typed_brain(script, after_type=None, **cfg):
    """A brain whose stream sends `captured` (the first frame was captured at
    1.0, on the client clock), whose `type` the client posts at POSTED.
    `after_type(brain, prior)` runs once the type's ack is in: it may push the
    frames that reach the ring after the input."""
    brain, provider, backend, decider = _live(
        script, decider=FakeDecider({"risk": 0, "step_done": 0.99, "needs_replan": 0.0}), **cfg
    )
    first = brain.ring.newest()
    first.meta.update(captured=1.0, meta_received=True)
    run = brain.executor.execute

    async def execute(cmd, frame):
        res = await run(cmd, frame)
        if cmd.verb == "type":
            res.posted_client_t = POSTED
            if after_type is not None:
                after_type(brain, frame)
        return res

    brain.executor.execute = execute
    return brain, provider, decider


def push(brain, prior, captured):
    meta = {"meta_received": True} if captured is None else {"captured": captured, "meta_received": True}
    return brain.ring.push(
        Frame(b"\xff\xd8typed", prior.width, prior.height, brain.clock.now(), display=DISPLAY, changed=True, meta=meta)
    )


def asked_step_done(decider):
    return any("step_done" in call["questions"] for call in decider.calls)


def typed(result):
    return [t.command for t in result.timings if t.command.startswith("type")]


def test_done_is_not_judged_on_a_frame_captured_before_the_input():
    # Gap 1: the only new frame changed and arrived after the ack, but was
    # captured (1.4) before the type was posted (1.5). It cannot show the
    # typing, so the planner's done is not checked against it.
    brain, provider, decider = typed_brain(
        'type "example"\ndone "typed"\n',
        after_type=lambda b, prior: push(b, prior, captured=1.4),
        early_done_threshold=None,
    )
    result = asyncio.run(brain.run("enter the example in the field"))
    assert result.status == "unverified" and result.verified_p is None, result
    assert not asked_step_done(decider)
    assert len(provider.calls) == 1
    assert typed(result) == ['type "example"']


@pytest.mark.parametrize("late_frame", [False, True], ids=["no-new-frame", "frame-captured-before"])
def test_no_frame_after_the_input_stops_unverified_instead_of_planning_again(late_frame):
    # Gap 2: the type was acknowledged but no frame captured after it came
    # (none at all, or one captured at 1.4). Planning again from that screen
    # could type the text a second time: stop, not checked.
    brain, provider, decider = typed_brain(
        ['type "example"\n', 'type "again"\n', 'done "typed"\n'],
        after_type=(lambda b, prior: push(b, prior, captured=1.4)) if late_frame else None,
        early_done_threshold=None,
    )
    result = asyncio.run(brain.run("enter the example in the field"))
    assert result.status == "unverified", result
    assert len(provider.calls) == 1, "planned again from a screen captured before the input"
    assert typed(result) == ['type "example"']
    assert not asked_step_done(decider)


def test_a_frame_without_a_capture_time_on_a_timed_stream_is_not_fresh():
    # Gap 3: the stream sends `captured`, but the frame after the type came
    # with metadata and no capture time. Arriving after the ack does not
    # place it after the input on this stream, so the done is not checked
    # against it. (A client that never sends `captured` keeps the ack rule.)
    brain, provider, decider = typed_brain(
        'type "example"\ndone "typed"\n',
        after_type=lambda b, prior: push(b, prior, captured=None),
        early_done_threshold=None,
    )
    result = asyncio.run(brain.run("enter the example in the field"))
    assert result.status == "unverified" and result.verified_p is None, result
    assert not asked_step_done(decider)
    assert typed(result) == ['type "example"']


def test_a_frame_captured_after_the_input_still_verifies_done():
    # The control: the same run with a frame captured after the input (1.6)
    # is checked and ends done, on dev main and after the fix.
    brain, provider, decider = typed_brain(
        'type "example"\ndone "typed"\n',
        after_type=lambda b, prior: push(b, prior, captured=1.6),
        early_done_threshold=None,
    )
    result = asyncio.run(brain.run("enter the example in the field"))
    assert result.status == "done" and result.verified_p == 0.99, result
    assert asked_step_done(decider)
