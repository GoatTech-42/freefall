"""Model calls and Live through a SOCKS proxy of the system settings, against
a small SOCKS server on loopback. Nothing leaves this computer."""

import asyncio
import struct
import urllib.request

import httpx
import pytest

from freefall.config import socks_url, ws_proxy
from freefall.providers import _http, socks

WINDOWS = {"socks": "socks://127.0.0.1:1080", "https": "socks4://127.0.0.1:1080", "http": "socks4://127.0.0.1:1080"}


@pytest.fixture
def settings(monkeypatch):
    def use(proxies, bypass=lambda host: False):
        monkeypatch.setattr(urllib.request, "getproxies", lambda: proxies)
        monkeypatch.setattr(urllib.request, "proxy_bypass", bypass)

    return use


def test_the_windows_setting_is_socks5():
    assert socks_url(WINDOWS["https"], WINDOWS) == "socks5h://127.0.0.1:1080"
    assert socks_url("socks4://127.0.0.1:1080", {}) == "socks4://127.0.0.1:1080"  # written as such
    assert socks_url("http://127.0.0.1:8080", {}) is None and socks_url(None, {}) is None


@pytest.mark.parametrize(
    ("proxies", "proxy"),
    [
        ({}, True),
        (WINDOWS, "socks5h://127.0.0.1:1080"),
        ({"https": "http://p:1"}, True),
        ({"https": "socks://p:1"}, "socks5h://p:1"),
        ({"wss": "socks://p:1", "https": "http://q:1"}, "socks5h://p:1"),
        ({"socks": "http://p:1"}, True),  # macOS: websockets reads it
        ({"all": "socks5://p:1"}, "socks5://p:1"),
        ({"all": "http://p:1"}, "http://p:1"),
        ({"all": "socks5://p:1", "https": "http://q:1"}, True),
    ],
)
def test_live_gets_a_proxy_websockets_can_read(settings, proxies, proxy):
    settings(proxies)
    assert ws_proxy("wss://api.example/v1") == proxy
    assert ws_proxy("ws://127.0.0.1:9/v1") is None
    settings(proxies, bypass=lambda host: True)
    assert ws_proxy("wss://api.example/v1") is True


async def served(settings, *, proxies=None, bypass=lambda host: False):
    """One GET of http://model.test:<port>/x through the pooled client."""
    asked = []

    async def model(reader, writer):
        await reader.readuntil(b"\r\n\r\n")
        writer.write(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello")
        await writer.drain()

    async def proxy(reader, writer):
        version, count = await reader.readexactly(2)
        await reader.readexactly(count)
        writer.write(b"\x05\x00")
        head = await reader.readexactly(5)
        assert version == 5 and head[3] == 3  # a host name: the proxy looks it up
        host = await reader.readexactly(head[4])
        (port,) = struct.unpack(">H", await reader.readexactly(2))
        asked.append((host.decode(), port))
        r, w = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"\x05\x00\x00\x01\x00\x00\x00\x00\x00\x00")
        writer.write((await asyncio.gather(relay(reader, w), r.readexactly(43)))[1])
        await writer.drain()

    async def relay(reader, writer):
        writer.write(await reader.readuntil(b"\r\n\r\n"))

    async with (
        await asyncio.start_server(model, "127.0.0.1", 0) as m,
        await asyncio.start_server(proxy, "127.0.0.1", 0) as p,
    ):
        at = f"127.0.0.1:{p.sockets[0].getsockname()[1]}"
        settings({k: v.replace("127.0.0.1:1080", at) for k, v in WINDOWS.items()}, bypass)
        port = m.sockets[0].getsockname()[1]
        base = f"http://{'127.0.0.1' if bypass('') else 'model.test'}:{port}"
        transport = socks.system_transport()
        async with httpx.AsyncClient(transport=transport) as c:
            answer = await c.get(base + "/x")
        return answer.text, asked, port


def test_a_model_call_goes_through_the_proxy(settings):
    text, asked, port = asyncio.run(served(settings))
    assert text == "hello" and asked == [("model.test", port)]


def test_the_exceptions_of_the_settings_go_direct(settings):
    text, asked, _ = asyncio.run(served(settings, bypass=lambda host: True))
    assert text == "hello" and not asked


def test_a_proxy_that_is_down_is_an_error_that_names_it(settings):
    settings({"https": "socks5://user:secret@127.0.0.1:9"})

    async def run():
        client = _http.client("https://model.test/v1")
        with pytest.raises(httpx.ConnectError) as caught:
            await client.get("https://model.test/v1/x")
        await _http.aclose_all()
        return str(caught.value)

    said = asyncio.run(run())
    assert "socks5://127.0.0.1:9" in said and "secret" not in said


def test_an_ordinary_proxy_beside_a_socks_one_still_works(settings):
    settings({"https": "http://127.0.0.1:8080", "all": "socks5://127.0.0.1:1080"})
    t = socks.system_transport()
    assert t.proxy_for(httpx.URL("https://model.test/v1")) == "http://127.0.0.1:8080"
    assert t.proxy_for(httpx.URL("http://model.test/v1")) == "socks5://127.0.0.1:1080"
    settings({"https": "http://127.0.0.1:8080"})
    assert socks.system_transport() is None


def test_a_plain_http_model_does_not_use_the_proxy_for_https(settings):
    settings({"https": "socks5://127.0.0.1:1080"})
    t = socks.system_transport()
    assert t.proxy_for(httpx.URL("http://192.168.1.5:11434/v1")) is None
    assert t.proxy_for(httpx.URL("https://model.test/v1")) == "socks5://127.0.0.1:1080"
    settings({"http": "10.0.0.1:8080", "all": "socks5://127.0.0.1:1080"})
    assert socks.system_transport().proxy_for(httpx.URL("http://model.test/v1")) == "http://10.0.0.1:8080"


def test_a_server_on_this_computer_never_uses_it(settings):
    settings(WINDOWS)

    async def run():
        client = _http.client("http://127.0.0.1:11434/v1")
        assert not isinstance(client._transport, socks.SocksTransport)
        await _http.aclose_all()

    asyncio.run(run())
