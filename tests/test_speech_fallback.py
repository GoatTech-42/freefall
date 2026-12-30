"""Push to talk always has a path that works.

The brain's order: the configured speech-to-text, then a speech model
downloaded on this computer. When neither can transcribe, the error carries
`speech_fallback`, and the Mac app transcribes its own copy with Apple's
on-device speech (app/Sources/FreefallClient/OnDeviceSpeech.swift). Nothing is
sent anywhere on the fallback path, and a failure after the speech was
recognized never asks for it.
"""

import asyncio
from dataclasses import replace

import pytest
from test_ptt_overlay_fits import VOICED, _listen, _Raises, _Says

from freefall.audio import local_speech
from freefall.audio.local_speech import LocalSpeechError
from freefall.audio.stt import AudioTooLong, MissingSTTKey, SpeechOff
from freefall.config import Config
from freefall.server import session as session_mod
from freefall.server.session import Session


def _route(monkeypatch, configured, local=None, downloaded="parakeet:v3"):
    """make_stt answers `configured` for the configured spec and `local` for
    the downloaded model; returns the specs it was asked for."""
    asked = []

    def make(spec, cfg):
        asked.append(spec)
        return local if spec == downloaded else configured

    monkeypatch.setattr(session_mod, "make_stt", make)
    monkeypatch.setattr(local_speech, "problem", lambda spec: None if spec == downloaded else "missing")
    return asked


def _started(monkeypatch, cfg):
    said = []

    async def start(text, user=False):
        said.append(text)

    async def run():
        s = Session(cfg)
        events = []

        async def emit(kind, **data):
            events.append((kind, data))

        s.emit = emit
        s.start = start
        try:
            await s.listen(VOICED)
        finally:
            await s.close()
        return events

    return said, asyncio.run(run())


@pytest.mark.parametrize(
    "exc",
    [
        MissingSTTKey("openai:gpt-4o-mini-transcribe"),
        SpeechOff(),
        LocalSpeechError("Speech model not ready.", "not downloaded"),
        OSError("connection refused"),
    ],
)
def test_a_downloaded_model_on_this_computer_answers_when_the_configured_one_cannot(monkeypatch, exc):
    asked = _route(monkeypatch, _Raises(exc), _Says("open safari"))
    said, events = _started(monkeypatch, Config(stt="openai:gpt-4o-mini-transcribe"))
    assert said == ["open safari"] and events == []
    assert asked == ["openai:gpt-4o-mini-transcribe", "parakeet:v3"]


@pytest.fixture
def fallback_models(monkeypatch, tmp_path):
    """Two installed models, with real selection and caching but no weights or server."""
    loaded, received = [], []
    broken = {"parakeet:v3"}

    class Model:
        def __init__(self, spec):
            loaded.append(spec)
            if spec in broken:
                raise RuntimeError("private loader path")
            self.spec = spec

        def transcribe(self, pcm, rate, language_hint):
            received.append((self.spec, pcm == VOICED, rate, language_hint))
            return "open calendar"

    monkeypatch.setattr(Config, "api_key", lambda *_: None)
    monkeypatch.setenv("FREEFALL_MODELS_DIR", str(tmp_path))
    monkeypatch.setattr(local_speech, "python_supported", lambda: True)
    monkeypatch.setattr(local_speech, "runtime_available", lambda: True)
    for spec in ("parakeet:v3", "whisper:small"):
        model = replace(local_speech.MODELS[spec], files={"sample": ("sample", 2, "")})
        monkeypatch.setitem(local_speech.MODELS, spec, model)
        folder = local_speech.model_dir(spec)
        folder.mkdir(parents=True)
        (folder / "sample").write_bytes(b"ok")
    monkeypatch.setattr(local_speech, "_model", None)
    monkeypatch.setattr(local_speech, "_isolate", False)
    monkeypatch.setattr(local_speech, "Model", Model)
    return loaded, received, broken


def test_automatic_fallback_skips_a_model_that_cannot_start(monkeypatch, fallback_models, capsys):
    loaded, received, _ = fallback_models
    said, events = _started(monkeypatch, Config(stt_language="fr-CA"))
    assert loaded == ["parakeet:v3", "whisper:small"]
    assert received == [("whisper:small", True, 24000, "fr")]
    assert said == ["open calendar"] and not events
    assert "private loader path" not in capsys.readouterr().err


def test_failed_local_loads_leave_the_configured_error_and_client_fallback(monkeypatch, fallback_models, capsys):
    loaded, received, broken = fallback_models
    broken.add("whisper:small")
    err, detail = _listen(Config(), monkeypatch)
    assert loaded == ["parakeet:v3", "whisper:small"] and not received
    assert "OpenAI" in err["message"] and err["speech_fallback"] is True
    log = capsys.readouterr().err
    assert all(name in log for name in loaded)
    assert "private loader path" not in log + detail + err["message"]


def test_no_next_model_after_a_fallback_has_received_audio(monkeypatch, fallback_models):
    loaded, received, broken = fallback_models
    broken.clear()

    def failed(model, pcm, rate, language_hint):
        received.append(model.spec)
        raise RuntimeError("recognition failed")

    monkeypatch.setattr(local_speech.Model, "transcribe", failed)
    err, _ = _listen(Config(), monkeypatch)
    assert err["speech_fallback"] is True
    assert loaded == received == ["parakeet:v3"]


def test_explicit_speech_setting_keeps_the_single_fallback_attempt(monkeypatch, fallback_models):
    loaded, received, _ = fallback_models
    err, _ = _listen(Config(named=frozenset({"stt"})), monkeypatch)
    assert err["speech_fallback"] is True
    assert loaded == ["parakeet:v3"] and not received


def test_stopping_during_local_startup_does_not_try_another_model(monkeypatch, fallback_models):
    loaded, received, _ = fallback_models

    async def cancel(stt):
        loaded.append(stt.name)
        raise asyncio.CancelledError

    monkeypatch.setattr(local_speech.LocalTranscription, "warm", cancel)
    with pytest.raises(asyncio.CancelledError):
        _started(monkeypatch, Config())
    assert loaded == ["parakeet:v3"] and not received


def test_the_configured_speech_comes_first(monkeypatch):
    asked = _route(monkeypatch, _Says("open mail"), _Says("never"))
    said, _ = _started(monkeypatch, Config(stt="openai:gpt-4o-mini-transcribe"))
    assert said == ["open mail"] and asked == ["openai:gpt-4o-mini-transcribe"]


def test_too_long_is_not_retried_on_another_model(monkeypatch):
    asked = _route(monkeypatch, _Raises(AudioTooLong("DeepSeek", 130, 120)), _Says("never"))
    err, _ = _listen(Config(stt="deepseek:asr"), monkeypatch)
    assert asked == ["deepseek:asr"] and "speech_fallback" not in err


@pytest.mark.parametrize(
    "exc",
    [
        MissingSTTKey("openai:gpt-4o-mini-transcribe"),
        SpeechOff(),
        LocalSpeechError("Speech model not ready.", "not downloaded"),
        OSError("connection refused"),
    ],
)
def test_with_nothing_on_this_computer_the_app_is_told_it_may_use_its_own(monkeypatch, exc):
    _route(monkeypatch, _Raises(exc), downloaded=None)
    err, _ = _listen(Config(stt="openai:gpt-4o-mini-transcribe"), monkeypatch)
    assert err["code"] == "audio" and err["speech_fallback"] is True


def test_a_failing_downloaded_model_reports_the_configured_error(monkeypatch):
    _route(monkeypatch, _Raises(MissingSTTKey("openai:gpt-4o-mini-transcribe")), _Raises(RuntimeError("onnx")))
    err, _ = _listen(Config(stt="openai:gpt-4o-mini-transcribe"), monkeypatch)
    assert "OpenAI" in err["message"] and err["speech_fallback"] is True


def test_a_failure_after_the_speech_was_recognized_never_asks_for_a_fallback(monkeypatch):
    _route(monkeypatch, _Says("open safari"), downloaded=None)

    async def start(text, user=False):
        raise RuntimeError("planner down")

    err, _ = _listen(Config(stt="openai:gpt-4o-mini-transcribe"), monkeypatch, start=start)
    assert err["message"] == "Speech recognized. Task did not start." and "speech_fallback" not in err


def test_silence_never_asks_for_a_fallback(monkeypatch):
    _route(monkeypatch, _Raises(SpeechOff()), downloaded=None)

    async def run():
        s = Session(Config(stt="off"))
        events = []

        async def emit(kind, **data):
            events.append((kind, data))

        s.emit = emit
        await s.listen(b"\x00\x00" * 24000)
        await s.close()
        return events

    events = asyncio.run(run())
    assert events == [("error", {"code": "audio", "message": "No speech heard"})]


def test_downloaded_picks_a_ready_model_other_than_the_configured_one(monkeypatch):
    ready = {"canary:180m-flash", "whisper:small"}
    monkeypatch.setattr(local_speech, "problem", lambda spec: None if spec in ready else "not downloaded")
    assert local_speech.downloaded() == "canary:180m-flash"
    assert local_speech.downloaded(exclude="canary:180m-flash") == "whisper:small"
    monkeypatch.setattr(local_speech, "problem", lambda spec: "not downloaded")
    assert local_speech.downloaded() is None


def _token_files(tables):
    for spec, tokens in tables.items():
        folder = local_speech.model_dir(spec)
        folder.mkdir(parents=True)
        (folder / "added_tokens.json").write_text(tokens, encoding="utf-8")


@pytest.mark.parametrize(
    "hint,expected",
    [
        ("zh-CN", "whisper:small"),
        ("ja_JP", "whisper:small"),
        ("fr-CA", "canary:180m-flash"),
        ("yue", "whisper:turbo"),
        ("auto", "canary:180m-flash"),
        ("zz", "canary:180m-flash"),
    ],
)
def test_the_spoken_language_reaches_a_local_fallback_that_knows_it(monkeypatch, tmp_path, hint, expected):
    monkeypatch.setenv("FREEFALL_MODELS_DIR", str(tmp_path))
    ready = {"canary:180m-flash", "whisper:small", "whisper:turbo"}
    monkeypatch.setattr(local_speech, "problem", lambda spec: None if spec in ready else "missing")
    _token_files(
        {
            "whisper:small": '{"<|zh|>":1,"<|ja|>":2,"<|fr|>":3}',
            "whisper:turbo": '{"<|zh|>":1,"<|ja|>":2,"<|yue|>":3}',
        }
    )
    given = []

    def recognize(spec, pcm, rate=16000, language_hint=""):
        if pcm is None:  # a warm-up load, not the recording
            return ""
        given.append(spec)
        return "open safari"

    monkeypatch.setattr(local_speech, "_run", recognize)
    said, events = _started(monkeypatch, Config(stt="off", stt_language=hint))
    assert given == [expected]
    assert said == ["open safari"] and events == []


def test_models_that_detect_the_language_keep_their_place_only_for_languages_they_know(monkeypatch, tmp_path):
    monkeypatch.setenv("FREEFALL_MODELS_DIR", str(tmp_path))
    monkeypatch.setattr(local_speech, "problem", lambda spec: None)
    _token_files({"whisper:small": '{"<|zh|>":1,"<|de|>":2}', "whisper:turbo": "[1, 2"})
    assert local_speech.downloaded(language_hint="de") == "parakeet:v3"
    assert local_speech.downloaded(language_hint="zh") == "whisper:small"
    assert local_speech.downloaded(language_hint="invalid language") == "parakeet:v3"
    # A missing or broken token file is no match, never an error that would
    # replace the configured speech's own.
    assert local_speech.downloaded(exclude="whisper:small", language_hint="zh") == "parakeet:v3"


def test_the_app_side_contract_is_in_the_protocol_doc():
    from pathlib import Path

    # docs/ is the dev repo's; the public tree's docs/ is the website.
    path = Path(__file__).resolve().parents[1] / "docs" / "PROTOCOL.md"
    if not path.is_file():
        pytest.skip("no docs/PROTOCOL.md in this tree")
    assert "speech_fallback" in path.read_text(encoding="utf-8")


# ---------------------------------------------- the app's on-device transcript


def _receive(data, pointer_before=None):
    """Feed one input.text.append to a Session; returns (started, stopped, events, pointer)."""
    import json

    started, stopped, events = [], [], []

    async def run():
        s = Session(Config(stt="openai:gpt-4o-mini-transcribe"))

        async def emit(kind, **d):
            events.append((kind, d))

        async def start(text, user=False, typed=False):
            started.append((text, user))

        async def stop(*args, **_k):
            if not args:  # a stop word; close() calls stop(False) on the way out
                stopped.append(True)

        s.emit, s.start, s.stop = emit, start, stop
        s.request_pointer = pointer_before
        await s.receive(json.dumps({"type": "input.text.append", "data": data}))
        pointer = s.request_pointer
        await s.close()
        return pointer

    pointer = asyncio.run(run())
    return started, stopped, events, pointer


def test_a_spoken_transcript_from_the_app_starts_a_user_task_and_keeps_the_release_pointer():
    started, stopped, events, pointer = _receive({"text": "open safari", "spoken": True}, pointer_before=(40, 60))
    assert started == [("open safari", True)] and not stopped and not events
    assert pointer == (40, 60)  # from input.audio.end, not cleared by the text


@pytest.mark.parametrize("word", ["stop", "Stop.", "arrête"])
def test_a_spoken_stop_word_from_the_app_stops_like_the_brains_own(word):
    started, stopped, _, _ = _receive({"text": word, "spoken": True})
    assert stopped == [True] and not started


def test_a_spoken_noise_tag_from_the_app_starts_nothing():
    started, _, events, _ = _receive({"text": "[BLANK_AUDIO]", "spoken": True})
    assert not started and events == [("error", {"code": "audio", "message": "No speech heard"})]


def test_typed_text_is_unchanged_by_the_spoken_path():
    started, stopped, _, pointer = _receive({"text": "stop"}, pointer_before=(1, 2))
    assert started == [("stop", True)] and not stopped  # typed "stop" is a request, as before
    assert pointer is None


@pytest.mark.parametrize(
    "data",
    [
        {"text": "x", "spoken": "yes"},
        {"text": "x", "spoken": True, "replay": True},
        {"text": "x", "spoken": True, "routine_only": True},
    ],
)
def test_a_bad_spoken_flag_is_refused(data):
    with pytest.raises(ValueError):
        _receive(data)
