"""Check a provider key before an app saves it: one free request that lists
models or describes the key. No screenshot, no prompt, nothing billed.

The Python twin of `app/Sources/FreefallCore/KeyCheck.swift`, for the Windows
and Linux app. The request goes where the brain will send that key
(`config.base_url(vendor)`): the company's own API, or the base URL the user
set for it. A base URL the brain itself would refuse never gets the key. The
key arrives on stdin, never as an argument, and is never printed.
"""

from __future__ import annotations

import httpx

from .config import DEFAULT_BASE_URLS, Config

TIMEOUT = httpx.Timeout(10.0)
MAX_KEY = 4096

VALID = "valid"
LIMITED = "limited"  # accepted, but over a quota or a rate
REFUSED = "refused"
UNREACHABLE = "unreachable"  # no answer to trust: the user decides
NOT_VERIFIED = "not-verified"  # a custom base URL that could not confirm the key


def _bearer(key: str) -> dict[str, str]:
    return {"Authorization": f"Bearer {key}"}


# vendor -> (path under the base URL, the key's headers)
ROUTES = {
    "openai": ("/models", _bearer),
    "anthropic": ("/models", lambda key: {"x-api-key": key, "anthropic-version": "2023-06-01"}),
    "gemini": ("/models", lambda key: {"x-goog-api-key": key}),
    # OpenRouter's /models is public and says nothing about the key.
    "openrouter": ("/key", _bearer),
    "deepseek": ("/models", _bearer),
}


def verdict(status: int | None, custom: bool = False) -> str:
    """The HTTP status of the check -> a verdict. None: no response at all."""
    if status is not None:
        if 200 <= status < 300:
            return VALID
        # Gemini answers 400 API_KEY_INVALID.
        if status in (401, 403) or (status == 400 and not custom):
            return REFUSED
        if status in (402, 429):
            return LIMITED
    return NOT_VERIFIED if custom else UNREACHABLE


def check(vendor: str, key: str, cfg: Config, transport: httpx.BaseTransport | None = None) -> str:
    route = ROUTES.get(vendor)
    key = key.strip()
    # A header value is printable ASCII; anything else is not a key.
    if route is None or not key or len(key) > MAX_KEY or not (key.isascii() and key.isprintable()):
        return REFUSED
    path, headers = route
    try:
        base = cfg.base_url(vendor)
    except ValueError:
        return NOT_VERIFIED
    custom = base != DEFAULT_BASE_URLS[vendor]
    try:
        # No redirects: the key goes to this host and nowhere else.
        with httpx.Client(timeout=TIMEOUT, follow_redirects=False, transport=transport) as client:
            with client.stream("GET", base + path, headers=headers(key)) as response:
                return verdict(response.status_code, custom)
    except (httpx.HTTPError, httpx.InvalidURL, ValueError, ImportError):
        # ValueError, ImportError: a system proxy httpx cannot use (SOCKS).
        return verdict(None, custom)
