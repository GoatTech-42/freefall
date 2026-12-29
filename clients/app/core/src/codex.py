"""What the app asks about the user's Codex CLI and Ollama, answered by the brain's own code.

The app runs this with the brain's Python (`-I -c`), so the search for the CLI,
the check of who may change it and its environment are the ones the ChatGPT
provider uses. One word in, one JSON value out; Codex's own words are dropped.

    status   "missing", "chatgpt", "api-key", "signed-out" or "unknown"
    models   ["gpt-..."]: the plan's models that can read a screenshot
    ollama   ["qwen2.5vl:7b"]: the models an Ollama on this computer has
"""

import asyncio
import json
import sys
import urllib.request
from urllib.parse import urlsplit

from freefall.config import _is_loopback, load_config
from freefall.providers import chatgpt


def status(cfg) -> str:
    codex = chatgpt.find_codex(cfg)
    return chatgpt.login_status(codex) if codex else "missing"


def usable(listing) -> list[str]:
    """`model/list` of the app-server: the models a picker shows, the default first."""
    found = []
    data = listing.get("data") if isinstance(listing, dict) else None
    for m in data if isinstance(data, list) else []:
        if not isinstance(m, dict) or m.get("hidden"):
            continue
        name = m.get("model") or m.get("id")
        reads = m.get("inputModalities")
        if isinstance(name, str) and name and isinstance(reads, list) and "image" in reads:
            found.append((not m.get("isDefault"), name))
    return [name for _, name in sorted(found, key=lambda x: x[0])]


async def models(cfg) -> list[str]:
    """Asked of the same locked-down app-server the planner uses: no thread, no turn."""
    try:
        client = await chatgpt.create("", cfg)._client()
        return usable(await client.request("model/list", {}, timeout=20))
    finally:
        await chatgpt.close_all()


def installed(listing) -> list[str]:
    """`/api/tags` of Ollama: the names, the newest download first as it lists them."""
    data = listing.get("models") if isinstance(listing, dict) else None
    names = [m.get("name") for m in data if isinstance(m, dict)] if isinstance(data, list) else []
    return [n for n in names if isinstance(n, str) and n]


def ollama(cfg) -> list[str]:
    """Only an Ollama on this computer is asked, and never through a proxy."""
    url = cfg.base_url("ollama")
    if not _is_loopback(urlsplit(url).hostname):
        return []
    here = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with here.open(url.removesuffix("/v1") + "/api/tags", timeout=5) as answer:
        return installed(json.loads(answer.read(1 << 20)))


def main(word: str) -> None:
    cfg = load_config()
    if word == "status":
        answer = status(cfg)
    elif word == "ollama":
        answer = ollama(cfg)
    else:
        answer = asyncio.run(models(cfg))
    print(json.dumps(answer))


if __name__ == "__main__":
    main(sys.argv[1])
