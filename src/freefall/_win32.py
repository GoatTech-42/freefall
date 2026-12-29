"""Small Win32 helpers shared by the Windows-only backends.

ctypes only: no new dependency, and nothing here is imported on other platforms
except for the shared tag constant (which is plain data).
"""

from __future__ import annotations

import ctypes
import sys

# Marks our own injected events in dwExtraInfo so the input hook can tell
# agent input from real user input, like Quartz's kCGEventSourceUserData tag.
OUR_TAG = 0x05C7D1FE

_DPI_AWARE = False


def preferred_ui_languages() -> list[str]:
    """The user's Windows display languages in order ("de-DE"), or none when
    Windows does not say."""
    if sys.platform != "win32":
        return []
    from ctypes import wintypes

    try:
        get = ctypes.WinDLL("kernel32").GetUserPreferredUILanguages
    except (AttributeError, OSError):
        return []
    get.argtypes = [wintypes.DWORD, wintypes.PULONG, wintypes.LPWSTR, wintypes.PULONG]
    get.restype = wintypes.BOOL
    by_name = 0x8  # MUI_LANGUAGE_NAME
    count, size = wintypes.ULONG(), wintypes.ULONG()
    # The size is in characters, with the NUL after each name and the last one.
    if not get(by_name, ctypes.byref(count), None, ctypes.byref(size)) or not size.value:
        return []
    names = ctypes.create_unicode_buffer(size.value)
    if not get(by_name, ctypes.byref(count), names, ctypes.byref(size)):
        return []
    return names[: size.value].split("\0")[: count.value]


def ensure_dpi_aware() -> None:
    """Put the process in per-monitor DPI-aware mode (once).

    Display rects, cursor positions and mouse injection then all share the
    same physical virtual-screen pixel space instead of being virtualized by
    Windows at non-100% scaling.
    """
    global _DPI_AWARE
    if _DPI_AWARE or sys.platform != "win32":
        return
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    # Windows 10 1703+ supports per-monitor awareness v2.
    set_context = getattr(user32, "SetProcessDpiAwarenessContext", None)
    if set_context and set_context(ctypes.c_void_p(-4)):
        _DPI_AWARE = True
        return

    # Earlier builds support v1. If the host already set a DPI mode, Windows
    # rejects changes. Verify that the current mode still gives physical pixels.
    shcore = ctypes.WinDLL("shcore", use_last_error=True)
    per_monitor = 2
    if shcore.SetProcessDpiAwareness(per_monitor) != 0:
        current = ctypes.c_int()
        if shcore.GetProcessDpiAwareness(None, ctypes.byref(current)) != 0 or current.value != per_monitor:
            raise RuntimeError("Per-monitor DPI awareness unavailable. Run Freefall in a fresh Python process.")
    _DPI_AWARE = True
