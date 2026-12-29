"""How an app starts and ends its brain: the owner token on stdin, output that
Windows cannot encode, a port the system keeps, and a clean stop."""

import asyncio
import errno
import os
import re
import signal
import subprocess
import sys
import threading
import tomllib
from pathlib import Path

import pytest

from freefall import cli
from freefall import server as server_mod
from freefall.server import OWNER_TOKEN_ENV, read_owner_token

ROOT = Path(__file__).resolve().parents[1]
TOKEN = "owner-of-this-run-" * 4


def reader(data: bytes):
    """`read` over `data`, and what is left in it."""
    left = bytearray(data)

    def read(n):
        out = bytes(left[:n])
        del left[:n]
        return out

    return read, left


@pytest.mark.parametrize("end", [b"\n", b"\r\n", b""])
def test_the_owner_token_is_the_first_line_and_nothing_more_is_read(end):
    read, left = reader(TOKEN.encode() + end + (b"later" if end else b""))
    assert read_owner_token(read) == TOKEN
    assert bytes(left) == (b"later" if end else b"")


@pytest.mark.parametrize("bad", [b"", b"\n", b"short\n", b"\xff" * 40 + b"\n", b"a b " * 10 + b"\n", b"x" * 5000])
def test_a_bad_owner_token_is_refused_without_quoting_it(bad):
    if bad == b"x" * 5000:
        assert len(read_owner_token(reader(bad)[0])) == server_mod.OWNER_TOKEN_LINE
        return
    with pytest.raises(ValueError, match="no owner token") as e:
        read_owner_token(reader(bad)[0])
    assert "short" not in str(e.value)


def serve(monkeypatch, tmp_path, fake_serve, *argv):
    monkeypatch.setenv("FREEFALL_DATA_DIR", str(tmp_path))
    monkeypatch.setattr(server_mod, "serve", fake_serve)
    return cli.main(["serve", "--provider", "fake:demo", "--decider", "local", "--stt", "off", *argv])


def test_serve_takes_the_token_from_stdin(monkeypatch, tmp_path, capsys):
    seen = {}

    async def fake_serve(*args, **kw):
        seen.update(kw)

    r, w = os.pipe()
    os.write(w, TOKEN.encode() + b"\n")
    with os.fdopen(r) as stdin:
        monkeypatch.setattr(sys, "stdin", stdin)
        assert serve(monkeypatch, tmp_path, fake_serve, "--owner-token-stdin") == 0
        assert seen["owner_token"] == TOKEN
        os.close(w)  # and nothing more comes: no token
        assert serve(monkeypatch, tmp_path, fake_serve, "--owner-token-stdin") == 2
    out = capsys.readouterr()
    assert "no owner token" in out.err and TOKEN not in out.out + out.err


def test_a_brain_with_the_token_from_stdin_serves_only_its_app(tmp_path):
    """The real brain, as the app starts it: it keeps running while stdin is
    open, says "owner-only" to a probe, and ends cleanly when stdin closes."""
    from websockets.exceptions import ConnectionClosed
    from websockets.sync.client import connect

    env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}
    env |= {"HOME": str(tmp_path), "USERPROFILE": str(tmp_path), "FREEFALL_DATA_DIR": str(tmp_path / "d")}
    env |= {"PYTHONPATH": str(ROOT / "src"), "FREEFALL_EXIT_WITH_APP": "1"}
    env[OWNER_TOKEN_ENV] = "left-over-" + "0" * 32
    import socket

    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    argv = [sys.executable, "-m", "freefall.cli", "serve", "--port", str(port), "--provider", "fake:demo"]
    argv += ["--decider", "local", "--stt", "off", "--owner-token-stdin"]
    brain = subprocess.Popen(
        argv, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    )
    try:
        brain.stdin.write(TOKEN + "\n")
        brain.stdin.flush()
        lines = []
        while not (lines and "brain listening" in lines[-1]):
            lines.append(brain.stdout.readline())
            assert lines[-1], lines
        with connect(f"ws://127.0.0.1:{port}/v1/freefall-probe") as ws, pytest.raises(ConnectionClosed) as e:
            ws.recv(timeout=5)
        assert (e.value.rcvd.code, e.value.rcvd.reason) == (1008, "owner-only")
        assert brain.poll() is None
        brain.stdin.close()
        assert brain.wait(10) == 0
        rest = brain.stdout.read()
        assert "Traceback" not in rest and TOKEN not in "".join(lines) + rest
    finally:
        brain.kill()
        brain.stdout.close()


def test_a_token_given_on_stdin_leaves_none_in_the_environment(monkeypatch):
    monkeypatch.setenv(OWNER_TOKEN_ENV, "left-over-" + "0" * 32)
    hubs = []

    class Stop(Exception):
        pass

    class Hub(server_mod.Hub):
        def __init__(self, cfg, owner_token=None):
            hubs.append(owner_token)
            raise Stop

    monkeypatch.setattr(server_mod, "Hub", Hub)
    with pytest.raises(Stop):
        asyncio.run(server_mod.serve("127.0.0.1", 0, None, owner_token=TOKEN))
    assert hubs == [TOKEN] and OWNER_TOKEN_ENV not in os.environ


def test_on_windows_the_brain_gets_to_clean_up_before_the_hard_kill(monkeypatch):
    import _thread

    done, calls = threading.Event(), []
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(cli, "_pipe_poller", lambda stream: lambda: False)  # the app has gone
    monkeypatch.setattr(_thread, "interrupt_main", lambda: calls.append("interrupt"))
    monkeypatch.setattr(cli.time, "sleep", lambda s: calls.append(s))
    monkeypatch.setattr(os, "kill", lambda pid, sig: (calls.append(sig), done.set()))
    with open(os.devnull, "rb") as stream:
        cli.exit_with_app(stream)
        assert done.wait(5)
    assert calls == ["interrupt", cli.SHUTDOWN_GRACE_S, signal.SIGTERM]


def test_an_interrupt_ends_serve_without_a_traceback(monkeypatch, tmp_path):
    cleaned = []

    async def fake_serve(*args, **kw):
        import _thread

        _thread.interrupt_main()
        try:
            await asyncio.sleep(30)
        finally:
            cleaned.append(True)

    assert serve(monkeypatch, tmp_path, fake_serve) == 0
    assert cleaned == [True]


@pytest.mark.parametrize(
    ("code", "winerror", "says"),
    [
        (errno.EACCES, 10013, "does not let the brain listen on port 8799 (Windows keeps"),
        (errno.EACCES, None, "another --port"),
        (10013, None, "another --port"),
        (10049, None, "--host 127.0.0.1"),
        (errno.EADDRNOTAVAIL, None, "--host 127.0.0.1"),
    ],
)
def test_a_port_the_system_keeps_is_named_in_plain_words(monkeypatch, tmp_path, capsys, code, winerror, says):
    async def refused(*args, **kw):
        error = OSError(code, "bind failed")
        if winerror:
            error.winerror = winerror
        raise error

    monkeypatch.setattr(sys, "platform", "win32")
    assert serve(monkeypatch, tmp_path, refused, "--port", "8799") == 2
    out = capsys.readouterr()
    assert says in out.err and "Traceback" not in out.err and "brain listening" not in out.out


@pytest.mark.parametrize("filename", [None, "control-8799.json"])
def test_another_refusal_is_not_blamed_on_the_port(monkeypatch, tmp_path, filename):
    async def failed(*args, on_listening=None, **kw):
        if filename is None:
            on_listening()  # it listens; what fails comes later
            raise PermissionError(errno.EACCES, "denied")
        raise PermissionError(errno.EACCES, "denied", filename)

    with pytest.raises(PermissionError):
        serve(monkeypatch, tmp_path, failed)


@pytest.mark.parametrize("module", ["freefall", "freefall.cli"])
def test_output_a_code_page_lacks_is_escaped(tmp_path, module):
    home = tmp_path / "名前"  # a user name outside the code page
    home.mkdir()
    env = {**os.environ, "HOME": str(home), "USERPROFILE": str(home), "FREEFALL_DATA_DIR": str(home / "d")}
    env |= {"PYTHONPATH": str(ROOT / "src"), "PYTHONIOENCODING": "cp1252"}  # what a pipe gets on Windows

    def run(*args):
        return subprocess.run([sys.executable, "-m", module, *args], env=env, capture_output=True, timeout=60)

    assert run("notes", "add", "Notepad", "scrivi in 中文").returncode == 0
    out = run("notes", "list")
    assert out.returncode == 0, out.stderr
    assert b"scrivi in \\u4e2d\\u6587" in out.stdout


def test_every_way_to_start_freefall_goes_through_entry():
    scripts = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))["project"]["scripts"]
    assert scripts["freefall"] == "freefall.cli:entry"
    app_run = (ROOT / "clients/linux/packaging/AppRun").read_text(encoding="utf-8")
    assert re.search(r"from freefall\.cli import entry;.*sys\.exit\(entry\(\)\)", app_run)
    launcher = (ROOT / "clients/windows/packaging/freefall-brain.py").read_text(encoding="utf-8")
    assert "import entry" in launcher and 'entry(["serve", *sys.argv[1:]])' in launcher
