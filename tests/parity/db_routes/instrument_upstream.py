# SPDX-License-Identifier: AGPL-3.0-only
"""The instrument providers on the fake upstream (upstream.py): every client of
`InstrumentProviderAdapter` pointed at the local server under the prefixes of
`InstrumentSources::local` in crates/infra-market, and helpers that write
Yahoo's answers.

yfinance is pointed at the server through its URL constants. Its cookie and
crumb come from hard-coded Yahoo URLs, so the recording gives it the crumb the
fake upstream serves at `/yahoo1/v1/test/getcrumb` (the Rust client fetches it
from there), and its complementary request for the trailing PEG ratio, which
nothing reads and which names a fixed Yahoo URL, is left out. yfinance's time
zone cache lives in a temporary directory.
"""

import json
import tempfile
from datetime import datetime
from zoneinfo import ZoneInfo

import yfinance
import yfinance.base
import yfinance.data
import yfinance.lookup
import yfinance.scrapers.history
import yfinance.scrapers.quote

import infrastructure.client.instrument.jetf_client.etf_profile as etf_profile
import infrastructure.client.instrument.jetf_client.live_quote as live_quote
from infrastructure.client.instrument.instrument_provider_adapter import (
    InstrumentProviderAdapter,
)

CRUMB = "fixture-crumb"
# Kept for the life of the process.
_CACHE = tempfile.TemporaryDirectory(prefix="parity-yfinance-")


def _json(body, status=200):
    return {"status": status, "text": json.dumps(body)}


def html(text, status=200):
    return {"status": status, "text": text, "content_type": "text/html"}


def websocket(body):
    return {"status": 200, "text": json.dumps(body), "websocket": True}


def _query(params):
    return "&".join(f"{name}={value}" for name, value in sorted(params.items()))


def yahoo(path, params, answer, query2=False):
    """A route of Yahoo's API as yfinance asks for it, with the crumb."""
    prefix = "/yahoo2" if query2 else "/yahoo1"
    params = {**params, "crumb": CRUMB}
    return {f"{prefix}{path}?{_query(params)}": answer}


def lookup(query, lookup_type, documents):
    params = {
        "query": query,
        "type": lookup_type,
        "start": "0",
        "count": "25",
        "formatted": "false",
        "fetchPricingData": "true",
        "lang": "en-US",
        "region": "US",
    }
    body = {"finance": {"result": [{"documents": documents}], "error": None}}
    return yahoo("/v1/finance/lookup", params, _json(body))


BERLIN = ZoneInfo("Europe/Berlin")


def _seconds(day, hour=8):
    """09:00 in Berlin, when Xetra's daily bars start."""
    return int(
        datetime(day.year, day.month, day.day, hour + 1, tzinfo=BERLIN).timestamp()
    )


def _meta(symbol, currency, zone, instrument, price):
    return {
        "currency": currency,
        "symbol": symbol,
        "exchangeName": "GER",
        "instrumentType": instrument,
        "exchangeTimezoneName": zone,
        "regularMarketPrice": price,
        "validRanges": ["1d", "5d", "1mo", "3mo", "6mo", "1y", "2y", "5y", "max"],
        "currentTradingPeriod": {
            period: {
                "timezone": "CET",
                "start": 1795000000,
                "end": 1795030000,
                "gmtoffset": 3600,
            }
            for period in ("pre", "regular", "post")
        },
    }


def chart(
    symbol,
    closes,
    currency="EUR",
    zone="Europe/Berlin",
    instrument="EQUITY",
    price=None,
    splits=(),
):
    """A daily chart: `closes` is a list of (date, close), `splits` of (date,
    numerator, denominator)."""
    timestamps = [_seconds(day) for day, _ in closes]
    values = [close for _, close in closes]
    events = {}
    if splits:
        events["splits"] = {
            str(_seconds(day)): {
                "date": _seconds(day),
                "numerator": numerator,
                "denominator": denominator,
                "splitRatio": f"{numerator}:{denominator}",
            }
            for day, numerator, denominator in splits
        }
    result = {
        "meta": _meta(symbol, currency, zone, instrument, price or (values or [0])[-1]),
        "timestamp": timestamps,
        "indicators": {
            "quote": [
                {
                    "open": values,
                    "high": values,
                    "low": values,
                    "close": values,
                    "volume": [1000 for _ in values],
                }
            ],
            "adjclose": [{"adjclose": values}],
        },
    }
    if events:
        result["events"] = events
    if not values:
        result["indicators"]["quote"] = [{}]
        del result["timestamp"]
    return _json({"chart": {"result": [result], "error": None}})


def chart_route(symbol, params, answer):
    return yahoo(f"/v8/finance/chart/{symbol}", params, answer, query2=True)


def time_zone(symbol, zone="Europe/Berlin"):
    """`_fetch_ticker_tz`."""
    body = {
        "chart": {
            "result": [{"meta": {"exchangeTimezoneName": zone, "currency": "EUR"}}],
            "error": None,
        }
    }
    return chart_route(symbol, {"range": "1d", "interval": "1d"}, _json(body))


def period_chart(symbol, period, answer, prepost=False):
    return chart_route(
        symbol,
        {
            "range": period,
            "interval": "1d",
            "includePrePost": "true" if prepost else "false",
            "events": "capitalGains,div,splits",
        },
        answer,
    )


def days_chart(symbol, start, end, answer):
    """The chart between the midnights of `start` and `end` in Berlin."""
    return chart_route(
        symbol,
        {
            "period1": str(_midnight(start)),
            "period2": str(_midnight(end)),
            "interval": "1d",
            "includePrePost": "false",
            "events": "capitalGains,div,splits",
        },
        answer,
    )


def _midnight(day):
    return int(datetime(day.year, day.month, day.day, tzinfo=BERLIN).timestamp())


def info(
    symbol, long_name=None, short_name=None, currency=None, price=None, quote=None
):
    """`Ticker.info`: quoteSummary and the quote."""
    quote_type = {"symbol": symbol, "quoteType": "EQUITY"}
    if long_name is not None:
        quote_type["longName"] = long_name
    if short_name is not None:
        quote_type["shortName"] = short_name
    summary = {
        "quoteSummary": {
            "result": [
                {
                    "quoteType": quote_type,
                    "summaryDetail": {"previousClose": price, "currency": currency},
                }
            ],
            "error": None,
        }
    }
    routes = yahoo(
        f"/v10/finance/quoteSummary/{symbol}",
        {
            "modules": "assetProfile,defaultKeyStatistics,financialData,quoteType,summaryDetail",
            "corsDomain": "finance.yahoo.com",
            "formatted": "false",
            "symbol": symbol,
            "lang": "en-US",
            "region": "US",
        },
        _json(summary),
        query2=True,
    )
    routes.update(
        yahoo(
            "/v7/finance/quote",
            {"symbols": symbol, "formatted": "false", "lang": "en-US", "region": "US"},
            _json(
                {"quoteResponse": {"result": [quote] if quote else [], "error": None}}
            ),
        )
    )
    return routes


def crumb():
    return {"/yahoo1/v1/test/getcrumb": {"status": 200, "text": CRUMB}}


def _patch_yfinance(base):
    query1 = f"{base}/yahoo1"
    query2 = f"{base}/yahoo2"
    yfinance.lookup._QUERY1_URL_ = query1
    yfinance.base._BASE_URL_ = query2
    yfinance.scrapers.history._BASE_URL_ = query2
    yfinance.scrapers.quote._BASE_URL_ = query2
    yfinance.scrapers.quote._QUERY1_URL_ = query1
    yfinance.scrapers.quote._QUOTE_SUMMARY_URL_ = f"{query2}/v10/finance/quoteSummary"
    yfinance.data.YfData._get_cookie_and_crumb = lambda self, timeout=30: (
        CRUMB,
        "basic",
    )
    yfinance.scrapers.quote.Quote._fetch_complementary = lambda self: None
    yfinance.set_tz_cache_location(_CACHE.name)


def instrument_provider(base):
    """An adapter with every client pointed at the fake upstream."""
    _patch_yfinance(base)
    etf_profile.BASE_URL = f"{base}/justetf/en/etf-profile.html"
    ws = base.replace("http://", "ws://", 1)
    live_quote.WEBSOCKET_URL = (
        f"{ws}/justetf-quotes/?subscription=trend&parameters="
        "isins:{isin}/currency:EUR/language:en"
    )
    adapter = InstrumentProviderAdapter()
    adapter._tv.SEARCH_URL = f"{base}/tradingview/symbol_search/v3/"
    adapter._finect.BASE_URL = f"{base}/finect/v4"
    adapter._ee.BASE_URL = f"{base}/extraetf/"
    adapter._jeh.BASE_URL = f"{base}/justetf/api/etfs/{{isin}}/performance-chart"
    return adapter


async def clear_caches():
    """The aiocache decorators keep one cache per function for the process."""
    from infrastructure.client.instrument.extraetf_client import ExtraEtfClient
    from infrastructure.client.instrument.finect_client import FinectClient
    from infrastructure.client.instrument.jetf_client import JustEtfClient
    from infrastructure.client.instrument.justetf_history_client import (
        JustEtfHistoryClient,
    )
    from infrastructure.client.instrument.tradingview_client import TradingViewClient
    from infrastructure.client.instrument.yfinance_client import YFinanceClient

    for function in (
        ExtraEtfClient.get_instrument_info,
        ExtraEtfClient._search,
        FinectClient._search_raw,
        FinectClient._get_timeseries,
        FinectClient.get_instrument_info,
        JustEtfClient.get_instrument_info,
        JustEtfHistoryClient._get_chart,
        TradingViewClient._search_raw,
        YFinanceClient._resolve_symbol_candidates,
        YFinanceClient.get_instrument_info,
    ):
        await function.cache.clear()
