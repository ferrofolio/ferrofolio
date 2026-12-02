# SPDX-License-Identifier: AGPL-3.0-only
"""The writes of whole position snapshots, slice P8c: POST
/api/v1/data/manual/positions, POST /api/v1/data/manual/investments/settle and
/amortize, POST /api/v1/historic/<entry_id>/unsettle, POST
/api/v1/flows/pending/settle, POST /api/v1/commodities, POST
/api/v1/data/manual/positions/update-quotes and /update-loans, and GET
/api/v1/networth-timeline without `no_calculation`, which computes and stores the
points.

Every case runs against a fresh copy of its database and records what it changed
(`harness.changes`). The clocks the use cases read are fixed at noon of TODAY,
which the Rust test sets as its clock. The market data come from the fake
upstream (upstream.py): the fiat rates and metal prices of the refresh, Finect's
details of an ETF, CoinGecko's bitcoin; the stored rates are those of Python's
refresh at startup against it (market.WarmRates), which the Rust test makes too.
"""

import functools
from datetime import date, datetime

import application.use_cases.delete_crypto_wallet as delete_crypto_wallet_module
import application.use_cases.get_networth_timeline as networth_module
import application.use_cases.manual_historic_common as manual_historic_module
import application.use_cases.manual_position_snapshot as snapshot_module
import application.use_cases.manual_transaction_common as manual_transaction_module
import application.use_cases.partial_amortize_manual_investment as amortize_module
import application.use_cases.save_commodities as commodities_module
import application.use_cases.settle_manual_investment as settle_module
import application.use_cases.settle_pending_flow as settle_flow_module
import application.use_cases.unsettle_manual_investment as unsettle_module
import application.use_cases.update_position as update_position_module
import application.use_cases.update_tracked_loans as tracked_loans_module
import application.use_cases.update_tracked_quotes as tracked_quotes_module
import domain.global_position as global_position_module
import domain.profitability as profitability_module
import infrastructure.calculations.loan_calculator as loan_calculator_module
import infrastructure.repository.historic.historic_repository as historic_repository_module
import infrastructure.repository.transaction.transaction_repository as transaction_repository_module

from application.use_cases.get_networth_timeline import GetNetworthTimelineImpl
from application.use_cases.manual_historic_common import ManualHistoricWriter
from application.use_cases.manual_position_snapshot import ManualPositionSnapshotWriter
from application.use_cases.partial_amortize_manual_investment import (
    PartialAmortizeManualInvestmentImpl,
)
from application.use_cases.save_commodities import SaveCommoditiesImpl
from application.use_cases.settle_manual_investment import SettleManualInvestmentImpl
from application.use_cases.settle_pending_flow import SettlePendingFlowImpl
from application.use_cases.unsettle_manual_investment import (
    UnsettleManualInvestmentImpl,
)
from application.use_cases.update_position import UpdatePositionImpl
from application.use_cases.update_tracked_loans import UpdateTrackedLoansImpl
from application.use_cases.update_tracked_quotes import UpdateTrackedQuotesImpl
from infrastructure.calculations.loan_calculator import LoanCalculator
from infrastructure.client.rates.crypto.file_crypto_dataset_store import (
    FileCryptoDatasetStore,
)
from infrastructure.controller.routes.networth_timeline import networth_timeline
from infrastructure.controller.routes.partial_amortize_manual_investment import (
    partial_amortize_manual_investment,
)
from infrastructure.controller.routes.save_commodities import save_commodities
from infrastructure.controller.routes.settle_manual_investment import (
    settle_manual_investment,
)
from infrastructure.controller.routes.settle_pending_flow import settle_pending_flow
from infrastructure.controller.routes.unsettle_manual_investment import (
    unsettle_manual_investment,
)
from infrastructure.controller.routes.update_position import update_position
from infrastructure.controller.routes.update_tracked_loans import update_tracked_loans
from infrastructure.controller.routes.update_tracked_quotes import (
    update_tracked_quotes,
)
from infrastructure.repository.crypto.crypto_asset_repository import (
    CryptoAssetRegistryRepository,
)
from infrastructure.repository.db.transaction_handler import TransactionHandler
from infrastructure.repository.earnings_expenses.pending_flow_repository import (
    PendingFlowRepository,
)
from infrastructure.repository.entity.entity_repository import EntitySQLRepository
from infrastructure.repository.fetch.last_fetches_repository import (
    LastFetchesRepository,
)
from infrastructure.repository.historic.historic_repository import (
    HistoricSQLRepository,
)
from infrastructure.repository.networth_timeline.networth_timeline_repository import (
    NetworthTimelineSQLRepository,
)
from infrastructure.repository.position.manual_position_data_repository import (
    ManualPositionDataSQLRepository,
)
from infrastructure.repository.position.position_repository import (
    PositionSQLRepository,
)
from infrastructure.repository.real_estate.real_estate_repository import (
    RealEstateRepository,
)
from infrastructure.repository.tracked_updates.tracked_updates_repository import (
    TrackedUpdatesRepository,
)
from infrastructure.repository.transaction.transaction_repository import (
    TransactionSQLRepository,
)
from infrastructure.repository.virtual.virtual_import_repository import (
    VirtualImportRepository,
)

from db_routes import assets, household, upstream
from db_routes import instrument_upstream as yi
from db_routes import timelines
from db_routes.harness import EMPTY, Slice, case
from db_routes.manual import TODAY
from db_routes.market import WarmRates, warm_context
from db_routes.position_snapshots import (
    ACCOUNT,
    BANK,
    CROWD,
    EARNING,
    EXPENSE,
    INVOICE,
    ONGOING_RE,
    POSITIONS,
    REAL_ESTATE,
    SETTLED,
    THROTTLED,
)
from db_routes.assets import upstream_directory

POSITIONS_PATH = "/api/v1/data/manual/positions"
SETTLE_PATH = "/api/v1/data/manual/investments/settle"
AMORTIZE_PATH = "/api/v1/data/manual/investments/amortize"
HISTORIC_PATH = "/api/v1/historic"
SETTLE_FLOW_PATH = "/api/v1/flows/pending/settle"
COMMODITIES_PATH = "/api/v1/commodities"
QUOTES_PATH = "/api/v1/data/manual/positions/update-quotes"
LOANS_PATH = "/api/v1/data/manual/positions/update-loans"
NETWORTH_PATH = "/api/v1/networth-timeline"
UNKNOWN = "00000000-0000-4000-8000-000000000000"

# The fiat rates and metals of every refresh, Finect's ETF and CoinGecko's coins.
ROUTES = upstream.canonical_routes(
    {**upstream.COMMON, **assets.INSTRUMENTS, **assets.CRYPTO}
)


def _clock(day):
    class FixedDateTime(datetime):
        @classmethod
        def now(cls, tz=None):
            return datetime(day.year, day.month, day.day, 12, tzinfo=tz)

    class FixedDate(date):
        @classmethod
        def today(cls):
            return date(day.year, day.month, day.day)

    return FixedDateTime, FixedDate


# The modules whose clock the routes read.
CLOCK_MODULES = [
    update_position_module,
    snapshot_module,
    manual_historic_module,
    manual_transaction_module,
    settle_module,
    amortize_module,
    unsettle_module,
    settle_flow_module,
    commodities_module,
    tracked_quotes_module,
    tracked_loans_module,
    networth_module,
    delete_crypto_wallet_module,
    global_position_module,
    profitability_module,
    loan_calculator_module,
    historic_repository_module,
    transaction_repository_module,
]


def _fixed_clock(day):
    fixed_datetime, fixed_date = _clock(day)

    def wrap(handler):
        @functools.wraps(handler)
        async def run(*args, **kwargs):
            originals = []
            for module in CLOCK_MODULES:
                for name, fixed in (("datetime", fixed_datetime), ("date", fixed_date)):
                    if hasattr(module, name):
                        originals.append((module, name, getattr(module, name)))
                        setattr(module, name, fixed)
            try:
                return await handler(*args, **kwargs)
            finally:
                for module, name, original in originals:
                    setattr(module, name, original)

        return run

    return wrap


def register(app, client):
    server = upstream.serve(ROUTES)
    rates = WarmRates(ROUTES)
    fiat = upstream.exchange_rate_client(server.url)
    metals = upstream.metal_price_client(server.url)
    instruments = yi.instrument_provider(server.url)
    crypto = upstream.crypto_client(
        server.url, FileCryptoDatasetStore(upstream_directory())
    )
    handler = TransactionHandler(client)
    positions = PositionSQLRepository(client)
    manual_data = ManualPositionDataSQLRepository(client)
    imports = VirtualImportRepository(client)
    historic = HistoricSQLRepository(client)
    transactions = TransactionSQLRepository(client)
    entities = EntitySQLRepository(client)
    calculator = LoanCalculator()
    throttle = TrackedUpdatesRepository(client)
    snapshots = ManualPositionSnapshotWriter(
        position_port=positions,
        manual_position_data_port=manual_data,
        virtual_import_registry=imports,
        real_estate_port=RealEstateRepository(client),
        loan_calculator=calculator,
    )
    historic_writer = ManualHistoricWriter(historic, transactions, imports)
    update_position_uc = UpdatePositionImpl(
        entity_port=entities,
        position_port=positions,
        crypto_asset_registry_port=CryptoAssetRegistryRepository(client),
        crypto_asset_info_provider=crypto,
        transaction_handler_port=handler,
        virtual_import_registry=imports,
        snapshot_writer=snapshots,
        historic_writer=historic_writer,
    )
    investment = dict(
        entity_port=entities,
        position_port=positions,
        transaction_port=transactions,
        historic_port=historic,
        virtual_import_registry=imports,
        snapshot_writer=snapshots,
        transaction_handler_port=handler,
    )
    settle_uc = SettleManualInvestmentImpl(**investment)
    amortize_uc = PartialAmortizeManualInvestmentImpl(**investment)
    unsettle_uc = UnsettleManualInvestmentImpl(
        historic_port=historic,
        position_port=positions,
        transaction_port=transactions,
        virtual_import_registry=imports,
        snapshot_writer=snapshots,
        transaction_handler_port=handler,
    )
    settle_flow_uc = SettlePendingFlowImpl(
        pending_flow_port=PendingFlowRepository(client),
        position_port=positions,
        snapshot_writer=snapshots,
        exchange_rate_provider=fiat,
        transaction_handler_port=handler,
    )
    commodities_uc = SaveCommoditiesImpl(
        positions, fiat, metals, LastFetchesRepository(client), handler
    )
    quotes_uc = UpdateTrackedQuotesImpl(
        position_port=positions,
        manual_position_data_port=manual_data,
        instrument_info_provider=instruments,
        exchange_rate_provider=fiat,
        exchange_rate_storage=rates,
        virtual_import_registry=imports,
        snapshot_writer=snapshots,
        throttle_port=throttle,
        transaction_handler_port=handler,
    )
    loans_uc = UpdateTrackedLoansImpl(
        position_port=positions,
        manual_position_data_port=manual_data,
        loan_calculator=calculator,
        snapshot_writer=snapshots,
        throttle_port=throttle,
        transaction_handler_port=handler,
    )
    started = []

    async def start():
        # The market data start from the refresh at startup, as the server's.
        if not started:
            await yi.clear_caches()
            await upstream.clear_caches()
            await rates.get()
            started.append(True)

    fixed = _fixed_clock(TODAY)

    @app.after_request
    async def without_the_port(response):
        # httpx names the URL in its message; the port differs on each run.
        data = await response.get_data()
        text = data.decode("utf-8", "replace")
        if server.url in text:
            response.set_data(text.replace(server.url, "<upstream>"))
        return response

    @app.route(POSITIONS_PATH, methods=["POST"])
    @fixed
    async def positions_route():
        await start()
        return await update_position(update_position_uc)

    @app.route(SETTLE_PATH, methods=["POST"])
    @fixed
    async def settle_route():
        await start()
        return await settle_manual_investment(settle_uc)

    @app.route(AMORTIZE_PATH, methods=["POST"])
    @fixed
    async def amortize_route():
        await start()
        return await partial_amortize_manual_investment(amortize_uc)

    @app.route(f"{HISTORIC_PATH}/<entry_id>/unsettle", methods=["POST"])
    @fixed
    async def unsettle_route(entry_id):
        await start()
        return await unsettle_manual_investment(unsettle_uc, entry_id)

    @app.route(SETTLE_FLOW_PATH, methods=["POST"])
    @fixed
    async def settle_flow_route():
        await start()
        return await settle_pending_flow(settle_flow_uc)

    @app.route(COMMODITIES_PATH, methods=["POST"])
    @fixed
    async def commodities_route():
        await start()
        return await save_commodities(commodities_uc)

    @app.route(QUOTES_PATH, methods=["POST"])
    @fixed
    async def quotes_route():
        await start()
        return await update_tracked_quotes(quotes_uc)

    @app.route(LOANS_PATH, methods=["POST"])
    @fixed
    async def loans_route():
        await start()
        return await update_tracked_loans(loans_uc)


def _post(path):
    def make(name, database, body=None, passed_on=False, **options):
        compare = options.pop("compare", None) or ("forwarded" if passed_on else "full")
        return case(
            f"{name}",
            database,
            path,
            method="POST",
            body=body,
            compare=compare,
            passed_on=passed_on,
            **options,
        )

    return make


ACCOUNT_BODY = {"total": 250.75, "currency": "EUR", "type": "CHECKING", "name": "New"}


def position_cases():
    post = _post(POSITIONS_PATH)
    new_bank = {
        "new_entity_name": "  Fresh Bank ",
        "products": {
            "ACCOUNT": [
                {**ACCOUNT_BODY, "id": "11111111-0000-4000-8000-000000000001"},
                {
                    "total": "10.50",
                    "currency": "USD",
                    "type": "SAVINGS",
                    "interest": 0.0125,
                },
            ],
            "CARD": [
                {
                    "currency": "EUR",
                    "type": "DEBIT",
                    "used": 0,
                    "ending": 1234,
                    "related_account": "11111111-0000-4000-8000-000000000001",
                }
            ],
            "FUND_PORTFOLIO": [
                {
                    "id": "22222222-0000-4000-8000-000000000001",
                    "name": "Portfolio",
                    "currency": "EUR",
                }
            ],
            "FUND": [
                {
                    "name": "Global Fund",
                    "isin": "LU0000000001",
                    "shares": "12.5",
                    "currency": "EUR",
                    "type": "MUTUAL_FUND",
                    "initial_investment": 1000,
                    "portfolio": {"id": "22222222-0000-4000-8000-000000000001"},
                    "manual_data": {"tracker_key": "LU0000000001"},
                }
            ],
            "DEPOSIT": [
                {
                    "name": "Term",
                    "amount": 5000,
                    "currency": "EUR",
                    "interest_rate": 0.025,
                    "creation": "2026-06-01T00:00:00+02:00",
                    "maturity": "2027-06-01",
                }
            ],
            "CREDIT": [
                {
                    "currency": "EUR",
                    "credit_limit": 3000,
                    "drawn_amount": 100,
                    "interest_rate": 0.09,
                    "creation": "2026-01-01",
                }
            ],
            "CROWDLENDING": {
                "id": "33333333-0000-4000-8000-000000000001",
                "total": 300,
                "weighted_interest_rate": 0.07,
                "currency": "EUR",
                "distribution": {},
            },
            "BOND": [{"ignored": True}],
            "UNKNOWN": [],
        },
    }
    lending = {
        "entity_id": CROWD,
        "products": {
            "REAL_ESTATE_CF": [
                {
                    "name": "Flat Madrid",
                    "amount": 2000,
                    "pending_amount": 1500,
                    "currency": "EUR",
                    "interest_rate": 0.08,
                    "start": "2026-01-10T00:00:00+01:00",
                    "maturity": "2027-01-10",
                    "type": "LOAN",
                    "state": "FUNDED",
                    "business_type": "RESIDENTIAL",
                },
                {
                    "name": "Flat Bilbao",
                    "amount": 800,
                    "pending_amount": 600,
                    "currency": "EUR",
                    "interest_rate": 0.1,
                    "start": "2026-04-01T00:00:00+02:00",
                    "maturity": "2027-04-01",
                    "type": "LOAN",
                    "state": "FUNDED",
                },
            ]
        },
    }
    crypto = {
        "new_entity_name": "Hardware Wallet",
        "new_entity_icon_url": "https://img/wallet.png",
        "net_crypto_entity_details": {
            "provider": "COINGECKO",
            "provider_asset_id": "Bitcoin",
        },
        "products": {
            "CRYPTO": [
                {
                    "assets": [
                        {
                            "symbol": "BTC",
                            "name": "Bitcoin",
                            "amount": "0.25",
                            "type": "NATIVE",
                            "market_value": 21000,
                            "currency": "EUR",
                            "initial_investment": 15000,
                            "investment_currency": "EUR",
                            "crypto_asset": {
                                "name": "Bitcoin",
                                "symbol": "BTC",
                                "external_ids": {"COINGECKO": "bitcoin"},
                            },
                        },
                        {
                            "symbol": "SATS",
                            "name": "Sats",
                            "amount": "1000",
                            "type": "NATIVE",
                            "market_value": None,
                            "currency": "EUR",
                            "crypto_asset": {
                                "name": "Sats",
                                "external_ids": {"COINGECKO": "bitcoin"},
                            },
                        },
                    ]
                }
            ]
        },
    }
    return [
        post("a new entity with every product", "positions", new_bank),
        post("an empty database", "empty", new_bank),
        post(
            "the accounts of an existing entity",
            "positions",
            {"entity_id": BANK, "products": {"ACCOUNT": {"entries": [ACCOUNT_BODY]}}},
        ),
        post(
            "an ETF of an existing entity",
            "positions",
            {
                "entity_id": BANK,
                "products": {
                    "STOCK_ETF": [
                        {
                            "name": "iShares Core MSCI World",
                            "ticker": "EUNL",
                            "isin": "IE00B4L5Y983",
                            "shares": 5,
                            "currency": "EUR",
                            "type": "ETF",
                            "average_buy_price": "90.10",
                            "manual_data": {"tracker_key": "IE00B4L5Y983"},
                        }
                    ]
                },
            },
        ),
        # A loan's hash names its entity, so a new entity's would differ each run.
        post(
            "a tracked loan of an existing entity",
            "positions",
            {
                "entity_id": BANK,
                "products": {
                    "LOAN": {
                        "type": "MORTGAGE",
                        "currency": "EUR",
                        "current_installment": 500,
                        "interest_rate": 0.03,
                        "loan_amount": 150000,
                        "creation": "2025-02-01",
                        "maturity": "2045-02-01",
                        "principal_outstanding": 148000.5,
                        "manual_data": {"track": True},
                    }
                },
            },
        ),
        post("investments of the history", "positions", lending),
        post(
            "investments without their transactions",
            "positions",
            {**lending, "create_investment_txs": False},
        ),
        post("crypto assets", "positions", crypto),
        post("no products", "positions", {"entity_id": COINS_ENTITY}),
        post(
            "a crowdlending summary without a rate",
            "positions",
            {
                "entity_id": BANK,
                "products": {
                    "CROWDLENDING": {
                        "id": "33333333-0000-4000-8000-000000000002",
                        "currency": "EUR",
                    }
                },
            },
            passed_on=True,
        ),
        post("not an object", "positions", ["x"]),
        post("no entity", "positions", {"products": {}}),
        post("an unknown entity", "positions", {"entity_id": UNKNOWN}),
        post("an invalid entity id", "positions", {"entity_id": "x"}),
        post("a name that exists", "positions", {"new_entity_name": "Manual Bank"}),
        post("a blank name", "positions", {"new_entity_name": "   "}, passed_on=True),
        post(
            "a missing total",
            "positions",
            {"entity_id": BANK, "products": {"ACCOUNT": [{"currency": "EUR"}]}},
        ),
        post(
            "an unknown account type",
            "positions",
            {
                "entity_id": BANK,
                "products": {"ACCOUNT": [{**ACCOUNT_BODY, "type": "GOLD"}]},
            },
        ),
        post(
            "an unsupported shape",
            "positions",
            {"entity_id": BANK, "products": {"CARD": "x"}},
        ),
        post(
            "a card of an unknown account",
            "positions",
            {
                "entity_id": BANK,
                "products": {
                    "CARD": [
                        {
                            "currency": "EUR",
                            "type": "CREDIT",
                            "used": 1,
                            "related_account": UNKNOWN,
                        }
                    ]
                },
            },
        ),
        post(
            "a card of the stored account",
            "positions",
            {
                "entity_id": BANK,
                "products": {
                    "CARD": [
                        {
                            "currency": "EUR",
                            "type": "CREDIT",
                            "used": 1,
                            "related_account": ACCOUNT,
                        }
                    ]
                },
            },
        ),
        post(
            "a stock without its cost",
            "positions",
            {
                "entity_id": BANK,
                "products": {
                    "STOCK_ETF": [
                        {
                            "name": "X",
                            "ticker": "X",
                            "isin": "X",
                            "shares": 1,
                            "currency": "EUR",
                            "type": "STOCK",
                            "manual_data": {},
                        }
                    ]
                },
            },
        ),
        post(
            "an amount Decimal reads",
            "positions",
            {
                "entity_id": BANK,
                "products": {"ACCOUNT": [{**ACCOUNT_BODY, "total": "1e3"}]},
            },
            passed_on=True,
        ),
        post(
            "a currency pydantic reads",
            "positions",
            {
                "entity_id": BANK,
                "products": {"ACCOUNT": [{**ACCOUNT_BODY, "currency": 5}]},
            },
            passed_on=True,
        ),
        post("no session", "positions", new_bank, session="none", compare="forwarded"),
    ]


COINS_ENTITY = "e8000000-0000-4000-8000-000000000003"


def investment_cases():
    settle = _post(SETTLE_PATH)
    amortize = _post(AMORTIZE_PATH)
    unsettle = lambda name, database, entry, **options: case(  # noqa: E731
        name,
        database,
        f"{HISTORIC_PATH}/{entry}/unsettle",
        method="POST",
        **options,
    )
    re_body = {
        "entity_id": CROWD,
        "entry_id": REAL_ESTATE,
        "product_type": "REAL_ESTATE_CF",
    }
    invoice = {"entity_id": CROWD, "entry_id": INVOICE, "product_type": "FACTORING"}
    return [
        settle("settle a crowdfunding investment", "positions", re_body),
        settle(
            "settle an invoice with a loss",
            "positions",
            {
                **invoice,
                "maturity": "2026-11-30",
                "interests": "12.34",
                "fees": 1,
                "retentions": "2.5",
                "pending_capital": 100,
                "create_investment_tx": True,
            },
        ),
        settle(
            "settle an unknown entry", "positions", {**invoice, "entry_id": UNKNOWN}
        ),
        settle(
            "settle for an unknown entity",
            "positions",
            {**invoice, "entity_id": UNKNOWN},
        ),
        settle("settle without an entry", "positions", {"entity_id": CROWD}),
        settle(
            "settle an unknown product",
            "positions",
            {**invoice, "product_type": "GOLD"},
        ),
        amortize(
            "amortize part of a crowdfunding investment",
            "positions",
            {
                **re_body,
                "amount": 500,
                "interests": 10,
                "date": "2026-11-15T10:00:00+01:00",
            },
        ),
        amortize("amortize an invoice", "positions", {**invoice, "amount": "100.00"}),
        amortize("amortize without an amount", "positions", invoice),
        amortize(
            "amortize an unknown entry",
            "positions",
            {**invoice, "entry_id": UNKNOWN, "amount": 1},
        ),
        unsettle("unsettle", "positions", SETTLED),
        unsettle("unsettle a running entry", "positions", ONGOING_RE),
        unsettle("unsettle an unknown entry", "positions", UNKNOWN),
        unsettle("unsettle an invalid id", "positions", "x"),
    ]


def flow_cases():
    post = _post(SETTLE_FLOW_PATH)
    return [
        post(
            "settle an earning",
            "positions",
            {"flow_id": EARNING, "account_id": ACCOUNT},
        ),
        post(
            "settle an expense in dollars",
            "positions",
            {"flow_id": EXPENSE, "account_id": ACCOUNT},
        ),
        post(
            "an unknown flow", "positions", {"flow_id": UNKNOWN, "account_id": ACCOUNT}
        ),
        post(
            "an unknown account",
            "positions",
            {"flow_id": EARNING, "account_id": UNKNOWN},
        ),
        post("no flow", "positions", {"account_id": ACCOUNT}),
        post(
            "an invalid flow id", "positions", {"flow_id": "x", "account_id": ACCOUNT}
        ),
    ]


def commodity_cases():
    post = _post(COMMODITIES_PATH)
    registers = [
        {
            "name": "Gold coins",
            "type": "GOLD",
            "amount": 2,
            "unit": "TROY_OUNCE",
            "initial_investment": 3500,
            "currency": "EUR",
        },
        {
            "name": "Gold bar",
            "type": "GOLD",
            "amount": "100",
            "unit": "GRAM",
            "average_buy_price": "70.5",
        },
        {
            "name": "Platinum",
            "type": "PLATINUM",
            "amount": 1,
            "unit": "TROY_OUNCE",
            "currency": "USD",
        },
    ]
    return [
        post("the registers", "positions", {"registers": registers}),
        post("no registers", "positions", {"registers": []}),
        post(
            "a metal whose price fails",
            "positions",
            {
                "registers": [
                    {"name": "Silver", "type": "SILVER", "amount": 1, "unit": "GRAM"}
                ]
            },
            passed_on=True,
        ),
        post("nothing at all", "empty", {}),
        post(
            "a register pydantic reads",
            "positions",
            {"registers": [{"name": "x", "type": "GOLD", "amount": 1, "unit": "KG"}]},
            passed_on=True,
        ),
    ]


def tracked_cases():
    quotes = _post(QUOTES_PATH)
    loans = _post(LOANS_PATH)
    return [
        quotes("update the quotes", "positions"),
        quotes("no quotes to update", "empty"),
        quotes("quotes updated recently", "throttled"),
        loans("update the loans", "positions"),
        loans("no loans to update", "empty"),
        loans("loans updated recently", "throttled"),
    ]


def cases():
    return [
        *position_cases(),
        *investment_cases(),
        *flow_cases(),
        *commodity_cases(),
        *tracked_cases(),
    ]


POSITION_WRITES_SLICE = Slice(
    "position_writes",
    (EMPTY, POSITIONS, THROTTLED),
    register,
    cases,
    context={"today": TODAY.isoformat(), **warm_context(ROUTES)},
    writes=True,
)


def register_networth(app, client):
    rates = WarmRates()
    fixed = _fixed_clock(timelines.TODAY)

    @app.route(NETWORTH_PATH, methods=["GET"])
    @fixed
    async def networth_route():
        use_case = GetNetworthTimelineImpl(
            NetworthTimelineSQLRepository(client),
            rates,
            EntitySQLRepository(client),
            RealEstateRepository(client),
            upstream.historic_metal_client(None),
        )
        return await networth_timeline(use_case)


def networth_cases():
    def get(name, database, query):
        return case(name, database, NETWORTH_PATH, query=query)

    return [
        get("computed and stored", "timelines", "base_currency=EUR"),
        get("no_calculation false", "empty", "base_currency=EUR&no_calculation=false"),
        get(
            "no_calculation spelled otherwise",
            "household",
            "base_currency=EUR&no_calculation=on",
        ),
        get("manual snapshots", "positions", "base_currency=EUR&from_date=2026-11-01"),
        get("another currency", "positions", "base_currency=USD"),
    ]


NETWORTH_WRITES_SLICE = Slice(
    "networth_writes",
    (EMPTY, timelines.TIMELINES, household.HOUSEHOLD, POSITIONS),
    register_networth,
    networth_cases,
    context={"today": timelines.TODAY.isoformat(), **warm_context()},
    writes=True,
)

SLICES = [POSITION_WRITES_SLICE, NETWORTH_WRITES_SLICE]
