"""What the app asks about the user's Codex CLI, answered by the brain's own code.

The app runs this with the brain's Python (`-I -c`), so the search for the CLI,
the check of who may change it and its environment are the ones the ChatGPT
provider uses. One word in, one JSON value out; Codex's own words are dropped.

    status   "missing", "chatgpt", "api-key", "signed-out" or "unknown"
    models   ["gpt-..."]: the plan's models that can read a screenshot
"""

import asyncio
import json
import sys

from freefall.config import load_config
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


def main(word: str) -> None:
    cfg = load_config()
    print(json.dumps(status(cfg) if word == "status" else asyncio.run(models(cfg))))


if __name__ == "__main__":
    main(sys.argv[1])
