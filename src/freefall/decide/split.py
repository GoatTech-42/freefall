"""One decider for the done check, another for everything else (opt-in).

    split:<done-check spec>|<everything-else spec>
    e.g. split:liquid:d1.3-ultra|structured:openrouter:openai/gpt-6-luna

The done check is the step_done question (brain/loop.py _verify_done and
_early_done). Every other question in the same call (the act-or-wait
questions that ride along with the early done check, the gate's risk,
needs_replan...) goes to the second decider, unchanged. Both halves run
at once, and the answers come back in the order asked.

Off by default: it runs only when the decider spec names it. Each half is
a decider of its own, so the screen goes to both services.
"""

from __future__ import annotations

import asyncio

from ..config import ConfigError

DONE = "step_done"
PART_PREFIX = "step_done_part_"  # brain/done_proof.py


class SplitDecider:
    def __init__(self, done, rest):
        self.done = done
        self.rest = rest
        self.name = f"split:{done.name}|{rest.name}"

    async def decide(self, questions, *, text="", images=(), state=None):
        if not questions:
            return []
        # The per-part done questions need a model too: "local" only answers
        # 0.5, and the lowest answer counts, so no task of two parts could pass.
        parts = self.rest.name == "local"
        done_qs = [q for q in questions if q.name == DONE or (parts and q.name.startswith(PART_PREFIX))]
        rest_qs = [q for q in questions if q not in done_qs]
        calls = []
        if done_qs:
            calls.append(self.done.decide(done_qs, text=text, images=images, state=state))
        if rest_qs:
            calls.append(self.rest.decide(rest_qs, text=text, images=images, state=state))
        results = await asyncio.gather(*calls)
        order = {q.name: i for i, q in enumerate(questions)}
        return sorted((a for part in results for a in part), key=lambda a: order[a.name])


def create(rest, config):
    from . import get_decider

    done_spec, sep, rest_spec = (rest or "").partition("|")
    if not sep or not done_spec.strip() or not rest_spec.strip():
        raise ConfigError("split decider wants split:<done-check spec>|<other spec>")
    if done_spec.strip().startswith("split") or rest_spec.strip().startswith("split"):
        raise ConfigError("a split decider cannot hold another split decider")
    return SplitDecider(get_decider(done_spec.strip(), config), get_decider(rest_spec.strip(), config))
