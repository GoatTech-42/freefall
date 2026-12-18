"""The installed MSI smoke starts only its own loopback brain and sends no task."""

from __future__ import annotations

import importlib.util
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("installed_brain", ROOT / "scripts/ci/check_installed_brain.py")
smoke = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(smoke)


@pytest.fixture
def children(monkeypatch, tmp_path):
    class Brain:
        killed = False
        waited = False
        exit_code = None
        ready = True

        def poll(self):
            return self.exit_code

        def kill(self):
            self.killed = True
            self.exit_code = 1

        def wait(self, timeout):
            assert timeout == 5
            self.waited = True

    state = Brain()
    argv = []
    root = tmp_path / "Program Files" / "Freefall"
    python = root / "brain" / "python" / "python.exe"
    client = root / "bin" / "freefall-windows.exe"
    for f in (python, client):
        f.parent.mkdir(parents=True, exist_ok=True)
        f.touch()
    monkeypatch.setenv("SystemRoot", "C:\\Windows")
    monkeypatch.setenv("OPENAI_API_KEY", "must-not-be-inherited")
    monkeypatch.setenv("FREEFALL_OWNER_TOKEN", "stale-token")
    monkeypatch.setenv("FREEFALL_PROVIDER", "must-not-be-inherited")
    monkeypatch.setattr(smoke, "unused_port", lambda: 49152)

    def start(args, **kwargs):
        argv.append((args, kwargs))
        home = Path(kwargs["env"]["USERPROFILE"])
        if state.ready:
            control = home / ".freefall" / "control-49152.json"
            control.parent.mkdir()
            control.touch()
        return state

    monkeypatch.setattr(smoke.subprocess, "Popen", start)
    return root, state, argv


def test_only_installed_fake_handshake_and_owned_cleanup(children, monkeypatch):
    root, state, calls = children

    def run(args, **kwargs):
        calls.append((args, kwargs))
        return subprocess.CompletedProcess(args, 0, smoke.VERIFIED + "\n" + smoke.NO_SCREEN + "\n")

    monkeypatch.setattr(smoke.subprocess, "run", run)
    smoke.check(root)
    assert state.killed and state.waited
    ((brain, brain_kw), (client, client_kw)) = calls
    assert brain[:6] == [str(root / "brain/python/python.exe"), "-I", "-B", "-m", "freefall.cli", "serve"]
    assert brain[brain.index("--host") + 1] == "127.0.0.1"
    assert brain[brain.index("--provider") + 1] == "fake:demo"
    assert client == [str(root / "bin/freefall-windows.exe"), "--fake", "--brain", "ws://127.0.0.1:49152/v1/session"]
    env = brain_kw["env"]
    assert env["FREEFALL_OWNER_TOKEN"] == client_kw["env"]["FREEFALL_OWNER_TOKEN"]
    assert env["FREEFALL_OWNER_TOKEN"] != "stale-token" and len(env["FREEFALL_OWNER_TOKEN"]) == 64
    assert not {"OPENAI_API_KEY", "FREEFALL_PROVIDER", "FREEFALL_OWNER_BRAIN"} & env.keys()
    assert not Path(env["USERPROFILE"]).exists(), "the owned scratch home should be removed"


@pytest.mark.parametrize(
    "output,code", [("", 0), ("brain not verified", 0), (smoke.VERIFIED, 0), (smoke.NO_SCREEN, 0), ("", 3)]
)
def test_rejects_unverified_or_failed_client_and_still_reaps_brain(children, monkeypatch, output, code):
    root, brain, _ = children
    monkeypatch.setattr(smoke.subprocess, "run", lambda args, **_: subprocess.CompletedProcess(args, code, output))
    with pytest.raises(RuntimeError, match="verified connection-only handshake"):
        smoke.check(root)
    assert brain.killed and brain.waited


def test_client_timeout_still_reaps_brain(children, monkeypatch):
    root, brain, _ = children

    def hang(args, **kw):
        raise subprocess.TimeoutExpired(args, kw["timeout"])

    monkeypatch.setattr(smoke.subprocess, "run", hang)
    with pytest.raises(RuntimeError, match="client handshake timed out"):
        smoke.check(root)
    assert brain.killed and brain.waited


def test_brain_that_never_binds_is_not_probed(children, monkeypatch):
    root, brain, _ = children
    brain.ready = False
    clock = iter((0, 0, 21))
    monkeypatch.setattr(smoke, "monotonic", lambda: next(clock))
    monkeypatch.setattr(smoke, "sleep", lambda _: None)
    monkeypatch.setattr(smoke.subprocess, "run", lambda *_a, **_kw: pytest.fail("client started before readiness"))
    with pytest.raises(RuntimeError, match="did not start before deadline"):
        smoke.check(root)
    assert brain.killed and brain.waited


def test_msi_uninstall_is_in_finally_after_readiness():
    script = (ROOT / "clients/windows/packaging/check-msi.ps1").read_text(encoding="utf-8")
    smoke_call = script.index("check_installed_brain.py")
    remove = script.index('Invoke-Msiexec @("/x"')
    assert smoke_call < remove and "} finally {" in script[smoke_call:remove]
    assert "get-filehash -algorithm sha256" in script.lower()
