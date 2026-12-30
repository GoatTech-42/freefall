"""clients/app/core/src/codex.py: what the desktop app asks about the Codex CLI."""

import importlib.util
import json
import threading
from http.server import BaseHTTPRequestHandler
from pathlib import Path

import pytest
from loopback_http import LoopbackHTTPServer

from freefall.providers import chatgpt

SCRIPT = Path(__file__).parents[1] / "clients/app/core/src/codex.py"


@pytest.fixture
def ask():
    spec = importlib.util.spec_from_file_location("app_codex", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_the_sign_in_comes_from_the_brains_own_search(ask, monkeypatch, capsys):
    monkeypatch.setattr(chatgpt, "find_codex", lambda cfg: None)
    ask.main("status")
    assert json.loads(capsys.readouterr().out) == "missing"
    asked = []
    monkeypatch.setattr(chatgpt, "find_codex", lambda cfg: "/npm/codex.cmd")
    monkeypatch.setattr(chatgpt, "login_status", lambda codex: asked.append(codex) or "chatgpt")
    ask.main("status")
    assert json.loads(capsys.readouterr().out) == "chatgpt"
    assert asked == ["/npm/codex.cmd"]


def test_only_models_that_see_a_screenshot_are_offered_the_default_first(ask):
    listing = {
        "data": [
            {"model": "gpt-text", "inputModalities": ["text"]},
            {"model": "gpt-b", "inputModalities": ["text", "image"]},
            {"model": "gpt-a", "inputModalities": ["image"], "isDefault": True},
            {"model": "gpt-hidden", "inputModalities": ["image"], "hidden": True},
            {"inputModalities": ["image"]},
            "junk",
        ]
    }
    assert ask.usable(listing) == ["gpt-a", "gpt-b"]
    assert ask.usable(None) == [] and ask.usable({"data": "nope"}) == []


def test_the_list_is_asked_without_a_turn_and_the_app_server_is_closed(ask, monkeypatch, capsys):
    calls = []

    class Client:
        async def request(self, method, params, timeout):
            calls.append(method)
            return {"data": [{"id": "gpt-a", "inputModalities": ["image"]}]}

    class Provider:
        async def _client(self):
            return Client()

    async def close_all():
        calls.append("closed")

    monkeypatch.setattr(chatgpt, "create", lambda model, cfg: Provider())
    monkeypatch.setattr(chatgpt, "close_all", close_all)
    ask.main("models")
    assert json.loads(capsys.readouterr().out) == ["gpt-a"]
    assert calls == ["model/list", "closed"]


def test_ollamas_models_are_asked_only_on_this_computer(ask, monkeypatch, capsys):
    class Tags(BaseHTTPRequestHandler):
        def do_GET(self):
            asked.append(self.path)
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"models": [{"name": "qwen2.5vl:7b"}, {"size": 1}, "junk"]}')

        def log_message(self, *args):
            pass

    asked = []
    server = LoopbackHTTPServer(("127.0.0.1", 0), Tags)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        monkeypatch.setenv("FREEFALL_OLLAMA_BASE_URL", f"http://127.0.0.1:{server.server_port}/v1")
        ask.main("ollama")
        assert json.loads(capsys.readouterr().out) == ["qwen2.5vl:7b"]
        monkeypatch.setenv("FREEFALL_OLLAMA_BASE_URL", "https://ollama.example.com/v1")
        ask.main("ollama")
        assert json.loads(capsys.readouterr().out) == []
        assert asked == ["/api/tags"]
    finally:
        server.shutdown()
        server.server_close()
