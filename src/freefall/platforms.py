"""The client's OS, from `platform` in session.create: macos, windows, linux.

It decides which keyboard the planner writes for (ctrl shortcuts on Windows
and Linux, where `cmd` is the Windows or Super key), which key combos the
safety gate treats as deleting or as plain navigation, and which shell text
it denies. A client that names no platform gets the brain's own OS.
"""

from __future__ import annotations

import sys

PLATFORMS = ("macos", "windows", "linux")
PLATFORM_NAMES = {"macos": "macOS", "windows": "Windows", "linux": "Linux"}
# How messages printed on this machine name it.
THIS_COMPUTER = "this Mac" if sys.platform == "darwin" else "this computer"


def local_platform() -> str:
    """The brain's own OS: Windows when it runs there, else macOS."""
    return "windows" if sys.platform == "win32" else "macos"


def resolve_platform(platform: str | None) -> str:
    if platform is None:
        return local_platform()
    if platform not in PLATFORMS:
        raise ValueError(f"unknown platform {platform!r}")
    return platform


def this_computer(platform: str | None) -> str:
    """How a text the user reads names their machine: "this Mac", "this PC"
    on Windows, "this computer" elsewhere."""
    return {"macos": "this Mac", "windows": "this PC"}.get(resolve_platform(platform), "this computer")
