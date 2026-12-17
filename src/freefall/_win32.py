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


# Who may own, or hold write rights on, a file Freefall runs (the Codex CLI):
# this user (added at run time), SYSTEM, Administrators and TrustedInstaller.
_TRUSTED_SIDS = frozenset(
    {
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    }
)
# Rights that let a principal replace a file or a folder's entries, delete it,
# or change its ACL or owner: write/add file, append/add subfolder, delete
# child, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL, GENERIC_WRITE.
_WRITE_RIGHTS = 0x2 | 0x4 | 0x40 | 0x10000 | 0x40000 | 0x80000 | 0x10000000 | 0x40000000
_ALLOWED_ACE_TYPES = (0, 9)  # ACCESS_ALLOWED, ACCESS_ALLOWED_CALLBACK
_DENIED_ACE_TYPES = (1, 10)  # ACCESS_DENIED, ACCESS_DENIED_CALLBACK
_INHERIT_ONLY = 0x08


def _security_api():
    """advapi32 and kernel32 with argument types declared (64-bit handles and
    pointers do not fit ctypes' default int)."""
    from ctypes import wintypes

    a = ctypes.WinDLL("advapi32", use_last_error=True)
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    vp, dw, ph = ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p)
    k.GetCurrentProcess.restype = vp
    k.GetCurrentProcess.argtypes = []
    k.CloseHandle.argtypes = [vp]
    k.LocalFree.argtypes = [vp]
    k.LocalFree.restype = vp
    a.OpenProcessToken.argtypes = [vp, dw, ph]
    a.GetTokenInformation.argtypes = [vp, ctypes.c_int, vp, dw, ctypes.POINTER(dw)]
    a.ConvertSidToStringSidW.argtypes = [vp, ctypes.POINTER(ctypes.c_wchar_p)]
    a.GetNamedSecurityInfoW.argtypes = [wintypes.LPCWSTR, ctypes.c_int, dw, ph, ph, ph, ph, ph]
    a.GetNamedSecurityInfoW.restype = dw
    a.GetAclInformation.argtypes = [vp, vp, dw, ctypes.c_int]
    a.GetAce.argtypes = [vp, dw, ph]
    return a, k


def _sid_string(advapi32, kernel32, psid) -> str | None:
    out = ctypes.c_wchar_p()
    if not psid or not advapi32.ConvertSidToStringSidW(psid, ctypes.byref(out)):
        return None
    try:
        return out.value
    finally:
        kernel32.LocalFree(ctypes.cast(out, ctypes.c_void_p))


def current_user_sid() -> str | None:
    """The string SID of the user this process runs as, or None."""
    from ctypes import wintypes

    advapi32, kernel32 = _security_api()
    token = ctypes.c_void_p()
    if not advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), 0x8, ctypes.byref(token)):  # TOKEN_QUERY
        return None
    try:
        size = wintypes.DWORD()
        advapi32.GetTokenInformation(token, 1, None, 0, ctypes.byref(size))  # TokenUser
        if not size.value:
            return None
        buf = ctypes.create_string_buffer(size.value)
        if not advapi32.GetTokenInformation(token, 1, buf, size, ctypes.byref(size)):
            return None
        psid = ctypes.cast(buf, ctypes.POINTER(ctypes.c_void_p))[0]  # TOKEN_USER.User.Sid
        return _sid_string(advapi32, kernel32, psid)
    finally:
        kernel32.CloseHandle(token)


def safe_owner(path) -> bool:
    """True when `path` is owned by this user, SYSTEM, Administrators or
    TrustedInstaller and its DACL gives no one else a right to replace, delete
    or re-permission it. Fails closed: a missing file, a NULL DACL, an ACE type
    it cannot read or any API error is unsafe. The Windows counterpart of the
    POSIX owner and mode-bit check."""
    if sys.platform != "win32":
        return False
    from ctypes import wintypes

    me = current_user_sid()
    if not me:
        return False
    trusted = _TRUSTED_SIDS | {me}
    advapi32, kernel32 = _security_api()
    owner, dacl, sd = ctypes.c_void_p(), ctypes.c_void_p(), ctypes.c_void_p()
    # SE_FILE_OBJECT = 1; OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION = 1 | 4
    err = advapi32.GetNamedSecurityInfoW(
        str(path), 1, 1 | 4, ctypes.byref(owner), None, ctypes.byref(dacl), None, ctypes.byref(sd)
    )
    if err != 0:
        return False
    try:
        if _sid_string(advapi32, kernel32, owner) not in trusted or not dacl.value:
            return False

        class AclSizeInformation(ctypes.Structure):
            _fields_ = [("AceCount", wintypes.DWORD), ("AclBytesInUse", wintypes.DWORD), ("AclBytesFree", wintypes.DWORD)]

        info = AclSizeInformation()
        if not advapi32.GetAclInformation(dacl, ctypes.byref(info), ctypes.sizeof(info), 2):  # AclSizeInformation
            return False
        for i in range(info.AceCount):
            ace = ctypes.c_void_p()
            if not advapi32.GetAce(dacl, i, ctypes.byref(ace)) or not ace.value:
                return False
            ace_type, flags = ctypes.cast(ace, ctypes.POINTER(ctypes.c_ubyte))[0:2]
            if flags & _INHERIT_ONLY or ace_type in _DENIED_ACE_TYPES:
                continue  # applies only to children; a deny never grants
            if ace_type not in _ALLOWED_ACE_TYPES:
                return False  # object or unknown ACE: fail closed
            mask = ctypes.cast(ctypes.c_void_p(ace.value + 4), ctypes.POINTER(wintypes.DWORD))[0]
            sid = _sid_string(advapi32, kernel32, ctypes.c_void_p(ace.value + 8))
            if mask & _WRITE_RIGHTS and sid not in trusted:
                return False
        return True
    finally:
        kernel32.LocalFree(sd)
