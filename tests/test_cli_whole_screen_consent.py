"""Tests for CLI whole-screen awareness disclosure and explicit 'keep going' consent."""

from __future__ import annotations

import asyncio
import json
from types import SimpleNamespace
from unittest.mock import Mock

from freefall import cli, consent
from freefall.act.quartz import DryRunBackend
from freefall.config import Config
from freefall.providers.fake import FakeProvider
from freefall.types import DisplayGeometry


def _cfg(tmp_path, *, provider="openrouter:openai/gpt-6.1-terra", decider="local") -> Config:
    return Config(
        provider=provider,
        decider=decider,
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )


def test_disclosure_text_mentions_whole_screen_and_provider_model(tmp_path):
    cfg = _cfg(tmp_path, provider="openrouter:openai/gpt-6.1-terra")
    text = consent.whole_screen_disclosure("openrouter:openai/gpt-6.1-terra", cfg)
    assert "Freefall sees your whole screen — not just one page or window —" in text
    assert "OpenRouter / openai/gpt-6.1-terra" in text
    assert "so it can work across apps" in text

    local_cfg = _cfg(tmp_path, provider="ollama:qwen3-vl:4b-instruct")
    local_text = consent.whole_screen_disclosure("ollama:qwen3-vl:4b-instruct", local_cfg)
    assert "whole screen — not just one page or window" in local_text
    assert "on this computer only" in local_text
    assert "Ollama / qwen3-vl:4b-instruct" in local_text


def test_accepting_consent_persists_and_does_not_nag_returning_user(tmp_path):
    cfg = _cfg(tmp_path, provider="openai:gpt-6.1-terra")
    emitted: list[str] = []
    prompts: list[str] = []

    def ask_yes(prompt: str) -> str:
        prompts.append(prompt)
        return "yes"

    ok, source = consent.ensure_whole_screen_consent("openai:gpt-6.1-terra", cfg, ask=ask_yes, emit=emitted.append)
    assert ok and source == "prompt"
    assert prompts == [consent.KEEP_GOING_PROMPT]
    assert any("whole screen — not just one page or window" in line for line in emitted)
    assert any("OpenAI / gpt-6.1-terra" in line for line in emitted)
    assert any("Private mode" in line and "multi-app tasks need whole screen" in line for line in emitted)

    # Persisted on disk with current scope
    saved = json.loads((tmp_path / consent.CONSENT_FILE).read_text(encoding="utf-8"))
    assert saved["scope"] == consent.CONSENT_SCOPE
    assert "openai:gpt-6.1-terra" in saved["accepted"]

    # Second run with the same provider/model does not prompt again
    def fail_ask(_prompt: str) -> str:
        raise AssertionError("returning user should not be prompted again")

    ok2, source2 = consent.ensure_whole_screen_consent("openai:gpt-6.1-terra", cfg, ask=fail_ask, emit=emitted.append)
    assert ok2 and source2 == "already-accepted"


def test_provider_or_scope_change_reprompts(tmp_path):
    cfg = _cfg(tmp_path, provider="openai:gpt-6.1-terra")
    ok, _ = consent.ensure_whole_screen_consent("openai:gpt-6.1-terra", cfg, ask=lambda _: "y", emit=lambda _: None)
    assert ok

    # Switching to Anthropic prompts again and notes the change
    notes: list[str] = []
    anth_cfg = _cfg(tmp_path, provider="anthropic:claude-sonnet-5")
    ok2, source2 = consent.ensure_whole_screen_consent(
        "anthropic:claude-sonnet-5", anth_cfg, ask=lambda _: "keep going", emit=notes.append
    )
    assert ok2 and source2 == "prompt"
    assert any("Anthropic / claude-sonnet-5" in line for line in notes)
    assert any("Provider changed" in line for line in notes)

    # Downgrading scope on disk forces a one-time re-prompt
    path = tmp_path / consent.CONSENT_FILE
    path.write_text(json.dumps({"scope": 1, "accepted": ["openai:gpt-6.1-terra"]}), encoding="utf-8")
    scope_notes: list[str] = []
    ok3, source3 = consent.ensure_whole_screen_consent(
        "openai:gpt-6.1-terra", cfg, ask=lambda _: "y", emit=scope_notes.append
    )
    assert ok3 and source3 == "prompt"
    assert any("scope changed" in line for line in scope_notes)


def test_declining_or_no_terminal_does_not_capture_or_send_frames(tmp_path, monkeypatch, capsys):
    provider = FakeProvider(script=['done "should not run"\n'])
    provider.name = "openai:gpt-6.1-terra"
    capturer_started = Mock()

    monkeypatch.setattr("freefall.providers.get_provider", lambda *_: provider)
    monkeypatch.setattr("freefall.act.backend.make_input_backend", lambda live: DryRunBackend())
    monkeypatch.setattr("freefall.capture.displays.pick_display", lambda *_: DisplayGeometry(1, 0, 0, 64, 48))
    monkeypatch.setattr(
        "freefall.capture.backends.make_backend",
        lambda *_: SimpleNamespace(name="fake", grab=lambda *_: capturer_started()),
    )
    monkeypatch.setattr("freefall.consent.ask_line", lambda _prompt: "n")

    cfg = _cfg(tmp_path, provider="openai:gpt-6.1-terra")
    args = cli.build_parser().parse_args(["run", "--text", "check mail", "--no-tap"])
    code = asyncio.run(cli._run_async(args, cfg))
    out = capsys.readouterr().out
    assert code == 2
    assert "no screenshots were captured or sent" in out
    assert not capturer_started.called
    assert provider.calls == []
    assert not (tmp_path / consent.CONSENT_FILE).exists()

    # Non-interactive EOF also refuses without capturing
    def raise_eof(_prompt: str) -> str:
        raise EOFError

    monkeypatch.setattr("freefall.consent.ask_line", raise_eof)
    code_eof = asyncio.run(cli._run_async(args, cfg))
    out_eof = capsys.readouterr().out
    assert code_eof == 2
    assert "--accept-whole-screen" in out_eof
    assert not capturer_started.called
    assert provider.calls == []


def test_accept_whole_screen_flag_prints_live_sharing_indicator(tmp_path, monkeypatch, capsys):
    from test_voice_local import _fake_capture

    _fake_capture(monkeypatch)
    provider = FakeProvider(script=['done "ok"\n'])
    provider.name = "openrouter:openai/gpt-6.1-terra"
    monkeypatch.setattr("freefall.providers.get_provider", lambda *_: provider)
    monkeypatch.setattr("freefall.act.backend.make_input_backend", lambda live: DryRunBackend())

    cfg = _cfg(tmp_path, provider="openrouter:openai/gpt-6.1-terra")
    args = cli.build_parser().parse_args(["run", "--text", "open Notes", "--accept-whole-screen", "--no-tap"])
    code = asyncio.run(cli._run_async(args, cfg))
    out = capsys.readouterr().out
    assert code == 0, out
    assert "sharing: whole screen -> OpenRouter / openai/gpt-6.1-terra" in out
    assert (tmp_path / consent.CONSENT_FILE).is_file()


def test_scripted_fake_provider_skips_consent_prompt(tmp_path):
    cfg = _cfg(tmp_path, provider="fake:demo")
    ok, source = consent.ensure_whole_screen_consent(
        "fake:demo", cfg, ask=lambda _: (_ for _ in ()).throw(AssertionError("should not prompt"))
    )
    assert ok and source == "scripted"
    assert not (tmp_path / consent.CONSENT_FILE).exists()


def test_self_hosted_local_to_remote_and_remote_a_to_b_reprompt_and_name_host(tmp_path):
    spec = "ollama:qwen3-vl:7b"
    local_cfg = Config(
        provider=spec,
        decider="local",
        base_urls={"ollama": "http://127.0.0.1:11434/v1"},
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )
    assert consent.consent_key(spec, local_cfg) == "ollama:qwen3-vl:7b@local"
    ok, source = consent.ensure_whole_screen_consent(spec, local_cfg, ask=lambda _: "y", emit=lambda _: None)
    assert ok and source == "prompt"

    # Equivalent loopback host stays covered without nagging.
    loopback_cfg = Config(
        provider=spec,
        decider="local",
        base_urls={"ollama": "http://localhost:11434/v1"},
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )
    ok_loop, src_loop = consent.ensure_whole_screen_consent(
        spec,
        loopback_cfg,
        ask=lambda _: (_ for _ in ()).throw(AssertionError("should not prompt")),
        emit=lambda _: None,
    )
    assert ok_loop and src_loop == "already-accepted"

    # Pointing Ollama at remote server A must re-prompt and name the remote host.
    remote_a_cfg = Config(
        provider=spec,
        decider="local",
        base_urls={"ollama": "https://gpu-a.example.net:11434/v1"},
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )
    assert consent.provider_target(spec, remote_a_cfg) == "the Ollama server at gpu-a.example.net / qwen3-vl:7b"
    assert "the Ollama server at gpu-a.example.net / qwen3-vl:7b" in consent.whole_screen_disclosure(spec, remote_a_cfg)
    assert "on this computer only" not in consent.whole_screen_disclosure(spec, remote_a_cfg)
    assert consent.consent_key(spec, remote_a_cfg) == "ollama:qwen3-vl:7b@https://gpu-a.example.net:11434/v1"

    emitted_a: list[str] = []
    ok_a, src_a = consent.ensure_whole_screen_consent(spec, remote_a_cfg, ask=lambda _: "y", emit=emitted_a.append)
    assert ok_a and src_a == "prompt"
    assert any("the Ollama server at gpu-a.example.net" in line for line in emitted_a)

    # Moving to remote server B must also re-prompt and name server B.
    remote_b_cfg = Config(
        provider=spec,
        decider="local",
        base_urls={"ollama": "https://gpu-b.example.net:11434/v1"},
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )
    emitted_b: list[str] = []
    ok_b, src_b = consent.ensure_whole_screen_consent(spec, remote_b_cfg, ask=lambda _: "y", emit=emitted_b.append)
    assert ok_b and src_b == "prompt"
    assert any("the Ollama server at gpu-b.example.net" in line for line in emitted_b)


def test_remote_self_hosted_decider_origin_is_part_of_consent_key(tmp_path):
    provider = "openai:gpt-6.1-terra"
    cfg_a = Config(
        provider=provider,
        decider="structured:ollama:qwen3-vl:7b",
        base_urls={"ollama": "https://decider-a.example.net:11434/v1"},
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )
    cfg_b = Config(
        provider=provider,
        decider="structured:ollama:qwen3-vl:7b",
        base_urls={"ollama": "https://decider-b.example.net:11434/v1"},
        data_dir=str(tmp_path),
        runs_dir=str(tmp_path / "runs"),
    )
    assert consent.consent_key(provider, cfg_a) != consent.consent_key(provider, cfg_b)
    assert consent.consent_key(provider, cfg_a).endswith("@https://decider-a.example.net:11434/v1")
    assert consent.consent_key(provider, cfg_b).endswith("@https://decider-b.example.net:11434/v1")

    ok_a, src_a = consent.ensure_whole_screen_consent(provider, cfg_a, ask=lambda _: "y", emit=lambda _: None)
    assert ok_a and src_a == "prompt"
    ok_b, src_b = consent.ensure_whole_screen_consent(provider, cfg_b, ask=lambda _: "y", emit=lambda _: None)
    assert ok_b and src_b == "prompt"


def test_scope_upgrade_via_provider_b_does_not_grandfather_provider_a(tmp_path):
    path = tmp_path / consent.CONSENT_FILE
    path.write_text(json.dumps({"scope": 1, "accepted": ["openai:gpt-6.1-terra"]}), encoding="utf-8")

    # Upgrade to current scope via provider B (both prompt and --accept-whole-screen paths).
    cfg_b = _cfg(tmp_path, provider="anthropic:claude-sonnet-5")
    ok_b, src_b = consent.ensure_whole_screen_consent(
        "anthropic:claude-sonnet-5", cfg_b, ask=lambda _: "y", emit=lambda _: None
    )
    assert ok_b and src_b == "prompt"
    saved = json.loads(path.read_text(encoding="utf-8"))
    assert saved == {"scope": consent.CONSENT_SCOPE, "accepted": ["anthropic:claude-sonnet-5"]}

    # Provider A from old scope 1 must still re-prompt rather than being grandfathered.
    cfg_a = _cfg(tmp_path, provider="openai:gpt-6.1-terra")
    prompted = []
    ok_a, src_a = consent.ensure_whole_screen_consent(
        "openai:gpt-6.1-terra", cfg_a, ask=lambda p: (prompted.append(p), "y")[1], emit=lambda _: None
    )
    assert ok_a and src_a == "prompt" and prompted == [consent.KEEP_GOING_PROMPT]

    # Same rule for --accept-whole-screen flag upgrade from scope 1.
    path.write_text(json.dumps({"scope": 1, "accepted": ["openai:gpt-6.1-terra"]}), encoding="utf-8")
    ok_flag, src_flag = consent.ensure_whole_screen_consent(
        "anthropic:claude-sonnet-5", cfg_b, accept=True, emit=lambda _: None
    )
    assert ok_flag and src_flag == "flag"
    saved_flag = json.loads(path.read_text(encoding="utf-8"))
    assert saved_flag == {"scope": consent.CONSENT_SCOPE, "accepted": ["anthropic:claude-sonnet-5"]}
    assert not consent.is_accepted(path, consent.consent_key("openai:gpt-6.1-terra", cfg_a))


def test_codex_vendor_maps_to_openai_label():
    assert consent.provider_target("codex:default") == "OpenAI / default"
