"""JSON files are read as UTF-8, not in the Windows code page."""

import json
import time
from pathlib import Path

import pytest

from freefall import catalog, update


@pytest.fixture(autouse=True)
def code_page(monkeypatch):
    """A read that names no encoding gets cp1252, as on a Western Windows."""
    real = Path.read_text

    def read_text(self, encoding=None, errors=None):
        return real(self, encoding=encoding or "cp1252", errors=errors)

    monkeypatch.setattr(Path, "read_text", read_text)


def test_a_cached_model_name_keeps_its_letters(tmp_path):
    path = tmp_path / "c.json"
    model = {"id": "a/b", "name": "Modèle 日本", "vision": True, "tools": True, "context": 1}
    path.write_text(json.dumps({"fetched_at": time.time(), "models": [model]}, ensure_ascii=False), encoding="utf-8")
    found = catalog._read_cache(path)
    assert found and found[1][0].name == "Modèle 日本"


def test_the_update_keys_are_read(tmp_path):
    path = tmp_path / "k.json"
    path.write_text('{"schema": 1, "note": "鍵 Ý", "keys": []}', encoding="utf-8")
    assert update.load_keys(path) == []
