"""Model calls through the SOCKS proxy of the system settings.

httpx reads those settings itself, but takes SOCKS only with a package
Freefall does not ship, and never SOCKS4. With `socks=127.0.0.1:1080` in the
Windows proxy settings it refused to build a client, so every hosted model
call failed before it was sent and `freefall doctor` ended in a traceback.
python-socks, which Live already uses, opens the connections here. A proxy
that is down is an error, never a direct connection.
"""

from __future__ import annotations

import asyncio
import ssl
import urllib.request
from contextlib import contextmanager, suppress
from urllib.parse import urlsplit

import httpcore
import httpx

from ..config import socks_url


LIMITS = httpx.Limits(max_connections=100, max_keepalive_connections=20)  # httpx's own


def system_transport(limits: httpx.Limits = LIMITS) -> httpx.AsyncBaseTransport | None:
    """`transport=` for an httpx.AsyncClient when the system settings (or
    HTTP_PROXY, HTTPS_PROXY, ALL_PROXY) name a SOCKS proxy, else None: httpx
    then reads the settings itself, as before."""
    proxies = urllib.request.getproxies()
    if any(socks_url(proxies.get(name), proxies) for name in ("http", "https", "all")):
        return SystemTransport(proxies, limits)
    return None


class SystemTransport(httpx.AsyncBaseTransport):
    """The proxy of each request by its URL's scheme, as httpx picks it: a
    plain http model on the local network does not go through HTTPS_PROXY."""

    def __init__(self, proxies: dict[str, str], limits: httpx.Limits):
        self._proxies, self._limits = proxies, limits
        self._made: dict[str | None, httpx.AsyncBaseTransport] = {}

    def proxy_for(self, url: httpx.URL) -> str | None:
        proxy = self._proxies.get(url.scheme) or self._proxies.get("all")
        if not proxy or urllib.request.proxy_bypass(url.netloc.decode("ascii")):
            return None  # NO_PROXY, or the exceptions of the Windows settings
        return socks_url(proxy, self._proxies) or (proxy if "://" in proxy else f"http://{proxy}")

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        proxy = self.proxy_for(request.url)
        transport = self._made.get(proxy)
        if transport is None:
            if proxy and proxy.startswith("socks"):
                transport = SocksTransport(proxy, self._limits)
            else:
                transport = httpx.AsyncHTTPTransport(proxy=proxy, limits=self._limits)
            self._made[proxy] = transport
        return await transport.handle_async_request(request)

    async def aclose(self) -> None:
        for transport in self._made.values():
            await transport.aclose()


class _Stream(httpcore.AsyncNetworkStream):
    """A connected socket as httpcore reads it."""

    def __init__(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter):
        self._reader, self._writer = reader, writer

    async def read(self, max_bytes, timeout=None):
        try:
            async with asyncio.timeout(timeout):
                return await self._reader.read(max_bytes)
        except TimeoutError as exc:
            raise httpcore.ReadTimeout(str(exc)) from exc
        except OSError as exc:
            raise httpcore.ReadError(str(exc)) from exc

    async def write(self, buffer, timeout=None):
        try:
            self._writer.write(buffer)
            async with asyncio.timeout(timeout):
                await self._writer.drain()
        except TimeoutError as exc:
            raise httpcore.WriteTimeout(str(exc)) from exc
        except OSError as exc:
            raise httpcore.WriteError(str(exc)) from exc

    async def aclose(self):
        self._writer.close()
        with suppress(OSError, TimeoutError):
            async with asyncio.timeout(1):
                await self._writer.wait_closed()

    async def start_tls(self, ssl_context, server_hostname=None, timeout=None):
        try:
            async with asyncio.timeout(timeout):
                await self._writer.start_tls(ssl_context, server_hostname=server_hostname)
        except TimeoutError as exc:
            await self.aclose()
            raise httpcore.ConnectTimeout(str(exc)) from exc
        except (OSError, ssl.SSLError) as exc:
            await self.aclose()
            raise httpcore.ConnectError(str(exc)) from exc
        return self

    def get_extra_info(self, info):
        if info == "is_readable":  # an idle connection with something to read was closed by the server
            return self._reader.at_eof() or self._writer.is_closing()
        return self._writer.get_extra_info({"ssl_object": "ssl_object", "socket": "socket"}.get(info, info))


class _Backend(httpcore.AnyIOBackend):
    def __init__(self, url: str):
        parts = urlsplit(url)
        scheme = parts.scheme.lower()
        address = parts.netloc if parts.port else f"{parts.netloc.rstrip(':')}:1080"
        # The proxy looks host names up, except plain SOCKS4, which cannot.
        self._rdns = scheme != "socks4"
        self._url = f"{'socks4' if scheme.startswith('socks4') else 'socks5'}://{address}"
        self._name = f"{scheme}://{parts.hostname}:{parts.port or 1080}"  # no user name or password

    async def connect_tcp(self, host, port, timeout=None, local_address=None, socket_options=None):
        from python_socks import ProxyError
        from python_socks.async_.asyncio import Proxy

        try:
            sock = await Proxy.from_url(self._url, rdns=self._rdns).connect(host, port, timeout=timeout)
            return _Stream(*await asyncio.open_connection(sock=sock))
        except TimeoutError as exc:
            raise httpcore.ConnectTimeout(f"No answer through the proxy {self._name}") from exc
        except (OSError, ProxyError) as exc:
            raise httpcore.ConnectError(f"No connection through the proxy {self._name}: {exc}") from exc


@contextmanager
def _httpx_errors(request: httpx.Request):
    """httpcore's errors under httpx's names, as httpx's own transport does."""
    try:
        yield
    except (httpcore.TimeoutException, httpcore.NetworkError, httpcore.ProtocolError, httpcore.ProxyError) as exc:
        raise getattr(httpx, type(exc).__name__, httpx.TransportError)(str(exc), request=request) from exc


class _Body(httpx.AsyncByteStream):
    def __init__(self, stream, request: httpx.Request):
        self._stream, self._request = stream, request

    async def __aiter__(self):
        with _httpx_errors(self._request):
            async for part in self._stream:
                yield part

    async def aclose(self):
        await self._stream.aclose()


class SocksTransport(httpx.AsyncBaseTransport):
    def __init__(self, url: str, limits: httpx.Limits = LIMITS):
        self._pool = httpcore.AsyncConnectionPool(
            ssl_context=httpx.create_ssl_context(),
            max_connections=limits.max_connections,
            max_keepalive_connections=limits.max_keepalive_connections,
            keepalive_expiry=limits.keepalive_expiry,
            network_backend=_Backend(url),
        )

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        url = request.url
        ask = httpcore.Request(
            method=request.method,
            url=httpcore.URL(scheme=url.raw_scheme, host=url.raw_host, port=url.port, target=url.raw_path),
            headers=request.headers.raw,
            content=request.stream,
            extensions=request.extensions,
        )
        with _httpx_errors(request):
            answer = await self._pool.handle_async_request(ask)
        return httpx.Response(
            status_code=answer.status,
            headers=answer.headers,
            stream=_Body(answer.stream, request),
            extensions=answer.extensions,
        )

    async def aclose(self) -> None:
        await self._pool.aclose()
