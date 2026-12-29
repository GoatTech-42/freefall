"""Config files and folders as Windows writes and names them."""

import os

import pytest

from freefall import config
from freefall.config import ConfigError, load_config


@pytest.fixture(autouse=True)
def alone(monkeypatch, tmp_path):
    for name in list(os.environ):
        if name.startswith("FREEFALL_"):
            monkeypatch.delenv(name)
    monkeypatch.setattr(config, "CONFIG_PATHS", [tmp_path / "none.toml"])
    monkeypatch.chdir(tmp_path)


@pytest.mark.parametrize("encoding", ["utf-8", "utf-8-sig", "utf-16"])
def test_a_config_powershell_wrote_is_read(tmp_path, encoding):
    path = tmp_path / "c.toml"
    path.write_bytes('max_turns = 29\ndata_dir = "Café"\n'.encode(encoding))
    cfg = load_config(path)
    assert (cfg.max_turns, cfg.data_dir) == (29, "Café")


def test_a_tilde_after_dot_slash_is_a_name(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    (tmp_path / "~").mkdir()
    (tmp_path / "~" / "x.toml").write_text("max_turns = 31\n", encoding="utf-8")
    assert load_config("./~/x.toml").max_turns == 31
    assert config._config_path("~/x.toml") == tmp_path / "home" / "x.toml"
    monkeypatch.setattr(config.sys, "platform", "win32")
    assert "~" in str(config._config_path(".\\~x.toml"))


def test_a_config_behind_a_missing_link_is_reported(tmp_path, monkeypatch):
    link = tmp_path / "freefall"
    link.symlink_to(tmp_path / "away", target_is_directory=True)
    monkeypatch.setattr(config, "CONFIG_PATHS", [link / "config.toml"])
    with pytest.raises(ConfigError, match="links to a place that is not there"):
        load_config()
    (tmp_path / "away").mkdir()  # the folder is back, without a config in it
    load_config()


def test_a_cloned_repos_missing_link_changes_nothing(tmp_path, monkeypatch):
    (tmp_path / "freefall.toml").symlink_to(tmp_path / "away.toml")
    monkeypatch.setattr(config, "CONFIG_PATHS", [config.CWD_CONFIG])
    load_config()


def test_a_windows_folder_that_still_names_a_variable_is_refused(monkeypatch):
    monkeypatch.setenv("LOCALAPPDATA", "x")
    assert config._unexpanded("%LocalAppData%\\Freefall", "win32") == "%LocalAppData%"
    assert config._unexpanded("D:\\5%%LOCALAPPDATA%", "win32") == "%LOCALAPPDATA%"
    assert config._unexpanded("D:\\Reports %Q1%", "win32") is None  # not a variable
    assert config._unexpanded("%LOCALAPPDATA%", "linux") is None
    monkeypatch.setattr(config, "_unexpanded", lambda value, platform: "%X%" if "%X%" in value else None)
    with pytest.raises(ConfigError, match="data_dir has %X%"):
        load_config(overrides={"data_dir": "%X%/Freefall"})
