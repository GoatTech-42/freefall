from types import SimpleNamespace

from freefall.brain.loop import DECIDE_TIMEOUT_S, LOCAL_DECIDE_TIMEOUT_S, decide_timeout_s


def test_local_ollama_decider_gets_longer_to_answer():
    local = SimpleNamespace(name="structured:ollama:qwen2.5vl:7b")
    assert decide_timeout_s(local) == LOCAL_DECIDE_TIMEOUT_S


def test_other_deciders_keep_the_short_limit():
    for decider in (None, SimpleNamespace(name="local"), SimpleNamespace(name="structured:openai:gpt")):
        assert decide_timeout_s(decider) == DECIDE_TIMEOUT_S
