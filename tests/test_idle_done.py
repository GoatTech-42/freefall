"""A done before any action, in an acting mode, is refused once (a small model
repeated the request back and wrote done without moving a piece)."""

import asyncio

from test_brain import FakeDecider, _live, make


def test_done_before_any_action_is_refused_once_in_an_acting_mode():
    brain, provider, _, _ = _live(
        'say "Game started as White"\ndone "started"\n',
        decider=FakeDecider({"risk": 0, "step_done": 0.9}),
        refuse_idle_done=True,
    )
    result = asyncio.run(brain.run("play this chess game until it ends"))
    assert len(provider.calls) == 2, "one refusal, then the second done is taken as meant"
    assert "nothing has been done on screen" in provider.calls[1]["messages"][1].content
    assert result.status == "done"


def test_a_dry_run_done_is_never_refused_for_having_no_action():
    brain, provider, _, _ = make(
        'done "nothing to do"\n', decider=FakeDecider({"risk": 0, "step_done": 0.9}), refuse_idle_done=True
    )
    result = asyncio.run(brain.run("check the screen"))
    assert len(provider.calls) == 1 and result.status == "done"


def test_it_is_off_unless_turned_on():
    brain, provider, _, _ = _live('done "already complete"\n', decider=FakeDecider({"risk": 0, "step_done": 0.9}))
    result = asyncio.run(brain.run("close the dialog"))
    assert len(provider.calls) == 1 and result.status == "done"


def test_a_refused_attempt_counts_as_trying():
    brain, provider, _, _ = _live(
        'press win\ndone "tried"\n', decider=FakeDecider({"risk": 4, "step_done": 0.9}), refuse_idle_done=True
    )
    asyncio.run(brain.run("open the start menu"))
    assert all("nothing has been done on screen" not in c["messages"][1].content for c in provider.calls)


def test_a_turn_that_only_repeats_the_request_back_gets_one_more_turn():
    scripts = ['say "Please click your piece and then its destination square."\n', "click 640 400\n", 'done "moved"\n']
    brain, provider, _, _ = _live(scripts, decider=FakeDecider({"risk": 0, "step_done": 0.9}), refuse_idle_done=True)
    result = asyncio.run(brain.run("play this chess game until it ends"))
    assert "only spoke" in provider.calls[1]["messages"][1].content
    assert result.status != "asked" and len(provider.calls) >= 2
