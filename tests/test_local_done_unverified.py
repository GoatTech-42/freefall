"""A done from a fully local setup is never reported as checked.

With no decider key the brain uses the offline `local` checker. Its
step_done used to answer a constant 0.5, which met done_threshold (0.5), so
every `done` a model wrote passed as verified whatever the screen showed.
A public review counted 31 false "done" with local Qwen with thinking off.
The local checker now gives no step_done verdict; the brain ends the task as
done but not confirmed (`unverified`) and says why.
"""

import asyncio

from freefall.decide.base import Question
from freefall.decide.local import LocalDecider

from test_brain import _screen_moves_after_each_action, clicks, make


def test_the_local_checker_gives_no_step_done_verdict():
    [a] = asyncio.run(LocalDecider().decide([Question("step_done", "predicate", "done?")], text="Task: x"))
    assert a.probability is None and a.backend == "local"


def test_a_local_only_done_is_reported_as_unverified_with_the_reason():
    brain, provider, backend, _ = make(
        'click 10 10\ndone "opened the video"\n', decider=LocalDecider(), dry_run=False, app_response_timeout_s=0.01
    )
    _screen_moves_after_each_action(brain)  # the click changed the screen, as a real one would
    result = asyncio.run(brain.run("open the video with the most views"))
    assert result.status == "unverified" and result.verified_p is None
    assert result.claim == "opened the video" and result.claim not in result.summary
    assert "offline 'local' checker cannot see the screen" in result.error
    assert result.error in result.summary
    # No retry: the action may have worked, so it is not repeated.
    assert len(provider.calls) == 1 and len(clicks(backend)) == 1
