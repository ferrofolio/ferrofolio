# SPDX-License-Identifier: AGPL-3.0-only
"""The market data: GET /api/v1/exchange-rates and GET /api/v1/rates/euribor.

Both fetch from the network; the recording points every client at a fake
upstream (upstream.py) that serves recorded answers, and the Rust test serves the
same answers from the slice's context. The exchange rates use case keeps its state
for a whole slice, as for the life of the server: the first refresh fetches, later
ones within five minutes answer from memory, and `cached` reads the matrix without
a refresh. A refresh after a login prices the crypto assets of the positions, read
from the case's database (the portfolio holds a coin and a token). Cases without a
valid session or on locked data read `cached`, so that Python's state, which Rust
does not share for them, stays the same.

The slices with stored rates write `rates.json` into the data directory before the
use case starts, saved `age_seconds` ago: older than five minutes, a refresh merges
the fetched rates into them; younger, the stored rates are the answer.

`WarmRates` is the storage the cash flow and the timelines convert with: the rates
after the refresh Python makes when it starts without a login, against the same
fake upstream (`context["rates"] = "warm_up"`).
"""

import json
import tempfile
from datetime import datetime, timedelta
from pathlib import Path

from dateutil.tz import tzlocal
from db_routes import upstream
from db_routes.harness import EMPTY, Slice, case
from db_routes.portfolio import PORTFOLIO

from application.use_cases.get_euribor_rates import GetEuriborRatesImpl
from application.use_cases.get_exchange_rates import GetExchangeRatesImpl
from infrastructure.client.rates.crypto.file_crypto_dataset_store import (
    FileCryptoDatasetStore,
)
from infrastructure.controller.routes.exchange_rates import exchange_rates
from infrastructure.controller.routes.get_euribor_rates import get_euribor_rates
from infrastructure.file_storage.exchange_rate_file_storage import (
    ExchangeRateFileStorage,
)
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)

RATES_PATH = "/api/v1/exchange-rates"
# The data directories of the slices' use cases, removed when the process ends.
_DIRECTORIES = []
EURIBOR_PATH = "/api/v1/rates/euribor"


def _use_case(base, directory, position_port, storage=None):
    return GetExchangeRatesImpl(
        upstream.exchange_rate_client(base),
        upstream.crypto_client(base, FileCryptoDatasetStore(directory)),
        upstream.metal_price_client(base),
        storage or ExchangeRateFileStorage(directory),
        position_port,
    )


def _write_stored(directory, stored):
    saved = datetime.now(tzlocal()) - timedelta(seconds=stored["age_seconds"])
    data = {"last_saved": saved.isoformat(), "rates": stored["rates"]}
    (Path(directory) / "rates.json").write_text(json.dumps(data), encoding="utf-8")


def _register_rates(routes, stored=None):
    def register(app, client):
        server = upstream.serve(routes)
        # Kept for the life of the process, as the data directory of a server,
        # and removed when the process ends.
        keep = tempfile.TemporaryDirectory(prefix="parity-rates-")
        _DIRECTORIES.append(keep)
        directory = keep.name
        if stored is not None:
            _write_stored(directory, stored)
        use_case = _use_case(server.url, directory, PositionSQLRepository(client))
        started = []

        @app.route(RATES_PATH, methods=["GET"])
        async def exchange_rates_route():
            if not started:
                await upstream.clear_caches()
                started.append(True)
            return await exchange_rates(use_case)

    return register


def _register_euribor(routes):
    def register(app, client):
        server = upstream.serve(routes)
        use_case = GetEuriborRatesImpl(upstream.ecb_client(server.url))
        started = []

        @app.after_request
        async def without_the_port(response):
            # httpx names the URL in its message; the port differs on each run.
            data = await response.get_data()
            text = data.decode("utf-8", "replace")
            if server.url in text:
                response.set_data(text.replace(server.url, "<upstream>"))
            return response

        @app.route(EURIBOR_PATH, methods=["GET"])
        async def euribor_route():
            if not started:
                await upstream.clear_caches()
                started.append(True)
            return await get_euribor_rates(use_case)

    return register


class WarmRates:
    """An exchange rate storage holding the rates of Python's refresh at startup
    without a login, made on the first read against the fake upstream."""

    def __init__(self, routes=None, historic=False, synthesize=None):
        self.routes = routes or upstream.COMMON
        self.server = upstream.serve(self.routes, synthesize)
        keep = tempfile.TemporaryDirectory(prefix="parity-warm-rates-")
        _DIRECTORIES.append(keep)
        self.directory = keep.name
        self.storage = ExchangeRateFileStorage(self.directory)
        self.use_case = _use_case(self.server.url, self.directory, None, self.storage)
        self.ready = False

    async def get(self):
        if not self.ready:
            await upstream.clear_caches()
            await self.use_case.execute(initial_load=True)
            self.ready = True
        return await self.storage.get()

    async def get_last_saved(self):
        return await self.storage.get_last_saved()


def warm_context(routes=None):
    """The context a slice converting with `WarmRates` records."""
    return {
        "rates": "warm_up",
        "upstream": upstream.context_routes(routes or upstream.COMMON),
    }


def _sessions(path, query, database="portfolio"):
    return [
        case(
            "no session while unlocked",
            database,
            path,
            query=query,
            session="none",
            compare="forwarded",
        ),
        case(
            "unknown session while unlocked",
            database,
            path,
            query=query,
            session="unknown",
            compare="forwarded",
        ),
        case(
            "unknown session while locked",
            database,
            path,
            query=query,
            session="unknown",
            unlocked=False,
            compare="forwarded",
        ),
        case(
            "no session while locked",
            database,
            path,
            query=query,
            session="none",
            unlocked=False,
            compare="forwarded",
        ),
    ]


def rate_cases():
    def get(name, query=None, database="portfolio"):
        return case(name, database, RATES_PATH, query=query)

    return [
        get("cached before the first refresh", "cached=true"),
        *_sessions(RATES_PATH, "cached=true"),
        get("the first refresh after a login"),
        get("cached after the refresh", "cached=true"),
        get("cached in upper case", "cached=TRUE"),
        get("cached as a number", "cached=1"),
        get("cached as yes", "cached=Yes"),
        get("the first of repeated values", "cached=1&cached=0"),
        get("not cached: answered from memory within five minutes", "cached=no"),
        get("an empty value is not cached", "cached="),
        get("another database within five minutes", None, "empty"),
    ]


def stored_cases():
    return [
        case("cached before the first refresh", "empty", RATES_PATH, query="cached=1"),
        case("the first refresh", "empty", RATES_PATH),
        case("cached after the refresh", "empty", RATES_PATH, query="cached=1"),
    ]


def euribor_cases():
    return [
        case("the last observations", "empty", EURIBOR_PATH),
        case("again, from the cache", "empty", EURIBOR_PATH),
        case("a query is ignored", "empty", EURIBOR_PATH, query="months=3"),
        *_sessions(EURIBOR_PATH, None, "empty"),
    ]


def failing_euribor_cases():
    return [
        case(
            "the ECB answers with an error",
            "empty",
            EURIBOR_PATH,
            compare="status_code",
        ),
        case(
            "an error is not cached",
            "empty",
            EURIBOR_PATH,
            compare="status_code",
        ),
    ]


RATES_ROUTES = {**upstream.COMMON, **upstream.PORTFOLIO}
STALE = {
    "age_seconds": 7200,
    "rates": {
        "EUR": {"USD": "1.1", "SEK": "11.5", "XAU": "0.0005", "BAD": "x"},
        "USD": {"EUR": "0.9"},
        "GBP": {"EUR": 1.18},
    },
}
FRESH = {
    "age_seconds": 60,
    "rates": {"EUR": {"USD": "1.2", "SEK": "11.25"}, "USD": {"EUR": "0.8333"}},
}

RATES_SLICE = Slice(
    "exchange_rates",
    (PORTFOLIO, EMPTY),
    _register_rates(RATES_ROUTES),
    rate_cases,
    context={"upstream": upstream.context_routes(RATES_ROUTES)},
)
STALE_SLICE = Slice(
    "exchange_rates_stale",
    (EMPTY,),
    _register_rates(upstream.COMMON, STALE),
    stored_cases,
    context={"upstream": upstream.context_routes(upstream.COMMON), "stored": STALE},
)
FRESH_SLICE = Slice(
    "exchange_rates_fresh",
    (EMPTY,),
    _register_rates(upstream.COMMON, FRESH),
    stored_cases,
    context={"upstream": upstream.context_routes(upstream.COMMON), "stored": FRESH},
)
EURIBOR_SLICE = Slice(
    "euribor",
    (EMPTY,),
    _register_euribor(upstream.EURIBOR),
    euribor_cases,
    context={"upstream": upstream.context_routes(upstream.EURIBOR)},
)
FAILING_EURIBOR_SLICE = Slice(
    "euribor_failing",
    (EMPTY,),
    _register_euribor(upstream.EURIBOR_FAILING),
    failing_euribor_cases,
    context={"upstream": upstream.context_routes(upstream.EURIBOR_FAILING)},
)
SLICES = [RATES_SLICE, STALE_SLICE, FRESH_SLICE, EURIBOR_SLICE, FAILING_EURIBOR_SLICE]
