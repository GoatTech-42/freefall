from freefall.providers.base import Message
from freefall.providers.openai_compatible import OLLAMA_THINK_OFF, OpenAICompatibleProvider


def payload(model, think_off=True):
    provider = OpenAICompatibleProvider(model, None, "http://127.0.0.1:11434/v1", vendor="ollama", think_off=think_off)
    return provider.payload([Message("user", "hi")], [], 600)


def test_qwen3_vl_is_not_told_to_stop_thinking_and_gets_room_to():
    sent = payload("qwen3-vl:8b")
    assert not set(OLLAMA_THINK_OFF) & set(sent)
    assert sent["max_tokens"] == 4000


def test_other_ollama_models_keep_thinking_off():
    sent = payload("qwen2.5vl:7b")
    assert sent["think"] is False and sent["max_tokens"] == 600
