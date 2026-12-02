# SPDX-License-Identifier: AGPL-3.0-only
"""A fake upstream for the market data: the providers of exchange rates, metal and
crypto prices and the Euribor, served from recorded answers on a local port, so
that no fixture reaches the network.

Every provider is reached under a prefix of one local server (the same prefixes
as `MarketSources::local` in crates/infra-market). A request is matched by its
path and its query, decoded, with the pairs sorted, each comma-separated list
sorted and the cache-busting `noCache` dropped (`canonical_target`, as
`infra_http::url::canonical_target`), because clients take some lists from
Python sets. An unknown request gets 404; status 0 closes the connection without
an answer, which the clients see as a failed request. An answer may name its
`content_type` (JSON by default), and one marked `websocket` answers a WebSocket
handshake and sends its text as one message (justETF's live quotes). A `+` in a
query is a space, as clients that encode forms write it. The routes are recorded
in each slice's context, from which the Rust test serves the same bytes.
"""

import base64
import hashlib
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote

import infrastructure.client.interests.ecb_client as ecb_module
from infrastructure.client.interests.ecb_client import ECBClient
from infrastructure.client.rates.crypto.crypto_price_client import CryptoAssetInfoClient
from infrastructure.client.rates.exchange_rate_client import ExchangeRateClient
from infrastructure.client.rates.metal.historic_metal_price_client import (
    HistoricMetalPriceClient,
)
from infrastructure.client.rates.metal.metal_price_client import MetalPriceClient

# A rate or price as Python's json module writes the float.
EUR_RATES = {
    "date": "2026-11-18",
    "eur": {
        "eur": 1,
        "usd": 1.0525,
        "gbp": 0.8312,
        "chf": 0.9375,
        "jpy": 162.41,
        "zero": 0,
        "negative": -1.5,
        "text": "1.5",
        "broken": "x",
    },
}
USD_RATES = {
    "date": "2026-11-18",
    "usd": {"usd": 1, "eur": 0.9501, "gbp": 0.7897, "jpy": 154.31, "btc": 1.05e-05},
}


def _json(body, status=200):
    return {"status": status, "text": json.dumps(body)}


def _closed():
    return {"status": 0, "text": ""}


# What every refresh asks for: the fiat rates (the first source fails for EUR, the
# second answers), the metals (gold-api for gold; silver fails with an error
# status, which ends its lookup; platinum gets no answer from gold-api and comes
# from the Royal Mint; palladium gets no answer at all) and the base coins (DIA
# for BTC and ETH; LTC from CoinGecko after DIA fails; TRX and BNB nowhere).
COMMON = {
    "/jsdelivr/v1/currencies/eur.min.json": _json({"error": "busy"}, 503),
    "/pages/v1/currencies/eur.min.json": _json(EUR_RATES),
    "/jsdelivr/v1/currencies/usd.min.json": _json(USD_RATES),
    "/gold-api/price/XAU/EUR": _json(
        {"name": "Gold", "price": 2431.85, "symbol": "XAU", "updatedAt": "x"}
    ),
    "/gold-api/price/XAG/EUR": _json({"error": "not found"}, 404),
    "/gold-api/price/XPT/EUR": _closed(),
    "/gold-api/price/XPD/EUR": _closed(),
    "/royalmint/GetChartData?commodity=xpt&currency=eur&period=Live": _json(
        {
            "success": True,
            "chartData": [
                {"Date": "2026-11-17", "Value": 880.1},
                {"Date": "2026-11-18", "Value": 885.47},
            ],
        }
    ),
    "/dia/v1/quotation/BTC": _json(
        {"Symbol": "BTC", "Name": "Bitcoin", "Price": 91234.56789, "Source": "x"}
    ),
    "/dia/v1/quotation/ETH": _json({"Symbol": "ETH", "Price": 3123.4}),
    "/dia/v1/quotation/LTC": _json({"error": "no quotation"}, 404),
    "/dia/v1/quotation/TRX": _json({"Symbol": "TRX"}),
    "/dia/v1/quotation/BNB": _closed(),
    "/coingecko/api/v3/simple/price?precision=full&symbols=ltc&vs_currencies=eur,usd": _json(
        {"ltc": {"eur": 81.25, "usd": 85.5}}
    ),
    "/coingecko/api/v3/simple/price?precision=full&symbols=trx&vs_currencies=eur,usd": _json(
        {"error": "invalid"}, 400
    ),
    "/coingecko/api/v3/simple/price?precision=full&symbols=bnb&vs_currencies=eur,usd": _json(
        {}
    ),
}

# The crypto assets of the portfolio after a login: the coins by their symbols
# (the request lists them in the order of a Python set, which the key ignores),
# the token by its address through the coin list.
PORTFOLIO = {
    "/coingecko/api/v3/simple/price?precision=full&symbols=btc,eth,fxc&vs_currencies=eur,usd": _json(
        {
            "btc": {"eur": 86712.123456789, "usd": 91234.5},
            "eth": {"eur": 0, "usd": -1},
            "fxc": {"eur": 12.5, "usd": "13.75", "gbp": None},
        }
    ),
    "/coingecko/api/v3/coins/list?include_platform=true": _json(
        [
            {"id": "bitcoin", "symbol": "btc", "name": "Bitcoin", "platforms": {}},
            {
                "id": "fixture-usdc",
                "symbol": "usdc",
                "name": "Fixture USDC",
                "platforms": {"base": "0xFixtureContract", "other": None},
            },
        ]
    ),
    "/coingecko/api/v3/simple/price?ids=fixture-usdc&precision=full&vs_currencies=eur,usd": _json(
        {"fixture-usdc": {"eur": 0.95, "usd": 1.0}}
    ),
}

EURIBOR_PATH = (
    "/ecb/service/data/FM/M.U2.EUR.RT.MM.EURIBOR1YD_.HSTA"
    "?detail=dataonly&format=jsondata&lastNObservations=14"
)
EURIBOR = {
    EURIBOR_PATH: _json(
        {
            "header": {"id": "x"},
            "dataSets": [
                {
                    "action": "Replace",
                    "series": {
                        "0:0:0:0:0:0:0": {
                            "observations": {
                                "0": [2.469],
                                "1": [2.513],
                                "2": [],
                                "3": [2.6],
                                "4": [2.172, 0, None],
                                "9": [9.9],
                            }
                        }
                    },
                }
            ],
            "structure": {
                "dimensions": {
                    "observation": [
                        {
                            "id": "TIME_PERIOD",
                            "values": [
                                {"id": "2026-06", "name": "2026-06"},
                                {"id": "2026-07", "name": "2026-07"},
                                {"id": "2026-08", "name": "2026-08"},
                                {"id": "2026-09", "name": "2026-09"},
                                {"id": "2026-10", "name": "2026-10"},
                            ],
                        }
                    ]
                }
            },
        }
    )
}
EURIBOR_FAILING = {EURIBOR_PATH: _json({"error": "maintenance"}, 503)}

# Historic metal prices, for a source set with METAL_RATES_URL.
METALS = {
    "/metal/xau.json": _json(
        {
            "2026-01-02": {"EUR": 2210.5, "USD": 2290.75},
            "2026-03-02": {"EUR": 2300, "USD": 2400.1},
            "2026-05-04": {"EUR": "2350.25", "USD": 2440},
        }
    ),
    "/metal/xag.json": _json({"2026-01-02": {"EUR": 25.5}, "2026-02-02": {"USD": 27}}),
    "/metal/xpt.json": _json({"error": "missing"}, 404),
}


def canonical_target(target):
    path, _, query = target.partition("?")
    pairs = []
    for field in query.split("&"):
        if not field:
            continue
        name, _, value = field.partition("=")
        name = unquote(name.replace("+", " "))
        if name == "noCache":
            continue
        value = unquote(value.replace("+", " "))
        pairs.append((name, ",".join(sorted(value.split(",")))))
    pairs.sort()
    if not pairs:
        return path
    return path + "?" + "&".join(f"{name}={value}" for name, value in pairs)


class FakeUpstream:
    """A threaded server on a free loopback port answering from `routes`."""

    def __init__(self, routes, synthesize=None):
        self.routes = routes
        self.synthesize = synthesize
        upstream = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                target = canonical_target(self.path)
                answer = upstream.routes.get(target)
                if answer is None and upstream.synthesize is not None:
                    # Answers written for the requests a slice provokes, kept in
                    # its routes, which its context records.
                    answer = upstream.synthesize(target)
                    if answer is not None:
                        upstream.routes[target] = answer
                if os.environ.get("PARITY_UPSTREAM_ALL") or (
                    answer is None and os.environ.get("PARITY_UPSTREAM_MISSES")
                ):
                    print(
                        "upstream miss:", canonical_target(self.path), file=sys.stderr
                    )
                if answer is None:
                    answer = _json({"error": "not found"}, 404)
                if answer["status"] == 0:
                    self.close_connection = True
                    return
                key = self.headers.get("Sec-WebSocket-Key")
                if answer.get("websocket") and key:
                    self._websocket(key, answer["text"])
                    return
                body = answer["text"].encode("utf-8")
                self.send_response(answer["status"])
                self.send_header(
                    "Content-Type", answer.get("content_type", "application/json")
                )
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def _websocket(self, key, text):
                accept = base64.b64encode(
                    hashlib.sha1(
                        (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()
                    ).digest()
                ).decode()
                self.send_response(101)
                self.send_header("Upgrade", "websocket")
                self.send_header("Connection", "Upgrade")
                self.send_header("Sec-WebSocket-Accept", accept)
                self.end_headers()
                payload = text.encode("utf-8")
                if len(payload) < 126:
                    header = bytes([0x81, len(payload)])
                else:
                    header = bytes([0x81, 126]) + len(payload).to_bytes(2, "big")
                self.wfile.write(header + payload + bytes([0x88, 0x00]))
                self.wfile.flush()
                self.close_connection = True

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


_SERVERS = {}


def serve(routes, synthesize=None):
    """A fake upstream for these routes, started once per process and set of
    routes, as slices register their routes once. With `synthesize`, a request
    without a route gets the answer it writes, which is added to `routes`."""
    key = json.dumps(routes, sort_keys=True) + repr(synthesize)
    if key not in _SERVERS:
        _SERVERS[key] = FakeUpstream(routes, synthesize)
    return _SERVERS[key]


def exchange_rate_client(base):
    client = ExchangeRateClient()
    client.BASE_URLS = [f"{base}/jsdelivr/v1", f"{base}/pages/v1"]
    return client


def metal_price_client(base):
    client = MetalPriceClient()
    client._gold_api_price_client.BASE_URL = f"{base}/gold-api/price"
    client._rmint_api_price_client.BASE_URL = f"{base}/royalmint/GetChartData"
    return client


def crypto_client(base, dataset_store):
    client = CryptoAssetInfoClient(dataset_store=dataset_store)
    client._dia_client.BASE_URL = f"{base}/dia/v1"
    client._coingecko_client.BASE_URL = f"{base}/coingecko/api/v3"
    client._dataset_client.BASE_URL = None
    return client


def ecb_client(base):
    ecb_module.ECB_BASE_URL = f"{base}/ecb/service/data/FM"
    return ECBClient()


def historic_metal_client(base):
    client = HistoricMetalPriceClient()
    client.BASE_URL = f"{base}/metal" if base else None
    return client


async def clear_caches():
    """The aiocache decorators keep one cache per function for the whole process;
    every slice starts without the answers of another."""
    for function in (
        ExchangeRateClient.get_matrix,
        ECBClient.get_yearly_euribor_rates,
        CryptoAssetInfoClient.get_price,
        CryptoAssetInfoClient.get_multiple_prices_by_symbol,
        CryptoAssetInfoClient.get_prices_by_addresses,
    ):
        await function.cache.clear()


def context_routes(routes):
    return dict(sorted(routes.items()))


def canonical_routes(routes):
    """The routes with their keys written as `canonical_target` reads requests."""
    return {canonical_target(key): answer for key, answer in routes.items()}
