# SPDX-License-Identifier: AGPL-3.0-only
"""The daily prices and splits of the instruments in the fixture databases, as
the providers answer them on the fake upstream for the gains timeline.

The requests depend on what the use case decides to replay, so the answers are
written for each request as it arrives (`synthesize`, see upstream.serve) and
kept in the slice's routes, which its context records; the Rust test serves the
recorded answers. Stocks are known to Yahoo by ISIN (one symbol on Xetra each,
the names unknown), funds and ETFs to Finect; Epsilon split 7:5 in January,
which explains the share count of its snapshots. Prices are a fixed function of
the instrument and the day.
"""

import json
from datetime import date, datetime, timedelta
from urllib.parse import unquote
from zoneinfo import ZoneInfo

from db_routes import instrument_upstream as yi

BERLIN = ZoneInfo("Europe/Berlin")
TODAY = date(2026, 11, 18)

# ISIN: (symbol on Xetra, name, currency, base price, splits)
STOCKS = {
    "DE000ALPHA01": ("ALP.DE", "Alpha AG", "EUR", 60.0, ()),
    "US000BETA001": ("BET.DE", "Beta Inc", "USD", 140.0, ()),
    "DE000GAMMA01": ("GAM.DE", "Gamma SE", "EUR", 100.0, ()),
    "DE000EPSIL01": ("EPS.DE", "Epsilon AG", "EUR", 18.0, ((date(2026, 1, 20), 7, 5),)),
    "IE00B4L5Y983": ("EUNL.DE", "iShares Core MSCI World", "EUR", 95.0, ()),
    "US0000000001": ("USA.DE", "US Stock", "USD", 50.0, ()),
    "DE0000000004": ("DEU.DE", "German Stock", "EUR", 30.0, ()),
}
# ISIN: (type on Finect, base price)
FUNDS = {
    "IE000FUND001": ("fund", 100.0),
    "LU000FUND002": ("fund", 102.0),
    "IE000FUND003": ("fund", 153.0),
    "LU0000000001": ("fund", 10.0),
    "IE0000000002": ("etf", 80.0),
    "LU0000000003": ("fund", 12.0),
    "LU0000000005": ("fund", 20.0),
}


def _price(base, day):
    return round(base + (day.toordinal() % 10) * 0.25, 2)


def _params(query):
    pairs = (field.partition("=") for field in query.split("&") if field)
    return {unquote(name): unquote(value) for name, _, value in pairs}


def _weekdays(start, end):
    day = start
    while day < end:
        if day.weekday() < 5:
            yield day
        day += timedelta(days=1)


def _day_of(seconds):
    return datetime.fromtimestamp(int(seconds), BERLIN).date()


def _yahoo_chart(symbol, params):
    stock = next((entry for entry in STOCKS.values() if entry[0] == symbol), None)
    if stock is None:
        return None
    _, _, currency, base, splits = stock
    if params.get("range") == "1d":
        return yi.time_zone(symbol).popitem()[1]
    if params.get("range") == "5d":
        return yi.chart(symbol, [(TODAY, _price(base, TODAY))], currency=currency)
    if "period1" not in params:
        return None
    start = _day_of(params["period1"])
    end = _day_of(params["period2"])
    closes = [(day, _price(base, day)) for day in _weekdays(start, end)]
    within = [split for split in splits if start <= split[0] < end]
    return yi.chart(symbol, closes, currency=currency, splits=within)


def _finect(path, params):
    if path == "/finect/v4/search":
        isin = params.get("q", "")
        if isin not in FUNDS:
            return {"status": 200, "text": json.dumps({"data": []})}
        kind, _ = FUNDS[isin]
        item = {
            "id": f"finect-{isin}",
            "type": kind,
            "title": f"Fund {isin}",
            "entity": {"isin": isin, "id": f"entity-{isin}"},
        }
        return {"status": 200, "text": json.dumps({"data": [item]})}
    parts = path.split("/")
    # /finect/v4/products/collectives/<path>/<id>/timeseries
    if len(parts) == 8 and parts[-1] == "timeseries":
        isin = parts[-2].removeprefix("finect-")
        if isin not in FUNDS:
            return None
        _, base = FUNDS[isin]
        start = date.fromisoformat(params["start"])
        points = [
            {"datetime": f"{day.isoformat()}T00:00:00Z", "price": _price(base, day)}
            for day in _weekdays(start, TODAY)
        ]
        return {"status": 200, "text": json.dumps({"data": points})}
    return None


def synthesize(target):
    path, _, query = target.partition("?")
    params = _params(query)
    if path == "/yahoo1/v1/finance/lookup":
        stock = STOCKS.get(params.get("query"))
        documents = (
            [{"symbol": stock[0], "shortName": stock[1], "exchange": "GER"}]
            if stock is not None and params.get("type") in ("equity", "etf")
            else []
        )
        body = {"finance": {"result": [{"documents": documents}], "error": None}}
        return {"status": 200, "text": json.dumps(body)}
    if path.startswith("/yahoo2/v8/finance/chart/"):
        return _yahoo_chart(path.rsplit("/", 1)[1], params)
    if path.startswith("/finect/"):
        return _finect(path, params)
    return None


def routes(base_routes):
    """The routes of a gains slice: the rates' and the crumb Yahoo serves."""
    return {**base_routes, **yi.crumb()}
