import asyncio
import re
from types import SimpleNamespace

from freefall.brain.loop import DECIDE_TIMEOUT_S, LOCAL_DECIDE_TIMEOUT_S, decide_timeout_s
from freefall.config import Config
from freefall.safety.egress import is_local, keep_local, local_done_check


def test_local_ollama_decider_gets_longer_to_answer():
    local = SimpleNamespace(name="structured:ollama:qwen2.5vl:7b")
    assert decide_timeout_s(local) == LOCAL_DECIDE_TIMEOUT_S


def test_other_deciders_keep_the_short_limit():
    for decider in (None, SimpleNamespace(name="local"), SimpleNamespace(name="structured:openai:gpt")):
        assert decide_timeout_s(decider) == DECIDE_TIMEOUT_S


def test_app_brain_with_ollama_checks_done_itself_and_keeps_safety_offline():
    cfg = Config(provider="ollama:qwen2.5vl:7b")
    keep_local(cfg)
    assert local_done_check(cfg)
    assert cfg.decider == "split:structured:ollama:qwen2.5vl:7b|local"
    assert is_local("decider", cfg.decider, cfg)
    assert decide_timeout_s(SimpleNamespace(name=cfg.decider)) == LOCAL_DECIDE_TIMEOUT_S


def test_split_with_a_hosted_half_is_not_local():
    assert not is_local("decider", "split:structured:ollama:qwen2.5vl:7b|openai:gpt-6-luna", Config())


def test_cloud_models_and_named_deciders_are_left_alone():
    cloud = Config(provider="ollama:qwen3-vl:235b-cloud")
    keep_local(cloud)
    assert not local_done_check(cloud)
    named = Config(provider="ollama:qwen2.5vl:7b", decider="local", named=frozenset({"decider"}))
    assert not local_done_check(named) and named.decider == "local"


def test_the_decider_prompt_offers_no_number_to_copy():
    """A small model copied an example probability and passed unfinished tasks."""
    from freefall.decide.structured import _PROMPT

    assert '"probability":P}' in _PROMPT and not re.search(r'"probability":\s*[0-9]', _PROMPT)


def test_part_done_questions_reach_the_model_when_the_rest_is_local():
    """ "local" answers 0.5, the lowest answer counts: a two-part task never finished."""
    from freefall.brain.done_proof import part_questions
    from freefall.decide.base import Question
    from freefall.decide.split import SplitDecider

    asked = {}

    def half(name):
        async def decide(questions, **_):
            asked[name] = [q.name for q in questions]
            return [SimpleNamespace(name=q.name) for q in questions]

        return SimpleNamespace(name=name, decide=decide)

    qs = [Question(name="step_done", kind="predicate", instructions="x"), *part_questions("open Notepad and type hi")]
    assert len(qs) == 3
    asyncio.run(SplitDecider(half("model"), half("local")).decide(qs))
    assert asked == {"model": [q.name for q in qs]}


def test_a_local_decider_asks_ollama_for_valid_json():
    from freefall.decide.structured import StructuredDecider
    from freefall.providers import get_provider

    local = get_provider("ollama:qwen2.5vl:7b", Config())
    StructuredDecider(local)
    assert local.payload([], [], 800)["response_format"] == {"type": "json_object"}
    assert "response_format" not in get_provider("ollama:qwen2.5vl:7b", Config()).payload([], [], 800)
