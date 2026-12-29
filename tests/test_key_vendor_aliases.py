"""Every spec name maps to the vendor whose key it reads.

A spec name with no alias in cli._key_vendor looks up a key under its own name
(say "openai-responses"), finds none, and the app refuses it with "No key"
even when the key it actually reads (OPENAI_API_KEY) is set.
"""

import asyncio

import pytest
from test_firstrun import ALL_OK, _clear_keys, _session

from freefall.cli import _key_vendor, _key_vendors, _vendor_has_key, doctor_fixes, doctor_notes, serve_notes
from freefall.config import DEFAULT_KEY_ENVS, Config
from freefall.decide import DECIDERS
from freefall.live import LIVE_VENDORS
from freefall.providers import VENDORS
from freefall.server.dispatch import MissingKey

# STT vendors make_stt accepts (audio/stt.py). groq has no default key env:
# its endpoint and key both come from config (base_urls, key_envs).
STT_VENDORS = {"openai", "groq", "openai-compatible", "deepseek", "gemini", "whisper-local", "fake"}
CONFIGURED_ONLY = {"groq"}


@pytest.mark.parametrize("vendor", sorted(set(VENDORS) | set(DECIDERS) | set(LIVE_VENDORS) | STT_VENDORS))
def test_every_spec_name_reads_a_known_key(vendor):
    # structured:<provider spec> reads the key of the provider it wraps.
    # split:<done spec>|<other spec> reads the keys of both halves.
    model = {
        "structured": "openai-responses:gpt-5.4-mini",
        "split": "liquid:d1.3-ultra|structured:openrouter:openai/gpt-6-luna",
    }.get(vendor, "some-model")
    key = _key_vendor(f"{vendor}:{model}")
    assert key is None or key in DEFAULT_KEY_ENVS or vendor in CONFIGURED_ONLY, (vendor, key)


def test_a_split_decider_has_its_key_only_when_both_halves_do(monkeypatch):
    # Without both keys the brain falls back to the offline local checker
    # (serve_notes, freefall run) instead of running half a split.
    _clear_keys(monkeypatch)
    monkeypatch.delenv("LIQUID_API_KEY", raising=False)
    spec = "split:liquid:d1.3-ultra|structured:openrouter:openai/gpt-6-luna"
    assert _key_vendor(spec) == "liquid"
    assert not _vendor_has_key(Config(), spec)
    monkeypatch.setenv("LIQUID_API_KEY", "x")
    assert not _vendor_has_key(Config(), spec)  # the luna half has no key yet
    monkeypatch.setenv("OPENROUTER_API_KEY", "x")
    assert _vendor_has_key(Config(), spec)
    assert _vendor_has_key(Config(), "split:local|local")


SPLIT = "split:liquid:d1.3-ultra|structured:openrouter:openai/gpt-6-luna"
# One half on this computer (no key) and one keyed half, both ways round.
MIXED = ("split:local|liquid:d1.3-ultra", "split:liquid:d1.3-ultra|structured:ollama:gemma4:e4b")


def _clear_split_keys(monkeypatch):
    _clear_keys(monkeypatch)
    for name in ("LIQUID_API_KEY", "OLLAMA_API_KEY"):
        monkeypatch.delenv(name, raising=False)


def test_doctor_names_every_missing_key_of_a_split_decider(monkeypatch):
    # public #3581: doctor named the first half's key even when only the
    # second half's was missing, and hid the second key when both were.
    _clear_split_keys(monkeypatch)
    (note,) = doctor_notes(Config(decider=SPLIT))
    assert "set LIQUID_API_KEY and OPENROUTER_API_KEY for a smarter one" in note

    monkeypatch.setenv("LIQUID_API_KEY", "x")
    (note,) = doctor_notes(Config(decider=SPLIT))
    assert "set OPENROUTER_API_KEY for a smarter one" in note
    assert "LIQUID_API_KEY" not in note

    monkeypatch.delenv("LIQUID_API_KEY")
    monkeypatch.setenv("OPENROUTER_API_KEY", "x")
    (note,) = doctor_notes(Config(decider=SPLIT))
    assert "set LIQUID_API_KEY for a smarter one" in note
    assert "OPENROUTER_API_KEY" not in note

    monkeypatch.setenv("LIQUID_API_KEY", "x")
    assert doctor_notes(Config(decider=SPLIT)) == []

    # The same key on both halves is named once.
    (note,) = doctor_notes(Config(decider="split:openai:gpt-6-luna|structured:openai:gpt-5.4-mini"))
    assert note.count("OPENAI_API_KEY") == 1


@pytest.mark.parametrize("spec", MIXED)
def test_a_keyless_half_of_a_split_decider_never_asks_for_a_key(monkeypatch, spec):
    _clear_split_keys(monkeypatch)
    assert _key_vendors(spec) == ["liquid"]
    (note,) = doctor_notes(Config(decider=spec))
    assert "set LIQUID_API_KEY for a smarter one" in note
    assert "OLLAMA_API_KEY" not in note and "OPENAI_API_KEY" not in note
    monkeypatch.setenv("LIQUID_API_KEY", "x")
    assert _vendor_has_key(Config(), spec)
    assert doctor_notes(Config(decider=spec)) == []
    assert doctor_notes(Config(decider="split:local|structured:ollama:gemma4:e4b")) == []


@pytest.mark.parametrize(
    ("spec", "env"),
    [
        ("openai:gpt-6-luna", "OPENAI_API_KEY"),
        ("gemini-decision:gemini-3.5-flash", "GEMINI_API_KEY"),
        ("structured:openrouter:openai/gpt-6-luna", "OPENROUTER_API_KEY"),
        ("liquid:d1.3-ultra", "LIQUID_API_KEY"),
        # A vendor with no known variable: the old wording, unchanged.
        ("nosuchvendor:some-model", "OPENAI_API_KEY"),
    ],
)
def test_doctor_note_for_a_single_decider_is_unchanged(monkeypatch, spec, env):
    _clear_split_keys(monkeypatch)
    assert doctor_notes(Config(decider=spec)) == [
        f"The safety checker {spec} has no key, so Freefall uses the offline 'local' checker. "
        f"That works; set {env} for a smarter one."
    ]
    assert doctor_notes(Config(decider="local")) == []
    assert doctor_notes(Config(decider="structured:ollama:gemma4:e4b")) == []


def test_key_vendors_of_a_single_spec_is_its_key_vendor():
    for spec in (
        "openai:gpt-6-luna",
        "claude:claude-haiku-5-5",
        "structured:openrouter:x",
        "local",
        "ollama:x",
        "fake:demo",
    ):
        v = _key_vendor(spec)
        assert _key_vendors(spec) == ([] if v is None else [v]), spec
    assert _key_vendors(SPLIT) == ["liquid", "openrouter"]


def test_require_key_checks_every_half_of_a_split_decider(monkeypatch):
    _clear_split_keys(monkeypatch)

    async def run():
        async with _session(Config(provider="fake:demo", decider="local"), "dry-run") as (_, s):
            with pytest.raises(MissingKey) as exc:
                s.require_key(SPLIT)
            assert exc.value.env == "LIQUID_API_KEY"
            monkeypatch.setenv("LIQUID_API_KEY", "x")
            with pytest.raises(MissingKey) as exc:
                s.require_key(SPLIT)  # the second half still has no key
            assert exc.value.env == "OPENROUTER_API_KEY"
            monkeypatch.setenv("OPENROUTER_API_KEY", "x")
            s.require_key(SPLIT)  # both halves have keys: must not raise
            for spec in MIXED:
                s.require_key(spec)  # the keyless half needs nothing
            monkeypatch.delenv("LIQUID_API_KEY")
            for spec in MIXED:
                with pytest.raises(MissingKey) as exc:
                    s.require_key(spec)
                assert exc.value.env == "LIQUID_API_KEY"
            s.require_key("split:local|structured:ollama:gemma4:e4b")  # no key on either half

    asyncio.run(run())


def test_require_key_for_a_single_spec_is_unchanged(monkeypatch):
    _clear_split_keys(monkeypatch)

    async def run():
        async with _session(Config(provider="fake:demo", decider="local"), "dry-run") as (_, s):
            for spec, vendor, env in (
                ("openai:gpt-6-luna", "openai", "OPENAI_API_KEY"),
                ("claude:claude-haiku-5-5", "anthropic", "ANTHROPIC_API_KEY"),
                ("openrouter:anthropic/claude-haiku-5.5", "openrouter", "OPENROUTER_API_KEY"),
            ):
                with pytest.raises(MissingKey) as exc:
                    s.require_key(spec)
                assert (exc.value.vendor, exc.value.env) == (vendor, env)
                monkeypatch.setenv(env, "x")
                s.require_key(spec)
            for spec in ("fake:demo", "local", "ollama:gemma4:e4b", "structured:ollama:gemma4:e4b"):
                s.require_key(spec)  # no key needed: must not raise

    asyncio.run(run())


def test_openai_responses_reads_the_openai_key(monkeypatch):
    _clear_keys(monkeypatch)
    spec = "openai-responses:gpt-5.4-mini"
    assert _key_vendor(spec) == "openai"
    assert not _vendor_has_key(Config(), spec)
    monkeypatch.setenv("OPENAI_API_KEY", "x")
    assert _vendor_has_key(Config(), spec)
    notes = serve_notes(Config(provider=spec, decider="local", stt="whisper-local"))
    assert f"model {spec} uses OPENAI_API_KEY, from this environment" in notes


def test_app_runs_openai_responses_when_openai_key_is_set(monkeypatch):
    _clear_keys(monkeypatch)
    spec = "openai-responses:gpt-5.4-mini"

    async def run():
        async with _session(Config(provider=spec, decider="local"), "dry-run") as (_, s):
            with pytest.raises(MissingKey) as exc:
                s.require_key(spec)
            assert exc.value.env == "OPENAI_API_KEY"
            monkeypatch.setenv("OPENAI_API_KEY", "x")
            s.require_key(spec)  # the key it reads is set: must not raise

    asyncio.run(run())


def test_doctor_compares_the_key_vendor_with_the_app_provider(monkeypatch):
    """claude:... and the app's Anthropic need the same key: no "only for this terminal" note."""
    _clear_keys(monkeypatch)
    cfg = Config(provider="claude:claude-haiku-5-5", decider="local")
    fixes = doctor_fixes(ALL_OK, set(), {"ollama"}, cfg, app=("Anthropic", False))
    assert "needs ANTHROPIC_API_KEY, which is not set" in fixes[0]
    assert all("only for a brain you start in this terminal" not in f for f in fixes)
    # A different key in the app still gets the note.
    fixes = doctor_fixes(ALL_OK, set(), {"ollama"}, cfg, app=("OpenRouter", False))
    assert fixes[0].endswith("This is only for a brain you start in this terminal: Freefall.app uses OpenRouter.")
