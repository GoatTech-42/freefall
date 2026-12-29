"""On-device speech on Windows: the setup steps, the Visual C++ files that may
be missing, and the display language for a model that must be told one."""

import sys

import pytest

from freefall import _win32
from freefall.audio import local_speech


def test_windows_reads_windows_steps():
    for text in local_speech.install_texts("win32"):
        assert "make app" not in text and ".dmg" not in text and ".venv" not in text
        assert "installer" in text
    assert all("make app" in text for text in local_speech.install_texts("darwin"))


@pytest.mark.parametrize("missing", [None, "msvcp140.dll", "msvcp140_1.dll"])
def test_a_missing_visual_cpp_file_is_named(missing):
    def load(name):
        if name == missing:
            raise OSError("the specified module could not be found")

    assert local_speech.vc_runtime_missing("win32", load) is (missing is not None)
    assert not local_speech.vc_runtime_missing("darwin", load)


def test_the_reason_says_what_to_install(monkeypatch):
    monkeypatch.setattr(local_speech, "python_supported", lambda: True)
    monkeypatch.setattr(local_speech, "runtime_available", lambda: True)
    monkeypatch.setattr(local_speech, "vc_runtime_missing", lambda: True)
    why = local_speech.problem(next(iter(local_speech.MODELS)))
    assert why == local_speech.NO_VC_RUNTIME and "Visual C++" in why


def test_the_windows_display_language_is_used(monkeypatch):
    monkeypatch.setattr(sys, "platform", "win32")
    for name in ("FREEFALL_SPEECH_LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(_win32, "preferred_ui_languages", lambda: ["pt-BR", "de-DE", "fr-FR"])
    assert local_speech.language(("en", "de", "fr")) == "de"
    monkeypatch.setattr(_win32, "preferred_ui_languages", list)
    assert local_speech.language(("en", "de", "fr")) == "en"
