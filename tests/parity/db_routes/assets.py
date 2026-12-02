# SPDX-License-Identifier: AGPL-3.0-only
"""The searches of instruments and crypto assets: GET /api/v1/assets/instruments,
GET /api/v1/assets/instruments/details, GET /api/v1/assets/crypto and
GET /api/v1/assets/crypto/<asset_id>.

Every provider is the fake upstream (upstream.py, instrument_upstream.py), which
serves the answers recorded in the slice's context; the Rust test serves the
same ones. The cases walk the adapter's fallbacks: TradingView, then Yahoo for
stocks; Finect, extraETF, Yahoo and the local ETF list for funds and ETFs (the
Financial Times' search, which answered every request with 403, is no provider
any more); for the details Finect, Yahoo,
justETF (its profile page and the live quote over a WebSocket) and extraETF.
The crypto search reads CoinGecko's coin list and platforms, the details
CoinGecko's coin, with the native entities of the chains and the entities the
database names after a platform. The adapter and the crypto client live for the
whole slice, as for the life of the server, so their caches carry over.
"""

from datetime import date

from db_routes import instrument_upstream as yi
from db_routes import upstream
from db_routes.harness import EMPTY, Slice, case
from db_routes.portfolio import PORTFOLIO

from application.use_cases.get_crypto_asset_details import GetCryptoAssetDetailsImpl
from application.use_cases.get_instrument_info import GetInstrumentInfoImpl
from application.use_cases.get_instruments import GetInstrumentsImpl
from application.use_cases.search_crypto_assets import SearchCryptoAssetsImpl
from infrastructure.client.rates.crypto.file_crypto_dataset_store import (
    FileCryptoDatasetStore,
)
from infrastructure.controller.routes.get_crypto_asset_details import (
    get_crypto_asset_details,
)
from infrastructure.controller.routes.instrument_details import instrument_details
from infrastructure.controller.routes.instruments import instruments
from infrastructure.controller.routes.search_crypto_assets import search_crypto_assets
from infrastructure.repository.entity.entity_repository import EntitySQLRepository

INSTRUMENTS_PATH = "/api/v1/assets/instruments"
DETAILS_PATH = "/api/v1/assets/instruments/details"
CRYPTO_PATH = "/api/v1/assets/crypto"


def _json(body, status=200):
    return upstream._json(body, status)


def _tv(query, symbols, status=200):
    path = "/tradingview/symbol_search/v3/"
    key = f"{path}?domain=production&search_type=stocks&text={query}"
    if status != 200:
        return {key: _json({"error": "down"}, status)}
    return {key: _json({"symbols": symbols})}


def _finect_search(query, items):
    return {f"/finect/v4/search?q={query}": _json({"data": items})}


def _extraetf_search(query, docs):
    key = (
        "/extraetf/api-v3/search/full/?enable_promotions=false&leverage=0&limit=50"
        f"&offset=0&product_type=etc,etf&query={query}"
    )
    return {key: _json({"docs": docs})}


def _profile(isin, title, currency):
    page = f"""<!DOCTYPE html><html><head><title>{title} | A0RPWH | {isin}</title>
<script>var tables = "<table>";</script></head><body>
<table><tr><td>Quote</td><td>1</td></tr></table>
<table class="table"><tbody>
<tr><td>Index</td><td>MSCI&nbsp;World</td></tr>
<tr><td>Fund currency</td><td><span> {currency} </span></td></tr>
</tbody></table></body></html>"""
    return {f"/justetf/en/etf-profile.html?isin={isin}": yi.html(page)}


def _quote(isin, mid, last):
    raw = lambda value: {"raw": value, "localized": str(value)}  # noqa: E731
    body = {
        "isin": isin,
        "timestamp": "2026-11-18T10:15:00.123+01:00",
        "trend": "U",
        "ask": raw(mid + 0.02),
        "bid": raw(mid - 0.02),
        "mid": raw(mid),
        "last": raw(last),
        "currency": "EUR",
        "dtdDec": raw(0.01),
        "dtdPrc": raw(1.0),
        "dtdAmt": raw(1.2),
        "spreadAmt": raw(0.04),
        "spreadDec": raw(0.0003),
        "spreadPrc": raw(0.03),
        "stockExchange": "MUND",
        "quoteType": "MID",
    }
    key = (
        "/justetf-quotes/?parameters=isins:"
        f"{isin}/currency:EUR/language:en&subscription=trend"
    )
    return {key: yi.websocket(body)}


TODAY = date(2026, 11, 18)
YEAR = [
    (date(2026, 11, 13), 10.0),
    (date(2026, 11, 16), 10.5),
    (date(2026, 11, 17), 10.75),
]

INSTRUMENTS = {
    **yi.crumb(),
    # Stocks: TradingView answers, with entries the client skips.
    **_tv(
        "Apple",
        [
            {
                "symbol": "AAPL",
                "description": "Apple Inc.",
                "type": "stock",
                "exchange": "NASDAQ",
                "currency_code": "USD",
                "isin": "US0378331005",
            },
            {"symbol": "AAPL", "description": "Apple Fund", "type": "fund"},
            {"symbol": "X", "description": "", "type": "stock"},
            "not an object",
            {
                "symbol": "APC",
                "description": "Apple Inc.",
                "type": "stock",
                "exchange": "XETR",
            },
        ],
    ),
    # TradingView knows nothing: Yahoo's lookup, with a price in pence.
    **_tv("Zeta", []),
    **yi.lookup(
        "Zeta",
        "equity",
        [
            {
                "symbol": "ZET.L",
                "shortName": "Zeta PLC",
                "exchange": "LSE",
                "currency": "GBp",
                "regularMarketPrice": 1234.5678,
            },
            {
                "symbol": "ZET.DE",
                "shortName": "Zeta PLC",
                "exchange": "GER",
                "currency": "EUR",
                "regularMarketPrice": 14.125,
            },
        ],
    ),
    # TradingView fails and Yahoo reports an error: nothing.
    **_tv("Broken", [], status=500),
    **yi.yahoo(
        "/v1/finance/lookup",
        {
            "query": "Broken",
            "type": "equity",
            "start": "0",
            "count": "25",
            "formatted": "false",
            "fetchPricingData": "true",
            "lang": "en-US",
            "region": "US",
        },
        _json({"finance": {"result": None, "error": {"code": "Bad Request"}}}, 400),
    ),
    # ETFs: Finect answers, a fund and an unknown type among them.
    **_finect_search(
        "IE00B4L5Y983",
        [
            {
                "id": "etf-1",
                "type": "etf",
                "title": "iShares Core MSCI World ETF",
                "entity": {"isin": "IE00B4L5Y983", "fund_class_name": "Acc"},
            },
            {"id": "fund-1", "type": "fund", "title": "A fund", "entity": {}},
            {"id": "x", "type": "stock", "title": "A stock"},
            {"id": "etf-2", "type": "etf", "entity": {"fund_name": "Fallback Name"}},
        ],
    ),
    # Finect knows nothing: extraETF, each ISIN once.
    **_finect_search("World", []),
    **_extraetf_search(
        "World",
        [
            {
                "isin": "IE00BK5BQT80",
                "fondname": " Vanguard FTSE All-World ",
                "currency": "USD",
            },
            {"isin": "IE00BK5BQT80", "fondname": "Duplicate"},
            {"isin": "LU0000000001", "name": "Named", "currency": ""},
            {"isin": "", "fondname": "No ISIN"},
            {"isin": "IE0000000002"},
        ],
    ),
    # Details: Finect for an ETF, its issuer from the name.
    "/finect/v4/products/collectives/etfs/IE00B4L5Y983?expand=documents,breakdown,stats/performance": _json(
        {
            "data": {
                "name": "iShares Core MSCI World",
                "class": {"name": "iShares Core MSCI World UCITS ETF USD (Acc)"},
                "currency": {"code": "USD"},
                "lastQuote": {"price": 136.8169},
            }
        }
    ),
    # A fund Finect does not know: Yahoo.
    **yi.lookup(
        "LU0000000003",
        "mutualfund",
        [{"symbol": "0P0000TEST.F", "shortName": "Test Fund", "exchange": "FRA"}],
    ),
    **yi.period_chart(
        "0P0000TEST.F",
        "5d",
        yi.chart("0P0000TEST.F", YEAR, instrument="MUTUALFUND", price=10.75),
        prepost=True,
    ),
    **yi.info("0P0000TEST.F", long_name="Test Fund Long Name", price=10.5),
    **yi.time_zone("0P0000TEST.F"),
    # An ETF neither Finect nor Yahoo knows: justETF's page and live quote.
    **yi.lookup("IE00JUSTETF1", "etf", []),
    **_profile("IE00JUSTETF1", "Just ETF World", "EUR"),
    **_quote("IE00JUSTETF1", 0.0, 61.42),
    # justETF's page is missing: extraETF's details, the price of the fund's
    # currency from its returns.
    **yi.lookup("IE00EXTRAET2", "etf", []),
    "/extraetf/api-v2/detail/?extraetf_locale=es&isin=IE00EXTRAET2": _json(
        {
            "results": [
                {
                    "fondname": "Extra ETF",
                    "currency": "USD",
                    "returns": {
                        "eur": {"price_currency": "EUR", "close_price": 50.5},
                        "usd": {"price_currency": "USD", "close_price": 58.25},
                    },
                }
            ]
        }
    ),
    # A stock's details from Yahoo, quoted in pence.
    **yi.lookup(
        "ZET.L",
        "equity",
        [{"symbol": "ZET.L", "shortName": "Zeta PLC", "exchange": "LSE"}],
    ),
    **yi.period_chart(
        "ZET.L",
        "5d",
        yi.chart(
            "ZET.L", [(date(2026, 11, 17), 1234.5)], currency=None, zone="Europe/London"
        ),
        prepost=True,
    ),
    **yi.info(
        "ZET.L",
        short_name="Zeta PLC",
        price=1200,
        quote={"symbol": "ZET.L", "regularMarketPrice": 1234.5, "currency": "GBp"},
    ),
    **yi.time_zone("ZET.L", "Europe/London"),
}

COINS = [
    {"id": "bitcoin", "symbol": "btc", "name": "Bitcoin", "platforms": {}},
    {
        "id": "fixture-usdc",
        "symbol": "usdc",
        "name": "Fixture USD Coin",
        "platforms": {
            "ethereum": "0xA0b8",
            "base": "0xBase",
            "unknown-chain": "0xUnknown",
            "empty": "",
        },
    },
    {"id": "bitcoin-cash", "symbol": "bch", "name": "Bitcoin Cash", "platforms": None},
    {
        "id": "btc-token",
        "symbol": "btcx",
        "name": "BTC Token",
        "platforms": {"tron": "Tx1"},
    },
    {"id": "usd-plus", "symbol": "usd+", "name": "USD Plus", "platforms": {}},
]
PLATFORMS = [
    {"id": "ethereum", "name": "Ethereum", "image": {"large": "https://img/eth.png"}},
    {"id": "base", "name": "Base", "image": {"small": "https://img/base-small.png"}},
    {"id": "tron", "image": None},
]

CRYPTO = {
    "/coingecko/api/v3/coins/list?include_platform=true": _json(COINS),
    "/coingecko/api/v3/asset_platforms": _json(PLATFORMS),
    "/coingecko/api/v3/coins/bitcoin?community_data=false&developer_data=false&localization=false&tickers=false": _json(
        {
            "id": "bitcoin",
            "symbol": "btc",
            "name": "Bitcoin",
            "platforms": {"": ""},
            "image": {"large": "https://img/btc.png"},
            "market_data": {"current_price": {"eur": 86712.12, "usd": 91234, "gbp": 1}},
        }
    ),
    "/coingecko/api/v3/coins/fixture-usdc?community_data=false&developer_data=false&localization=false&tickers=false": _json(
        {
            "id": "fixture-usdc",
            "symbol": "usdc",
            "name": "Fixture USD Coin",
            "platforms": {
                "ethereum": "0xA0b8",
                "base": "0xBase",
                "unknown-chain": "0xU",
            },
            "image": {"small": "https://img/usdc-small.png"},
            "market_data": {"current_price": {"eur": "0.95"}},
        }
    ),
    "/coingecko/api/v3/coins/bad-request?community_data=false&developer_data=false&localization=false&tickers=false": _json(
        {"error": "invalid"}, 400
    ),
    "/coingecko/api/v3/coins/forbidden?community_data=false&developer_data=false&localization=false&tickers=false": _json(
        {"error": "forbidden"}, 403
    ),
}

ROUTES = upstream.canonical_routes({**INSTRUMENTS, **CRYPTO})


def _register(app, client):
    server = upstream.serve(ROUTES)
    adapter = yi.instrument_provider(server.url)
    store_directory = upstream_directory()
    crypto = upstream.crypto_client(server.url, FileCryptoDatasetStore(store_directory))
    started = []

    async def start():
        if not started:
            await yi.clear_caches()
            await upstream.clear_caches()
            started.append(True)

    @app.route(INSTRUMENTS_PATH, methods=["GET"])
    async def instruments_route():
        await start()
        return await instruments(GetInstrumentsImpl(adapter))

    @app.route(DETAILS_PATH, methods=["GET"])
    async def details_route():
        await start()
        return await instrument_details(GetInstrumentInfoImpl(adapter))

    @app.route(CRYPTO_PATH, methods=["GET"])
    async def crypto_route():
        await start()
        return await search_crypto_assets(SearchCryptoAssetsImpl(crypto))

    @app.route(f"{CRYPTO_PATH}/<asset_id>", methods=["GET"])
    async def crypto_details_route(asset_id):
        await start()
        use_case = GetCryptoAssetDetailsImpl(crypto, EntitySQLRepository(client))
        return await get_crypto_asset_details(use_case, asset_id)

    @app.after_request
    async def without_the_port(response):
        # httpx names the URL in its message; the port differs on each run.
        data = await response.get_data()
        text = data.decode("utf-8", "replace")
        if server.url in text:
            response.set_data(text.replace(server.url, "<upstream>"))
        return response


def upstream_directory():
    import tempfile

    from db_routes.market import _DIRECTORIES

    keep = tempfile.TemporaryDirectory(prefix="parity-assets-")
    _DIRECTORIES.append(keep)
    return keep.name


def _sessions(path, query):
    return [
        case(
            f"{path}: no session",
            "portfolio",
            path,
            query=query,
            session="none",
            compare="forwarded",
        ),
        case(
            f"{path}: unknown session",
            "portfolio",
            path,
            query=query,
            session="unknown",
            compare="forwarded",
        ),
        case(
            f"{path}: locked",
            "portfolio",
            path,
            query=query,
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
    ]


def cases():
    def get(name, path, query, **options):
        return case(name, "empty", path, query=query, **options)

    return [
        # The instrument search.
        get("no query", INSTRUMENTS_PATH, "type=ETF"),
        get("empty values are no query", INSTRUMENTS_PATH, "name=&isin=&type=ETF"),
        get("no type", INSTRUMENTS_PATH, "name=World"),
        get("an empty type", INSTRUMENTS_PATH, "name=World&type="),
        get("an unknown type", INSTRUMENTS_PATH, "name=World&type=etf"),
        get("stocks from TradingView", INSTRUMENTS_PATH, "name=Apple&type=STOCK"),
        get("stocks from Yahoo in pence", INSTRUMENTS_PATH, "name=Zeta&type=STOCK"),
        get("stocks nobody knows", INSTRUMENTS_PATH, "name=Broken&type=STOCK"),
        get("ETFs from Finect", INSTRUMENTS_PATH, "isin=IE00B4L5Y983&type=ETF"),
        get(
            "funds from Finect", INSTRUMENTS_PATH, "isin=IE00B4L5Y983&type=MUTUAL_FUND"
        ),
        get(
            "the ISIN first", INSTRUMENTS_PATH, "isin=IE00B4L5Y983&name=Other&type=ETF"
        ),
        get("ETFs from extraETF", INSTRUMENTS_PATH, "name=World&type=ETF"),
        get(
            "ETFs from the local list",
            INSTRUMENTS_PATH,
            "name=iShares+Core+MSCI+W&type=ETF",
        ),
        get("at most 15", INSTRUMENTS_PATH, "ticker=x&type=ETF"),
        get("funds nobody knows", INSTRUMENTS_PATH, "name=Nothing&type=MUTUAL_FUND"),
        get("again, from the caches", INSTRUMENTS_PATH, "name=Apple&type=STOCK"),
        *_sessions(INSTRUMENTS_PATH, "name=Apple&type=STOCK"),
        # The details.
        get("details without a query", DETAILS_PATH, "type=ETF"),
        get("details of an unknown type", DETAILS_PATH, "isin=X&type=BOND"),
        get("details from Finect", DETAILS_PATH, "isin=IE00B4L5Y983&type=ETF"),
        get("details from Yahoo", DETAILS_PATH, "isin=LU0000000003&type=MUTUAL_FUND"),
        get("details from justETF", DETAILS_PATH, "isin=IE00JUSTETF1&type=ETF"),
        get("details from extraETF", DETAILS_PATH, "isin=IE00EXTRAET2&type=ETF"),
        get("details of a stock in pence", DETAILS_PATH, "ticker=ZET.L&type=STOCK"),
        get("details nobody has", DETAILS_PATH, "isin=IE00NOTHING0&type=MUTUAL_FUND"),
        get(
            "details of a stock nobody has",
            DETAILS_PATH,
            "name=Nothing+at+all&type=STOCK",
        ),
        *_sessions(DETAILS_PATH, "isin=IE00B4L5Y983&type=ETF"),
        # The crypto search.
        get("crypto without a query", CRYPTO_PATH, "page=2"),
        get("crypto with both", CRYPTO_PATH, "symbol=btc&name=Bitcoin"),
        get("crypto by symbol", CRYPTO_PATH, "symbol=BT"),
        get("crypto by name", CRYPTO_PATH, "name=bitcoin"),
        get("crypto by a symbol with a plus", CRYPTO_PATH, "symbol=usd%2B"),
        get("crypto by name, a page", CRYPTO_PATH, "name=b&page=2&limit=1"),
        get("crypto beyond the last page", CRYPTO_PATH, "symbol=b&page=9&limit=100"),
        get("crypto without matches", CRYPTO_PATH, "symbol=zzz"),
        get("crypto page zero", CRYPTO_PATH, "symbol=b&page=0"),
        get("crypto page not a number", CRYPTO_PATH, "symbol=b&page=one"),
        get("crypto page with spaces", CRYPTO_PATH, "symbol=b&page=%201%20"),
        get("crypto limit too large", CRYPTO_PATH, "symbol=b&limit=101"),
        get("crypto limit zero", CRYPTO_PATH, "symbol=b&limit=0"),
        get("crypto limit not a number", CRYPTO_PATH, "symbol=b&limit=1.5"),
        *_sessions(CRYPTO_PATH, "symbol=btc"),
        # The details of a crypto asset.
        get("asset without a provider", f"{CRYPTO_PATH}/bitcoin", None),
        get(
            "asset of an unknown provider",
            f"{CRYPTO_PATH}/bitcoin",
            "provider=coingecko",
        ),
        get(
            "asset of another provider",
            f"{CRYPTO_PATH}/bitcoin",
            "provider=COINMARKETCAP",
        ),
        get("asset id of spaces", f"{CRYPTO_PATH}/%20", "provider=COINGECKO"),
        get("a native coin", f"{CRYPTO_PATH}/bitcoin", "provider=COINGECKO"),
        get(
            "a token on three chains",
            f"{CRYPTO_PATH}/fixture-usdc",
            "provider=COINGECKO",
        ),
        get(
            "a token from the cache",
            f"{CRYPTO_PATH}/fixture-usdc",
            "provider=COINGECKO",
        ),
        get(
            "a token in the portfolio database",
            f"{CRYPTO_PATH}/fixture-usdc",
            "provider=COINGECKO",
        )
        | {"database": "portfolio"},
        get(
            "an id padded with spaces",
            f"{CRYPTO_PATH}/%20bitcoin%20",
            "provider=COINGECKO",
        ),
        get(
            "an unknown coin",
            f"{CRYPTO_PATH}/no-such-coin",
            "provider=COINGECKO",
            compare="status_code",
        ),
        get("a bad request", f"{CRYPTO_PATH}/bad-request", "provider=COINGECKO"),
        get("refused credentials", f"{CRYPTO_PATH}/forbidden", "provider=COINGECKO"),
        *_sessions(f"{CRYPTO_PATH}/bitcoin", "provider=COINGECKO"),
    ]


SLICE = Slice(
    "assets",
    (EMPTY, PORTFOLIO),
    _register,
    cases,
    context={"upstream": upstream.context_routes(ROUTES)},
)
SLICES = [SLICE]
