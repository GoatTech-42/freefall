"""Check the MSI's installed brain/client handshake, not the Start menu launch."""

from __future__ import annotations

import os
import secrets
import socket
import subprocess
import sys
import tempfile
from pathlib import Path
from time import monotonic, sleep

VERIFIED = "brain verified: it is the brain this launch started"
NO_SCREEN = "connected, no screen sent (no --text: connection check only)"


def unused_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as reservation:
        reservation.bind(("127.0.0.1", 0))
        return reservation.getsockname()[1]


def scratch_env(home: Path) -> dict[str, str]:
    # Windows needs SystemRoot to start processes. Inherit no model keys,
    # discovery settings, Python overrides, or user's Freefall profile.
    windows = Path(os.environ["SystemRoot"])
    env = {key: str(home) for key in ("USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP")}
    env.update(
        SystemRoot=str(windows),
        PATH=str(windows / "System32"),
        FREEFALL_DATA_DIR=str(home / "data"),
        FREEFALL_RUNS_DIR=str(home / "runs"),
        FREEFALL_OWNER_TOKEN=secrets.token_hex(32),
    )
    return env


def wait_for_control(brain: subprocess.Popen, control: Path) -> None:
    deadline = monotonic() + 20
    while monotonic() < deadline:
        if (code := brain.poll()) is not None:
            raise RuntimeError(f"installed brain exited before starting (exit {code})")
        # The server writes this private readiness file after binding both
        # loopback listeners. Never read or log its separate control token.
        if control.is_file():
            return
        sleep(0.1)
    raise RuntimeError("installed brain did not start before deadline")


def check(install_dir: Path) -> None:
    python = install_dir / "brain/python/python.exe"
    client = install_dir / "bin/freefall-windows.exe"
    if not python.is_file() or not client.is_file():
        raise RuntimeError("installed brain Python or client is missing")
    with tempfile.TemporaryDirectory(prefix="freefall-msi-") as temp:
        home = Path(temp)
        blank_config = home / "empty.toml"
        blank_config.touch()
        env = scratch_env(home)
        # If another process claims the port before the brain binds, startup
        # fails; even a different responding brain cannot prove our nonce.
        port = unused_port()
        brain_url = f"ws://127.0.0.1:{port}/v1/session"
        brain = subprocess.Popen(
            [
                str(python),
                "-I",
                "-B",
                "-m",
                "freefall.cli",
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                str(port),
                "--config",
                str(blank_config),
                "--provider",
                "fake:demo",
                "--decider",
                "none",
                "--stt",
                "off",
                "--pointer",
                "off",
                "--only-named-hosted",
            ],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            wait_for_control(brain, home / ".freefall" / f"control-{port}.json")
            try:
                probe = subprocess.run(
                    [str(client), "--fake", "--brain", brain_url],
                    cwd=home,
                    env={**env, "FREEFALL_OWNER_BRAIN": brain_url},
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                    encoding="utf-8",
                    errors="replace",
                    timeout=12,
                    check=False,
                )
            except subprocess.TimeoutExpired:
                # subprocess.run kills and reaps its own timed-out client.
                raise RuntimeError("installed client handshake timed out") from None
            markers = set(probe.stdout.splitlines())
            if probe.returncode or not {VERIFIED, NO_SCREEN} <= markers or brain.poll() is not None:
                raise RuntimeError(
                    f"installed client did not complete a verified connection-only handshake (exit {probe.returncode})"
                )
        finally:
            # The directly started brain has no launcher child or user task.
            # Reap this handle only; never kill by name or by port ownership.
            if brain.poll() is None:
                brain.kill()
            brain.wait(timeout=5)


def main() -> int:
    if sys.platform != "win32" or len(sys.argv) != 2:
        print("usage on Windows: check_installed_brain.py <installed Freefall folder>", file=sys.stderr)
        return 2
    try:
        check(Path(sys.argv[1]).resolve(strict=True))
    except (OSError, RuntimeError, subprocess.TimeoutExpired, KeyError) as exc:
        print(f"installed brain readiness failed: {exc}", file=sys.stderr)
        return 1
    print("installed brain and client: verified loopback handshake, no screen sent")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
